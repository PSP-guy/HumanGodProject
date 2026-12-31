//! Optional HWMI (3DMigoto/XXMI) appearance-mod sidecar runtime and mod library.
//! Keeps all HWMI files strictly inside the launcher's own runtime folder (`hwmi/` and `hwmi_mods/`),
//! never writing DLLs or configs into the Steam game directory.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::{OpenMutexW, CREATE_NO_WINDOW, SYNCHRONIZATION_SYNCHRONIZE};

use crate::archive::{default_id, EntryMeta, Source};
use crate::config::{move_new, registry_text, write_atomic, LauncherConfig, Root, GAME_EXE};
use crate::mod_zip::safe;
use crate::mods::check_deletable;
use crate::process::location::{directory_handle, plain_file};

pub const BUILTIN_DIR: &str = "hwmi_builtin";
pub const RUNTIME_DIR: &str = "hwmi";
pub const MODS_DIR: &str = "hwmi_mods";
pub const MODS_PAGE_URL: &str = "https://gamebanana.com/games/23295";
const GPU_PREF_KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const GPU_PREF_BACKUP: &str = "data/hwmi_gpu_pref.json";

pub fn external_url(target: Option<&str>) -> Result<&'static str> {
    match target.unwrap_or("mods") {
        "mods" => Ok(MODS_PAGE_URL),
        other => bail!("未知的 HWMI 链接目标：{other}"),
    }
}

pub fn has_builtin(home: &Path) -> bool {
    home.join(BUILTIN_DIR).is_dir()
}
const REPLACED_DIR: &str = "hwmi_mods_replaced";
const LOADER_EXE: &str = "3DMigoto Loader.exe";
const D3D11_DLL: &str = "d3d11.dll";
const D3DX_INI: &str = "d3dx.ini";
const D3DX_ORIGIN_INI: &str = "d3dx.origin.ini";
const LOADER_LOG: &str = "loader.log";
const MAIN_INI_REL: &str = "Core/HWMI/main.ini";
const CHOICE: &str = "enabled.json";
const LOADER_MUTEX: &str = "Local\\3DMigotoLoader";
const MAX_RUNTIME_BYTES: u64 = 256 << 20;
const MAX_MOD_BYTES: u64 = 8 << 30;
const MAX_COVER_BYTES: u64 = 16 << 20;
const INI_PEEK_BYTES: u64 = 64 << 10;

const HWMI_INI_MARKERS: [&str; 9] = [
    "[textureoverride",
    "[shaderoverride",
    "[shaderregex",
    "[customshader",
    "[resource",
    "[commandlist",
    "[constants",
    "[key",
    "[present",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipKind {
    NativeMod,
    HwmiRuntime,
    HwmiMod,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct HwmiModView {
    pub id: String,
    pub name: String,
    pub is_on: bool,
    pub ini_count: usize,
    pub has_cover: bool,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HwmiStatus {
    pub installed: bool,
    pub builtin: bool,
    pub version: Option<String>,
    pub enabled: bool,
    pub require_admin: bool,
    pub mods: Vec<HwmiModView>,
    pub problem: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct EnabledChoice {
    #[serde(default)]
    enabled: Vec<String>,
}

/// Keeps track of a spawned non-elevated `3DMigoto Loader.exe` until the game starts or launch fails.
/// Dropping without calling `abort` leaves the loader alive so it can finish injecting into the game and exit on its own.
pub struct LoaderHandle {
    child: Option<Child>,
}

impl LoaderHandle {
    pub fn abort(mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn plain_id(id: &str) -> Result<()> {
    let mut parts = Path::new(id).components();
    let single = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();
    let safe_name = !id.is_empty()
        && !id.contains(['/', '\\', ':', '\0', '\r', '\n', ';'])
        && !id.eq_ignore_ascii_case(CHOICE)
        && !id.eq_ignore_ascii_case("enabled.json.new")
        && safe(id).is_ok();
    ensure!(single && safe_name, "无效的 HWMI Mod 文件夹名");
    Ok(())
}

fn temp_dir(home: &Path, tag: &str) -> Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = home.join(format!(".hwmi_{tag}_{}_{}", std::process::id(), seq));
    fs::create_dir(&dir).with_context(|| format!("无法创建临时目录 {}", dir.display()))?;
    Ok(dir)
}

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path_eq_ci(path: &Path, parts: &[&str]) -> bool {
    let actual: Vec<_> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy()),
            _ => None,
        })
        .collect();
    actual.len() == parts.len() && actual.iter().zip(parts).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn find_runtime_root(entries: &[EntryMeta]) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for entry in entries {
        if entry.path.file_name().is_some_and(|n| n.eq_ignore_ascii_case(LOADER_EXE)) {
            candidates.push(entry.path.parent().unwrap_or(Path::new("")).to_path_buf());
        }
    }
    candidates.sort();
    candidates.dedup();
    for root in candidates {
        let has_rel = |parts: &[&str]| {
            entries.iter().any(|e| e.path.strip_prefix(&root).is_ok_and(|rel| path_eq_ci(rel, parts)))
        };
        if has_rel(&[LOADER_EXE])
            && has_rel(&[D3D11_DLL])
            && has_rel(&[D3DX_INI])
            && has_rel(&["Core", "HWMI", "main.ini"])
        {
            return Some(root);
        }
    }
    None
}

fn looks_like_hwmi_ini(text: &str) -> bool {
    text.trim_start_matches('\u{feff}').lines().any(|line| {
        let trimmed = line.trim();
        if !trimmed.starts_with('[') || !trimmed.contains(']') {
            return false;
        }
        let lower = trimmed.to_ascii_lowercase();
        HWMI_INI_MARKERS.iter().any(|marker| lower.starts_with(marker))
    })
}

fn is_active_ini_path(path: &Path) -> bool {
    let is_ini = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ini"));
    let is_desktop = path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("desktop.ini"));
    if !is_ini || is_desktop {
        return false;
    }
    !path.components().any(|c| {
        let Component::Normal(s) = c else { return false };
        let s = s.to_string_lossy();
        let up = s.to_ascii_uppercase();
        up.starts_with("DISABLED") || s.starts_with("!_")
    })
}

pub fn classify_zip(path: &Path) -> Result<ZipKind> {
    let mut src = Source::open(path)?;
    if src.entries().iter().any(|e| e.path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("mod.json"))) {
        return Ok(ZipKind::NativeMod);
    }
    if find_runtime_root(src.entries()).is_some() {
        return Ok(ZipKind::HwmiRuntime);
    }
    let is_hwmi_mod = src.any_file_matches(
        |p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ini")),
        INI_PEEK_BYTES,
        |_, bytes| looks_like_hwmi_ini(&String::from_utf8_lossy(bytes)),
    )?;
    Ok(if is_hwmi_mod { ZipKind::HwmiMod } else { ZipKind::Unknown })
}

fn is_valid_x64_pe(bytes: &[u8], expect_dll: bool, marker: &[u8]) -> bool {
    if bytes.len() < 64 || !bytes.starts_with(b"MZ") {
        return false;
    }
    let offset = u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize;
    let Some(pe) = bytes.get(offset..) else { return false };
    if pe.len() < 26 || !pe.starts_with(b"PE\0\0\x64\x86") {
        return false;
    }
    let optional_size = u16::from_le_bytes([pe[20], pe[21]]) as usize;
    let flags = u16::from_le_bytes([pe[22], pe[23]]);
    let is_dll = flags & 0x2000 != 0;
    optional_size >= 2
        && pe.len() >= 24 + optional_size
        && is_dll == expect_dll
        && pe[24..26] == [0x0b, 0x02]
        && bytes.windows(marker.len()).any(|w| w == marker)
}

fn parse_hwmi_version(main_ini: &str) -> Option<String> {
    for line in main_ini.lines() {
        let trimmed = line.trim();
        if let Some(pos) = trimmed.find("\"HWMI ") {
            let rest = &trimmed[pos + 6..];
            let ver = rest.split(|c: char| c.is_whitespace() || c == '"').next().unwrap_or_default();
            if ver.starts_with(|c: char| c.is_ascii_digit())
                && ver.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            {
                return Some(ver.to_string());
            }
        }
    }
    for line in main_ini.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("global $version") {
            if let Some((_, val)) = rest.split_once('=') {
                let ver = val.trim();
                if !ver.is_empty() {
                    return Some(ver.to_string());
                }
            }
        }
    }
    None
}

fn validate_runtime_dir(dir: &Path) -> Result<Option<String>> {
    let _dir = directory_handle(dir).context("HWMI 目录不可用")?;
    let mut loader_bytes = Vec::new();
    plain_file(&dir.join(LOADER_EXE))?
        .context("HWMI 工具缺少 3DMigoto Loader.exe")?
        .read_to_end(&mut loader_bytes)?;
    ensure!(
        is_valid_x64_pe(&loader_bytes, false, b"3DMigotoLoader"),
        "3DMigoto Loader.exe 格式不正确或不是 HWMI 加载器"
    );
    let mut dll_bytes = Vec::new();
    plain_file(&dir.join(D3D11_DLL))?
        .context("HWMI 工具缺少 d3d11.dll")?
        .read_to_end(&mut dll_bytes)?;
    ensure!(
        is_valid_x64_pe(&dll_bytes, true, b"CBTProc"),
        "d3d11.dll 格式不正确或不支持 HWMI 注入"
    );
    ensure!(plain_file(&dir.join(D3DX_INI))?.is_some(), "HWMI 工具缺少 d3dx.ini");
    let mut main_text = String::new();
    plain_file(&dir.join(MAIN_INI_REL))?
        .context("HWMI 工具缺少 Core/HWMI/main.ini")?
        .read_to_string(&mut main_text)?;
    Ok(parse_hwmi_version(&main_text))
}

/// Rewrites only `[Loader]` (`launch`, `require_admin`) and `[Include]` (`include_recursive`) from `origin`.
pub fn render_d3dx_ini(origin: &str, enabled_mods: &[String], require_admin: bool) -> Result<String> {
    for id in enabled_mods {
        plain_id(id)?;
    }
    let eol = if origin.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(origin.len() + enabled_mods.len() * 48 + 64);
    let mut section = String::new();
    let mut saw_loader = false;
    let mut saw_include = false;
    let mut wrote_admin = false;
    let mut wrote_includes = false;

    let flush_loader = |out: &mut String, wrote_admin: &mut bool| {
        if !*wrote_admin {
            out.push_str("require_admin = ");
            out.push_str(if require_admin { "true" } else { "false" });
            out.push_str(eol);
            *wrote_admin = true;
        }
    };
    let emit_includes = |out: &mut String, wrote_includes: &mut bool| {
        if !*wrote_includes {
            for id in enabled_mods {
                out.push_str("include_recursive = ..\\");
                out.push_str(MODS_DIR);
                out.push('\\');
                out.push_str(id);
                out.push_str(eol);
            }
            *wrote_includes = true;
        }
    };

    for raw_line in origin.split_inclusive('\n') {
        let stripped = raw_line.trim_end_matches(['\r', '\n']);
        let line_eol = &raw_line[stripped.len()..];
        let trimmed = stripped.trim_start_matches('\u{feff}').trim();

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if section.eq_ignore_ascii_case("loader") {
                flush_loader(&mut out, &mut wrote_admin);
            } else if section.eq_ignore_ascii_case("include") {
                emit_includes(&mut out, &mut wrote_includes);
            }
            section = trimmed[1..trimmed.len() - 1].trim().to_string();
            if section.eq_ignore_ascii_case("loader") {
                saw_loader = true;
            } else if section.eq_ignore_ascii_case("include") {
                saw_include = true;
            }
            out.push_str(raw_line);
            continue;
        }

        if !trimmed.is_empty() && !trimmed.starts_with(';') {
            if let Some((key, _)) = trimmed.split_once('=') {
                let k = key.trim();
                if section.eq_ignore_ascii_case("loader") {
                    if k.eq_ignore_ascii_case("launch") {
                        out.push_str("; [HWPS] ");
                        out.push_str(stripped);
                        out.push_str(if line_eol.is_empty() { eol } else { line_eol });
                        continue;
                    }
                    if k.eq_ignore_ascii_case("require_admin") {
                        out.push_str("require_admin = ");
                        out.push_str(if require_admin { "true" } else { "false" });
                        out.push_str(if line_eol.is_empty() { eol } else { line_eol });
                        wrote_admin = true;
                        continue;
                    }
                } else if section.eq_ignore_ascii_case("include") && k.eq_ignore_ascii_case("include_recursive") {
                    emit_includes(&mut out, &mut wrote_includes);
                    continue;
                } else if section.eq_ignore_ascii_case("system") && k.eq_ignore_ascii_case("load_library_redirect") {
                    out.push_str("; [HWPS] ");
                    out.push_str(stripped);
                    out.push_str(if line_eol.is_empty() { eol } else { line_eol });
                    continue;
                } else if section.eq_ignore_ascii_case("logging") && k.eq_ignore_ascii_case("calls") {
                    out.push_str("calls = 0");
                    out.push_str(if line_eol.is_empty() { eol } else { line_eol });
                    continue;
                } else if section.eq_ignore_ascii_case("logging") && k.eq_ignore_ascii_case("log_level") {
                    out.push_str("log_level = disabled");
                    out.push_str(if line_eol.is_empty() { eol } else { line_eol });
                    continue;
                }
            }
        }
        out.push_str(raw_line);
    }

    if section.eq_ignore_ascii_case("loader") {
        flush_loader(&mut out, &mut wrote_admin);
    } else if section.eq_ignore_ascii_case("include") {
        emit_includes(&mut out, &mut wrote_includes);
    }

    ensure!(saw_loader && saw_include, "d3dx.ini 缺少 [Loader] 或 [Include] 配置段");
    Ok(out)
}

fn read_enabled(mods_dir: &Path) -> Result<Vec<String>> {
    let choice_path = mods_dir.join(CHOICE);
    let Some(file) = plain_file(&choice_path)? else {
        return Ok(Vec::new());
    };
    let parsed: EnabledChoice = serde_json::from_reader(BufReader::new(file)).context("请检查 hwmi_mods/enabled.json")?;
    Ok(parsed.enabled)
}

fn write_enabled(mods_dir: &Path, ids: &[String]) -> Result<()> {
    fs::create_dir_all(mods_dir)?;
    let bytes = serde_json::to_vec_pretty(&EnabledChoice { enabled: ids.to_vec() })?;
    write_atomic(&mods_dir.join(CHOICE), &bytes)
}

fn count_active_inis(dir: &Path, root: &Path, depth: usize, count: &mut usize) {
    if depth > 16 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            count_active_inis(&path, root, depth + 1, count);
        } else if ft.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                if is_active_ini_path(rel) {
                    *count += 1;
                }
            }
        }
    }
}

fn scan_mods_dir(home: &Path) -> (Vec<HwmiModView>, Option<String>) {
    let mods_dir = home.join(MODS_DIR);
    if !mods_dir.is_dir() {
        return (Vec::new(), None);
    }
    let (enabled_order, choice_err) = match read_enabled(&mods_dir) {
        Ok(ids) => (ids, None),
        Err(e) => (Vec::new(), Some(format!("{e:#}"))),
    };
    let mut dirs = Vec::new();
    let Ok(read) = fs::read_dir(&mods_dir) else {
        return (Vec::new(), Some("无法读取 hwmi_mods 文件夹".into()));
    };
    for entry in read.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        if plain_id(&id).is_err() {
            continue;
        }
        dirs.push((id, entry.path()));
    }
    let mut views = Vec::new();
    for (id, path) in dirs {
        let mut ini_count = 0;
        count_active_inis(&path, &path, 0, &mut ini_count);
        let is_on = enabled_order.iter().any(|x| x == &id);
        let problem = (ini_count == 0).then(|| "文件夹里没有找到有效的 .ini 配置文件".into());
        let has_cover = cover(home, &id).is_some();
        views.push(HwmiModView {
            name: id.clone(),
            id,
            is_on,
            ini_count,
            has_cover,
            problem,
        });
    }
    // Enabled mods first in enabled order, then disabled mods alphabetically.
    views.sort_by(|a, b| {
        let pos_a = enabled_order.iter().position(|x| x == &a.id);
        let pos_b = enabled_order.iter().position(|x| x == &b.id);
        match (pos_a, pos_b) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.id.to_lowercase().cmp(&b.id.to_lowercase()),
        }
    });
    (views, choice_err)
}

fn sha256_file(path: &Path) -> Result<Option<[u8; 32]>> {
    let Some(mut f) = plain_file(path)? else {
        return Ok(None);
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(Some(hasher.finalize().into()));
        }
        hasher.update(&buf[..n]);
    }
}

fn sync_builtin_tree(src_root: &Path, src: &Path, dst_root: &Path, depth: usize, changed: &mut bool) -> Result<()> {
    ensure!(depth <= 16, "hwmi_builtin 目录层级过深");
    let _guard = directory_handle(src)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            bail!("hwmi_builtin 包含不受支持的符号链接：{}", entry.path().display());
        }
        let path = entry.path();
        let rel = path.strip_prefix(src_root)?;
        let dst = dst_root.join(rel);
        if ft.is_dir() {
            fs::create_dir_all(&dst)?;
            sync_builtin_tree(src_root, &path, dst_root, depth + 1, changed)?;
        } else if ft.is_file() {
            let mut src_file = plain_file(&path)?.with_context(|| format!("无法读取 {}", path.display()))?;
            let mut bytes = Vec::new();
            src_file.read_to_end(&mut bytes)?;
            let src_hash: [u8; 32] = Sha256::digest(&bytes).into();
            let same = sha256_file(&dst).ok().flatten().is_some_and(|h| h == src_hash);
            if !same {
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                write_atomic(&dst, &bytes)?;
                *changed = true;
            }
        }
    }
    Ok(())
}

/// Syncs immutable built-in HWMI files (`hwmi_builtin/`) into mutable `hwmi/` while preserving user `d3dx_user.ini` and `hwmi_mods/`.
pub fn ensure_builtin_runtime(home: &Path, require_admin: bool) -> Result<bool> {
    let builtin = home.join(BUILTIN_DIR);
    if !builtin.is_dir() {
        return Ok(false);
    }
    let runtime_dir = home.join(RUNTIME_DIR);
    fs::create_dir_all(&runtime_dir)?;
    let _rt_guard = directory_handle(&runtime_dir)?;
    let mut changed = false;
    sync_builtin_tree(&builtin, &builtin, &runtime_dir, 0, &mut changed)?;
    // Remove legacy bundled d3dcompiler_47.dll so custom XXMI loads Windows System32's up-to-date D3DCompiler_47.dll.
    let stale_compiler = runtime_dir.join("d3dcompiler_47.dll");
    if !builtin.join("d3dcompiler_47.dll").exists() && stale_compiler.is_file() {
        let _ = fs::remove_file(&stale_compiler);
    }
    if changed || !runtime_dir.join(D3DX_INI).is_file() {
        sync_d3dx_ini(home, require_admin)?;
    }
    Ok(true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GpuPrefBackup {
    exe_path: String,
    previous: Option<String>,
    applied: String,
}

fn normalize_registry_exe_path(path: &Path) -> String {
    let raw = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = raw.to_string_lossy();
    let stripped = text.strip_prefix(r"\\?\").unwrap_or(&text);
    stripped.replace('/', "\\")
}

/// Merges `SwapEffectUpgradeEnable=0` and `GpuPreference=2` into a Windows `UserGpuPreferences` value string.
pub(crate) fn merge_gpu_preference(existing: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(raw) = existing {
        for token in raw.split(';') {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.split_once('=').map_or(trimmed, |(k, _)| k.trim());
            if key.eq_ignore_ascii_case("SwapEffectUpgradeEnable") || key.eq_ignore_ascii_case("GpuPreference") {
                continue;
            }
            parts.push(trimmed.to_string());
        }
    }
    parts.push("SwapEffectUpgradeEnable=0".into());
    parts.push("GpuPreference=2".into());
    let mut out = parts.join(";");
    out.push(';');
    out
}

fn set_hkcu_string(subkey: &str, name: &str, value: &str) -> Result<()> {
    let subkey = HSTRING::from(subkey);
    let name = HSTRING::from(name);
    let mut wide: Vec<u16> = std::ffi::OsStr::new(value).encode_wide().chain([0]).collect();
    let mut hkey = HKEY::default();
    // SAFETY: `subkey`, `name`, and `wide` outlive the calls; `hkey` is closed before returning.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &subkey,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .ok()
        .context("无法打开或创建 DirectX UserGpuPreferences 注册表项")?;
        let bytes = std::slice::from_raw_parts(wide.as_mut_ptr().cast::<u8>(), wide.len() * 2);
        let res = RegSetValueExW(hkey, &name, None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
        res.ok().context("无法写入 DirectX UserGpuPreferences 注册表值")?;
    }
    Ok(())
}

fn delete_hkcu_value(subkey: &str, name: &str) -> Result<()> {
    let subkey = HSTRING::from(subkey);
    let name = HSTRING::from(name);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey` and `name` outlive the calls; `hkey` is closed if opened.
    unsafe {
        let open = RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, None, KEY_SET_VALUE, &mut hkey);
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        open.ok().context("无法打开 DirectX UserGpuPreferences 注册表项")?;
        let del = RegDeleteValueW(hkey, &name);
        let _ = RegCloseKey(hkey);
        if del == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        del.ok().context("无法还原删除 DirectX UserGpuPreferences 注册表值")?;
    }
    Ok(())
}

/// Applies or cleanly restores the per-app Windows 11 DXGI flip-queue safeguard for `HorizonWalker.exe` under HKCU.
pub fn sync_gpu_preference(home: &Path, game_dir: &Path, enable: bool) -> Result<()> {
    let backup_path = home.join(GPU_PREF_BACKUP);
    let exe_path = normalize_registry_exe_path(&game_dir.join(GAME_EXE));
    let existing_backup: Option<GpuPrefBackup> = plain_file(&backup_path)?
        .and_then(|f| serde_json::from_reader(BufReader::new(f)).ok());

    if enable {
        let current = registry_text(Root::User, GPU_PREF_KEY, &exe_path);
        let desired = merge_gpu_preference(current.as_deref());
        let need_new_backup = match &existing_backup {
            Some(b) => !b.exe_path.eq_ignore_ascii_case(&exe_path),
            None => true,
        };
        if need_new_backup {
            if let Some(parent) = backup_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let record = GpuPrefBackup {
                exe_path: exe_path.clone(),
                previous: current.clone(),
                applied: desired.clone(),
            };
            write_atomic(&backup_path, &serde_json::to_vec_pretty(&record)?)?;
        } else if let Some(mut b) = existing_backup {
            if b.applied != desired {
                b.applied = desired.clone();
                write_atomic(&backup_path, &serde_json::to_vec_pretty(&b)?)?;
            }
        }
        if current.as_deref() != Some(desired.as_str()) {
            set_hkcu_string(GPU_PREF_KEY, &exe_path, &desired)?;
            tracing::info!("hwmi: applied UserGpuPreferences ({desired}) for {exe_path}");
        }
        return Ok(());
    }

    let Some(backup) = existing_backup else {
        return Ok(());
    };
    let current = registry_text(Root::User, GPU_PREF_KEY, &backup.exe_path);
    if current.as_deref() == Some(backup.applied.as_str()) {
        match &backup.previous {
            Some(prev) => set_hkcu_string(GPU_PREF_KEY, &backup.exe_path, prev)?,
            None => delete_hkcu_value(GPU_PREF_KEY, &backup.exe_path)?,
        }
        tracing::info!("hwmi: restored UserGpuPreferences for {}", backup.exe_path);
    }
    let _ = fs::remove_file(&backup_path);
    Ok(())
}

pub fn status(home: &Path, cfg: &LauncherConfig, safe_mode: bool) -> HwmiStatus {
    let builtin = has_builtin(home);
    let runtime_dir = home.join(RUNTIME_DIR);
    if !safe_mode && builtin && !runtime_dir.exists() {
        let _ = ensure_builtin_runtime(home, cfg.hwmi_require_admin);
    }
    let (installed, version, rt_problem) = if runtime_dir.exists() {
        match validate_runtime_dir(&runtime_dir) {
            Ok(ver) => (true, ver, None),
            Err(e) => (false, None, Some(format!("{e:#}"))),
        }
    } else {
        (false, None, None)
    };
    if safe_mode {
        return HwmiStatus {
            installed,
            builtin,
            version,
            enabled: false,
            require_admin: cfg.hwmi_require_admin,
            mods: Vec::new(),
            problem: None,
        };
    }
    let (mods, mod_problem) = scan_mods_dir(home);
    HwmiStatus {
        installed,
        builtin,
        version,
        enabled: cfg.hwmi_enabled,
        require_admin: cfg.hwmi_require_admin,
        mods,
        problem: rt_problem.or(mod_problem),
    }
}

pub fn diagnostics(home: &Path, cfg: &LauncherConfig, safe_mode: bool) -> serde_json::Value {
    let st = status(home, cfg, safe_mode);
    let mods: Vec<_> = st
        .mods
        .iter()
        .filter(|m| m.is_on || m.problem.is_some())
        .map(|m| serde_json::json!({"id": m.id, "is_on": m.is_on, "ini_count": m.ini_count, "problem": m.problem}))
        .collect();
    serde_json::json!({
        "installed": st.installed,
        "builtin": st.builtin,
        "version": st.version,
        "enabled": st.enabled,
        "require_admin": st.require_admin,
        "mods": mods,
        "problem": st.problem,
    })
}

pub fn sync_d3dx_ini(home: &Path, require_admin: bool) -> Result<()> {
    let runtime_dir = home.join(RUNTIME_DIR);
    if !runtime_dir.is_dir() {
        return Ok(());
    }
    let _rt = directory_handle(&runtime_dir)?;
    let origin_path = runtime_dir.join(D3DX_ORIGIN_INI);
    let live_path = runtime_dir.join(D3DX_INI);
    let origin_text = if let Some(mut f) = plain_file(&origin_path)? {
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        s
    } else {
        let mut s = String::new();
        plain_file(&live_path)?.context("HWMI 工具缺少 d3dx.ini")?.read_to_string(&mut s)?;
        write_atomic(&origin_path, s.as_bytes())?;
        s
    };
    let (mods, _) = scan_mods_dir(home);
    let enabled: Vec<String> = mods.into_iter().filter(|m| m.is_on && m.problem.is_none()).map(|m| m.id).collect();
    let rendered = render_d3dx_ini(&origin_text, &enabled, require_admin)?;
    write_atomic(&live_path, rendered.as_bytes())
}

pub fn import_runtime(home: &Path, source_path: &Path, require_admin: bool) -> Result<String> {
    let mut src = Source::open(source_path)?;
    let root = find_runtime_root(src.entries())
        .context("缺少 HWMI 核心文件（3DMigoto Loader.exe、d3d11.dll、d3dx.ini、Core/HWMI/main.ini）")?;
    let stage = TempGuard(temp_dir(home, "rt")?);
    let staged_rt = stage.0.join(RUNTIME_DIR);
    fs::create_dir(&staged_rt)?;

    src.extract(
        |path| {
            let rel = path.strip_prefix(&root).ok()?;
            // Skip bundled Mods/ (e.g. include_gui_collect.ini); user mods live separately in hwmi_mods/.
            if rel.components().next().is_some_and(|c| matches!(c, Component::Normal(s) if s.eq_ignore_ascii_case("Mods"))) {
                return None;
            }
            Some(staged_rt.join(rel))
        },
        MAX_RUNTIME_BYTES,
        &stage.0,
    )?;

    let version = validate_runtime_dir(&staged_rt)?;
    let origin = fs::read_to_string(staged_rt.join(D3DX_INI)).context("无法读取 d3dx.ini")?;
    write_atomic(&staged_rt.join(D3DX_ORIGIN_INI), origin.as_bytes())?;
    let (mods, _) = scan_mods_dir(home);
    let enabled: Vec<String> = mods.into_iter().filter(|m| m.is_on && m.problem.is_none()).map(|m| m.id).collect();
    let rendered = render_d3dx_ini(&origin, &enabled, require_admin)?;
    write_atomic(&staged_rt.join(D3DX_INI), rendered.as_bytes())?;

    let target = home.join(RUNTIME_DIR);
    let backup = stage.0.join("old_runtime");
    let had_old = target.try_exists()?;
    if had_old {
        check_deletable(&target, 0)?;
        move_new(&target, &backup).context("无法替换原有 HWMI 工具目录，请关闭占用它的程序")?;
    }
    if let Err(e) = move_new(&staged_rt, &target) {
        if had_old {
            let _ = move_new(&backup, &target);
        }
        return Err(e.context("无法安装 HWMI 工具目录"));
    }
    let ver_text = version.map(|v| format!("（版本 {v}）")).unwrap_or_default();
    Ok(if had_old {
        format!("HWMI 换装工具已更新{ver_text}，原有的换装 Mod 已保留")
    } else {
        format!("HWMI 换装工具已导入{ver_text}，现在可以直接导入 HWMI 换装 Mod 了")
    })
}

pub fn remove_runtime(home: &Path) -> Result<String> {
    let target = home.join(RUNTIME_DIR);
    ensure!(target.try_exists()?, "还没有导入 HWMI 工具");
    check_deletable(&target, 0)?;
    let stage = TempGuard(temp_dir(home, "rm_rt")?);
    let moved = stage.0.join(RUNTIME_DIR);
    move_new(&target, &moved).context("无法移除 HWMI 工具，请先退出游戏并关闭占用程序")?;
    Ok("已移除 HWMI 换装工具，你的换装 Mod 文件仍保留在 hwmi_mods 文件夹中".into())
}

fn find_mod_root(entries: &[EntryMeta], source_path: &Path) -> Result<(Option<PathBuf>, String)> {
    let mut top_dirs = BTreeSet::new();
    let mut has_root_file = false;
    for entry in entries {
        let mut comps = entry.path.components();
        let Some(Component::Normal(first)) = comps.next() else { continue };
        if comps.next().is_some() {
            top_dirs.insert(first.to_string_lossy().into_owned());
        } else {
            has_root_file = true;
        }
    }
    if !has_root_file && top_dirs.len() == 1 {
        let id = top_dirs.into_iter().next().unwrap();
        plain_id(&id)?;
        return Ok((Some(PathBuf::from(&id)), id));
    }
    let stem = default_id(source_path).context("无法确定 Mod 名称")?;
    plain_id(&stem)?;
    Ok((None, stem))
}

fn has_valid_hwmi_ini_on_disk(dir: &Path, root: &Path, depth: usize) -> bool {
    if depth > 16 {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() && has_valid_hwmi_ini_on_disk(&path, root, depth + 1) {
            return true;
        }
        if ft.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ini")) {
            if let Ok(f) = File::open(&path) {
                let mut buf = Vec::new();
                if f.take(INI_PEEK_BYTES).read_to_end(&mut buf).is_ok()
                    && looks_like_hwmi_ini(&String::from_utf8_lossy(&buf))
                {
                    return true;
                }
            }
        }
    }
    false
}

pub fn import_mod(home: &Path, source_path: &Path, require_admin: bool) -> Result<String> {
    let mut src = Source::open(source_path)?;
    ensure!(!src.entries().is_empty(), "没有找到可以导入的文件");
    let (prefix, raw_id) = find_mod_root(src.entries(), source_path)?;
    let stage = TempGuard(temp_dir(home, "mod")?);

    let mods_dir = home.join(MODS_DIR);
    fs::create_dir_all(&mods_dir)?;
    let _mods_guard = directory_handle(&mods_dir)?;

    // Reuse exact existing folder casing when updating an existing mod.
    let existing = fs::read_dir(&mods_dir)?
        .flatten()
        .find_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.eq_ignore_ascii_case(&raw_id).then_some(name)
        });
    let id = existing.clone().unwrap_or(raw_id);
    plain_id(&id)?;

    let staged_mod = stage.0.join(&id);
    fs::create_dir(&staged_mod)?;
    src.extract(
        |path| {
            let rel = match &prefix {
                Some(p) => path.strip_prefix(p).ok()?,
                None => path,
            };
            if rel.as_os_str().is_empty() {
                return None;
            }
            Some(staged_mod.join(rel))
        },
        MAX_MOD_BYTES,
        &stage.0,
    )?;
    ensure!(
        has_valid_hwmi_ini_on_disk(&staged_mod, &staged_mod, 0),
        "压缩包里没有找到有效的 HWMI 换装配置（.ini）"
    );

    let target = mods_dir.join(&id);
    let old_choice = plain_file(&mods_dir.join(CHOICE))?
        .map(|mut f| -> Result<Vec<u8>> {
            let mut b = Vec::new();
            f.read_to_end(&mut b)?;
            Ok(b)
        })
        .transpose()?;
    let mut enabled = read_enabled(&mods_dir)?;
    if !enabled.iter().any(|x| x == &id) {
        enabled.push(id.clone());
    }

    let replaced_backup = if existing.is_some() {
        ensure!(target.is_dir(), "已有同名非文件夹：{id}");
        check_deletable(&target, 0)?;
        let backups = home.join(REPLACED_DIR);
        fs::create_dir_all(&backups)?;
        let _backups_guard = directory_handle(&backups)?;
        let mut name = id.clone();
        let mut n = 1;
        while backups.join(&name).try_exists()? {
            n += 1;
            name = format!("{id} ({n})");
        }
        let dest = backups.join(&name);
        move_new(&target, &dest).context("无法备份原有的 HWMI Mod，请关闭占用它的程序")?;
        Some(dest)
    } else {
        ensure!(!target.try_exists()?, "已有同名文件或文件夹：{id}");
        None
    };

    let rollback = |moved_in: bool, cause: anyhow::Error| -> anyhow::Error {
        if moved_in {
            let _ = move_new(&target, &staged_mod);
        }
        if let Some(backup) = &replaced_backup {
            let _ = move_new(backup, &target);
        }
        if let Some(old) = &old_choice {
            let _ = write_atomic(&mods_dir.join(CHOICE), old);
        } else {
            let _ = fs::remove_file(mods_dir.join(CHOICE));
        }
        let _ = sync_d3dx_ini(home, require_admin);
        cause
    };

    if let Err(e) = move_new(&staged_mod, &target) {
        return Err(rollback(false, e.context(format!("无法放入 hwmi_mods\\{id}"))));
    }
    if let Err(e) = write_enabled(&mods_dir, &enabled) {
        return Err(rollback(true, e.context("无法更新 HWMI Mod 启用列表")));
    }
    if let Err(e) = sync_d3dx_ini(home, require_admin) {
        return Err(rollback(true, e.context("无法更新 HWMI 配置文件 d3dx.ini")));
    }

    let old_note = if replaced_backup.is_some() {
        format!("。原来的版本已移到 {REPLACED_DIR} 文件夹")
    } else {
        String::new()
    };
    let rt_note = if !home.join(RUNTIME_DIR).is_dir() {
        "。再导入一次 HWMI 换装工具即可在游戏里生效"
    } else {
        ""
    };
    Ok(format!("HWMI 换装 Mod「{id}」已经导入并打开{old_note}{rt_note}"))
}

pub fn enable_mods(home: &Path, ids: &[String], require_admin: bool) -> Result<()> {
    let mods_dir = home.join(MODS_DIR);
    let (known, _) = scan_mods_dir(home);
    let mut seen = BTreeSet::new();
    for id in ids {
        plain_id(id)?;
        ensure!(seen.insert(id.to_lowercase()), "重复的 HWMI Mod：{id}");
        ensure!(known.iter().any(|m| m.id == *id), "这个 HWMI Mod 已经不在文件夹里了");
    }
    if !ids.is_empty() || mods_dir.is_dir() {
        write_enabled(&mods_dir, ids)?;
    }
    sync_d3dx_ini(home, require_admin)
}

pub fn delete_mod(home: &Path, id: &str, require_admin: bool) -> Result<String> {
    plain_id(id)?;
    let mods_dir = home.join(MODS_DIR);
    ensure!(mods_dir.try_exists()?, "这个 HWMI Mod 已经不在文件夹里了");
    let _mods_guard = directory_handle(&mods_dir)?;
    let target = mods_dir.join(id);
    ensure!(target.try_exists()?, "这个 HWMI Mod 已经不在文件夹里了");
    check_deletable(&target, 0)?;

    let choice_path = mods_dir.join(CHOICE);
    let old_choice = plain_file(&choice_path)?
        .map(|mut f| -> Result<Vec<u8>> {
            let mut b = Vec::new();
            f.read_to_end(&mut b)?;
            Ok(b)
        })
        .transpose()?;
    let enabled = read_enabled(&mods_dir)?;
    let next_enabled: Vec<String> = enabled.into_iter().filter(|x| !x.eq_ignore_ascii_case(id)).collect();

    let stage = TempGuard(temp_dir(home, "del")?);
    let staged = stage.0.join(id);
    move_new(&target, &staged).with_context(|| format!("无法删除「{id}」，请关闭占用它的程序"))?;

    let rollback = |restore_choice: bool, cause: anyhow::Error| -> anyhow::Error {
        if restore_choice {
            if let Some(old) = &old_choice {
                let _ = write_atomic(&choice_path, old);
            }
        }
        let _ = move_new(&staged, &target);
        let _ = sync_d3dx_ini(home, require_admin);
        cause.context(format!("没有删除「{id}」，已还原原状态"))
    };

    if old_choice.is_some() {
        if let Err(e) = write_enabled(&mods_dir, &next_enabled) {
            return Err(rollback(false, e.context("无法更新 HWMI 启用列表")));
        }
    }
    if let Err(e) = sync_d3dx_ini(home, require_admin) {
        return Err(rollback(true, e.context("无法更新 HWMI 配置文件 d3dx.ini")));
    }
    Ok(format!("已删除 HWMI 换装 Mod「{id}」"))
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

pub fn cover(home: &Path, id: &str) -> Option<(PathBuf, &'static str)> {
    if plain_id(id).is_err() {
        return None;
    }
    let dir = home.join(MODS_DIR).join(id);
    let _guard = directory_handle(&dir).ok()?;
    let check = |p: PathBuf| -> Option<(PathBuf, &'static str)> {
        let mime = image_mime(&p)?;
        let file = plain_file(&p).ok()??;
        (file.metadata().ok()?.len() <= MAX_COVER_BYTES).then_some((p, mime))
    };
    for name in [
        "cover.png",
        "cover.jpg",
        "cover.jpeg",
        "cover.webp",
        "preview.png",
        "preview.jpg",
        "preview.jpeg",
        "preview.webp",
    ] {
        if let Some(found) = check(dir.join(name)) {
            return Some(found);
        }
    }
    let mut entries: Vec<_> = fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()).collect();
    entries.sort();
    entries.into_iter().find_map(check)
}

fn loader_mutex_exists() -> bool {
    let name = HSTRING::from(LOADER_MUTEX);
    // SAFETY: `name` outlives the call; handle is closed immediately on success.
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &name) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// Returns true when `arm_loader` will actually launch `3DMigoto Loader.exe` for this config.
pub fn will_arm(home: &Path, cfg: &LauncherConfig) -> bool {
    if !cfg.hwmi_enabled {
        return false;
    }
    if !home.join(RUNTIME_DIR).is_dir() && !has_builtin(home) {
        return false;
    }
    let (mods, mod_problem) = scan_mods_dir(home);
    mod_problem.is_none() && mods.iter().any(|m| m.is_on && m.problem.is_none())
}

/// Arms `3DMigoto Loader.exe` right before launching the game when HWMI is enabled, installed, and has active mods.
pub fn arm_loader(home: &Path, cfg: &LauncherConfig) -> Result<Option<LoaderHandle>> {
    if !cfg.hwmi_enabled {
        return Ok(None);
    }
    if has_builtin(home) {
        ensure_builtin_runtime(home, cfg.hwmi_require_admin)?;
    }
    let runtime_dir = home.join(RUNTIME_DIR);
    if !runtime_dir.is_dir() {
        return Ok(None);
    }
    let (mods, mod_problem) = scan_mods_dir(home);
    if let Some(problem) = mod_problem {
        bail!("HWMI 启用列表异常：{problem}");
    }
    if !mods.iter().any(|m| m.is_on && m.problem.is_none()) {
        return Ok(None);
    }
    validate_runtime_dir(&runtime_dir)?;
    sync_d3dx_ini(home, cfg.hwmi_require_admin)?;

    ensure!(
        !loader_mutex_exists(),
        "已有一个 HWMI / 3DMigoto 加载器在运行，请先关闭它再启动游戏"
    );

    let log_path = runtime_dir.join(LOADER_LOG);
    let log_out = File::create(&log_path).with_context(|| format!("无法创建 {}", log_path.display()))?;
    let log_err = log_out.try_clone()?;

    let mut cmd = Command::new(runtime_dir.join(LOADER_EXE));
    cmd.current_dir(&runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));
    if !cfg.hwmi_require_admin {
        cmd.creation_flags(CREATE_NO_WINDOW.0);
    }
    let mut child = cmd.spawn().context("无法启动 HWMI 加载器（3DMigoto Loader.exe）")?;

    let timeout = if cfg.hwmi_require_admin { Duration::from_secs(20) } else { Duration::from_secs(3) };
    let start = Instant::now();
    let mut seen_mutex_at: Option<Instant> = None;

    loop {
        if let Some(status) = child.try_wait()? {
            let out = fs::read_to_string(&log_path).unwrap_or_default();
            if cfg.hwmi_require_admin {
                if out.contains("Access Denied") || out.contains("Unable to run as admin") {
                    bail!("未获得管理员权限，HWMI 加载器未能启动");
                }
                // Non-elevated bootstrapper exits after spawning the elevated copy via ShellExecuteW("runas").
                while start.elapsed() < timeout {
                    if loader_mutex_exists() {
                        std::thread::sleep(Duration::from_millis(250));
                        return Ok(Some(LoaderHandle { child: None }));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                bail!("等待管理员版 HWMI 加载器就绪超时，请检查是否已同意权限提示");
            }
            let detail = out.trim();
            if detail.is_empty() {
                bail!("HWMI 加载器意外退出（退出码 {status}）");
            }
            bail!("HWMI 加载器启动失败：{detail}");
        }

        if loader_mutex_exists() {
            let first = *seen_mutex_at.get_or_insert_with(Instant::now);
            if first.elapsed() >= Duration::from_millis(250) {
                return Ok(Some(LoaderHandle { child: Some(child) }));
            }
        }

        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("HWMI 加载器等待就绪超时，请检查 d3dx.ini 和安全软件是否拦截");
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hw_hwmi_test_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mock_pe(is_dll: bool, extra: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0u8; 64];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 64;
        bytes.extend_from_slice(b"PE\0\0\x64\x86");
        bytes.resize(84, 0);
        let flags: u16 = if is_dll { 0x2022 } else { 0x0022 };
        bytes.extend_from_slice(&240u16.to_le_bytes());
        bytes.extend_from_slice(&flags.to_le_bytes());
        bytes.extend_from_slice(&[0x0b, 0x02]);
        bytes.resize(328, 0);
        bytes.extend_from_slice(extra);
        bytes
    }

    const SAMPLE_D3DX: &str = "\
[Loader]\r\n\
target = HorizonWalker.exe\r\n\
launch = steam://rungameid/3279780\r\n\
module = d3d11.dll\r\n\
require_admin = true\r\n\
\r\n\
[Include]\r\n\
include = Core\\HWMI\\main.ini\r\n\
include_recursive = Mods\r\n\
exclude_recursive = DISABLED*\r\n\
exclude_recursive = !_*\r\n\
exclude_recursive = desktop.ini\r\n\
\r\n\
[Hunting]\r\n\
hunting = 0\r\n\
\r\n\
[Logging]\r\n\
calls = 1\r\n\
debug = 0\r\n";

    const SAMPLE_MAIN_INI: &str = "\
namespace = HWMI\r\n\
[Constants]\r\n\
global $version = 1.01\r\n\
[ResourceVersionNotification]\r\n\
data = \"HWMI 1.0.1 (PRESS F12 TO SHOW GUIDE)\"\r\n";

    const SAMPLE_MOD_INI: &str = "\
; Sample character appearance swap\r\n\
[TextureOverrideAliceBody]\r\n\
hash = 1234abcd\r\n\
ps-t0 = ResourceAliceBodyDiffuse\r\n\
[ResourceAliceBodyDiffuse]\r\n\
filename = body.dds\r\n";

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let f = File::create(path).unwrap();
        let mut z = ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            z.start_file(*name, opts).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }

    fn write_runtime_zip(path: &Path) {
        let ldr = mock_pe(false, b"Local\\3DMigotoLoader");
        let dll = mock_pe(true, b"CBTProc\03DMigoto");
        let compiler = mock_pe(true, b"d3dcompiler");
        write_zip(
            path,
            &[
                ("_hwmi/3DMigoto Loader.exe", &ldr),
                ("_hwmi/d3d11.dll", &dll),
                ("_hwmi/d3dcompiler_47.dll", &compiler),
                ("_hwmi/d3dx.ini", SAMPLE_D3DX.as_bytes()),
                ("_hwmi/Core/HWMI/main.ini", SAMPLE_MAIN_INI.as_bytes()),
                ("_hwmi/Mods/include_gui_collect.ini", b"[Hunting]\nhunting = 2\n"),
            ],
        );
    }

    #[test]
    fn classify_zip_distinguishes_native_runtime_hwmi_and_unknown() {
        let home = TempHome::new("classify");
        let native = home.path().join("native.zip");
        write_zip(&native, &[("my-hero/mod.json", br#"{"format": 1, "name": "Hero"}"#)]);
        assert_eq!(classify_zip(&native).unwrap(), ZipKind::NativeMod);

        let runtime = home.path().join("_hwmi_ea2bf.zip");
        write_runtime_zip(&runtime);
        assert_eq!(classify_zip(&runtime).unwrap(), ZipKind::HwmiRuntime);

        let hwmi_wrapped = home.path().join("alice.zip");
        write_zip(
            &hwmi_wrapped,
            &[
                ("AliceDress/mod.ini", SAMPLE_MOD_INI.as_bytes()),
                ("AliceDress/Sub/hair.ini", b"[TextureOverrideHair]\nhash = deadbeef\n"),
                ("AliceDress/body.dds", b"DDS "),
            ],
        );
        assert_eq!(classify_zip(&hwmi_wrapped).unwrap(), ZipKind::HwmiMod);

        let hwmi_loose = home.path().join("LooseOutfit.zip");
        write_zip(&hwmi_loose, &[("outfit.ini", SAMPLE_MOD_INI.as_bytes()), ("body.dds", b"DDS ")]);
        assert_eq!(classify_zip(&hwmi_loose).unwrap(), ZipKind::HwmiMod);

        let unknown = home.path().join("readme.zip");
        write_zip(&unknown, &[("notes.txt", b"hello"), ("desktop.ini", b"[.ShellClassInfo]\n")]);
        assert_eq!(classify_zip(&unknown).unwrap(), ZipKind::Unknown);

        let bad_path = home.path().join("slip.zip");
        write_zip(&bad_path, &[("../evil.ini", SAMPLE_MOD_INI.as_bytes())]);
        assert!(classify_zip(&bad_path).is_err());
    }

    #[test]
    fn render_d3dx_ini_strips_launch_sets_admin_and_lists_enabled_mods_in_order() {
        let rendered =
            render_d3dx_ini(SAMPLE_D3DX, &["AliceDress".into(), "BobCoat".into()], false).unwrap();
        assert!(!rendered.lines().any(|l| l.trim_start().starts_with("launch")));
        assert!(rendered.contains("require_admin = false"));
        assert!(!rendered.contains("include_recursive = Mods"));
        let pos_a = rendered.find(r"include_recursive = ..\hwmi_mods\AliceDress").unwrap();
        let pos_b = rendered.find(r"include_recursive = ..\hwmi_mods\BobCoat").unwrap();
        assert!(pos_a < pos_b);
        assert!(rendered.contains(r"include = Core\HWMI\main.ini"));
        assert!(rendered.contains("exclude_recursive = DISABLED*"));
        assert!(rendered.contains("hunting = 0"));
        assert!(rendered.contains("calls = 0") && !rendered.contains("calls = 1"));
        assert!(rendered.contains("debug = 0"));

        let elevated = render_d3dx_ini(SAMPLE_D3DX, &[], true).unwrap();
        assert!(elevated.contains("require_admin = true"));
        assert!(!elevated.contains("include_recursive ="));
        assert!(elevated.contains("calls = 0"));

        // d3dx.ini without a [Logging] section is still accepted.
        let minimal = "[Loader]\ntarget = HorizonWalker.exe\n[Include]\ninclude_recursive = Mods\n";
        assert!(render_d3dx_ini(minimal, &[], false).is_ok());

        for bad_id in ["", "..", "../evil", "a\\b", "a/b", "bad\nline"] {
            assert!(render_d3dx_ini(SAMPLE_D3DX, &[bad_id.into()], false).is_err(), "{bad_id:?}");
        }
        assert!(render_d3dx_ini("[Other]\nfoo = 1\n", &[], false).is_err());
    }

    #[test]
    fn import_and_remove_runtime_strips_gui_collect_and_preserves_hwmi_mods() {
        let home = TempHome::new("runtime");
        let rt_zip = home.path().join("_hwmi_ea2bf.zip");
        write_runtime_zip(&rt_zip);
        let mod_zip = home.path().join("AliceDress.zip");
        write_zip(&mod_zip, &[("AliceDress/mod.ini", SAMPLE_MOD_INI.as_bytes())]);

        // Import mod even before runtime is installed.
        import_mod(home.path(), &mod_zip, false).unwrap();
        let st = status(home.path(), &LauncherConfig::default(), false);
        assert!(!st.installed && st.mods.len() == 1 && st.mods[0].is_on);

        // Import runtime; d3dx.ini should automatically include AliceDress and exclude gui_collect.
        let msg = import_runtime(home.path(), &rt_zip, false).unwrap();
        assert!(msg.contains("1.0.1"), "{msg}");
        assert!(!home.path().join("hwmi/Mods/include_gui_collect.ini").exists());
        assert!(home.path().join("hwmi/d3dx.origin.ini").is_file());
        let d3dx = fs::read_to_string(home.path().join("hwmi/d3dx.ini")).unwrap();
        assert!(d3dx.contains(r"include_recursive = ..\hwmi_mods\AliceDress"));
        assert!(d3dx.contains("require_admin = false"));
        assert!(!d3dx.lines().any(|l| l.trim_start().starts_with("launch")));

        let st = status(home.path(), &LauncherConfig::default(), false);
        assert!(st.installed && st.version.as_deref() == Some("1.0.1"));

        // Removing runtime leaves hwmi_mods intact.
        remove_runtime(home.path()).unwrap();
        assert!(!home.path().join("hwmi").exists());
        assert!(home.path().join("hwmi_mods/AliceDress/mod.ini").is_file());
    }

    #[test]
    fn import_runtime_rejects_bad_binaries() {
        let home = TempHome::new("bad_rt");
        let bad = home.path().join("fake.zip");
        write_zip(
            &bad,
            &[
                ("_hwmi/3DMigoto Loader.exe", b"not a pe"),
                ("_hwmi/d3d11.dll", b"not a dll"),
                ("_hwmi/d3dx.ini", SAMPLE_D3DX.as_bytes()),
                ("_hwmi/Core/HWMI/main.ini", SAMPLE_MAIN_INI.as_bytes()),
            ],
        );
        assert!(import_runtime(home.path(), &bad, false).is_err());
        assert!(!home.path().join("hwmi").exists());
    }

    #[test]
    fn mod_lifecycle_supports_multi_ini_loose_cover_replace_order_and_safe_delete() {
        let home = TempHome::new("mods");
        let rt_zip = home.path().join("_hwmi_ea2bf.zip");
        write_runtime_zip(&rt_zip);
        import_runtime(home.path(), &rt_zip, false).unwrap();

        // Multi-ini wrapped mod with preview image.
        let mod_a = home.path().join("mod_a.zip");
        write_zip(
            &mod_a,
            &[
                ("AliceDress/merged.ini", SAMPLE_MOD_INI.as_bytes()),
                ("AliceDress/Variant/part.ini", b"[TextureOverridePart]\nhash = 9999aaaa\n"),
                ("AliceDress/preview.png", b"\x89PNG\r\n\x1a\n"),
            ],
        );
        import_mod(home.path(), &mod_a, false).unwrap();
        // Loose-file mod takes zip stem.
        let mod_b = home.path().join("LooseCoat.zip");
        write_zip(&mod_b, &[("coat.ini", SAMPLE_MOD_INI.as_bytes()), ("coat.dds", b"DDS ")]);
        import_mod(home.path(), &mod_b, false).unwrap();

        let st = status(home.path(), &LauncherConfig::default(), false);
        assert_eq!(st.mods.len(), 2);
        let alice = st.mods.iter().find(|m| m.id == "AliceDress").unwrap();
        assert_eq!(alice.ini_count, 2);
        assert!(alice.has_cover);
        assert!(cover(home.path(), "AliceDress").is_some());
        assert!(cover(home.path(), "../hwmi").is_none());

        // Reorder and verify d3dx.ini reflects new order.
        enable_mods(home.path(), &["LooseCoat".into(), "AliceDress".into()], false).unwrap();
        let d3dx = fs::read_to_string(home.path().join("hwmi/d3dx.ini")).unwrap();
        assert!(
            d3dx.find(r"..\hwmi_mods\LooseCoat").unwrap() < d3dx.find(r"..\hwmi_mods\AliceDress").unwrap()
        );

        // Re-importing same mod backs up old copy to hwmi_mods_replaced.
        let msg = import_mod(home.path(), &mod_a, false).unwrap();
        assert!(msg.contains("hwmi_mods_replaced"), "{msg}");
        assert!(home.path().join("hwmi_mods_replaced/AliceDress/merged.ini").is_file());

        // Safe mode hides mods and reports disabled without altering disk.
        let safe_st = status(home.path(), &LauncherConfig::default(), true);
        assert!(safe_st.mods.is_empty() && !safe_st.enabled);

        // Delete preflight blocks read-only and locked files and bad IDs.
        for bad in ["", ".", "..", "../hwmi", "enabled.json", "nobody"] {
            assert!(delete_mod(home.path(), bad, false).is_err(), "{bad:?}");
        }
        let target_file = home.path().join("hwmi_mods/LooseCoat/coat.ini");
        let held = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&target_file).unwrap();
        assert!(delete_mod(home.path(), "LooseCoat", false).is_err());
        drop(held);
        assert!(target_file.is_file());

        // Delete succeeds, updates enabled.json and d3dx.ini.
        delete_mod(home.path(), "LooseCoat", false).unwrap();
        assert!(!home.path().join("hwmi_mods/LooseCoat").exists());
        let d3dx = fs::read_to_string(home.path().join("hwmi/d3dx.ini")).unwrap();
        assert!(!d3dx.contains("LooseCoat") && d3dx.contains("AliceDress"));
    }

    #[test]
    fn arm_loader_is_noop_when_disabled_uninstalled_or_no_mods_enabled() {
        let home = TempHome::new("noop");
        let cfg = LauncherConfig::default();
        assert!(arm_loader(home.path(), &cfg).unwrap().is_none());

        let rt_zip = home.path().join("_hwmi_ea2bf.zip");
        write_runtime_zip(&rt_zip);
        import_runtime(home.path(), &rt_zip, false).unwrap();
        // Installed but 0 mods enabled -> noop.
        assert!(!will_arm(home.path(), &cfg));
        assert!(arm_loader(home.path(), &cfg).unwrap().is_none());

        // Enabled mod + hwmi_enabled=true -> will_arm returns true.
        let mod_zip = home.path().join("AliceDress.zip");
        write_zip(&mod_zip, &[("AliceDress/mod.ini", SAMPLE_MOD_INI.as_bytes())]);
        import_mod(home.path(), &mod_zip, false).unwrap();
        assert!(will_arm(home.path(), &cfg));

        // Enabled mod + hwmi_enabled=false (e.g. safe mode or master toggle off) -> noop.
        let off = LauncherConfig { hwmi_enabled: false, ..cfg };
        assert!(!will_arm(home.path(), &off));
        assert!(arm_loader(home.path(), &off).unwrap().is_none());
    }

    #[test]
    fn delete_mod_refuses_junctions_without_touching_target() {
        let home = TempHome::new("junction");
        let outside = home.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "safe").unwrap();
        let mods_dir = home.path().join(MODS_DIR);
        fs::create_dir_all(&mods_dir).unwrap();
        let link = mods_dir.join("linked");
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let err = delete_mod(home.path(), "linked", false).unwrap_err();
        assert!(format!("{err:#}").contains("路径重定向"), "{err:#}");
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"safe");
        fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn external_url_only_allows_known_hwmi_pages() {
        assert_eq!(external_url(None).unwrap(), MODS_PAGE_URL);
        assert_eq!(external_url(Some("mods")).unwrap(), MODS_PAGE_URL);
        assert!(external_url(Some("tool")).is_err());
        assert!(external_url(Some("https://evil.example")).is_err());
        assert!(external_url(Some("")).is_err());
    }

    #[test]
    fn merge_gpu_preference_sets_flags_and_preserves_unrelated_tokens() {
        assert_eq!(merge_gpu_preference(None), "SwapEffectUpgradeEnable=0;GpuPreference=2;");
        assert_eq!(merge_gpu_preference(Some("")), "SwapEffectUpgradeEnable=0;GpuPreference=2;");
        assert_eq!(
            merge_gpu_preference(Some("AutoHDREnable=0;GpuPreference=1;SwapEffectUpgradeEnable=1;")),
            "AutoHDREnable=0;SwapEffectUpgradeEnable=0;GpuPreference=2;"
        );
        assert_eq!(
            merge_gpu_preference(Some("VRROptimizeEnable=0")),
            "VRROptimizeEnable=0;SwapEffectUpgradeEnable=0;GpuPreference=2;"
        );
    }

    #[test]
    fn parse_version_and_builtin_runtime_sync_preserve_user_files() {
        assert_eq!(
            parse_hwmi_version("data = \"HWMI 1.0.1-HWPS (PRESS F12 TO SHOW GUIDE)\"\n").as_deref(),
            Some("1.0.1-HWPS")
        );
        let ini_with_legacy = "[Loader]\ntarget = HorizonWalker.exe\n[Include]\ninclude_recursive = Mods\n\
            [System]\nload_library_redirect = 2\n[Logging]\nlog_level = debug\ncalls = 1\n";
        let rendered = render_d3dx_ini(ini_with_legacy, &[], false).unwrap();
        assert!(rendered.contains("; [HWPS] load_library_redirect = 2"));
        assert!(rendered.contains("log_level = disabled") && !rendered.contains("log_level = debug"));
        assert!(rendered.contains("calls = 0"));

        let home = TempHome::new("builtin_sync");
        let builtin = home.path().join(BUILTIN_DIR);
        fs::create_dir_all(builtin.join("Core/HWMI")).unwrap();
        fs::write(builtin.join(LOADER_EXE), mock_pe(false, b"Local\\3DMigotoLoader")).unwrap();
        fs::write(builtin.join(D3D11_DLL), mock_pe(true, b"CBTProc\0HWPS_V1")).unwrap();
        fs::write(builtin.join(D3DX_ORIGIN_INI), SAMPLE_D3DX).unwrap();
        fs::write(
            builtin.join(MAIN_INI_REL),
            "namespace = HWMI\n[ResourceVersionNotification]\ndata = \"HWMI 1.0.1-HWPS (PRESS F12)\"\n",
        )
        .unwrap();

        // Pre-populate a user file and a stale d3dcompiler_47.dll in hwmi/
        let rt = home.path().join(RUNTIME_DIR);
        fs::create_dir_all(&rt).unwrap();
        fs::write(rt.join("d3dx_user.ini"), "persist_var = 1\n").unwrap();
        fs::write(rt.join("d3dcompiler_47.dll"), b"stale").unwrap();

        assert!(ensure_builtin_runtime(home.path(), false).unwrap());
        assert_eq!(fs::read_to_string(rt.join("d3dx_user.ini")).unwrap(), "persist_var = 1\n");
        assert!(!rt.join("d3dcompiler_47.dll").exists());
        assert!(rt.join(D3DX_INI).is_file());
        let st = status(home.path(), &LauncherConfig::default(), false);
        assert!(st.installed && st.builtin && st.version.as_deref() == Some("1.0.1-HWPS") && st.problem.is_none());

        // Updating builtin DLL propagates automatically on next sync.
        let dll_v2 = mock_pe(true, b"CBTProc\0HWPS_V2");
        fs::write(builtin.join(D3D11_DLL), &dll_v2).unwrap();
        assert!(ensure_builtin_runtime(home.path(), false).unwrap());
        assert_eq!(fs::read(rt.join(D3D11_DLL)).unwrap(), dll_v2);
    }

    #[test]
    fn imports_hwmi_mods_from_7z_rar_and_directory() {
        let home = TempHome::new("hwmi_formats");

        // .7z HWMI mod with Chinese folder name
        let p7z = home.path().join("dress.7z");
        let mut w = sevenz_rust2::ArchiveWriter::create(&p7z).unwrap();
        w.push_archive_entry(sevenz_rust2::ArchiveEntry::new_directory("爱丽丝换装"), None::<&[u8]>).unwrap();
        w.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("爱丽丝换装/mod.ini"),
            Some(SAMPLE_MOD_INI.as_bytes()),
        )
        .unwrap();
        w.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("爱丽丝换装/body.dds"),
            Some(b"DDS_7Z".as_slice()),
        )
        .unwrap();
        w.finish().unwrap();
        assert_eq!(classify_zip(&p7z).unwrap(), ZipKind::HwmiMod);
        import_mod(home.path(), &p7z, false).unwrap();

        // .rar (RAR5) HWMI mod
        let prar = home.path().join("RarOutfit.rar");
        let mut b = rars::Builder::new(rars::ArchiveVersion::Rar50);
        b.add_bytes(b"outfit.ini".to_vec(), SAMPLE_MOD_INI.as_bytes().to_vec(), None, None).unwrap();
        b.add_bytes(b"body.dds".to_vec(), b"DDS_RAR".to_vec(), None, None).unwrap();
        b.write_to_path(&prar, None).unwrap();
        assert_eq!(classify_zip(&prar).unwrap(), ZipKind::HwmiMod);
        import_mod(home.path(), &prar, false).unwrap();

        // Already-extracted folder preserving dots in name
        let pdir = home.path().join("FolderSkin v2.0");
        fs::create_dir(&pdir).unwrap();
        fs::write(pdir.join("skin.ini"), SAMPLE_MOD_INI).unwrap();
        fs::write(pdir.join("body.dds"), b"DDS_DIR").unwrap();
        assert_eq!(classify_zip(&pdir).unwrap(), ZipKind::HwmiMod);
        import_mod(home.path(), &pdir, false).unwrap();

        let st = status(home.path(), &LauncherConfig::default(), false);
        let ids: Vec<_> = st.mods.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["爱丽丝换装", "RarOutfit", "FolderSkin v2.0"]);
        assert_eq!(fs::read(home.path().join("hwmi_mods/爱丽丝换装/body.dds")).unwrap(), b"DDS_7Z");
        assert_eq!(fs::read(home.path().join("hwmi_mods/RarOutfit/body.dds")).unwrap(), b"DDS_RAR");
        assert_eq!(fs::read(home.path().join("hwmi_mods/FolderSkin v2.0/body.dds")).unwrap(), b"DDS_DIR");
    }
}

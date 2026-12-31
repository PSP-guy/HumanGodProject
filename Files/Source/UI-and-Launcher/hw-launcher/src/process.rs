//! Patch deployment, rollback and game launch.
//!
//! Track installed files and preserve changes made by the player or another mod.

use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use hw_core::storage::now_ms;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

use crate::config::{patch_ini, LauncherConfig, GAME_EXE};

pub(crate) mod location;
mod ownership;
pub(crate) mod preflight;
mod recovery;

const STEAM_APP_ID: &str = "3279780";
/// Steam builds the data and hooks were checked against: game versions 1.61.1, 1.61.3 and 1.62.0.
/// All 21 hooks and 565 DTOs match across these builds; 1.62.0 updates tables, event_pages and schema.
const SUPPORTED_BUILDS: [&str; 3] = ["27462420", "27643473", "27784849"];
const PATCH_DLL: &str = "version.dll";
const PATCH_INI: &str = "hw_patch.ini";
/// Of this start of the game and of the one before.
pub const PATCH_LOGS: [&str; 2] = ["hw_patch.log", "hw_patch.prev.log"];
const DOORSTOP_INI: &str = "doorstop_config.ini";
/// Format hint only. Never use this marker alone to claim a DLL in the game directory.
const PATCH_MARKER: &[u8] = b"hw_patch_ready";

pub fn game_dir(cfg: &LauncherConfig) -> Result<PathBuf> {
    let dir = cfg.game_dir().context("请先设置游戏目录")?;
    location::validate(&dir)?;
    Ok(dir)
}

pub fn resolve_patch_dll(home: &Path) -> Option<PathBuf> {
    let beside = home.join(PATCH_DLL);
    if beside.is_file() {
        return Some(beside);
    }
    if crate::release::packaged() {
        return None;
    }
    home.ancestors().map(|a| a.join("Environments/target/release").join(PATCH_DLL)).find(|p| p.is_file())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".hwps_backup");
    PathBuf::from(name)
}

fn has_patch_marker(bytes: &[u8]) -> bool {
    bytes.windows(PATCH_MARKER.len()).any(|w| w == PATCH_MARKER)
}

// Basic package format check only. Ownership additionally requires a matching file or installation record.
fn is_patch_payload(bytes: &[u8]) -> bool {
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
    optional_size >= 2
        && pe.len() >= 24 + optional_size
        && flags & 0x2000 != 0
        && pe[24..26] == [0x0b, 0x02]
        && has_patch_marker(bytes)
}

pub const MISSING_PATCH: &str =
    "缺少启动器随包的 version.dll。请核对安装包是否完整，从原安装包重新解压后重试。不要改动系统目录中的同名文件";

fn prepare(home: &Path, dir: &Path, cfg: &LauncherConfig, active_port: u16) -> Result<Vec<recovery::Change>> {
    ensure_game_closed(dir)?;
    ensure_supported_build(dir)?;
    crate::checks::space(dir)?;
    let src = resolve_patch_dll(home).context(MISSING_PATCH)?;
    let dll = recovery::read(&src)?.context("缺少 version.dll")?;
    crate::release::check_patch(&dll)?;
    ensure!(is_patch_payload(&dll), "version.dll 不是本程序的补丁，请从安装包重新解压");

    let changes = ownership::Files::inspect(home, dir)?.plan(home, dir, dll, cfg, active_port)?;
    if !changes.is_empty() {
        let data = home.join("data");
        let state = if data.try_exists()? { data.as_path() } else { home };
        crate::checks::space(state)?;
        preflight::directory(state)?;
        preflight::directory(dir)?;
        for change in &changes {
            change.check_access()?;
        }
    }
    Ok(changes)
}

pub fn check_launch(home: &Path, cfg: &LauncherConfig, active_port: u16) -> Result<String> {
    let dir = game_dir(cfg)?;
    let _pins = location::validate(&dir)?;
    let _lock = recovery::begin(&dir)?;
    let changes = prepare(home, &dir, cfg, active_port)?;
    check_logs(&dir)?;
    Ok(if changes.iter().any(recovery::Change::changes_dll) {
        "可以安装或更新补丁".into()
    } else {
        "将复用相同的 version.dll，无需替换".into()
    })
}

pub(crate) use recovery::RepairFile;

pub(crate) fn repair_plan(home: &Path, cfg: &LauncherConfig, active_port: u16) -> Result<Vec<RepairFile>> {
    let dir = game_dir(cfg)?;
    let _pins = location::validate(&dir)?;
    let _lock = recovery::begin(&dir)?;
    Ok(prepare(home, &dir, cfg, active_port)?.iter().map(recovery::Change::preview).collect())
}

pub fn deploy_patch(home: &Path, cfg: &LauncherConfig, active_port: u16) -> Result<String> {
    deploy_checked(home, cfg, active_port, None)
}

pub(crate) fn deploy_checked(
    home: &Path,
    cfg: &LauncherConfig,
    active_port: u16,
    reviewed: Option<&[RepairFile]>,
) -> Result<String> {
    let dir = game_dir(cfg)?;
    let _pins = location::validate(&dir)?;
    let _lock = recovery::begin(&dir)?;
    let changes = prepare(home, &dir, cfg, active_port)?;
    if let Some(files) = reviewed {
        ensure!(
            !files.is_empty() && changes.iter().map(recovery::Change::preview).collect::<Vec<_>>() == files,
            "补丁文件或设置已变化，请重新检查并确认要修改的文件"
        );
    }
    recovery::install(home, &dir, &changes)?;
    Ok(format!("补丁已安装（端口 {active_port}）"))
}

pub fn recover_on_start(home: &Path, cfg: &LauncherConfig) -> Option<String> {
    let dir = cfg.game_dir()?;
    match recovery::recover(home, &dir) {
        Ok(false) => None,
        Ok(true) => Some("上次补丁安装中断，已还原安装前的游戏文件。现在可以重新启动游戏。".into()),
        Err(e) => Some(format!("补丁安装中断，未完成还原：{e:#}。请保留恢复包和现有文件，处理后用原启动器重试。")),
    }
}

pub fn uninstall_patch(home: &Path, cfg: &LauncherConfig) -> Result<String> {
    let dir = game_dir(cfg)?;
    let msg = remove_files(home, &dir)?;
    if let Err(e) = crate::hwmi::sync_gpu_preference(home, &dir, false) {
        tracing::warn!("hwmi gpu preference restore: {e:#}");
    }
    Ok(msg)
}

fn remove_files(home: &Path, dir: &Path) -> Result<String> {
    let _pins = location::validate(dir)?;
    let _lock = recovery::begin(dir)?;
    ensure_game_closed(dir)?;
    ownership::Files::inspect(home, dir)?.remove(home, dir)
}

/// An edited INI blocks deployment, but the player can still remove a verified DLL.
pub fn patch_status(home: &Path, dir: &Path, _cfg: &LauncherConfig) -> (bool, Result<()>) {
    match ownership::Files::inspect(home, dir) {
        Ok(files) => (files.installed(), files.check_install(false).map(|_| ())),
        Err(e) => (false, Err(e)),
    }
}

/// How far the start of the game is.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    /// Since when the launcher waits for the game to appear, 0 = it does not.
    pub waiting_since_ms: i64,
    /// When the last start began, 0 = none yet.
    pub started_ms: i64,
    /// What went wrong with the last start.
    pub problem: Option<String>,
}

/// Steam may show a dialog or check files first.
const START_TIMEOUT: Duration = Duration::from_secs(180);

fn check_logs(dir: &Path) -> Result<()> {
    preflight::directory(dir)?;
    // The runtime rotates these files at startup. Refuse an unknown target rather than truncating it.
    for name in PATCH_LOGS {
        if let Some(log) = recovery::read(&dir.join(name))? {
            let first = log.split(|&b| b == b'\n').next().unwrap_or_default();
            let ours = std::str::from_utf8(first).is_ok_and(|line| {
                line.strip_prefix('[')
                    .and_then(|s| s.split_once("][bootstrap] hw-patch v"))
                    .is_some_and(|(time, rest)| time.parse::<u64>().is_ok() && rest.contains(" started (redirect="))
            });
            ensure!(log.is_empty() || ours, "{name} 来源不明，请先移走该文件以免启动时覆盖");
            preflight::replaceable(&dir.join(name))?;
        }
    }
    Ok(())
}

pub fn launch_game(
    home: &Path,
    cfg: &LauncherConfig,
    active_port: u16,
    launch: &Arc<Mutex<Launch>>,
    window: &crate::api::WindowControl,
) -> Result<String> {
    ensure!(lock(launch).waiting_since_ms == 0, "游戏正在启动，请稍等");
    let dir = game_dir(cfg)?;
    let _pins = location::validate(&dir)?;
    check_logs(&dir)?;
    deploy_patch(home, cfg, active_port)?;
    let arming_hwmi = crate::hwmi::will_arm(home, cfg);
    if let Err(e) = crate::hwmi::sync_gpu_preference(home, &dir, arming_hwmi) {
        tracing::warn!("hwmi gpu preference sync: {e:#}");
    }
    // Release the borderless-fullscreen launcher surface before arming HWMI so DWM flip queues never collide.
    let minimized = if arming_hwmi && window.minimize() {
        std::thread::sleep(Duration::from_millis(180));
        true
    } else {
        false
    };
    let loader = match crate::hwmi::arm_loader(home, cfg) {
        Ok(loader) => loader,
        Err(e) => {
            if minimized {
                window.restore();
            }
            return Err(e);
        }
    };
    let mut cmd = if steam_manifest(&dir).is_file() {
        // Steam must own the process, otherwise the game restarts itself through Steam.
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler").arg(format!("steam://rungameid/{STEAM_APP_ID}"));
        c
    } else {
        Command::new(dir.join(GAME_EXE))
    };
    if let Err(e) = cmd.current_dir(&dir).spawn() {
        if let Some(loader) = loader {
            loader.abort();
        }
        if minimized {
            window.restore();
        }
        return Err(e).with_context(|| format!("补丁已安装，但未能从 {} 启动游戏", dir.display()));
    }
    let now = now_ms();
    *lock(launch) = Launch { waiting_since_ms: now, started_ms: now, problem: None };
    let launch = launch.clone();
    let home = home.to_owned();
    std::thread::spawn(move || {
        let result = wait_for_game(&home, &dir, START_TIMEOUT);
        if result.is_err() {
            if let Some(loader) = loader {
                loader.abort();
            }
        }
        let problem = result.err().map(|e| format!("{e:#}"));
        if let Some(p) = &problem {
            tracing::warn!("start: {p}");
        }
        *lock(&launch) = Launch { waiting_since_ms: 0, started_ms: now, problem };
    });
    Ok("正在启动游戏".into())
}

pub fn lock(launch: &Mutex<Launch>) -> MutexGuard<'_, Launch> {
    launch.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Steam can update the game between our check and the start. The patch then goes away before the new version runs.
fn wait_for_game(home: &Path, dir: &Path, patience: Duration) -> Result<()> {
    let start = Instant::now();
    loop {
        let build = check_build(steam_version(dir)?).map(|_| ());
        if is_game_running(Some(dir))? {
            return build.context("游戏已经打开，但版本变了。请先退出游戏");
        }
        if let Err(e) = build {
            remove_files(home, dir).context("游戏版本变了，但补丁没有移除成功")?;
            return Err(e);
        }
        ensure!(start.elapsed() < patience, "等了很久游戏也没有出现。请看看 Steam 有没有弹出窗口，然后再试一次");
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn steam_manifest(dir: &Path) -> PathBuf {
    dir.join("../..").join(format!("appmanifest_{STEAM_APP_ID}.acf"))
}

/// Bits of `StateFlags`: an update is needed, runs or has started.
const UPDATE_FLAGS: u32 = 0x2 | 0x100 | 0x400;

fn steam_version(dir: &Path) -> Result<Option<(u32, String)>> {
    let path = steam_manifest(dir);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("无法读取 Steam 版本清单 {}", path.display())),
    };
    let flags = manifest_value(&text, "StateFlags")
        .unwrap_or("0")
        .parse::<u32>()
        .with_context(|| format!("无法识别 Steam 更新状态，请核对 {}", path.display()))?;
    let build = manifest_value(&text, "buildid").unwrap_or_default();
    ensure!(build.parse::<u64>().is_ok_and(|id| id > 0), "无法识别游戏版本，请核对 {} 后重试", path.display());
    Ok(Some((flags, build.to_string())))
}

fn check_build(version: Option<(u32, String)>) -> Result<Option<String>> {
    let Some((flags, build)) = version else { return Ok(None) };
    ensure!(
        flags & UPDATE_FLAGS == 0,
        "Steam 正在更新游戏，或者有更新等待安装。请先在 Steam 里完成更新，再点“重新检查”。存档没有受影响"
    );
    ensure!(
        SUPPORTED_BUILDS.contains(&build.as_str()),
        "游戏版本号为 {build}，本程序支持 {}。请使用与游戏版本匹配的启动器",
        SUPPORTED_BUILDS.join("、")
    );
    Ok(Some(build))
}

pub fn ensure_supported_build(dir: &Path) -> Result<Option<String>> {
    check_build(steam_version(dir)?)
}

fn manifest_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let mut parts = line.split('"').skip(1).step_by(2);
        (parts.next()? == key).then(|| parts.next()).flatten()
    })
}

/// Finds the game even when its folder is unknown, so a save never changes under it.
pub fn game_running(cfg: &LauncherConfig) -> Result<bool> {
    is_game_running(game_dir(cfg).ok().as_deref())
}

fn ensure_game_closed(dir: &Path) -> Result<()> {
    ensure!(!is_game_running(Some(dir))?, "游戏正在运行，请先退出游戏再操作");
    Ok(())
}

/// Without a folder every program with the name of the game counts.
fn is_game_running(dir: Option<&Path>) -> Result<bool> {
    let ours = dir.map(|d| fs::canonicalize(d.join(GAME_EXE))).transpose()?;
    // SAFETY: plain Win32 calls; the snapshot handle is closed on every path below.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut entry).is_ok();
        let mut running = false;
        while more && !running {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(GAME_EXE) {
                running = match (process_path(entry.th32ProcessID), &ours) {
                    // Without its path assume the worst, unless it was only about to end.
                    (None, _) => !has_ended(entry.th32ProcessID),
                    (Some(_), None) => true,
                    (Some(path), Some(ours)) => match fs::canonicalize(path) {
                        Ok(path) => path == *ours,
                        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
                    },
                };
            }
            more = Process32NextW(snap, &mut entry).is_ok();
        }
        CloseHandle(snap)?;
        Ok(running)
    }
}

/// Gives a program that is just ending a moment to do so.
unsafe fn has_ended(pid: u32) -> bool {
    const PATIENCE_MS: u32 = 1000;
    match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
        Ok(handle) => {
            let state = WaitForSingleObject(handle, PATIENCE_MS);
            CloseHandle(handle).ok();
            state == WAIT_OBJECT_0
        }
        Err(e) => e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
    }
}

unsafe fn process_path(pid: u32) -> Option<PathBuf> {
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    let read = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
    CloseHandle(handle).ok();
    read.ok()?;
    Some(PathBuf::from(OsString::from_wide(&buf[..len as usize])))
}

/// Rewrites only the two values we own; every other byte stays as it was.
fn doorstop_text(text: &str, enabled: bool) -> Result<String> {
    let mut in_general = !text.trim_start_matches('\u{feff}').lines().any(|s| s.trim_start().starts_with('['));
    let mut seen = [false; 2];
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_start_matches('\u{feff}').trim();
        if body.starts_with('[') {
            in_general = body.eq_ignore_ascii_case("[General]");
        }
        if let Some((key, value)) = line.split_once('=').filter(|_| in_general) {
            let setting = match key.trim_start_matches('\u{feff}').trim() {
                "enabled" => Some((0, enabled)),
                "redirect_output_log" => Some((1, false)),
                _ => None,
            };
            if let Some((index, wanted)) = setting {
                ensure!(!seen[index], "doorstop_config.ini 中有重复设置，已保留原文件");
                seen[index] = true;
                let token = value.split(['#', ';']).next().unwrap_or_default().trim();
                ensure!(
                    token.eq_ignore_ascii_case("true") || token.eq_ignore_ascii_case("false"),
                    "doorstop_config.ini 中的开关值无法识别，已保留原文件"
                );
                if token.eq_ignore_ascii_case("true") != wanted {
                    result.push_str(key);
                    result.push('=');
                    result.push_str(&value.replacen(token, if wanted { "true" } else { "false" }, 1));
                    continue;
                }
            }
        }
        result.push_str(line);
    }
    ensure!(seen == [true, true], "doorstop_config.ini 缺少预期的 BepInEx 设置，已保留原文件");
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOORSTOP: &str = "# comment\r\n[General]\r\nenabled = true\r\nredirect_output_log = true\r\nother=1\r\n";

    // Only the test executable can pause. The Python parent kills this process, not a game.
    pub(super) fn checkpoint(dir: &Path, at: &str) {
        if std::env::var("HW_T02_PAUSE").as_deref() == Ok(at) {
            fs::write(dir.join("../paused"), at).unwrap();
            std::thread::sleep(Duration::from_secs(30));
            panic!("interruption test parent did not stop the installer");
        }
    }

    #[test]
    #[ignore = "child process of QA_and_Tests/launcher/verify_patch_recovery.py"]
    fn interrupted_installer() {
        let root = std::env::current_dir().unwrap();
        assert!(root.join("t02.fixture").is_file() && root.starts_with(std::env::temp_dir()));
        let cfg = LauncherConfig { game_dir: root.join("game").to_string_lossy().into_owned(), ..Default::default() };
        if std::env::var("HW_T02_PAUSE").as_deref() == Ok("undo_ini") {
            panic!("recovery did not pause: {:?}", recover_on_start(&root.join("app"), &cfg));
        }
        let dir = game_dir(&cfg).unwrap();
        let home = root.join("app");
        if dir.join(PATCH_DLL).exists() {
            // Reproduce a pre-T03 interrupted install, including its original DLL move.
            use recovery::{Change, Target};
            let current = fs::read_to_string(dir.join(DOORSTOP_INI)).unwrap();
            let mut changes = Vec::new();
            let mut plan = |target: Target, after: Vec<u8>| {
                let before = recovery::read(&dir.join(target.name())).unwrap();
                Change::plan(&home, &dir, target, before, after, &mut changes).unwrap();
            };
            plan(Target::Dll, fs::read(home.join(PATCH_DLL)).unwrap());
            plan(Target::PatchIni, patch_ini(5000, &cfg).into_bytes());
            if !backup_path(&dir.join(DOORSTOP_INI)).exists() {
                plan(Target::DoorstopBackup, current.as_bytes().to_vec());
            }
            plan(Target::Doorstop, doorstop_text(&current, false).unwrap().into_bytes());
            recovery::install(&home, &dir, &changes).unwrap();
        } else {
            deploy_patch(&home, &cfg, 5000).unwrap();
        }
        panic!("did not reach the requested checkpoint");
    }

    fn mock_dll(revision: u8) -> Vec<u8> {
        let mut bytes = vec![0; 64];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 64;
        bytes.extend_from_slice(b"PE\0\0\x64\x86");
        bytes.resize(84, 0);
        bytes.extend_from_slice(&[240, 0, 0x22, 0x20, 0x0b, 2]);
        bytes.resize(328, 0);
        bytes.extend_from_slice(PATCH_MARKER);
        bytes.push(revision);
        bytes
    }

    fn mock_game(dir: &Path) {
        fs::create_dir_all(dir.join("HorizonWalker_Data")).unwrap();
        fs::write(dir.join("HorizonWalker_Data/app.info"), "GentleManiac\nHorizonWalker").unwrap();
        fs::write(dir.join(GAME_EXE), b"MZ").unwrap();
    }

    struct Game {
        root: PathBuf,
        cfg: LauncherConfig,
    }

    impl Game {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("hw_proc_{name}_{}", std::process::id()));
            fs::remove_dir_all(&root).ok();
            fs::create_dir_all(root.join("game")).unwrap();
            fs::create_dir_all(root.join("app")).unwrap();
            mock_game(&root.join("game"));
            fs::write(root.join("game").join(DOORSTOP_INI), DOORSTOP).unwrap();
            fs::write(root.join("app").join(PATCH_DLL), mock_dll(1)).unwrap();
            let cfg = LauncherConfig {
                game_dir: root.join("game").to_string_lossy().into_owned(),
                ..Default::default()
            };
            Self { root, cfg }
        }
        fn dir(&self) -> PathBuf {
            self.root.join("game")
        }
        fn deploy(&self) -> Result<String> {
            deploy_patch(&self.root.join("app"), &self.cfg, 5000)
        }
        fn files(&self) -> Vec<(String, Vec<u8>)> {
            let mut v: Vec<_> = fs::read_dir(self.dir())
                .unwrap()
                .flatten()
                .filter(|e| e.path().is_file())
                .map(|e| (e.file_name().to_string_lossy().into_owned(), fs::read(e.path()).unwrap()))
                .collect();
            v.sort();
            v
        }
    }

    impl Drop for Game {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).ok();
        }
    }

    #[test]
    fn safety_failed_update_preserves_previous_install() {
        use std::os::windows::fs::OpenOptionsExt;
        let g = Game::new("rollback");
        g.deploy().unwrap();
        let before = g.files();
        fs::write(g.root.join("app").join(PATCH_DLL), mock_dll(2)).unwrap();
        let _lock = fs::OpenOptions::new().read(true).share_mode(1).open(g.dir().join(PATCH_INI)).unwrap();
        assert!(deploy_patch(&g.root.join("app"), &g.cfg, 5001).is_err());
        assert_eq!(g.files(), before);
    }

    #[test]
    fn safety_equal_locked_patch_needs_no_replacement() {
        use std::os::windows::fs::OpenOptionsExt;
        let g = Game::new("same");
        g.deploy().unwrap();
        let _lock = fs::OpenOptions::new().read(true).share_mode(1).open(g.dir().join(PATCH_DLL)).unwrap();
        g.deploy().unwrap();
    }

    #[test]
    fn safety_existing_temp_is_preserved() {
        let g = Game::new("temp");
        let tmp = g.dir().join("version.dll.tmp");
        fs::write(&tmp, b"other").unwrap();
        let _ = g.deploy();
        assert_eq!(fs::read(tmp).unwrap(), b"other");
    }

    #[test]
    fn e08_uninstall_restores_every_original_byte() {
        let g = Game::new("restore");
        for log in PATCH_LOGS {
            fs::write(g.dir().join(log), b"unrelated log").unwrap();
        }
        let before = g.files();
        g.deploy().unwrap();
        g.deploy().unwrap(); // deploying twice must not overwrite the backups
        assert!(is_patch_payload(&fs::read(g.dir().join(PATCH_DLL)).unwrap()));
        assert!(fs::read_to_string(g.dir().join(DOORSTOP_INI)).unwrap().contains("enabled = false\r\n"));
        uninstall_patch(&g.root.join("app"), &g.cfg).unwrap();
        assert_eq!(g.files(), before);
    }

    #[test]
    fn e08_uninstall_leaves_a_foreign_dll_alone() {
        let g = Game::new("foreign");
        fs::write(g.dir().join(PATCH_DLL), b"not ours").unwrap();
        assert!(g.deploy().is_err());
        assert!(uninstall_patch(&g.root.join("app"), &g.cfg).is_err());
        assert_eq!(fs::read(g.dir().join(PATCH_DLL)).unwrap(), b"not ours");
    }

    #[test]
    fn e10_missing_or_foreign_patch_is_refused() {
        let g = Game::new("missing");
        let before = g.files();
        fs::write(g.root.join("app").join(PATCH_DLL), b"broken").unwrap();
        assert!(g.deploy().is_err());
        assert_eq!(g.files(), before);
    }

    #[test]
    fn malformed_patch_header_is_refused() {
        let mut dll = mock_dll(1);
        assert!(is_patch_payload(&dll));
        assert!(!is_patch_payload(&dll[..89]));
        dll[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!is_patch_payload(&dll));
    }

    #[test]
    fn e13_unsupported_game_build_is_refused() {
        let g = Game::new("build");
        let lib = g.root.join("steamapps");
        let dir = lib.join("common/Horizon Walker");
        fs::create_dir_all(&dir).unwrap();
        mock_game(&dir);
        let manifest = lib.join(format!("appmanifest_{STEAM_APP_ID}.acf"));
        let cfg = LauncherConfig { game_dir: dir.to_string_lossy().into_owned(), ..Default::default() };
        fs::write(&manifest, "\"AppState\"\n{\n\t\"buildid\"\t\t\"1\"\n}").unwrap();
        assert!(deploy_patch(&g.root.join("app"), &cfg, 1).is_err());
        assert!(!dir.join(PATCH_DLL).exists());
        for build in SUPPORTED_BUILDS {
            fs::write(&manifest, format!("\t\"buildid\"\t\t\"{build}\"\n")).unwrap();
            deploy_patch(&g.root.join("app"), &cfg, 1).unwrap();
        }
    }

    #[test]
    fn invalid_or_locked_manifest_does_not_allow_install_or_trigger_removal() {
        use std::os::windows::fs::OpenOptionsExt;
        let g = Game::new("bad_manifest");
        let dir = g.root.join("steamapps/common/Horizon Walker");
        mock_game(&dir);
        let cfg = LauncherConfig { game_dir: dir.to_string_lossy().into_owned(), ..Default::default() };
        let home = g.root.join("app");
        let manifest = g.root.join(format!("steamapps/appmanifest_{STEAM_APP_ID}.acf"));
        for bad in ["", "\"StateFlags\" \"updating\"\n\"buildid\" \"27643473\""] {
            fs::write(&manifest, bad).unwrap();
            assert!(deploy_patch(&home, &cfg, 1).is_err());
            assert!(!dir.join(PATCH_DLL).exists());
        }
        fs::write(&manifest, format!("\"buildid\" \"{}\"", SUPPORTED_BUILDS[0])).unwrap();
        deploy_patch(&home, &cfg, 1).unwrap();
        fs::write(&manifest, "\"buildid\" \"invalid\"").unwrap();
        assert!(wait_for_game(&home, &dir, Duration::ZERO).is_err());
        assert_eq!(fs::read(dir.join(PATCH_DLL)).unwrap(), mock_dll(1));
        let _lock = fs::OpenOptions::new().read(true).share_mode(0).open(&manifest).unwrap();
        let error = check_launch(&home, &cfg, 1).unwrap_err();
        assert!(format!("{error:#}").contains("os error 32"));
        assert!(wait_for_game(&home, &dir, Duration::ZERO).is_err());
        assert_eq!(fs::read(dir.join(PATCH_DLL)).unwrap(), mock_dll(1));
    }

    #[test]
    fn an_update_before_the_start_takes_the_patch_away() {
        let g = Game::new("update");
        let lib = g.root.join("steamapps");
        let dir = lib.join("common/Horizon Walker");
        fs::create_dir_all(&dir).unwrap();
        mock_game(&dir);
        let cfg = LauncherConfig { game_dir: dir.to_string_lossy().into_owned(), ..Default::default() };
        let manifest = |flags: u32, build: &str| {
            let text = format!("\t\"StateFlags\"\t\t\"{flags}\"\n\t\"buildid\"\t\t\"{build}\"\n");
            fs::write(lib.join(format!("appmanifest_{STEAM_APP_ID}.acf")), text).unwrap();
        };
        for (flags, build) in [(1026, SUPPORTED_BUILDS[0]), (6, SUPPORTED_BUILDS[0]), (4, "1")] {
            manifest(4, SUPPORTED_BUILDS[0]);
            deploy_patch(&g.root.join("app"), &cfg, 1).unwrap();
            assert!(patch_status(&g.root.join("app"), &dir, &cfg).0);
            manifest(flags, build);
            assert!(wait_for_game(&g.root.join("app"), &dir, Duration::ZERO).is_err());
            assert!(!patch_status(&g.root.join("app"), &dir, &cfg).0, "{flags} {build}");
            assert!(deploy_patch(&g.root.join("app"), &cfg, 1).is_err());
        }
        manifest(4 | 64, SUPPORTED_BUILDS[1]);
        deploy_patch(&g.root.join("app"), &cfg, 1).unwrap();
        assert!(wait_for_game(&g.root.join("app"), &dir, Duration::ZERO).unwrap_err().to_string().contains("Steam"));
        assert!(patch_status(&g.root.join("app"), &dir, &cfg).0, "a slow start is no reason to take it away");
    }

    #[test]
    fn empty_game_dir_is_refused() {
        let cfg = LauncherConfig { game_dir: "  ".into(), ..Default::default() };
        assert!(uninstall_patch(Path::new("."), &cfg).is_err());
    }

    #[test]
    fn doorstop_leaves_unrelated_settings_intact() {
        let extra = "[Other]\r\nenabled = true\r\nredirect_output_log = true\r\n";
        let text = format!("{DOORSTOP}{extra}");
        assert_eq!(doorstop_text(&text, false).unwrap(), format!("{}{extra}", DOORSTOP.replace("= true", "= false")));
    }

    #[test]
    fn doorstop_preserves_bom_comments_and_spaces() {
        let text = "\u{feff}[General]\r\nenabled  =  TRUE  ; example\r\nredirect_output_log=FALSE # keep";
        assert_eq!(doorstop_text(text, false).unwrap(), text.replace("TRUE", "false"));
    }

    #[test]
    fn doorstop_is_untouched_when_nothing_changes() {
        let text = DOORSTOP.replace("log = true", "log = false");
        assert_eq!(doorstop_text(&text, true).unwrap(), text);
    }
}

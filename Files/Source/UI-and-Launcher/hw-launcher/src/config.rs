//! Launcher settings (`launcher_config.json`) and the `hw_patch.ini` text read by `version.dll`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use hw_core::storage::now_ms;
use serde::{Deserialize, Serialize};
use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

pub const GAME_EXE: &str = "HorizonWalker.exe";
const MAX_EX_RATE: u32 = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherConfig {
    pub game_dir: String,
    pub port: u16,
    pub auto_guest_login: bool,
    pub chat_scroll_fix: bool,
    /// Optional HWMI (3DMigoto) appearance-mod sidecar toggle.
    pub hwmi_enabled: bool,
    /// Only needed when Steam / HorizonWalker.exe runs elevated as Administrator.
    pub hwmi_require_admin: bool,
    /// Multiplies the chance of an EX result in the gacha; 1 is the original game.
    pub ex_rate: u32,
    pub on_close: OnClose,
    /// Automatically check GitHub Releases for a newer launcher build on startup.
    pub check_updates_on_startup: bool,
    /// UI display language: `"zh"` (Simplified Chinese) or `"en"` (English).
    pub language: String,
    /// The player has once been told where the launcher goes when it is hidden.
    pub knows_tray: bool,
}

/// What the close button does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnClose {
    #[default]
    Ask,
    Tray,
    Exit,
}

impl LauncherConfig {
    /// Do not silently switch an explicitly selected directory to another installation.
    pub fn find_game(&mut self) {
        if self.game_dir().is_none() {
            if let Some(found) = detect_game_dir() {
                self.game_dir = found.to_string_lossy().into_owned();
            }
        }
    }

    pub fn check(&self) -> Result<()> {
        if self.game_dir().is_some() {
            crate::process::game_dir(self)?;
        }
        ensure!((1..=MAX_EX_RATE).contains(&self.ex_rate), "爆率倍数必须在 1 到 {MAX_EX_RATE} 之间");
        ensure!(self.language == "zh" || self.language == "en", "不支持的语言设置");
        Ok(())
    }

    pub fn game_dir(&self) -> Option<PathBuf> {
        let dir = self.game_dir.trim();
        (!dir.is_empty()).then(|| dir.into())
    }

    pub fn is_english(&self) -> bool {
        self.language == "en"
    }
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            game_dir: String::new(),
            port: 10091,
            auto_guest_login: true,
            chat_scroll_fix: true,
            hwmi_enabled: true,
            hwmi_require_admin: false,
            ex_rate: 1,
            on_close: OnClose::Ask,
            check_updates_on_startup: true,
            language: "zh".into(),
            knows_tray: false,
        }
    }
}

/// Loads the settings. A damaged file is kept beside the original and reported in the returned notice.
pub fn load_config(path: &Path) -> (LauncherConfig, Option<String>) {
    if !path.exists() {
        return (LauncherConfig::default(), None);
    }
    let problem = match fs::read_to_string(path).map(|raw| serde_json::from_str(&raw)) {
        Ok(Ok(cfg)) => return (cfg, None),
        Ok(Err(e)) => e.to_string(),
        Err(e) => e.to_string(),
    };
    let kept = path.with_extension(format!("corrupt_{}.json", now_ms()));
    let notice = match fs::rename(path, &kept) {
        Ok(()) => format!("启动器设置已损坏，现在使用默认设置。原文件保留在 {}（{problem}）", kept.display()),
        Err(e) => format!("启动器设置无法读取，现在使用默认设置（{problem}；{e}）"),
    };
    (LauncherConfig::default(), Some(notice))
}

pub fn save_config(path: &Path, cfg: &LauncherConfig) -> Result<()> {
    write_atomic(path, serde_json::to_string_pretty(cfg)?.as_bytes())
}

/// Writes through a temporary file, so an interruption leaves either the old or the new content.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_temp(path, bytes, |tmp| Ok(fs::rename(tmp, path)?))
}

/// Do not replace a backup or a pending record created after the initial check.
pub fn move_new(from: &Path, to: &Path) -> Result<()> {
    let from = HSTRING::from(from.as_os_str());
    let to = HSTRING::from(to.as_os_str());
    // SAFETY: both strings live for the call. No REPLACE_EXISTING or cross-volume copy.
    unsafe { MoveFileExW(&from, &to, MOVEFILE_WRITE_THROUGH)? };
    Ok(())
}

pub fn write_new_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_temp(path, bytes, |tmp| move_new(tmp, path))
}

fn write_temp(path: &Path, bytes: &[u8], publish: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let mut name = path.as_os_str().to_owned();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    name.push(format!(".{}.{}.tmp", std::process::id(), id));
    let tmp = PathBuf::from(name);
    let mut f = fs::File::create_new(&tmp).with_context(|| format!("无法创建临时文件 {}", tmp.display()))?;
    let write = move |tmp: &Path| -> Result<()> {
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        publish(tmp)
    };
    write(&tmp)
        .inspect_err(|_| {
            fs::remove_file(&tmp).ok();
        })
        .with_context(|| format!("无法写入 {}（磁盘已满、没有权限或被占用）", path.display()))
}

/// Nothing can be paid for on a local server, so the free shop is always on. Keys are parsed by `PatchConfig::apply_ini_str` in hw-patch.
pub fn patch_ini(active_port: u16, cfg: &LauncherConfig) -> String {
    format!(
        "[hw_patch]\r\n\
         redirect_url = http://127.0.0.1:{active_port}\r\n\
         enable_url_redirect = true\r\n\
         enable_free_shop = true\r\n\
         enable_auto_login = {}\r\n\
         enable_chat_scroll_fix = {}\r\n",
        cfg.auto_guest_login, cfg.chat_scroll_fix,
    )
}

/// Looks through every Steam library of this computer.
pub fn detect_game_dir() -> Option<PathBuf> {
    let steam = steam_dir()?;
    let list = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
    std::iter::once(steam)
        .chain(library_paths(&list))
        .map(|library| library.join(r"steamapps\common\Horizon Walker"))
        .find(|dir| crate::process::location::validate(dir).is_ok())
}

fn steam_dir() -> Option<PathBuf> {
    // Steam writes its own path with forward slashes.
    Some(registry_text(Root::User, r"Software\Valve\Steam", "SteamPath")?.replace('/', "\\").into())
}

#[derive(Clone, Copy)]
pub enum Root {
    User,
    Machine,
}

pub fn registry_text(root: Root, path: &str, name: &str) -> Option<String> {
    let root = match root {
        Root::User => HKEY_CURRENT_USER,
        Root::Machine => HKEY_LOCAL_MACHINE,
    };
    let (path, name) = (HSTRING::from(path), HSTRING::from(name));
    let mut buf = [0u16; 1024];
    let mut bytes = size_of_val(&buf) as u32;
    // SAFETY: the buffer and its size belong together and outlive the call.
    let status = unsafe {
        RegGetValueW(root, &path, &name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes))
    };
    status.ok().ok()?;
    let text = String::from_utf16_lossy(&buf[..bytes as usize / 2]);
    Some(text.trim_end_matches('\0').to_string())
}

fn library_paths(vdf: &str) -> Vec<PathBuf> {
    let value = |line: &str| {
        let mut parts = line.split('"').skip(1).step_by(2);
        (parts.next()? == "path").then(|| parts.next()).flatten().map(|p| p.replace(r"\\", r"\").into())
    };
    vdf.lines().filter_map(value).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e09_damaged_settings_are_kept_and_reported() {
        let dir = std::env::temp_dir().join(format!("hw_cfg_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("launcher_config.json");
        fs::write(&path, b"{ broken").unwrap();
        let (cfg, notice) = load_config(&path);
        assert_eq!(cfg.port, 10091);
        assert!(notice.is_some());
        let kept: Vec<_> = fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(kept[0].path()).unwrap(), b"{ broken");

        save_config(&path, &LauncherConfig { port: 7, ..cfg }).unwrap();
        assert_eq!(load_config(&path).0.port, 7);
        // Older settings had switches for the free shop and BepInEx; both are ignored cleanly.
        fs::write(&path, b"{\"port\": 9, \"free_shop\": false, \"bepinex_enabled\": true}").unwrap();
        assert!(matches!(load_config(&path), (c, None) if c.port == 9 && c.ex_rate == 1 && c.on_close == OnClose::Ask));
        assert!(patch_ini(9, &load_config(&path).0).contains("enable_free_shop = true"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_steam_library_is_read() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}\n\t\t\"path\"\t\t\"D:\\\\游戏 库\"\n}";
        assert_eq!(library_paths(vdf), [PathBuf::from(r"C:\Steam"), PathBuf::from(r"D:\游戏 库")]);
        assert!(library_paths("broken \"path").is_empty());
    }

    #[test]
    fn wrong_settings_are_refused() {
        let cfg = LauncherConfig { game_dir: r"C:\nowhere".into(), ..Default::default() };
        assert!(cfg.check().is_err());
        assert!(LauncherConfig { ex_rate: 0, ..Default::default() }.check().is_err());
        assert!(LauncherConfig::default().check().is_ok(), "the game may be chosen later");
    }
}

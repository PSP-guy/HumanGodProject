//! Runtime configuration loaded from `hw_patch.ini` beside the game executable.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct PatchConfig {
    pub redirect_url: String,
    pub enable_url_redirect: bool,
    pub enable_free_shop: bool,
    pub enable_auto_login: bool,
    pub enable_chat_scroll_fix: bool,
    pub enable_lobby_fallback: bool,
    pub pipe_name: String,
}

impl Default for PatchConfig {
    fn default() -> Self {
        Self {
            redirect_url: "http://127.0.0.1:10091".to_string(),
            enable_url_redirect: true,
            enable_free_shop: true,
            enable_auto_login: true,
            enable_chat_scroll_fix: true,
            enable_lobby_fallback: true,
            pipe_name: r"\\.\pipe\HorizonWalkerPS_Diag".to_string(),
        }
    }
}

impl PatchConfig {
    pub fn load_from_exe_dir() -> Self {
        let mut cfg = Self::default();
        let Some(dir) = exe_dir() else {
            return cfg;
        };
        let path = dir.join("hw_patch.ini");
        if let Ok(content) = fs::read_to_string(&path) {
            cfg.apply_ini_str(&content);
        }
        cfg
    }

    pub fn apply_ini_str(&mut self, content: &str) {
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "redirect_url" => {
                    if !val.is_empty() {
                        self.redirect_url = val.trim_end_matches('/').to_string();
                    }
                }
                "enable_url_redirect" => self.enable_url_redirect = parse_bool(val, self.enable_url_redirect),
                "enable_free_shop" => self.enable_free_shop = parse_bool(val, self.enable_free_shop),
                "enable_auto_login" => self.enable_auto_login = parse_bool(val, self.enable_auto_login),
                "enable_chat_scroll_fix" => self.enable_chat_scroll_fix = parse_bool(val, self.enable_chat_scroll_fix),
                "enable_lobby_fallback" => self.enable_lobby_fallback = parse_bool(val, self.enable_lobby_fallback),
                "pipe_name" if !val.is_empty() => self.pipe_name = val.to_string(),
                _ => {}
            }
        }
    }
}

pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|p| p.to_path_buf())
}

/// The proxy may be loaded by any EXE sitting next to it (launcher, crash handler);
/// only the game itself may run the hooks.
pub fn is_game_host() -> bool {
    std::env::current_exe().is_ok_and(|p| is_game_exe(&p))
}

fn is_game_exe(exe: &Path) -> bool {
    exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("HorizonWalker.exe"))
}

fn parse_bool(v: &str, default: bool) -> bool {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_game_exe_is_a_host() {
        assert!(is_game_exe(Path::new(r"C:\game\horizonwalker.EXE")));
        assert!(!is_game_exe(Path::new(r"C:\ps\HorizonWalkerPS.exe")));
        assert!(!is_game_exe(Path::new(r"C:\game\UnityCrashHandler64.exe")));
    }

    #[test]
    fn parses_ini_overrides() {
        let mut cfg = PatchConfig::default();
        cfg.apply_ini_str(
            "[hw_patch]\nredirect_url = http://127.0.0.1:18080/\nenable_auto_login = false\n# comment\nenable_free_shop = 1\n",
        );
        assert_eq!(cfg.redirect_url, "http://127.0.0.1:18080");
        assert!(!cfg.enable_auto_login);
        assert!(cfg.enable_free_shop);
        assert!(cfg.enable_url_redirect);
    }
}

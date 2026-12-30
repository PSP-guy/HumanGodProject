//! Ownership is tied to the launcher data directory and one canonical game directory.
//! The on-disk record contains hashes, never filenames supplied by a game folder.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::location;
use super::recovery::{read, Change, Target};
use super::{
    backup_path, doorstop_text, is_patch_payload, patch_ini, resolve_patch_dll, LauncherConfig, DOORSTOP_INI,
    PATCH_DLL, PATCH_INI,
};

type Hash = [u8; 32];

fn hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    directory: PathBuf,
    dll: Hash,
    ini: Hash,
    doorstop: Option<Doorstop>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Doorstop {
    original: Hash,
    installed: Hash,
}

pub(super) fn record_path(home: &Path, dir: &Path) -> Result<PathBuf> {
    let key = crate::desktop::instance_name(&dir.canonicalize()?);
    Ok(home.join("data").join(format!("{key}.patch.json")))
}

// Pre-T03 launchers did not issue receipts. Recognize only the exact generated INI format.
fn generated_ini(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    let Some(port) = text.lines().nth(1).and_then(|s| s.rsplit(':').next()).and_then(|p| p.parse::<u16>().ok()) else {
        return false;
    };
    let cfg = LauncherConfig {
        auto_guest_login: text.lines().any(|s| s == "enable_auto_login = true"),
        chat_scroll_fix: text.lines().any(|s| s == "enable_chat_scroll_fix = true"),
        ..LauncherConfig::default()
    };
    port != 0 && text == patch_ini(port, &cfg)
}

pub(super) struct Files {
    record: Option<Record>,
    raw: Option<Vec<u8>>,
    dll: Option<Vec<u8>>,
    ini: Option<Vec<u8>>,
    door: Option<Vec<u8>>,
    kept: Option<Vec<u8>>,
    dll_backup: bool,
}

impl Files {
    pub(super) fn inspect(home: &Path, dir: &Path) -> Result<Self> {
        let canonical = dir.canonicalize()?;
        ensure!(canonical != home.canonicalize()?, "不能将启动器运行目录作为游戏目录");
        let data = home.join("data");
        let raw = if data.try_exists()? {
            let _pin = location::directory_handle(&data)?;
            read(&record_path(home, dir)?)?
        } else {
            None
        };
        let record: Option<Record> =
            raw.as_deref().map(serde_json::from_slice).transpose().context("补丁安装记录损坏，已停止操作")?;
        if let Some(r) = &record {
            ensure!(r.directory == canonical, "补丁安装记录属于其他目录");
        }
        let dll = read(&dir.join(PATCH_DLL))?;
        if let Some(data) = &dll {
            let known = match &record {
                Some(r) => hash(data) == r.dll,
                None => match resolve_patch_dll(home) {
                    Some(src) => crate::release::check_patch(data).is_ok() && read(&src)?.as_ref() == Some(data),
                    None => false,
                },
            };
            ensure!(
                known && is_patch_payload(data),
                "version.dll 与随包补丁或安装记录不符。已保留原文件，请先在其他 Mod 管理器中确认来源"
            );
        }
        Ok(Self {
            record,
            raw,
            dll,
            ini: read(&dir.join(PATCH_INI))?,
            door: read(&dir.join(DOORSTOP_INI))?,
            kept: read(&backup_path(&dir.join(DOORSTOP_INI)))?,
            dll_backup: read(&backup_path(&dir.join(PATCH_DLL)))?.is_some(),
        })
    }

    pub(super) fn installed(&self) -> bool {
        self.dll.is_some()
    }

    fn ini_owned(&self) -> bool {
        self.ini.as_deref().is_some_and(|ini| match &self.record {
            Some(r) => hash(ini) == r.ini,
            None => self.installed() && generated_ini(ini),
        })
    }

    fn doorstop(&self) -> Option<&Doorstop> {
        self.record.as_ref()?.doorstop.as_ref()
    }

    fn door_matches(&self) -> bool {
        self.doorstop().is_some_and(|d| {
            self.door.as_deref().map(hash) == Some(d.installed) && self.kept.as_deref().map(hash) == Some(d.original)
        })
    }

    pub(super) fn check_install(&self, enabled: bool) -> Result<Option<Vec<u8>>> {
        ensure!(!self.dll_backup, "发现来源未确认的 version.dll.hwps_backup。已保留，请核对备份后再安装");
        ensure!(self.ini.is_none() || self.ini_owned(), "hw_patch.ini 来源不明或已被修改，已保留");
        ensure!(
            (self.doorstop().is_none() && self.kept.is_none()) || self.door_matches(),
            "doorstop_config.ini 或其备份已发生变化，已保留。请先核对 BepInEx 设置"
        );
        self.door
            .as_deref()
            .map(|current| {
                let text = std::str::from_utf8(current).context("无法读取 BepInEx 设置")?;
                Ok(doorstop_text(text, enabled)?.into_bytes())
            })
            .transpose()
    }

    pub(super) fn plan(
        self,
        home: &Path,
        dir: &Path,
        dll: Vec<u8>,
        cfg: &LauncherConfig,
        port: u16,
    ) -> Result<Vec<Change>> {
        let doorstop = self.check_install(cfg.bepinex_enabled)?;
        let ini = patch_ini(port, cfg).into_bytes();
        let mut record = Record { directory: dir.canonicalize()?, dll: hash(&dll), ini: hash(&ini), doorstop: None };
        let mut changes = Vec::new();
        Change::plan(home, dir, Target::Dll, self.dll, dll, &mut changes)?;
        Change::plan(home, dir, Target::PatchIni, self.ini, ini, &mut changes)?;
        if let Some((current, wanted)) = self.door.zip(doorstop) {
            if current != wanted || self.kept.is_some() {
                record.doorstop =
                    Some(Doorstop { original: hash(self.kept.as_ref().unwrap_or(&current)), installed: hash(&wanted) });
                if self.kept.is_none() {
                    Change::plan(home, dir, Target::DoorstopBackup, None, current.clone(), &mut changes)?;
                }
                Change::plan(home, dir, Target::Doorstop, Some(current), wanted, &mut changes)?;
            }
        }
        Change::plan(home, dir, Target::Ownership, self.raw, serde_json::to_vec(&record)?, &mut changes)?;
        Ok(changes)
    }

    pub(super) fn remove(&self, home: &Path, dir: &Path) -> Result<String> {
        let _pin = self.raw.as_ref().map(|_| location::directory_handle(&home.join("data"))).transpose()?;
        // Check the whole removal set before deleting even the first file.
        if self.dll.is_some() {
            super::preflight::replaceable(&dir.join(PATCH_DLL))?;
        }
        if self.ini_owned() {
            super::preflight::replaceable(&dir.join(PATCH_INI))?;
        }
        if self.door_matches() {
            let path = dir.join(DOORSTOP_INI);
            super::preflight::replaceable(&path)?;
            super::preflight::replaceable(&backup_path(&path))?;
            super::preflight::directory(dir)?;
        }
        if self.raw.is_some() {
            super::preflight::replaceable(&record_path(home, dir)?)?;
        }
        let mut preserved = Vec::new();
        if self.dll_backup {
            preserved.push("version.dll.hwps_backup");
        }
        if let Some(dll) = &self.dll {
            remove_matching(&dir.join(PATCH_DLL), dll)?;
        }
        if let Some(ini) = &self.ini {
            if self.ini_owned() {
                remove_matching(&dir.join(PATCH_INI), ini)?;
            } else {
                preserved.push(PATCH_INI);
            }
        }
        if self.door_matches() {
            let path = dir.join(DOORSTOP_INI);
            let backup = backup_path(&path);
            ensure!(read(&path)? == self.door && read(&backup)? == self.kept, "BepInEx 文件已变化，保留现状");
            fs::rename(backup, path).context("无法还原 BepInEx 设置")?;
        } else if self.doorstop().is_some() || self.kept.is_some() {
            preserved.push("BepInEx 设置和备份");
        }
        if let Some(raw) = &self.raw {
            remove_matching(&record_path(home, dir)?, raw)?;
        }
        // Logs are mutable, and old JSON files have no ownership proof.
        Ok(if preserved.is_empty() {
            "已移除本启动器管理的补丁文件".into()
        } else {
            format!("已保留来源未确认或被修改的文件：{}", preserved.join("、"))
        })
    }
}

fn remove_matching(path: &Path, expected: &[u8]) -> Result<()> {
    ensure!(read(path)?.as_deref() == Some(expected), "{} 已变化，已暂停卸载", path.display());
    fs::remove_file(path).with_context(|| format!("无法删除 {}", path.display()))
}

//! Journal the whole zip, including enabled.json. No move overwrites an existing destination.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};

use super::{component, Imported, REPLACED, WORK};
use crate::config::{move_new, write_new_atomic};
use crate::process::location::{directory_handle, plain_file};

pub(super) const CHOICE: &str = "enabled.json";
const PLAN: &str = "pending.json";
const OWNER: &str = "hw-import-v1.lock";

pub(super) struct Work {
    pub root: PathBuf,
    lock: File,
}

impl Work {
    pub fn create(home: &Path) -> Result<Self> {
        let root = home.join(WORK);
        fs::create_dir(&root)
            .with_context(|| format!("无法创建 {}，请保留原文件并检查是否有其他导入任务", root.display()))?;
        let start = || -> Result<File> {
            let mut f = OpenOptions::new().write(true).create_new(true).share_mode(0).open(root.join(OWNER))?;
            f.write_all(b"hw-import-v1")?;
            f.sync_all()?;
            Ok(f)
        };
        match start() {
            Ok(lock) => Ok(Self { root, lock }),
            Err(e) => {
                let _ = fs::remove_file(root.join(OWNER));
                let _ = fs::remove_dir(&root);
                Err(e)
            }
        }
    }

    // Keep the journal and workspace if undo failed. A restart can resume the same undo.
    pub fn finish(self) {
        if !matches!(self.root.join(PLAN).try_exists(), Ok(false)) {
            return;
        }
        let cleanup = || -> Result<()> {
            for e in fs::read_dir(&self.root)? {
                let e = e?;
                if e.file_name() == OWNER {
                    continue;
                }
                let name = e.file_name();
                let name = name.to_string_lossy();
                if !matches!(&*name, "ready" | "previous.json" | "committed")
                    && name.parse::<usize>().is_err()
                    && !(name.starts_with("pending.json.") && name.ends_with(".tmp"))
                {
                    tracing::warn!("保留未识别的文件 {}", e.path().display());
                    continue;
                }
                if e.file_type()?.is_dir() {
                    fs::remove_dir_all(e.path())?;
                } else {
                    fs::remove_file(e.path())?;
                }
            }
            drop(self.lock);
            fs::remove_file(self.root.join(OWNER))?;
            fs::remove_dir(&self.root)?;
            Ok(())
        };
        if let Err(e) = cleanup() {
            tracing::warn!("Mod 临时目录未清理完毕：{e:#}");
        }
    }
}

// Directory/file identifiers survive a rename. Never move a third-party replacement during recovery.
type Identity = (u32, u32, u32);

fn identity(path: &Path, choice: bool) -> Result<Option<Identity>> {
    let file = if choice {
        let Some(file) = plain_file(path)? else { return Ok(None) };
        file
    } else {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        directory_handle(path)?
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file handle and output buffer remain valid for the call.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
    Ok(Some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow)))
}

#[derive(Serialize, Deserialize)]
struct Swap {
    id: String,
    new: Identity,
    old: Option<(Identity, String)>,
}

impl Swap {
    fn paths(&self, home: &Path) -> Result<(PathBuf, PathBuf, Option<PathBuf>)> {
        component(&self.id)?;
        let work = home.join(WORK);
        let backup = if let Some((_, name)) = &self.old {
            component(name)?;
            Some(if self.id == CHOICE { work.join("previous.json") } else { home.join(REPLACED).join(name) })
        } else {
            None
        };
        Ok((home.join("mods").join(&self.id), work.join("ready").join(&self.id), backup))
    }

    fn undo(&self, home: &Path) -> Result<()> {
        let (live, ready, backup) = self.paths(home)?;
        let choice = self.id == CHOICE;
        let current = identity(&live, choice)?;
        if current == Some(self.new) {
            move_new(&live, &ready)?;
            #[cfg(test)]
            if !choice && self.old.is_some() {
                super::tests::checkpoint("undo")?;
            }
        } else if current.is_some() {
            ensure!(current == self.old.as_ref().map(|o| o.0), "{} 已变化，请保留现场", live.display());
            return Ok(());
        }
        if let (Some((expected, _)), Some(backup)) = (&self.old, backup) {
            ensure!(identity(&backup, choice)? == Some(*expected), "请检查原件 {}", backup.display());
            move_new(&backup, &live)?;
        }
        Ok(())
    }
}

fn rollback(home: &Path, plan: &[Swap]) -> Result<()> {
    let mut failure = None;
    for change in plan.iter().rev() {
        if let Err(e) = change.undo(home) {
            failure.get_or_insert(e);
        }
    }
    if let Some(e) = failure {
        return Err(e);
    }
    fs::remove_file(home.join(WORK).join(PLAN))?;
    Ok(())
}

pub(super) fn install(home: &Path, mods: &[Imported], activate: impl FnOnce() -> Result<()>) -> Result<()> {
    let work = home.join(WORK);
    let ready = work.join("ready");
    let _ready = directory_handle(&ready)?;
    let mut plan = Vec::new();
    for (id, backup) in mods.iter().map(|m| (m.id.as_str(), m.replaced.as_ref())).chain([(CHOICE, None)]) {
        let choice = id == CHOICE;
        let new = identity(&ready.join(id), choice)?.context("导入文件缺失")?;
        let original = identity(&home.join("mods").join(id), choice)?;
        ensure!(choice || original.is_some() == backup.is_some(), "目标目录已变化，请重试");
        let name = backup.and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or(id);
        plan.push(Swap { id: id.into(), new, old: original.map(|old| (old, name.into())) });
    }
    write_new_atomic(&work.join(PLAN), &serde_json::to_vec(&plan)?)?;
    let publish = || -> Result<()> {
        for change in &plan {
            let (live, ready, backup) = change.paths(home)?;
            if let Some(backup) = backup {
                move_new(&live, &backup).with_context(|| format!("无法备份 {}，请关闭占用它的程序", live.display()))?;
                #[cfg(test)]
                super::tests::checkpoint("backup")?;
            }
            move_new(&ready, &live).with_context(|| format!("无法放入 {}", live.display()))?;
            #[cfg(test)]
            super::tests::checkpoint(if change.id == CHOICE { "selection" } else { "placed" })?;
        }
        activate()?;
        move_new(&work.join(PLAN), &work.join("committed"))?;
        #[cfg(test)]
        super::tests::checkpoint("committed")?;
        Ok(())
    };
    if let Err(e) = publish() {
        rollback(home, &plan)
            .with_context(|| format!("{e:#}。还原未完成，请保留 mods_import 和 mods_replaced，关闭占用后重启"))?;
        return Err(e.context("没有导入，已还原原来的 Mod 和启用顺序"));
    }
    Ok(())
}

pub fn recover(home: &Path) -> Result<()> {
    let root = home.join(WORK);
    if !root.try_exists()? || !root.join(OWNER).try_exists()? {
        return Ok(());
    }
    let dir = directory_handle(&root)?;
    let mut lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join(OWNER))
        .context("另一个启动器正在导入 Mod，关闭后重试")?;
    let mut magic = [0; 12];
    lock.read_exact(&mut magic)?;
    ensure!(&magic == b"hw-import-v1", "无法识别 mods_import，请保留原文件");
    let work = Work { root, lock };
    if let Some(file) = plain_file(&work.root.join(PLAN))? {
        let plan: Vec<Swap> = serde_json::from_reader(file).context("Mod 恢复记录损坏，请保留原件和备份")?;
        let _mods = directory_handle(&home.join("mods"))?;
        let _ready = directory_handle(&work.root.join("ready"))?;
        let _backups = plan
            .iter()
            .any(|s| s.id != CHOICE && s.old.is_some())
            .then(|| directory_handle(&home.join(REPLACED)))
            .transpose()?;
        rollback(home, &plan)
            .context("Mod 还原未完成，请关闭占用文件的程序并重启。保留 mods_import 和 mods_replaced")?;
        tracing::info!("已还原上次中断的 Mod 导入");
    }
    drop(dir);
    work.finish();
    Ok(())
}

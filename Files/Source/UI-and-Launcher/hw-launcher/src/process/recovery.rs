//! A pending archive is the undo record. Its removal, after read-back, commits the install.
//! No archive member name is ever used as a filesystem path.

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{
    backup_path, ensure_game_closed, has_patch_marker, location, ownership, DOORSTOP_INI, PATCH_DLL, PATCH_INI,
};
use crate::config::{write_atomic, write_new_atomic};
use crate::desktop::SaveLock;

const PENDING: &str = "hwps_install_pending.zip";
const FORMAT: &str = "hwps-install-v1.json";
const LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, PartialOrd)]
pub(super) enum Target {
    Dll,
    PatchIni,
    DoorstopBackup,
    Doorstop,
    Ownership,
}

impl Target {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Dll => PATCH_DLL,
            Self::PatchIni => PATCH_INI,
            Self::DoorstopBackup => "doorstop_config.ini.hwps_backup",
            Self::Doorstop => DOORSTOP_INI,
            Self::Ownership => "ownership.json",
        }
    }

    fn path(self, home: &Path, dir: &Path) -> Result<PathBuf> {
        if self == Self::Ownership {
            ownership::record_path(home, dir)
        } else {
            Ok(dir.join(self.name()))
        }
    }
}

pub(super) struct Change {
    target: Target,
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
}

pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let Some(file) = location::plain_file(path)? else { return Ok(None) };
    ensure!(file.metadata()?.len() <= LIMIT, "{} 超出补丁恢复包的大小限制", path.display());
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "{} 超出补丁恢复包的大小限制", path.display());
    Ok(Some(bytes))
}

/// Only paths and content fingerprints cross the UI boundary. Never use a submitted path for I/O.
#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepairFile {
    path: PathBuf,
    before: Option<[u8; 32]>,
    after: [u8; 32],
}

impl Change {
    pub(super) fn preview(&self) -> RepairFile {
        RepairFile {
            path: self.path.clone(),
            before: self.before.as_ref().map(|b| Sha256::digest(b).into()),
            after: Sha256::digest(&self.after).into(),
        }
    }

    pub(super) fn changes_dll(&self) -> bool {
        self.target == Target::Dll
    }

    pub(super) fn check_access(&self) -> Result<()> {
        if self.before.is_some() {
            super::preflight::replaceable(&self.path)?;
        }
        Ok(())
    }

    pub(super) fn plan(
        home: &Path,
        dir: &Path,
        target: Target,
        before: Option<Vec<u8>>,
        after: Vec<u8>,
        changes: &mut Vec<Self>,
    ) -> Result<()> {
        if before.as_ref() != Some(&after) {
            changes.push(Self { target, path: target.path(home, dir)?, before, after });
        }
        Ok(())
    }

    // Keep support for interrupted third-party DLL moves from pre-T03 launchers.
    fn moves_original(&self) -> bool {
        self.target == Target::Dll && self.before.as_ref().is_some_and(|b| !has_patch_marker(b))
    }

    fn apply(&self, _dir: &Path) -> Result<()> {
        let path = self.path.clone();
        ensure!(read(&path)? == self.before, "{} 在安装期间已变化", path.display());
        #[cfg(not(test))]
        ensure!(!self.moves_original(), "拒绝移动未知 version.dll");
        #[cfg(test)]
        if self.moves_original() {
            let kept = backup_path(&path);
            ensure!(read(&kept)?.is_none(), "{} 已存在", kept.display());
            crate::config::move_new(&path, &kept).context("无法备份游戏目录原有的 version.dll")?;
            super::tests::checkpoint(_dir, "backup");
        }
        if self.before.is_none() || self.moves_original() {
            write_new_atomic(&path, &self.after)?;
        } else {
            write_atomic(&path, &self.after)?;
        }
        #[cfg(test)]
        super::tests::checkpoint(
            _dir,
            match self.target {
                Target::Dll => "dll",
                Target::PatchIni => "ini",
                Target::DoorstopBackup => "doorstop_backup",
                Target::Doorstop => "doorstop",
                Target::Ownership => "ownership",
            },
        );
        Ok(())
    }

    /// False also covers a step already undone before another interruption.
    fn needs_undo(&self) -> Result<bool> {
        let path = self.path.clone();
        let current = read(&path)?;
        if self.moves_original() {
            let kept = backup_path(&path);
            let original = read(&kept)?;
            if original.is_none() && current == self.before {
                return Ok(false);
            }
            ensure!(original == self.before, "{} 已被外部修改或移走，保留现状", kept.display());
            if current.is_none() {
                return Ok(true); // Interrupted immediately after moving the old DLL.
            }
        } else if current == self.before {
            return Ok(false);
        }
        ensure!(current.as_ref() == Some(&self.after), "{} 已被外部修改或移走，保留现状", path.display());
        Ok(true)
    }

    fn undo(&self) -> Result<()> {
        if !self.needs_undo()? {
            return Ok(());
        }
        let path = self.path.clone();
        match &self.before {
            Some(_) if self.moves_original() => fs::rename(backup_path(&path), &path)?,
            Some(bytes) => write_atomic(&path, bytes)?,
            None => fs::remove_file(&path)?,
        }
        ensure!(!self.needs_undo()?, "{} 还原后校验失败", path.display());
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    directory: PathBuf,
    steps: Vec<(Target, bool)>,
}

fn encode(dir: &Path, changes: &[Change]) -> Result<Vec<u8>> {
    let manifest = Manifest {
        directory: dir.canonicalize()?,
        steps: changes.iter().map(|c| (c.target, c.before.is_some())).collect(),
    };
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file(FORMAT, options)?;
    zip.write_all(&serde_json::to_vec(&manifest)?)?;
    for change in changes {
        let name = change.target.name();
        if let Some(old) = &change.before {
            zip.start_file(format!("before/{name}"), options)?;
            zip.write_all(old)?;
        }
        zip.start_file(format!("after/{name}"), options)?;
        zip.write_all(&change.after)?;
    }
    let bytes = zip.finish()?.into_inner();
    ensure!(bytes.len() as u64 <= LIMIT, "恢复包超过 64 MiB，未开始安装");
    Ok(bytes)
}

fn decode(home: &Path, dir: &Path, bytes: &[u8]) -> Result<Vec<Change>> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    let count = zip.len();
    let mut remaining = LIMIT;
    let mut member = |name: &str| -> Result<Vec<u8>> {
        let entry = zip.by_name(name)?;
        ensure!(entry.compression() == CompressionMethod::Stored && entry.size() <= remaining, "恢复包条目异常");
        let size = entry.size();
        let mut data = Vec::new();
        entry.take(size + 1).read_to_end(&mut data)?;
        ensure!(data.len() as u64 == size, "恢复包条目不完整");
        remaining -= size;
        Ok(data)
    };
    let manifest: Manifest = serde_json::from_slice(&member(FORMAT)?)?;
    ensure!(manifest.directory == dir.canonicalize()?, "恢复包不属于此游戏目录");
    let steps = manifest.steps;
    ensure!(!steps.is_empty() && steps.windows(2).all(|w| w[0].0 < w[1].0), "恢复步骤异常");
    ensure!(count == 1 + steps.len() + steps.iter().filter(|s| s.1).count(), "恢复包条目不匹配");
    let mut changes = Vec::new();
    for (target, existed) in steps {
        let name = target.name();
        let before = existed.then(|| member(&format!("before/{name}"))).transpose()?;
        let after = member(&format!("after/{name}"))?;
        ensure!(target != Target::Dll || has_patch_marker(&after), "无法识别恢复包中的补丁");
        ensure!(target != Target::DoorstopBackup || !existed, "恢复包不能替换原有备份");
        changes.push(Change { target, path: target.path(home, dir)?, before, after });
    }
    Ok(changes)
}

fn lock(dir: &Path) -> Result<SaveLock> {
    SaveLock::acquire(&dir.canonicalize()?.join(PENDING))?.context("另一个启动器正在处理此游戏目录的补丁")
}

pub(super) fn begin(dir: &Path) -> Result<SaveLock> {
    let guard = lock(dir)?;
    let path = dir.join(PENDING);
    ensure!(!path.try_exists()?, "上次补丁安装中断，请先重启启动器处理恢复包 {}", path.display());
    Ok(guard)
}

// The game folder alone must not be able to supply replacement files on launcher startup.
struct Receipt {
    path: PathBuf,
    digest: Vec<u8>,
}

impl Receipt {
    fn new(home: &Path, record: &[u8]) -> Self {
        use std::fmt::Write as _;
        let digest = Sha256::digest(record);
        let mut tag = String::with_capacity(64);
        for b in &digest {
            write!(tag, "{b:02x}").unwrap();
        }
        let path = home.join("data").join(format!("hwps_install_{tag}.sha256"));
        Self { path, digest: digest.to_vec() }
    }

    fn matches(&self) -> Result<bool> {
        Ok(read(&self.path)?.as_ref() == Some(&self.digest))
    }

    fn clear(&self) {
        if self.matches().unwrap_or(false) {
            if let Err(e) = fs::remove_file(&self.path) {
                tracing::warn!("无法清理补丁校验记录 {}：{e}", self.path.display());
            }
        }
    }
}

fn finish(dir: &Path, record: &[u8], receipt: &Receipt) -> Result<()> {
    let path = dir.join(PENDING);
    ensure!(read(&path)?.as_deref() == Some(record), "恢复包已变化，未清理");
    fs::remove_file(&path).with_context(|| format!("无法清理 {}", path.display()))?;
    receipt.clear();
    Ok(())
}

fn rollback(dir: &Path, changes: &[Change], record: &[u8], receipt: &Receipt) -> Result<()> {
    // Check every target before undoing even one. A conflict must preserve both versions.
    for change in changes {
        change.needs_undo()?;
    }
    for change in changes.iter().rev() {
        change.undo().with_context(|| format!("无法还原 {}", change.path.display()))?;
        #[cfg(test)]
        if change.target == Target::PatchIni {
            super::tests::checkpoint(dir, "undo_ini");
        }
    }
    finish(dir, record, receipt)
}

pub(super) fn install(home: &Path, dir: &Path, changes: &[Change]) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let record = encode(dir, changes)?;
    let pending = dir.join(PENDING);
    let receipt = Receipt::new(home, &record);
    fs::create_dir_all(home.join("data"))?;
    let _pin = location::directory_handle(&home.join("data"))?;
    if !receipt.path.try_exists()? {
        write_new_atomic(&receipt.path, &receipt.digest)?;
    }
    ensure!(receipt.matches()?, "启动器校验记录异常，未开始安装");
    write_new_atomic(&pending, &record).inspect_err(|_| receipt.clear())?;
    ensure!(read(&pending)?.as_ref() == Some(&record), "安装前校验恢复包失败");
    let apply = || -> Result<()> {
        for change in changes {
            change.apply(dir)?;
        }
        for change in changes {
            let path = change.path.clone();
            ensure!(read(&path)?.as_ref() == Some(&change.after), "{} 写入后校验失败", path.display());
            if change.moves_original() {
                ensure!(read(&backup_path(&path))? == change.before, "原 DLL 备份校验失败");
            }
        }
        finish(dir, &record, &receipt)
    };
    if let Err(e) = apply() {
        if let Err(undo) = rollback(dir, changes, &record, &receipt) {
            tracing::warn!("安装补丁失败：{e:#}");
            tracing::warn!("回滚补丁失败：{undo:#}");
            return Err(
                e.context(format!("回滚也失败了，请保留 {}。回滚错误为 {undo:#}。首次错误如下", pending.display()))
            );
        }
        return Err(e.context("安装补丁失败，已还原本次更改"));
    }
    Ok(())
}

pub(super) fn recover(home: &Path, dir: &Path) -> Result<bool> {
    let pending = dir.join(PENDING);
    if !pending.try_exists()? {
        return Ok(false);
    }
    let _pins = location::validate(dir)?;
    let _guard = lock(dir)?;
    let Some(record) = read(&pending)? else { return Ok(false) };
    ensure_game_closed(dir)?;
    let receipt = Receipt::new(home, &record);
    let _pin = location::directory_handle(&home.join("data"))?;
    ensure!(receipt.matches()?, "{} 已变化或缺少原启动器的校验记录，未改动游戏文件", pending.display());
    let changes = decode(home, dir, &record).with_context(|| format!("无法验证 {}", pending.display()))?;
    rollback(dir, &changes, &record, &receipt)
        .with_context(|| format!("安装前后的文件保存在 {}", pending.display()))?;
    Ok(true)
}

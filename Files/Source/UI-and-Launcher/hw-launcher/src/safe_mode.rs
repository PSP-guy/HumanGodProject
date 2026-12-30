//! A diagnostic session uses a private SQLite snapshot, including its own backup directory.
//! The launcher still holds the original save's single-instance lock.
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use hw_core::storage::{backup::install_backup, NormalizedStore};

use crate::process::location::{directory_handle, plain_file};

const OWNER: &str = "hw-safe-session";
const MAGIC: &[u8] = b"HorizonWalkerPS temporary save v1";

pub struct Session {
    folder: PathBuf,
}

impl Session {
    /// Called only while holding the source save lock. Never reuse a previous diagnostic save.
    pub fn start(data: &Path, key: &str, source: &Path) -> Result<(Self, NormalizedStore)> {
        let folder = data.join(format!(".safe-{key}"));
        fs::create_dir(&folder)
            .with_context(|| format!("无法创建临时存档目录，请检查 {}，原存档未改动", folder.display()))?;
        if let Err(e) = crate::config::write_new_atomic(&folder.join(OWNER), MAGIC) {
            let _ = fs::remove_dir(&folder);
            return Err(e);
        }
        let session = Self { folder };
        let copy = session.folder.join("session.db");
        if source.try_exists()? {
            install_backup(source, &copy).context("安全模式无法复制当前存档，原存档未改动")?;
        }
        let store = NormalizedStore::open(copy)?;
        Ok((session, store))
    }

    fn remove(dir: &Path) -> Result<()> {
        if !dir.try_exists()? {
            return Ok(());
        }
        let pin = directory_handle(dir)?;
        let mut bytes = Vec::new();
        plain_file(&dir.join(OWNER))?
            .context("临时存档目录来源不明")?
            .take(MAGIC.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes == MAGIC, "临时存档目录标记不符");
        // Keep the marker until all session data is gone, so a crash during cleanup can retry.
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_name() == OWNER {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "saves_backup" && entry.file_type()?.is_dir() {
                drop(directory_handle(&entry.path())?);
                fs::remove_dir_all(entry.path())?;
            } else if matches!(&*name, "session.db" | "session.db-wal" | "session.db-shm" | "session.db-journal")
                || (name.starts_with("session.db.") && name.ends_with(".tmp"))
            {
                fs::remove_file(entry.path())?;
            } else {
                anyhow::bail!("保留未识别的临时目录内容 {}", entry.path().display());
            }
        }
        fs::remove_file(dir.join(OWNER))?;
        drop(pin);
        fs::remove_dir(dir)?;
        Ok(())
    }

    pub fn discard_previous(data: &Path, key: &str) {
        if let Err(e) = Self::remove(&data.join(format!(".safe-{key}"))) {
            tracing::warn!("保留上次安全模式的临时目录：{e:#}");
        }
    }

    pub fn finish(&self) {
        if let Err(e) = Self::remove(&self.folder) {
            tracing::warn!("安全模式副本将在下次启动时清理：{e:#}");
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_mode_normal_exit_and_failed_copy_leave_original_alone() {
        let data = std::env::temp_dir().join(format!("hw-safe-{}-{}", std::process::id(), hw_core::storage::now_ms()));
        fs::create_dir(&data).unwrap();
        let source = data.join("original.db");
        let original = NormalizedStore::open(&source).unwrap();
        original.gm_set_currency("tester", 123, 0, 1).unwrap();
        let before = fs::read(&source).unwrap();
        let (session, store) = Session::start(&data, "test", &source).unwrap();
        store.gm_set_currency("tester", 456, 0, 1).unwrap();
        assert_eq!(store.current_wealth("tester").unwrap().gold, 456);
        store.create_backup(hw_core::storage::backup::BackupKind::BeforeEdit).unwrap();
        session.finish();
        assert!(!session.folder.exists());
        assert_eq!(fs::read(&source).unwrap(), before);
        drop(session);
        let bad = data.join("damaged.db");
        fs::write(&bad, b"damaged").unwrap();
        assert!(Session::start(&data, "test", &bad).is_err());
        assert!(!data.join(".safe-test").exists());
        assert_eq!(fs::read(&bad).unwrap(), b"damaged");
        fs::create_dir(data.join(".safe-test")).unwrap();
        let own = data.join(".safe-test/session.db");
        fs::write(&own, b"foreign").unwrap();
        Session::discard_previous(&data, "test");
        assert!(Session::start(&data, "test", &source).is_err());
        assert_eq!(fs::read(own).unwrap(), b"foreign");
        fs::remove_dir_all(data).unwrap();
    }
}

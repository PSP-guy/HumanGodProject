//! Save validation, consistent backups, restore and quarantine.
//!
//! In WAL mode committed data can live outside the main file, so a plain file copy may lose progress.
//! Every backup is written to a temporary file, verified, and only then given its final name.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{ensure, Context, Result};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde::Serialize;

use crate::gacha_tables::gacha_tables;
use crate::game_tables::PROTAGONIST;
use crate::stage_tables::{stage_tables, MAIN_STAGE, SUB_STAGE};
use crate::storage::mod_ops::ModThings;
use crate::storage::schema::SCHEMA_VERSION;
use crate::storage::{now_ms, NormalizedStore};
use crate::table::HERO_IDS;

const AUTO_BACKUPS_KEPT: usize = 10;

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("存档文件已损坏：{0}")]
    Corrupt(String),
    #[error("存档由更新版本的程序创建（存档版本 {found}，本程序支持到 {supported}），请使用新版程序打开")]
    TooNew { found: i64, supported: i64 },
    #[error("这个文件不是本程序的存档")]
    NotOurs,
    #[error("无法读取存档：{0}")]
    Unreadable(#[from] rusqlite::Error),
}

/// Why the backup was made. Only `Auto` backups are ever pruned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupKind {
    Manual,
    Auto,
    BeforeReset,
    BeforeRestore,
    BeforeUpgrade,
    BeforeEdit,
    /// The result of editing another backup.
    Edited,
    Imported,
}

/// What the launcher shows of a save.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SaveInfo {
    pub nickname: String,
    /// The level the lobby shows, 信仰等级.
    pub faith_lv: i64,
    pub heroes: i64,
    pub stages: i64,
    /// Done and all there is. Mercenaries do not count as heroes here, because there is no end to them.
    pub faith_progress: (usize, usize),
    pub hero_progress: (usize, usize),
    pub main_progress: (usize, usize),
    pub side_progress: (usize, usize),
    /// False while the prologue is still running.
    pub registered: bool,
    /// Something in it comes from mods.
    pub has_mods: bool,
}

impl BackupKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Manual => "local_save",
            Self::Auto => "auto",
            Self::BeforeReset => "before_reset",
            Self::BeforeRestore => "before_restore",
            Self::BeforeUpgrade => "before_upgrade",
            Self::BeforeEdit => "before_edit",
            Self::Edited => "edited",
            Self::Imported => "imported",
        }
    }

    /// Name for a new backup of this kind, not taken yet in `dir`.
    pub fn free_path(self, dir: &Path) -> PathBuf {
        let mut stamp = now_ms();
        loop {
            let p = dir.join(format!("{}_{stamp}.db", self.prefix()));
            if !p.exists() {
                return p;
            }
            stamp += 1;
        }
    }
}

/// Checks that `path` is an intact save this program understands. Never modifies its content.
pub fn verify_save(path: &Path) -> Result<(), SaveError> {
    // Closing the last writable connection can checkpoint a newer save's WAL into the original.
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let report: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).map_err(corrupt_or_unreadable)?;
    if report != "ok" {
        return Err(SaveError::Corrupt(report));
    }
    let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(SaveError::TooNew { found, supported: SCHEMA_VERSION });
    }
    let (tables, ours): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(name = 'accounts'), 0) FROM sqlite_master WHERE type = 'table'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if tables == 0 {
        return Err(SaveError::Corrupt("存档中没有数据表".into()));
    }
    if ours == 0 {
        return Err(SaveError::NotOurs);
    }
    Ok(())
}

/// Reads a save without upgrading it. `None` when nobody has played in it.
pub fn read_info(path: &Path, account_id: &str) -> Result<Option<SaveInfo>> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let count = |table: &str, uid: i64| -> rusqlite::Result<i64> {
        // Saves of the first versions have fewer tables.
        let known: bool =
            conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = ?1)", [table], |r| r.get(0))?;
        if !known {
            return Ok(0);
        }
        conn.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE uid = ?1"), [uid], |r| r.get(0))
    };
    // How many of `all` the save has. Where a very old save has no such table or column, that is none.
    let progress = |table: &str, column: &str, uid: i64, all: BTreeSet<i64>| -> (usize, usize) {
        let read = || -> rusqlite::Result<BTreeSet<i64>> {
            let mut rows = conn.prepare(&format!("SELECT {column} FROM {table} WHERE uid = ?1"))?;
            let ids = rows.query_map([uid], |r| r.get(0))?;
            ids.collect()
        };
        (read().unwrap_or_default().intersection(&all).count(), all.len())
    };
    let stages_of = |kind: u8| {
        stage_tables()
            .stages
            .iter()
            .filter(|(_, s)| s.kind == kind)
            .map(|(id, _)| i64::from(*id))
            .collect::<BTreeSet<_>>()
    };
    let sql = "SELECT * FROM accounts WHERE account_id = ?1";
    let account = conn
        .query_row(sql, [account_id], |r| {
            let faith_lv = r.get("faith_lv").unwrap_or(1);
            Ok((
                r.get::<_, i64>("uid")?,
                r.get::<_, String>("nickname")?,
                faith_lv,
                r.get("registered").unwrap_or(true),
            ))
        })
        .optional()?;
    let Some((uid, nickname, faith_lv, registered)) = account else {
        return Ok(None);
    };
    let (heroes, stages) = (count("heroes", uid)?, count("stage_clears", uid)?);
    let guards = gacha_tables().released_guards(now_ms()).into_iter().filter(|id| !HERO_IDS.contains(id));
    let all_heroes = guards.chain([PROTAGONIST]).map(i64::from).collect();
    let max_faith = stage_tables().max_faith();
    Ok(Some(SaveInfo {
        nickname,
        faith_lv,
        heroes,
        stages,
        faith_progress: (usize::try_from(faith_lv).unwrap_or(0).min(max_faith), max_faith),
        hero_progress: progress("heroes", "hero_table_id", uid, all_heroes),
        main_progress: progress("stage_clears", "stage_id", uid, stages_of(MAIN_STAGE)),
        side_progress: progress("stage_clears", "stage_id", uid, stages_of(SUB_STAGE)),
        registered,
        has_mods: !ModThings::of(&conn, uid).is_empty(),
    }))
}

fn corrupt_or_unreadable(e: rusqlite::Error) -> SaveError {
    match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => SaveError::Corrupt(e.to_string()),
        _ => SaveError::Unreadable(e),
    }
}

const SIDE_FILES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// A previous recovery may have stopped between quarantine and installation.
pub(super) fn check_before_open(path: &Path) -> Result<()> {
    if path.try_exists()? {
        return Ok(verify_save(path)?);
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let prefix = format!("{}.corrupt_", path.file_name().context("存档路径无效")?.to_string_lossy());
    for entry in fs::read_dir(parent)? {
        let name = entry?.file_name();
        if name.to_string_lossy().starts_with(&prefix) {
            return Err(SaveError::Corrupt("上次恢复未完成，已保留损坏的存档".into()).into());
        }
    }
    for side in SIDE_FILES {
        if with_suffix(path, side).try_exists()? {
            return Err(SaveError::Corrupt("主存档缺失，仍有数据库日志".into()).into());
        }
    }
    if !list_backups(&backup_dir_for(path)).is_empty() {
        return Err(SaveError::Corrupt("主存档缺失，但备份仍在".into()).into());
    }
    Ok(())
}

/// Moves a damaged save and its side files out of the way without altering them.
pub fn quarantine(db_path: &Path) -> Result<PathBuf> {
    let kept = with_suffix(db_path, &format!(".corrupt_{}", now_ms()));
    ensure!(!kept.try_exists()?, "隔离文件已存在，请稍后重试");
    // Move the main file first. After an interruption its absence must never look like a fresh install.
    if db_path.try_exists()? {
        ensure!(
            matches!(verify_save(db_path), Err(SaveError::Corrupt(_))),
            "当前存档已发生变化或无法确认损坏，已停止恢复。请重新启动检查"
        );
        fs::rename(db_path, &kept).with_context(|| format!("无法移动 {}", db_path.display()))?;
    }
    for side in SIDE_FILES {
        let p = with_suffix(db_path, side);
        if p.try_exists()? {
            let target = with_suffix(&kept, side);
            ensure!(!target.try_exists()?, "隔离文件已存在，请稍后重试");
            fs::rename(&p, target).with_context(|| format!("无法移动 {}", p.display()))?;
        }
    }
    Ok(kept)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

pub fn backup_dir_for(db_path: &Path) -> PathBuf {
    db_path.parent().unwrap_or(Path::new(".")).join("saves_backup")
}

/// Backup files, newest first.
pub fn list_backups(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "db"))
        .filter_map(|p| Some((p.metadata().and_then(|m| m.modified()).ok()?, p)))
        .collect();
    found.sort();
    found.reverse();
    found.into_iter().map(|(_, p)| p).collect()
}

/// Newest backup that passes verification.
pub fn latest_valid_backup(dir: &Path) -> Option<PathBuf> {
    list_backups(dir).into_iter().find(|p| verify_save(p).is_ok())
}

/// Puts a verified copy of `backup` at `db_path`, which must not exist (see [`quarantine`]).
pub fn install_backup(backup: &Path, db_path: &Path) -> Result<()> {
    verify_save(backup)?;
    ensure!(!db_path.try_exists()?, "{} 已存在", db_path.display());
    let src = Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    write_snapshot(&src, db_path)
}

/// Snapshot `conn` into `dst`: temporary file, verification, then rename.
fn write_snapshot(conn: &Connection, dst: &Path) -> Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let tmp = with_suffix(dst, &format!(".{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::File::create_new(&tmp)?;
    let done = (|| -> Result<()> {
        let tmp_str = tmp.to_str().context("路径包含无法识别的字符")?;
        conn.execute("VACUUM INTO ?1", params![tmp_str])?;
        verify_save(&tmp)?;
        fs::OpenOptions::new().write(true).open(&tmp)?.sync_all()?;
        ensure!(!dst.try_exists()?, "{} 已存在", dst.display());
        fs::rename(&tmp, dst)?;
        Ok(())
    })();
    if done.is_err() && tmp.exists() {
        if let Err(e) = fs::remove_file(&tmp) {
            return done.context(format!("临时文件 {} 也未能删除：{e}", tmp.display()));
        }
    }
    done
}

/// Copies the save behind `conn` into `dir` under a name that is not taken yet.
pub(super) fn save_copy(conn: &Connection, dir: &Path, kind: BackupKind) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("无法创建备份目录 {}", dir.display()))?;
    let dst = kind.free_path(dir);
    write_snapshot(conn, &dst).context("备份失败，当前存档没有改动")?;
    if kind == BackupKind::Auto {
        prune_auto_backups(dir)?;
    }
    Ok(dst)
}

struct WorkDir(PathBuf);

impl Drop for WorkDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// An isolated, upgraded copy. Never run a migration against the only copy of a backup.
pub struct SaveCopy {
    pub(super) store: NormalizedStore,
    work: WorkDir,
}

impl SaveCopy {
    pub(super) fn open(backup: &Path, dir: &Path) -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        fs::create_dir_all(dir)?;
        let path =
            dir.join(format!(".work_{}_{}_{}", std::process::id(), now_ms(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&path).context("无法创建临时文件夹")?;
        let work = WorkDir(path);
        let file = work.0.join("save.db");
        install_backup(backup, &file).context("这份备份不能使用")?;
        let store = NormalizedStore::open(&file).context("备份副本无法升级到当前版本")?;
        Ok(Self { store, work })
    }

    pub fn prepare(backup: &Path, dir: &Path, account_id: Option<&str>) -> Result<Self> {
        let copy = Self::open(backup, dir)?;
        let conn = copy.store.connect()?;
        // load_account_bundle would create a new account if the expected one was absent.
        let account: String = conn
            .query_row(
                "SELECT account_id FROM accounts WHERE ?1 IS NULL OR account_id = ?1 LIMIT 1",
                [account_id],
                |row| row.get(0),
            )
            .optional()?
            .context("备份里没有对应的玩家存档")?;
        copy.store.load_account_bundle(&account).context("无法读取备份中的玩家进度")?;
        Ok(copy)
    }

    /// Prepare and flush a standalone file before moving the damaged database out of the way.
    pub fn recover(self, db_path: &Path) -> Result<Option<PathBuf>> {
        let ready = self.work.0.join("ready.db");
        write_snapshot(&self.store.connect()?, &ready)?;
        let kept = quarantine(db_path)?;
        ensure!(!db_path.try_exists()?, "恢复期间存档已发生变化，已停止恢复");
        fs::rename(ready, db_path)
            .with_context(|| format!("恢复未完成，原备份仍保留。请重新启动并选择恢复：{}", db_path.display()))?;
        Ok(kept.exists().then_some(kept))
    }
}

impl NormalizedStore {
    pub fn backup_dir(&self) -> PathBuf {
        backup_dir_for(self.db_path())
    }

    pub fn create_backup(&self, kind: BackupKind) -> Result<PathBuf> {
        save_copy(&self.connect()?, &self.backup_dir(), kind)
    }

    /// Replaces the live save with `backup`. The current save is backed up first.
    pub fn restore_backup(&self, backup: &Path) -> Result<PathBuf> {
        self.restore_backup_for(backup, None)
    }

    pub fn restore_backup_for(&self, backup: &Path, account_id: Option<&str>) -> Result<PathBuf> {
        let copy =
            SaveCopy::prepare(backup, &self.backup_dir(), account_id).context("这份备份不能使用，当前存档没有改动")?;
        let mut src = copy.store.connect()?;
        super::mail_ops::renumber_open_mails(&mut src)?;
        let safety = self.create_backup(BackupKind::BeforeRestore)?;
        copy_save(&src, &mut self.connect()?)?;
        Ok(safety)
    }
}

/// Replaces everything in `dst`. One step copies it inside a single transaction, so readers see old or new, never a mix.
pub(super) fn copy_save(src: &Connection, dst: &mut Connection) -> Result<()> {
    let job = Backup::new(src, dst)?;
    for _ in 0..100 {
        if matches!(job.step(-1)?, StepResult::Done) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("存档正被占用，没有改动")
}

fn prune_auto_backups(dir: &Path) -> Result<()> {
    let auto = list_backups(dir)
        .into_iter()
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("auto_")));
    for old in auto.skip(AUTO_BACKUPS_KEPT) {
        fs::remove_file(&old).with_context(|| format!("无法清理旧的自动备份 {}", old.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ledger::{self, Good};

    const ACC: &str = "local_commander";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("hw_backup_{name}_{}_{}", std::process::id(), now_ms()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn store(&self) -> NormalizedStore {
            NormalizedStore::open(self.0.join("local_save.db")).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn gold(s: &NormalizedStore) -> i64 {
        s.current_wealth(ACC).unwrap().gold
    }

    #[test]
    fn progress_counts_only_what_there_is() {
        let t = TempDir::new("progress");
        let s = t.store();
        let uid = s.get_or_create_account(ACC, "Commander").unwrap().uid;
        let sub = stage_tables().stages.iter().find(|(_, x)| x.kind == SUB_STAGE).unwrap().0;
        let run = |sql: &str| s.connect().unwrap().execute_batch(sql).unwrap();
        run(&format!(
            "INSERT OR IGNORE INTO stage_clears (uid, stage_id) VALUES ({uid}, 1), ({uid}, {sub}), ({uid}, 999999);
             UPDATE accounts SET faith_lv = 999;"
        ));
        let info = || read_info(s.db_path(), ACC).unwrap().unwrap();
        let shown = info();
        assert_eq!(
            (shown.stages, shown.main_progress.0, shown.side_progress.0),
            (3, 1, 1),
            "an unknown stage is no progress"
        );
        assert_eq!(shown.faith_progress, (60, 60));
        assert!(shown.hero_progress.0 <= shown.hero_progress.1 && shown.hero_progress.1 > 60);
        run("ALTER TABLE stage_clears RENAME COLUMN stage_id TO old_id");
        assert_eq!(info().main_progress.0, 0, "a save of another version is still shown");
    }

    #[test]
    fn e03_backup_includes_data_still_in_the_wal() {
        let t = TempDir::new("wal");
        let s = t.store();
        let _reader = s.connect().unwrap(); // keeps the WAL from being checkpointed on close
        s.gm_set_currency(ACC, 777, 1, 1).unwrap();
        let b = s.create_backup(BackupKind::Manual).unwrap();
        s.gm_set_currency(ACC, 1, 1, 1).unwrap();
        let safety = s.restore_backup(&b).unwrap();
        assert_eq!(gold(&s), 777);
        s.restore_backup(&safety).unwrap();
        assert_eq!(gold(&s), 1, "the save from before the restore must be recoverable");
    }

    #[test]
    fn a_version_1_save_is_backed_up_and_upgraded_once() {
        let t = TempDir::new("upgrade");
        let s = t.store();
        s.gm_set_currency(ACC, 4321, 1, 1).unwrap();
        s.change(ACC, |tx, uid| ledger::grant(tx, uid, &[Good::Weapon { id: 209502, count: 1 }])).unwrap();
        let conn = s.connect().unwrap();
        for i in 1..=3 {
            conn.execute_batch(&format!(
                "ALTER TABLE inheritances DROP COLUMN option{i}_id; ALTER TABLE inheritances DROP COLUMN option{i}_value;"
            ))
            .unwrap();
        }
        conn.execute_batch(
            "ALTER TABLE accounts DROP COLUMN registered; ALTER TABLE accounts DROP COLUMN tutorial_step;
             UPDATE heroes SET rarity_level = 5; PRAGMA user_version = 1;",
        )
        .unwrap();
        drop((conn, s));

        for _ in 0..2 {
            let s = t.store();
            let b = s.load_account_bundle(ACC).unwrap();
            assert_eq!((b.account.gold, b.account.registered, b.heroes[0].rarity_level), (4321, true, 1));
            assert_eq!((b.weapons[0].data.inheritance_table_id, b.weapons[0].data.random_option_id3), (209502, 0));
            assert_eq!(list_backups(&s.backup_dir()).len(), 1);
        }
        // Restoring the old backup must upgrade it as well.
        let s = t.store();
        s.restore_backup(&list_backups(&s.backup_dir())[0]).unwrap();
        assert!(s.load_account_bundle(ACC).unwrap().account.registered);
    }

    #[test]
    fn e01_corrupt_save_is_refused_and_kept_byte_for_byte() {
        let t = TempDir::new("corrupt");
        let s = t.store();
        s.gm_set_currency(ACC, 4242, 1, 1).unwrap();
        s.create_backup(BackupKind::Auto).unwrap();
        let db = s.db_path().to_path_buf();
        drop(s);
        let mut bytes = fs::read(&db).unwrap();
        for b in bytes.iter_mut().skip(100).step_by(7) {
            *b ^= 0x5A;
        }
        fs::write(&db, &bytes).unwrap();

        let err = NormalizedStore::open(&db).err().expect("must not open").downcast::<SaveError>().unwrap();
        assert!(matches!(err, SaveError::Corrupt(_)), "{err}");
        assert_eq!(fs::read(&db).unwrap(), bytes, "opening must not touch the damaged file");

        let kept = quarantine(&db).unwrap();
        assert_eq!(fs::read(kept).unwrap(), bytes);
        let good = latest_valid_backup(&backup_dir_for(&db)).unwrap();
        install_backup(&good, &db).unwrap();
        assert_eq!(gold(&NormalizedStore::open(&db).unwrap()), 4242);
    }

    #[test]
    fn e01_random_file_is_corrupt_not_new() {
        let t = TempDir::new("garbage");
        let db = t.0.join("local_save.db");
        fs::write(&db, vec![b'x'; 5000]).unwrap();
        assert!(NormalizedStore::open(&db).is_err());
        assert_eq!(fs::read(&db).unwrap(), vec![b'x'; 5000]);
    }

    #[test]
    fn e02_uncommitted_changes_vanish() {
        let t = TempDir::new("txn");
        let s = t.store();
        let before = gold(&s);
        let mut c = s.connect().unwrap();
        let tx = c.transaction().unwrap();
        tx.execute("UPDATE accounts SET gold = 1", []).unwrap();
        drop(tx);
        assert_eq!(gold(&s), before);
    }

    #[test]
    fn e03_bad_backup_never_replaces_the_save() {
        let t = TempDir::new("badbackup");
        let s = t.store();
        s.gm_set_currency(ACC, 55, 1, 1).unwrap();
        let bad = t.0.join("bad.db");
        fs::write(&bad, vec![7u8; 9000]).unwrap();
        assert!(s.restore_backup(&bad).is_err());
        let foreign = t.0.join("foreign.db");
        Connection::open(&foreign).unwrap().execute_batch("CREATE TABLE users(x)").unwrap();
        assert!(s.restore_backup(&foreign).is_err());
        assert_eq!(gold(&s), 55);
    }

    #[test]
    fn e04_unwritable_target_fails_cleanly() {
        let t = TempDir::new("nowrite");
        let s = t.store();
        s.gm_set_currency(ACC, 66, 1, 1).unwrap();
        fs::write(s.backup_dir(), b"a file where the folder should be").unwrap();
        assert!(s.create_backup(BackupKind::Manual).is_err());
        assert_eq!(gold(&s), 66);
    }

    #[test]
    fn e04_disk_full_rolls_back() {
        let t = TempDir::new("full");
        let s = t.store();
        let before = gold(&s);
        let mut c = s.connect().unwrap();
        let pages: i64 = c.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        c.query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(())).unwrap();
        let tx = c.transaction().unwrap();
        tx.execute("UPDATE accounts SET gold = 1", []).unwrap();
        let full = tx.execute("UPDATE accounts SET nickname = ?1", params!["x".repeat(500_000)]);
        assert_eq!(full.unwrap_err().sqlite_error_code(), Some(ErrorCode::DiskFull));
        drop(tx);
        drop(c);
        assert_eq!(gold(&s), before);
    }

    #[test]
    fn t01_failed_migration_cannot_replace_live_progress() {
        let t = TempDir::new("migration_failure");
        let s = t.store();
        s.gm_set_currency(ACC, 101, 1, 1).unwrap();
        let bad = s.create_backup(BackupKind::Manual).unwrap();
        Connection::open(&bad)
            .unwrap()
            .execute_batch("ALTER TABLE accounts RENAME COLUMN tutorial_step TO missing_step; PRAGMA user_version=16;")
            .unwrap();
        s.gm_set_currency(ACC, 202, 1, 1).unwrap();
        let before = fs::read(s.db_path()).unwrap();
        let original = fs::read(&bad).unwrap();
        assert!(s.restore_backup(&bad).is_err());
        assert_eq!(fs::read(&bad).unwrap(), original);
        assert!(fs::read(s.db_path()).unwrap() == before, "failed migration replaced the live database");
        assert_eq!(gold(&t.store()), 202);
    }

    #[test]
    fn t01_failed_startup_upgrade_preserves_original_and_safety_copy() {
        let t = TempDir::new("startup_upgrade");
        let s = t.store();
        s.gm_set_currency(ACC, 303, 1, 1).unwrap();
        s.connect()
            .unwrap()
            .execute_batch(
                "PRAGMA journal_mode=DELETE; ALTER TABLE accounts RENAME COLUMN tutorial_step TO missing_step;
             PRAGMA user_version=16;",
            )
            .unwrap();
        let before = fs::read(s.db_path()).unwrap();
        assert!(NormalizedStore::open(s.db_path()).is_err());
        assert!(fs::read(s.db_path()).unwrap() == before, "failed upgrade changed the original");
        let copy = latest_valid_backup(&s.backup_dir()).unwrap();
        let db = Connection::open(copy).unwrap();
        let progress: (i64, i64) = db
            .query_row("SELECT gold, user_version FROM accounts, pragma_user_version", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(progress, (303, 16));
    }

    #[test]
    fn t01_newer_wal_save_is_not_checkpointed_during_rejection() {
        let t = TempDir::new("future_wal");
        let s = t.store();
        s.gm_set_currency(ACC, 404, 1, 1).unwrap();
        let future = t.0.join("future.db");
        let wal = with_suffix(&future, "-wal");
        let conn = s.connect().unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
        fs::copy(s.db_path(), &future).unwrap();
        fs::copy(with_suffix(s.db_path(), "-wal"), &wal).unwrap();
        drop(conn);
        let before = fs::read(&future).unwrap();
        let log = fs::read(&wal).unwrap();
        assert!(matches!(verify_save(&future), Err(SaveError::TooNew { .. })));
        assert!(fs::read(&future).unwrap() == before, "read check wrote into the main database");
        assert!(fs::read(wal).unwrap() == log);
    }

    #[test]
    fn t01_empty_backup_cannot_reset_progress() {
        let t = TempDir::new("empty_backup");
        let s = t.store();
        s.gm_set_currency(ACC, 505, 1, 1).unwrap();
        let empty = s.backup_dir().join("empty.db");
        fs::create_dir_all(s.backup_dir()).unwrap();
        fs::write(&empty, []).unwrap();
        assert!(s.restore_backup(&empty).is_err());
        assert_eq!(gold(&t.store()), 505);
    }

    #[test]
    fn e11_newer_save_is_refused() {
        let t = TempDir::new("newer");
        let s = t.store();
        s.connect().unwrap().pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
        let err = NormalizedStore::open(s.db_path()).err().unwrap().downcast::<SaveError>().unwrap();
        assert!(matches!(err, SaveError::TooNew { .. }));
    }

    #[test]
    fn only_automatic_backups_are_pruned() {
        let t = TempDir::new("prune");
        let s = t.store();
        s.create_backup(BackupKind::Manual).unwrap();
        for _ in 0..AUTO_BACKUPS_KEPT + 3 {
            s.create_backup(BackupKind::Auto).unwrap();
        }
        let names: Vec<String> = list_backups(&s.backup_dir())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.iter().filter(|n| n.starts_with("auto_")).count(), AUTO_BACKUPS_KEPT);
        assert_eq!(names.iter().filter(|n| n.starts_with("local_save_")).count(), 1);
    }
}

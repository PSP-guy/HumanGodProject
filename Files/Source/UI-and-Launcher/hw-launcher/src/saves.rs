//! Backups with names and a recycle bin, import and export, and the recovery at start-up.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, ensure, Context, Result};
use hw_core::game_error::GameError;
use hw_core::storage::backup::{
    backup_dir_for, install_backup, list_backups, read_info, verify_save, BackupKind, SaveCopy, SaveError, SaveInfo,
};
use hw_core::storage::edit_ops::SaveEdit;
use hw_core::storage::growth_edit::Roster;
use hw_core::storage::mod_ops::ModThings;
use hw_core::storage::NormalizedStore;
use hw_server::DEFAULT_ACCOUNT;
use serde::Serialize;

use crate::config::write_atomic;

const TRASH: &str = "trash";
const NAMES: &str = "names.json";
const MAX_NAME: usize = 30;

/// One line of the save list.
#[derive(Serialize)]
pub struct Entry {
    pub file: String,
    /// The name the player gave it, or empty.
    pub name: String,
    pub time_ms: u64,
    pub size: u64,
    /// `None` when the file cannot be read.
    pub info: Option<SaveInfo>,
}

fn has_progress(store: &NormalizedStore) -> Result<bool> {
    let b = store.load_account_bundle(DEFAULT_ACCOUNT)?;
    let a = &b.account;
    // Defaults of a new accounts row in hw-core/storage/schema.rs.
    Ok(a.registered
        || a.tutorial_step != 0
        || a.tutorial_step_bit != 0
        || a.nickname != "Commander"
        || (a.gold, a.cash, a.cash_free) != (15000, 3000, 3000)
        || (a.faith_lv, a.faith_exp) != (1, 0)
        || b.heroes.len() > 1
        || !b.items.is_empty()
        || !b.weapons.is_empty())
}

/// One backup per launcher start, so there is always something to fall back to.
pub fn backup_on_start(store: &NormalizedStore) -> Result<()> {
    if has_progress(store)? {
        store.create_backup(BackupKind::Auto)?;
    }
    Ok(())
}

fn trash_dir(store: &NormalizedStore) -> PathBuf {
    store.backup_dir().join(TRASH)
}

/// Names are only decoration: without the file the backups are still complete.
fn names(store: &NormalizedStore) -> BTreeMap<String, String> {
    let text = fs::read_to_string(store.backup_dir().join(NAMES)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_names(store: &NormalizedStore, names: &BTreeMap<String, String>) -> Result<()> {
    write_atomic(&store.backup_dir().join(NAMES), serde_json::to_string_pretty(names)?.as_bytes())
}

fn clean_name(name: &str) -> Result<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect::<String>().trim().into();
    ensure!(!name.is_empty(), "名字不能为空");
    ensure!(name.chars().count() <= MAX_NAME, "名字最多 {MAX_NAME} 个字");
    Ok(name)
}

fn set_name(store: &NormalizedStore, file: &str, name: String) -> Result<()> {
    let mut all = names(store);
    all.insert(file.into(), name);
    save_names(store, &all)
}

fn list(store: &NormalizedStore, dir: &Path) -> Vec<Entry> {
    let names = names(store);
    let entry = |path: PathBuf| {
        let file = file_name(&path);
        let meta = path.metadata().ok();
        let time = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        Entry {
            name: names.get(&file).cloned().unwrap_or_default(),
            time_ms: time.map_or(0, |t| t.as_millis() as u64),
            size: meta.map_or(0, |m| m.len()),
            info: read_info(&path, DEFAULT_ACCOUNT).ok().flatten(),
            file,
        }
    };
    list_backups(dir).into_iter().map(entry).collect()
}

pub fn backups(store: &NormalizedStore) -> Vec<Entry> {
    list(store, &store.backup_dir())
}

pub fn trash(store: &NormalizedStore) -> Vec<Entry> {
    list(store, &trash_dir(store))
}

pub fn current(store: &NormalizedStore) -> Result<SaveInfo> {
    store.get_or_create_account(DEFAULT_ACCOUNT, "Commander")?;
    read_info(store.db_path(), DEFAULT_ACCOUNT)?.context("存档里没有玩家")
}

/// What a backup, or without `file` the current save, has from mods.
pub fn mod_things(store: &NormalizedStore, file: Option<&str>) -> Result<ModThings> {
    let path = file.map_or_else(|| Ok(store.db_path().to_path_buf()), |file| backup_path(store, file))?;
    ModThings::read(&path, DEFAULT_ACCOUNT)
}

/// Only names we listed ourselves are accepted, never a path.
fn find(dir: &Path, file: &str) -> Result<PathBuf> {
    list_backups(dir).into_iter().find(|p| file_name(p) == file).context("没有找到这份存档，请刷新列表")
}

pub fn backup_path(store: &NormalizedStore, file: &str) -> Result<PathBuf> {
    find(&store.backup_dir(), file)
}

pub fn backup_now(store: &NormalizedStore, name: &str) -> Result<String> {
    ensure!(has_progress(store)?, "当前是全新存档，还没有进度，不需要备份");
    let name = if name.trim().is_empty() { None } else { Some(clean_name(name)?) };
    let path = store.create_backup(BackupKind::Manual)?;
    if let Some(name) = name {
        set_name(store, &file_name(&path), name).context("备份已完成，但名字没有保存成功")?;
    }
    Ok("备份完成".into())
}

pub fn restore(store: &NormalizedStore, file: &str) -> Result<String> {
    store.restore_backup_for(&backup_path(store, file)?, Some(DEFAULT_ACCOUNT))?;
    Ok("已换成这份存档。之前的存档也自动备份了".into())
}

/// A backup with a name is worth keeping, so it no longer counts as an automatic one.
pub fn rename(store: &NormalizedStore, file: &str, name: &str) -> Result<String> {
    let name = clean_name(name)?;
    let path = backup_path(store, file)?;
    let mut kept = file.to_string();
    if file.starts_with("auto_") {
        let to = BackupKind::Manual.free_path(&store.backup_dir());
        fs::rename(&path, &to).context("改名没有成功，文件可能被占用")?;
        kept = file_name(&to);
    }
    set_name(store, &kept, name)?;
    Ok("名字已保存".into())
}

fn free_file(dir: &Path, file: &str) -> PathBuf {
    let stem = file.trim_end_matches(".db");
    let numbered = (2..).map(|n| dir.join(format!("{stem}_{n}.db")));
    std::iter::once(dir.join(file)).chain(numbered).find(|p| !p.exists()).expect("the numbers never end")
}

fn move_file(store: &NormalizedStore, file: &str, from: &Path, to: &Path) -> Result<()> {
    let path = find(from, file)?;
    fs::create_dir_all(to)?;
    let target = free_file(to, file);
    fs::rename(&path, &target).context("没有成功，文件可能被占用")?;
    if let Some(name) = names(store).remove(file) {
        set_name(store, &file_name(&target), name)?;
    }
    Ok(())
}

pub fn throw_away(store: &NormalizedStore, file: &str) -> Result<String> {
    move_file(store, file, &store.backup_dir(), &trash_dir(store))?;
    Ok("已移到回收站，还可以找回".into())
}

/// Moves multiple chosen backups to the recycle bin. Rolls back earlier moves if a later rename fails.
pub fn throw_away_many(store: &NormalizedStore, files: &[String]) -> Result<String> {
    ensure!(!files.is_empty(), "没有选择要删除的备份");
    let backup_dir = store.backup_dir();
    let _backup_pin = crate::process::location::directory_handle(&backup_dir).context("没有找到备份目录")?;
    let trash = trash_dir(store);
    if trash.try_exists()? {
        drop(crate::process::location::directory_handle(&trash)?);
    }
    let mut seen = BTreeSet::new();
    let mut sources = Vec::with_capacity(files.len());
    for file in files {
        ensure!(seen.insert(file.as_str()), "所选备份里有重复项");
        let path = find(&backup_dir, file)?;
        crate::process::preflight::replaceable(&path).map_err(crate::process::preflight::explain)?;
        sources.push((file.clone(), path));
    }
    fs::create_dir_all(&trash)?;
    let _trash_pin = crate::process::location::directory_handle(&trash)?;
    let mut moved: Vec<(PathBuf, PathBuf, String, String)> = Vec::with_capacity(sources.len());
    for (file, from) in sources {
        let to = free_file(&trash, &file);
        if let Err(e) = fs::rename(&from, &to) {
            for (orig, dst, _, _) in moved.into_iter().rev() {
                if let Err(undo) = fs::rename(&dst, &orig) {
                    tracing::warn!("rollback failed for {}: {undo}", dst.display());
                }
            }
            return Err(crate::process::preflight::explain(
                anyhow::Error::from(e).context(format!("移动 {file} 没有成功，文件可能被占用，已还原本次操作")),
            ));
        }
        let target_name = file_name(&to);
        moved.push((from, to, file, target_name));
    }
    let mut all = names(store);
    let mut changed = false;
    for (_, _, old_file, new_file) in &moved {
        if let Some(name) = all.get(old_file).cloned() {
            if new_file != old_file {
                all.insert(new_file.clone(), name);
                if !backup_dir.join(old_file).exists() && !trash.join(old_file).exists() {
                    all.remove(old_file);
                }
                changed = true;
            }
        }
    }
    if changed {
        save_names(store, &all)?;
    }
    Ok(format!("已将 {} 份备份移到回收站，还可以找回", moved.len()))
}

pub fn take_back(store: &NormalizedStore, file: &str) -> Result<String> {
    move_file(store, file, &trash_dir(store), &store.backup_dir())?;
    Ok("已从回收站找回".into())
}

/// Only what is in the recycle bin can be deleted.
pub fn delete(store: &NormalizedStore, file: &str) -> Result<String> {
    fs::remove_file(find(&trash_dir(store), file)?).context("删除没有成功，文件可能被占用")?;
    let mut all = names(store);
    if !store.backup_dir().join(file).exists() && all.remove(file).is_some() {
        save_names(store, &all)?;
    }
    Ok("已彻底删除".into())
}

/// Permanently deletes every backup file in the recycle bin after checking all of them can be removed.
pub fn empty_trash(store: &NormalizedStore) -> Result<String> {
    let trash = trash_dir(store);
    ensure!(trash.try_exists()?, "回收站已经是空的");
    let _trash_pin = crate::process::location::directory_handle(&trash)?;
    let files = list_backups(&trash);
    ensure!(!files.is_empty(), "回收站已经是空的");
    for path in &files {
        crate::process::preflight::replaceable(path).map_err(crate::process::preflight::explain)?;
    }
    let mut removed = Vec::with_capacity(files.len());
    for path in &files {
        let name = file_name(path);
        fs::remove_file(path)
            .with_context(|| format!("删除 {name} 没有成功，文件可能被占用"))
            .map_err(crate::process::preflight::explain)?;
        removed.push(name);
    }
    let mut all = names(store);
    let mut changed = false;
    for file in &removed {
        if !store.backup_dir().join(file).exists() && all.remove(file).is_some() {
            changed = true;
        }
    }
    if changed {
        save_names(store, &all)?;
    }
    Ok(format!("已清空回收站，共彻底删除 {} 份存档", removed.len()))
}

/// Adds a save file to the list. The current save stays as it is.
pub fn import(store: &NormalizedStore, from: &Path) -> Result<String> {
    verify_save(from).context("没有导入，现有存档没有受影响")?;
    if !matches!(read_info(from, DEFAULT_ACCOUNT), Ok(Some(_))) {
        bail!("没有导入：这个文件里没有本程序的玩家存档。现有存档没有受影响");
    }
    fs::create_dir_all(store.backup_dir())?;
    let to = BackupKind::Imported.free_path(&store.backup_dir());
    install_backup(from, &to).context("没有导入，现有存档没有受影响")?;
    let name: String = from.file_stem().unwrap_or_default().to_string_lossy().chars().take(MAX_NAME).collect();
    if let Ok(name) = clean_name(&name) {
        set_name(store, &file_name(&to), name)?;
    }
    Ok("已导入到存档列表。点“换成这份”就能使用".into())
}

/// Writes a copy of the current save or of a backup. An existing file is only replaced by a complete one.
pub fn export(store: &NormalizedStore, file: Option<&str>, to: &Path) -> Result<String> {
    let copy = match file {
        Some(file) => backup_path(store, file)?,
        None => store.create_backup(BackupKind::Manual)?,
    };
    let done = fs::read(&copy).map_err(anyhow::Error::from).and_then(|bytes| write_atomic(to, &bytes));
    if file.is_none() {
        fs::remove_file(&copy).ok();
    }
    done.context("导出没有成功")?;
    Ok(format!("已导出到 {}", to.display()))
}

pub fn new_game(store: &NormalizedStore) -> Result<String> {
    let kept = has_progress(store)?;
    if kept {
        store.create_backup(BackupKind::BeforeReset)?;
    }
    store.gm_reset_account(DEFAULT_ACCOUNT)?;
    Ok(if kept { "已重新开始。原来的存档在列表里，随时可以换回来" } else { "已重新开始" }.into())
}

/// `None` follows the original calendar. `restart` starts the event from the beginning.
pub fn choose_event(store: &NormalizedStore, id: Option<u16>, round: u8, restart: bool) -> Result<String> {
    if restart && has_progress(store)? {
        store.create_backup(BackupKind::BeforeEdit)?;
    }
    store.choose_event(DEFAULT_ACCOUNT, id, round, restart).map_err(|e| match e.downcast_ref() {
        Some(GameError::UnknownEvent | GameError::UnknownChallenge) => {
            anyhow::anyhow!("这个活动不能打开，请刷新页面再选")
        }
        _ => e.context("活动没有更换成功"),
    })?;
    Ok(if id.is_some() {
        "活动已更换，下次开始游戏时生效"
    } else {
        "已改回原版的活动日期，下次开始游戏时生效"
    }
    .into())
}

/// What the item page shows: money and items of the current save or of a backup.
#[derive(Serialize)]
pub struct Bag {
    pub gold: i64,
    pub cash_free: i32,
    pub items: BTreeMap<i32, i32>,
}

/// Runs `work` on the current save, or on a copy of a backup.
fn look<T>(store: &NormalizedStore, file: Option<&str>, work: impl FnOnce(&NormalizedStore) -> Result<T>) -> Result<T> {
    match file {
        Some(file) => store.with_copy(&backup_path(store, file)?, work),
        None => work(store),
    }
}

pub fn bag(store: &NormalizedStore, file: Option<&str>) -> Result<Bag> {
    look(store, file, |s| {
        let b = s.load_account_bundle(DEFAULT_ACCOUNT)?;
        let items = b.items.iter().map(|i| (i.item_table_id, i.count)).collect();
        Ok(Bag { gold: b.account.gold, cash_free: b.account.cash_free, items })
    })
}

pub fn roster(store: &NormalizedStore, file: Option<&str>) -> Result<Roster> {
    look(store, file, |s| s.roster(DEFAULT_ACCOUNT))
}

pub fn preview(store: &NormalizedStore, file: Option<&str>, edit: &SaveEdit) -> Result<Vec<String>> {
    look(store, file, |s| s.preview_edit(DEFAULT_ACCOUNT, edit))
}

pub fn edit(store: &NormalizedStore, file: Option<&str>, edit: &SaveEdit) -> Result<String> {
    let Some(file) = file else {
        store.edit(DEFAULT_ACCOUNT, edit)?;
        return Ok("修改已保存。修改之前的存档也自动备份了".into());
    };
    let (_, new) = store.edit_backup(DEFAULT_ACCOUNT, &backup_path(store, file)?, edit)?;
    let old = names(store).remove(file).unwrap_or_else(|| "备份".into());
    let name: String = old.trim_end_matches("（已修改）").chars().take(MAX_NAME - 5).collect();
    set_name(store, &file_name(&new), format!("{name}（已修改）"))?;
    Ok("已另存为一份新备份，原来那份没有改动".into())
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Opens the save. If it is damaged and a good backup exists, `confirm` decides whether to use it.
/// The damaged file is always kept. Returns a notice when a recovery took place.
pub fn open_or_recover(
    db_path: &Path,
    confirm: impl FnOnce(&str) -> bool,
) -> Result<(NormalizedStore, Option<String>)> {
    let err = match NormalizedStore::open(db_path) {
        Ok(s) => return Ok((s, None)),
        Err(e) => e,
    };
    if !matches!(err.downcast_ref(), Some(SaveError::Corrupt(_))) {
        return Err(err.context("无法打开存档，存档文件没有被改动"));
    }
    let dir = backup_dir_for(db_path);
    let mut last_error = None;
    let candidate =
        list_backups(&dir).into_iter().find_map(|path| match SaveCopy::prepare(&path, &dir, Some(DEFAULT_ACCOUNT)) {
            Ok(copy) => Some((path, copy)),
            Err(e) => {
                tracing::warn!("跳过备份 {}：{e:#}", file_name(&path));
                last_error = Some(e);
                None
            }
        });
    let Some((backup, copy)) = candidate else {
        let reason = last_error.map(|e| format!("。最后一次检查失败：{e:#}")).unwrap_or_default();
        return Err(err.context(format!(
            "存档已损坏或恢复未完成，没有找到可用的备份。未创建新档。请检查 {}{reason}",
            dir.display()
        )));
    };
    let question = format!(
        "存档已损坏或上次恢复未完成。\n\n找到一份已验证的备份：{}\n要用它恢复吗？\n\n损坏的存档会另外保留，不会删除。",
        file_name(&backup)
    );
    if !confirm(&question) {
        return Err(err.context("存档已损坏，你选择了暂不恢复。存档文件没有被改动"));
    }
    let kept = copy.recover(db_path)?;
    let mut notice = format!("已用备份 {} 恢复存档。", file_name(&backup));
    if let Some(path) = kept {
        notice.push_str(&format!("损坏的存档保留为 {}", file_name(&path)));
    }
    Ok((NormalizedStore::open(db_path)?, Some(notice)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> (Self, NormalizedStore) {
            let dir = std::env::temp_dir().join(format!("hw_saves_{name}_{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            let store = NormalizedStore::open(dir.join("local_save.db")).unwrap();
            (Self(dir), store)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn gold(store: &NormalizedStore, gold: i64) {
        store.gm_set_currency(DEFAULT_ACCOUNT, gold, 0, 0).unwrap();
    }

    #[test]
    fn t01_currency_only_progress_is_backed_up_before_reset() {
        let (_dir, s) = Folder::new("currency_only");
        s.gm_set_currency(DEFAULT_ACCOUNT, 15000, 3000, 2345).unwrap();
        backup_on_start(&s).unwrap();
        backup_now(&s, "").unwrap();
        new_game(&s).unwrap();
        let files = backups(&s);
        assert_eq!(files.len(), 3);
        let kept = files.iter().find(|entry| entry.file.starts_with("before_reset_")).unwrap();
        restore(&s, &kept.file).unwrap();
        assert_eq!(bag(&NormalizedStore::open(s.db_path()).unwrap(), None).unwrap().cash_free, 2345);
    }

    #[test]
    fn t01_recovery_skips_unusable_backups_and_requires_consent() {
        let (_dir, s) = Folder::new("fallback");
        gold(&s, 606);
        let good = s.create_backup(BackupKind::Manual).unwrap();
        let previous = fs::read(&good).unwrap();
        let db = s.db_path();
        fs::write(db, b"damaged original").unwrap();
        let newer = s.backup_dir().join("z_empty.db");
        fs::write(&newer, []).unwrap();
        fs::write(s.backup_dir().join("z_broken.db"), b"broken").unwrap();
        assert!(open_or_recover(db, |question| {
            assert!(question.contains(&file_name(&good)), "{question}");
            false
        })
        .is_err());
        assert_eq!(fs::read(db).unwrap(), b"damaged original");
        let (_, notice) = open_or_recover(db, |question| question.contains(&file_name(&good))).unwrap();
        assert!(notice.unwrap().contains(&file_name(&good)));
        assert_eq!(bag(&NormalizedStore::open(db).unwrap(), None).unwrap().gold, 606);
        assert!(fs::read(good).unwrap() == previous);
    }

    #[test]
    fn t01_interrupted_recovery_does_not_start_a_blank_game() {
        let (_dir, s) = Folder::new("interrupted");
        gold(&s, 707);
        let good = s.create_backup(BackupKind::Manual).unwrap();
        let db = s.db_path();
        fs::write(db, b"damaged").unwrap();
        let kept = hw_core::storage::backup::quarantine(db).unwrap();
        // Simulate a process exit after moving the old file, before installing its replacement.
        assert!(open_or_recover(db, |_| false).is_err());
        assert!(!db.exists());
        open_or_recover(db, |question| question.contains(&file_name(&good))).unwrap();
        assert_eq!(fs::read(kept).unwrap(), b"damaged");
        assert_eq!(bag(&NormalizedStore::open(db).unwrap(), None).unwrap().gold, 707);
    }

    #[test]
    fn t01_recovery_does_not_replace_a_save_that_appeared_during_confirmation() {
        let (_dir, s) = Folder::new("changed");
        gold(&s, 901);
        s.create_backup(BackupKind::Manual).unwrap();
        gold(&s, 902);
        let db = s.db_path();
        let replacement = fs::read(db).unwrap();
        fs::write(db, b"damaged").unwrap();
        let result = open_or_recover(db, |_| {
            fs::write(db, &replacement).unwrap();
            true
        });
        assert!(result.is_err());
        assert!(fs::read(db).unwrap() == replacement);
        assert_eq!(bag(&NormalizedStore::open(db).unwrap(), None).unwrap().gold, 902);
    }

    #[test]
    fn t01_missing_main_with_backups_needs_confirmation() {
        let (_dir, s) = Folder::new("missing");
        gold(&s, 903);
        s.create_backup(BackupKind::Manual).unwrap();
        fs::remove_file(s.db_path()).unwrap();
        assert!(open_or_recover(s.db_path(), |_| false).is_err());
        assert!(!s.db_path().exists());
        open_or_recover(s.db_path(), |_| true).unwrap();
        assert_eq!(bag(&NormalizedStore::open(s.db_path()).unwrap(), None).unwrap().gold, 903);
    }

    #[test]
    fn t01_truncated_live_save_is_not_initialized_as_new() {
        let (_dir, s) = Folder::new("empty");
        gold(&s, 808);
        s.create_backup(BackupKind::Manual).unwrap();
        fs::write(s.db_path(), []).unwrap();
        assert!(open_or_recover(s.db_path(), |_| false).is_err());
        assert_eq!(fs::metadata(s.db_path()).unwrap().len(), 0);
        open_or_recover(s.db_path(), |_| true).unwrap();
        assert_eq!(bag(&NormalizedStore::open(s.db_path()).unwrap(), None).unwrap().gold, 808);
    }

    #[test]
    fn names_follow_a_backup_through_the_recycle_bin() {
        let (_dir, s) = Folder::new("names");
        assert!(backup_now(&s, "").is_err(), "nothing to keep yet");
        gold(&s, 1);
        assert!(backup_now(&s, &"长".repeat(31)).is_err());
        assert!(backups(&s).is_empty());
        backup_now(&s, " 打活动之前\n ").unwrap();
        backup_now(&s, "打活动之前").unwrap();
        let file = backups(&s)[0].file.clone();
        assert_eq!(backups(&s)[0].name, "打活动之前");
        assert!(rename(&s, &file, "  ").is_err());
        assert!(rename(&s, "../local_save.db", "x").is_err());
        rename(&s, &file, "a/b:<c>").unwrap();
        throw_away(&s, &file).unwrap();
        assert_eq!((backups(&s).len(), trash(&s)[0].name.as_str()), (1, "a/b:<c>"));
        assert!(delete(&s, &backups(&s)[0].file).is_err(), "only from the recycle bin");
        take_back(&s, &file).unwrap();
        assert_eq!((backups(&s).len(), trash(&s).len()), (2, 0));
        throw_away(&s, &file).unwrap();
        delete(&s, &file).unwrap();
        assert!(trash(&s).is_empty() && !names(&s).contains_key(&file));
        fs::write(s.backup_dir().join(NAMES), b"{ broken").unwrap();
        assert_eq!(backups(&s)[0].name, "");
    }

    #[test]
    fn a_named_automatic_backup_is_not_cleaned_up() {
        let (_dir, s) = Folder::new("auto");
        gold(&s, 1);
        backup_on_start(&s).unwrap();
        rename(&s, &backups(&s)[0].file, "留着").unwrap();
        for _ in 0..12 {
            backup_on_start(&s).unwrap();
        }
        assert!(backups(&s).iter().any(|b| b.name == "留着" && b.info.is_some()));
    }

    #[test]
    fn only_real_saves_are_imported_and_nothing_else_changes() {
        let (dir, s) = Folder::new("import");
        gold(&s, 42);
        let out = dir.0.join("我的 存档.db");
        export(&s, None, &out).unwrap();
        assert!(backups(&s).is_empty(), "the copy for the export is gone");
        gold(&s, 7);
        import(&s, &out).unwrap();
        assert_eq!((backups(&s)[0].name.as_str(), bag(&s, None).unwrap().gold), ("我的 存档", 7));
        let file = backups(&s)[0].file.clone();
        assert_eq!(bag(&s, Some(&file)).unwrap().gold, 42);
        restore(&s, &file).unwrap();
        assert_eq!(bag(&s, None).unwrap().gold, 42);

        let count = backups(&s).len();
        let bad = dir.0.join("bad.db");
        for bytes in [&b""[..], b"no save", &[7; 9000]] {
            fs::write(&bad, bytes).unwrap();
            assert!(import(&s, &bad).is_err());
        }
        assert!(import(&s, &dir.0.join("nowhere.db")).is_err());
        assert_eq!(backups(&s).len(), count);
    }

    #[test]
    fn a_new_game_can_be_undone() {
        let (_dir, s) = Folder::new("new");
        new_game(&s).unwrap();
        assert!(backups(&s).is_empty());
        gold(&s, 9);
        new_game(&s).unwrap();
        assert_ne!(bag(&s, None).unwrap().gold, 9);
        restore(&s, &backups(&s)[0].file.clone()).unwrap();
        assert_eq!(bag(&s, None).unwrap().gold, 9);
    }

    #[test]
    fn an_edited_backup_gets_a_name_of_its_own() {
        let (_dir, s) = Folder::new("edit");
        gold(&s, 5);
        backup_now(&s, "原版").unwrap();
        let file = backups(&s)[0].file.clone();
        let change = SaveEdit { gold: Some(6), ..Default::default() };
        assert_eq!(preview(&s, Some(&file), &change).unwrap(), ["光辉币：5 → 6"]);
        edit(&s, Some(&file), &change).unwrap();
        let new = backups(&s).into_iter().find(|b| b.name == "原版（已修改）").unwrap();
        assert_eq!((bag(&s, Some(&new.file)).unwrap().gold, bag(&s, Some(&file)).unwrap().gold), (6, 5));
        assert_eq!(bag(&s, None).unwrap().gold, 5);
    }

    #[test]
    fn batch_throw_away_and_empty_trash_validate_all_before_mutating() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let (_dir, s) = Folder::new("batch");
        gold(&s, 10);
        backup_now(&s, "一号").unwrap();
        backup_now(&s, "二号").unwrap();
        backup_now(&s, "三号").unwrap();
        let all = backups(&s);
        assert_eq!(all.len(), 3);
        let by_name = |name: &str| all.iter().find(|e| e.name == name).unwrap().file.clone();
        let (f1, f2, f3) = (by_name("一号"), by_name("二号"), by_name("三号"));

        assert!(empty_trash(&s).is_err(), "empty bin is refused");
        assert!(throw_away_many(&s, &[]).is_err());
        assert!(throw_away_many(&s, &[f1.clone(), f1.clone()]).is_err());
        assert!(throw_away_many(&s, &[f1.clone(), "../local_save.db".into()]).is_err());
        assert_eq!(backups(&s).len(), 3, "failed validation moves nothing");

        // A locked backup rejects the whole batch before moving anything.
        let lock =
            fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(s.backup_dir().join(&f2)).unwrap();
        assert!(throw_away_many(&s, &[f1.clone(), f2.clone()]).is_err());
        drop(lock);
        assert_eq!((backups(&s).len(), trash(&s).len()), (3, 0));

        // Batch move two backups, keeping the third intact.
        let msg = throw_away_many(&s, &[f1.clone(), f2.clone()]).unwrap();
        assert!(msg.contains("2 份"), "{msg}");
        assert_eq!((backups(&s).len(), trash(&s).len()), (1, 2));
        assert_eq!(backups(&s)[0].file, f3);
        assert!(trash(&s).iter().any(|e| e.name == "一号") && trash(&s).iter().any(|e| e.name == "二号"));

        // Unrelated non-db file in trash is untouched; locked db in trash stops emptying before removing any file.
        let note = trash_dir(&s).join("keep.txt");
        fs::write(&note, b"keep").unwrap();
        let lock =
            fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(trash_dir(&s).join(&f1)).unwrap();
        assert!(empty_trash(&s).is_err());
        drop(lock);
        assert_eq!(trash(&s).len(), 2, "preflight refusal deletes nothing");

        let msg = empty_trash(&s).unwrap();
        assert!(msg.contains("2 份"), "{msg}");
        assert!(trash(&s).is_empty());
        assert_eq!(fs::read(&note).unwrap(), b"keep");
        assert!(!names(&s).contains_key(&f1) && !names(&s).contains_key(&f2) && names(&s).contains_key(&f3));
        assert!(empty_trash(&s).is_err());
    }
}

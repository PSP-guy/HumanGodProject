//! Changes the player makes to a save in the launcher. A preview runs the same code as the real change and is undone,
//! so it cannot promise anything else than what happens.

use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, OptionalExtension, Transaction};
use serde::Deserialize;

use crate::catalog::catalog;
use crate::gacha_tables::gacha_tables;
use crate::item_tables::item_tables;
use crate::storage::backup::{self, BackupKind};
use crate::storage::growth_edit::{delete_gear, delete_heroes, edit_gear, edit_heroes, GearEdit, HeroEdit};
use crate::storage::hero_ops::insert_hero;
use crate::storage::quick_edit::{self, Quick};
use crate::storage::{now_ms, NormalizedStore};

/// Far below the limit of the client, so the game can still add rewards on top.
pub const MAX_AMOUNT: i64 = 999_999_999;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SaveEdit {
    pub gold: Option<i64>,
    pub cash_free: Option<i64>,
    /// Item and its new amount.
    pub items: Vec<(i32, i64)>,
    pub quick: Vec<Quick>,
    /// Heroes to add, by their table id.
    pub new_heroes: Vec<i32>,
    pub heroes: Vec<HeroEdit>,
    /// Heroes to remove, by their hero_idx. Equipment and accessories return to the bag.
    pub delete_heroes: Vec<i64>,
    pub gear: Vec<GearEdit>,
    /// Applied after the other changes, so a piece can be unlocked and deleted at once.
    pub delete_gear: Vec<i64>,
}

fn check_amount(name: &str, amount: i64) -> Result<()> {
    ensure!((0..=MAX_AMOUNT).contains(&amount), "{name}的数量必须在 0 到 {MAX_AMOUNT} 之间");
    Ok(())
}

fn set_wealth(tx: &Transaction, uid: i64, column: &str, name: &str, amount: Option<i64>) -> Result<Option<String>> {
    let Some(amount) = amount else { return Ok(None) };
    let old: i64 = tx.query_row(&format!("SELECT {column} FROM accounts WHERE uid = ?1"), [uid], |r| r.get(0))?;
    if old == amount {
        return Ok(None);
    }
    check_amount(name, amount)?;
    tx.execute(&format!("UPDATE accounts SET {column} = ?1 WHERE uid = ?2"), params![amount, uid])?;
    Ok(Some(format!("{name}：{old} → {amount}")))
}

fn set_item(tx: &Transaction, uid: i64, id: i32, amount: i64) -> Result<Option<String>> {
    let sql = "SELECT count FROM items WHERE uid = ?1 AND item_table_id = ?2";
    let old: i64 = tx.query_row(sql, params![uid, id], |r| r.get(0)).optional()?.unwrap_or(0);
    if old == amount {
        return Ok(None);
    }
    let name = &catalog().item(id).with_context(|| format!("编号 {id} 不是可以修改的道具"))?.1;
    check_amount(name, amount)?;
    if amount > old && item_tables().item_box(id).is_some_and(|b| b.instant) {
        bail!("「{name}」一到手就会打开，不会留在背包里，请改用邮件发送");
    }
    // Rows stay at zero, so an item keeps its index for the client.
    tx.execute(
        "INSERT INTO items (uid, item_table_id, count) VALUES (?1, ?2, ?3)
         ON CONFLICT(uid, item_table_id) DO UPDATE SET count = excluded.count",
        params![uid, id, amount],
    )?;
    Ok(Some(format!("{name}：{old} → {amount}")))
}

pub(super) fn add_guards(tx: &Transaction, uid: i64, wanted: &[i32]) -> Result<Option<String>> {
    let known = gacha_tables().released_guards(now_ms());
    let mut added = Vec::new();
    for &id in wanted {
        ensure!(known.contains(&id), "「{}」不是可以添加的角色", catalog().hero_name(id));
        if insert_hero(tx, uid, id, None)?.is_some() {
            added.push(catalog().hero_name(id));
        }
    }
    Ok((!added.is_empty()).then(|| format!("新增 {} 名角色：{}", added.len(), added.join("、"))))
}

/// New heroes first, so they can be changed as well.
fn apply(tx: &Transaction, uid: i64, edit: &SaveEdit) -> Result<Vec<String>> {
    let mut done = vec![
        set_wealth(tx, uid, "gold", "光辉币", edit.gold)?,
        set_wealth(tx, uid, "cash_free", "星辉结晶", edit.cash_free)?,
    ];
    for &(id, amount) in &edit.items {
        done.push(set_item(tx, uid, id, amount)?);
    }
    let mut lines: Vec<String> = done.into_iter().flatten().collect();
    lines.extend(quick_edit::run(tx, uid, &edit.quick)?);
    if !edit.heroes.is_empty() || !edit.new_heroes.is_empty() || !edit.delete_heroes.is_empty() {
        quick_edit::require_tutorial(tx, uid)?;
    }
    ensure!(
        !edit.heroes.iter().any(|h| edit.delete_heroes.contains(&h.hero_idx)),
        "不能同时修改和移除同一名角色"
    );
    lines.extend(add_guards(tx, uid, &edit.new_heroes)?);
    lines.extend(edit_gear(tx, uid, &edit.gear)?);
    if !edit.heroes.is_empty() {
        lines.extend(edit_heroes(tx, uid, &edit.heroes)?);
    }
    lines.extend(delete_heroes(tx, uid, &edit.delete_heroes)?);
    lines.extend(delete_gear(tx, uid, &edit.delete_gear)?);
    Ok(lines)
}

impl NormalizedStore {
    /// What the edit would change, one line for each thing. Empty when the save is like that already.
    pub fn preview_edit(&self, account_id: &str, edit: &SaveEdit) -> Result<Vec<String>> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        apply(&tx, uid, edit)
    }

    /// Backs the save up and changes it, completely or not at all. Returns the changes and the backup.
    pub fn edit(&self, account_id: &str, edit: &SaveEdit) -> Result<(Vec<String>, PathBuf)> {
        ensure!(!self.preview_edit(account_id, edit)?.is_empty(), "没有需要修改的内容");
        let kept = self.create_backup(BackupKind::BeforeEdit)?;
        Ok((self.apply_edit(account_id, edit)?, kept))
    }

    pub(super) fn apply_edit(&self, account_id: &str, edit: &SaveEdit) -> Result<Vec<String>> {
        self.change(account_id, |tx, uid| apply(tx, uid, edit))
    }

    /// Runs `work` on a copy of a backup, brought up to the current version. The backup itself never changes.
    pub fn with_copy<T>(&self, backup: &Path, work: impl FnOnce(&NormalizedStore) -> Result<T>) -> Result<T> {
        let copy = backup::SaveCopy::open(backup, &self.backup_dir())?;
        work(&copy.store)
    }

    /// Like `edit`, but the result becomes another backup.
    pub fn edit_backup(&self, account_id: &str, backup: &Path, edit: &SaveEdit) -> Result<(Vec<String>, PathBuf)> {
        self.with_copy(backup, |copy| {
            let done = copy.apply_edit(account_id, edit)?;
            ensure!(!done.is_empty(), "没有需要修改的内容");
            Ok((done, backup::save_copy(&copy.connect()?, &self.backup_dir(), BackupKind::Edited)?))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::growth_tables::growth_tables;
    use crate::storage::backup::{list_backups, read_info};
    use crate::storage::test_support::*;

    fn edit() -> SaveEdit {
        SaveEdit {
            gold: Some(77),
            items: vec![(1002, 5)],
            quick: vec![Quick::MaxLevels, Quick::AllGuards],
            ..Default::default()
        }
    }

    #[test]
    fn the_preview_changes_nothing_and_says_what_the_edit_does() {
        let (_dir, s) = store();
        hero(&s, 2, 7, 3);
        assert!(s.edit(ACC, &edit()).unwrap_err().to_string().contains("新手教程"));
        set(&s, "UPDATE accounts SET tutorial_step = 100");
        let before = s.load_account_bundle(ACC).unwrap();
        let said = s.preview_edit(ACC, &edit()).unwrap();
        let after = s.load_account_bundle(ACC).unwrap();
        assert_eq!((after.account.gold, after.heroes.len()), (before.account.gold, 2));
        assert!(list_backups(&s.backup_dir()).is_empty());

        let (done, kept) = s.edit(ACC, &edit()).unwrap();
        assert_eq!(done, said);
        assert_eq!(done.len(), 4, "{done:?}");
        let now = s.load_account_bundle(ACC).unwrap();
        let guards = gacha_tables().released_guards(now_ms()).len();
        assert_eq!((now.account.gold, now.items[0].count, now.heroes.len()), (77, 5, guards + 1));
        for h in &now.heroes {
            let growth = growth_tables().hero(h.hero_table_id).unwrap();
            assert_eq!((h.lv, h.exp), (60, growth_tables().exp_for(growth, 60)));
        }
        assert!(s.edit(ACC, &edit()).unwrap_err().to_string().contains("没有需要修改"));
        assert_eq!(list_backups(&s.backup_dir()), std::slice::from_ref(&kept), "nothing to do makes no backup");
        s.restore_backup(&kept).unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().heroes.len(), 2);
    }

    #[test]
    fn a_wrong_line_refuses_the_whole_edit() {
        let (_dir, s) = store();
        let gold = s.load_account_bundle(ACC).unwrap().account.gold;
        for items in [vec![(987_654, 1)], vec![(1002, -1)], vec![(1002, MAX_AMOUNT + 1)]] {
            let edit = SaveEdit { gold: Some(1), items, ..Default::default() };
            assert!(s.edit(ACC, &edit).is_err());
            assert_eq!(s.load_account_bundle(ACC).unwrap().account.gold, gold);
        }
        let instant = catalog().items.iter().find(|i| item_tables().item_box(i.0).is_some_and(|b| b.instant)).unwrap();
        let edit = SaveEdit { items: vec![(instant.0, 1)], ..Default::default() };
        assert!(s.edit(ACC, &edit).unwrap_err().to_string().contains("邮件"));
    }

    #[test]
    fn a_backup_is_edited_as_a_copy() {
        let (_dir, s) = store();
        s.gm_set_currency(ACC, 500, 0, 0).unwrap();
        let old = s.create_backup(BackupKind::Manual).unwrap();
        let bytes = std::fs::read(&old).unwrap();
        let edit = SaveEdit { quick: vec![Quick::SkipTutorial], ..Default::default() };
        let (_, new) = s.edit_backup(ACC, &old, &edit).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), bytes);
        assert_eq!(read_info(&new, ACC).unwrap().unwrap().stages, 5);
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.tutorial_step, 0, "the current save is not touched");
        assert!(s.edit_backup(ACC, &new, &edit).is_err());
        let left: Vec<_> = std::fs::read_dir(s.backup_dir()).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(left.len(), 2, "no temporary folder stays: {left:?}");
        assert_eq!(read_info(&new, "somebody else").unwrap(), None);
    }
}

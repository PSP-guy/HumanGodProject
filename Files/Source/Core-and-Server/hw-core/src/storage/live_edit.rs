//! Changes that the launcher saves at once, with shared backups for ordinary edits and a fresh one before removing heroes.

use anyhow::Result;
use rusqlite::Connection;

use crate::storage::backup::BackupKind;
use crate::storage::edit_ops::SaveEdit;
use crate::storage::NormalizedStore;

#[derive(Default)]
pub struct LiveEdit {
    /// A connection that only looks, and what it saw after the last change. SQLite tells it when anybody else wrote.
    watch: Option<(Connection, i64)>,
}

fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA data_version", [], |r| r.get(0))?)
}

impl LiveEdit {
    /// Nobody else has changed the save since the last change from here.
    fn is_current(&self) -> bool {
        self.watch.as_ref().is_some_and(|(conn, seen)| version(conn).is_ok_and(|now| now == *seen))
    }

    /// Changes the save, completely or not at all. A backup comes first when somebody else, such as the game, changed it
    /// before. Returns what changed; that can be nothing.
    pub fn edit(&mut self, store: &NormalizedStore, account_id: &str, edit: &SaveEdit) -> Result<Vec<String>> {
        if store.preview_edit(account_id, edit)?.is_empty() {
            return Ok(Vec::new());
        }
        if !edit.delete_heroes.is_empty() || !self.is_current() {
            self.watch = None;
            store.create_backup(BackupKind::BeforeEdit)?;
        }
        let lines = store.apply_edit(account_id, edit)?;
        let conn = match self.watch.take() {
            Some((conn, _)) => conn,
            None => store.connect()?,
        };
        let seen = version(&conn)?;
        self.watch = Some((conn, seen));
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::backup::list_backups;
    use crate::storage::test_support::*;

    fn gold(n: i64) -> SaveEdit {
        SaveEdit { gold: Some(n), ..Default::default() }
    }

    #[test]
    fn removal_keeps_the_last_edits_in_a_new_backup() {
        let (_dir, s) = store();
        protagonist(&s);
        set(&s, "UPDATE accounts SET tutorial_step = 100");
        let idx = hero(&s, 2, 1, 3);
        let mut live = LiveEdit::default();
        live.edit(&s, ACC, &gold(12345)).unwrap();
        let old = list_backups(&s.backup_dir());
        live.edit(&s, ACC, &SaveEdit { delete_heroes: vec![idx], ..Default::default() }).unwrap();
        let copies = list_backups(&s.backup_dir());
        let latest = copies.iter().find(|file| !old.contains(file)).expect("missing deletion backup");
        let saved = s.with_copy(latest, |copy| copy.load_account_bundle(ACC)).unwrap();
        assert_eq!(saved.account.gold, 12345);
        assert!(saved.heroes.iter().any(|h| h.hero_idx == idx));
    }

    #[test]
    fn changes_in_a_row_share_a_backup_until_somebody_else_writes() {
        let (_dir, s) = store();
        let now = || s.load_account_bundle(ACC).unwrap().account.gold;
        let backups = || list_backups(&s.backup_dir()).len();
        let mut live = LiveEdit::default();
        for n in 1..=3 {
            assert_eq!(live.edit(&s, ACC, &gold(n)).unwrap().len(), 1);
        }
        assert!(live.edit(&s, ACC, &gold(3)).unwrap().is_empty(), "nothing to do");
        assert!(live.edit(&s, ACC, &gold(-1)).is_err());
        assert_eq!((now(), backups()), (3, 1));
        s.gm_set_currency(ACC, 500, 0, 0).unwrap();
        live.edit(&s, ACC, &gold(9)).unwrap();
        assert_eq!((now(), backups()), (9, 2), "what the game did has a backup of its own");
    }
}

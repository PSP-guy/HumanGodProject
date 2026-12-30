//! The tutorial: its progress and the heroes that join on the way.

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};

use crate::dto::HeroData;
use crate::game_error::GameError;
use crate::stage_tables::stage_tables;
use crate::storage::hero_ops::insert_hero;
use crate::storage::ledger::{self, Good};
use crate::storage::{now_ms, NormalizedStore};

/// The name is given. A login goes back to the search of the tutorial until a hero is hired there.
pub(crate) const NAMED: u8 = 1;
/// The first heroes are here. A login after the first stages goes back to the choice of one more.
const HIRED: u8 = 2;
/// That one is chosen. The others join later by themselves.
const CHOSEN: u8 = 3;
/// All tutorial heroes are here. The client asks for no more of them.
pub(crate) const FINISHED: u8 = 100;

fn owned(conn: &Connection, uid: i64, id: i32) -> Result<bool> {
    let mut hero = conn.prepare_cached("SELECT 1 FROM heroes WHERE uid = ?1 AND hero_table_id = ?2")?;
    Ok(hero.exists(params![uid, id])?)
}

/// Moves the tutorial on after heroes joined. It never goes back.
fn advance(conn: &Connection, uid: i64, joined: bool) -> Result<u8> {
    let old: u8 = conn.query_row("SELECT tutorial_step FROM accounts WHERE uid = ?1", [uid], |r| r.get(0))?;
    let mut complete = true;
    for id in &stage_tables().tutorial_heroes {
        complete &= owned(conn, uid, *id)?;
    }
    let step = match old {
        _ if complete => FINISHED,
        0 | NAMED if joined => HIRED,
        HIRED if joined => CHOSEN,
        _ => old,
    };
    conn.execute("UPDATE accounts SET tutorial_step = ?1 WHERE uid = ?2", params![step, uid])?;
    Ok(step)
}

/// The client gives the player the last tutorial hero by itself when somebody else was hired, and says so. When she
/// herself was hired, nothing more comes and the tutorial goes on at once.
pub(crate) fn after_hiring(conn: &Connection, uid: i64) -> Result<()> {
    let step: u8 = conn.query_row("SELECT tutorial_step FROM accounts WHERE uid = ?1", [uid], |r| r.get(0))?;
    let hired_partner = match stage_tables().tutorial_heroes.last() {
        Some(id) if step == NAMED => owned(conn, uid, *id)?,
        _ => false,
    };
    advance(conn, uid, hired_partner)?;
    Ok(())
}

/// Same end state as playing the tutorial: stages 1 to 5 cleared and its heroes owned.
pub(super) fn skip(tx: &Transaction, uid: i64) -> Result<()> {
    tx.execute(
        "UPDATE accounts SET registered = 1, tutorial_step = ?1, tutorial_step_bit = -1, updated_at_ms = ?2
         WHERE uid = ?3",
        params![FINISHED, now_ms(), uid],
    )?;
    for stage in 1..=5 {
        tx.execute(
            "INSERT OR IGNORE INTO stage_clears (uid, stage_id, goals, clear_count) VALUES (?1, ?2, 7, 1)",
            params![uid, stage],
        )?;
    }
    for hero in &stage_tables().tutorial_heroes {
        insert_hero(tx, uid, *hero, None)?;
    }
    Ok(())
}

impl NormalizedStore {
    /// The client names the tutorial heroes that it misses. Heroes that are here already are not added again, so a
    /// lost answer does no harm. Returns the new heroes and the step of the tutorial.
    pub fn add_tutorial_heroes(&self, account_id: &str, ids: &[i32]) -> Result<(Vec<HeroData>, u8)> {
        let heroes = &stage_tables().tutorial_heroes;
        if !ids.iter().all(|id| heroes.contains(id)) {
            return Err(GameError::NoTutorialHero.into());
        }
        self.change(account_id, |tx, uid| {
            let mut goods = Vec::new();
            for id in heroes.iter().filter(|id| ids.contains(id)) {
                if !owned(tx, uid, *id)? {
                    goods.push(Good::Hero { id: *id, count: 1 });
                }
            }
            let added = ledger::grant(tx, uid, &goods)?.heroes;
            let step = advance(tx, uid, !added.is_empty())?;
            Ok((added, step))
        })
    }

    pub fn update_tutorial_step_bit(&self, account_id: &str, step_bit: i64) -> Result<i64> {
        let acc = self.get_or_create_account(account_id, "Commander")?;
        let conn = self.connect()?;
        let cur: i64 =
            conn.query_row("SELECT tutorial_step_bit FROM accounts WHERE uid = ?1", params![acc.uid], |r| r.get(0))?;
        let merged = cur | step_bit;
        conn.execute(
            "UPDATE accounts SET tutorial_step_bit = ?1, updated_at_ms = ?2 WHERE uid = ?3",
            params![merged, now_ms(), acc.uid],
        )?;
        Ok(merged)
    }

    pub fn gm_skip_tutorial(&self, account_id: &str) -> Result<()> {
        self.change(account_id, skip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::gacha_ops::Payment;
    use crate::storage::test_support::*;

    #[test]
    fn tutorial_heroes_join_once() {
        let (_dir, s) = store();
        grant(&s, Good::Hero { id: 12, count: 1 });
        let (added, step) = s.add_tutorial_heroes(ACC, &[10, 12, 17, 17]).unwrap();
        assert_eq!((added.iter().map(|h| h.hero_table_id).collect::<Vec<_>>(), step), (vec![10, 17], 2));
        assert!(s.add_tutorial_heroes(ACC, &[10, 12, 17]).unwrap().0.is_empty());
        let save = s.load_account_bundle(ACC).unwrap();
        assert_eq!((save.account.tutorial_step, save.heroes.len()), (2, 4));
        assert!(save.items.is_empty(), "no material for heroes that were here already");
        assert_eq!(s.add_tutorial_heroes(ACC, &[4]).unwrap().1, 3);
        assert_eq!(s.add_tutorial_heroes(ACC, &[4]).unwrap().1, 3);
        assert_eq!(s.add_tutorial_heroes(ACC, &[7]).unwrap().1, 100);
        assert_eq!(s.add_tutorial_heroes(ACC, &[4]).unwrap().1, 100, "never back");
    }

    #[test]
    fn a_login_after_the_name_goes_back_to_the_first_search() {
        let (_dir, s) = store();
        let step = || s.load_account_bundle(ACC).unwrap().account.tutorial_step;
        assert_eq!(step(), 0);
        s.register_account(ACC, "a", "b").unwrap();
        assert_eq!(step(), 1);
        s.add_tutorial_heroes(ACC, &[7]).unwrap();
        s.register_account(ACC, "c", "d").unwrap();
        assert_eq!(step(), 2, "a second name entry moves nothing back");
        s.gm_skip_tutorial(ACC).unwrap();
        assert_eq!((step(), s.load_account_bundle(ACC).unwrap().heroes.len()), (100, 6));
    }

    #[test]
    fn hiring_the_partner_moves_the_tutorial_on() {
        for (place, step) in [(0, 1), (4, 2)] {
            let (_dir, s) = store();
            s.register_account(ACC, "a", "b").unwrap();
            let found = s.tutorial_gacha(ACC).unwrap();
            s.contract_gacha(ACC, found[place].waiting_idx, Payment { kind: 2, ticket_idx: 0 }).unwrap();
            assert_eq!(s.load_account_bundle(ACC).unwrap().account.tutorial_step, step);
        }
    }

    #[test]
    fn registration_grants_start_pack_contract_tickets_once_and_v16_stuck_save_is_repaired() {
        let (_dir, s) = store();
        s.register_account(ACC, "a", "b").unwrap();
        s.register_account(ACC, "c", "d").unwrap();
        let save = s.load_account_bundle(ACC).unwrap();
        let tickets: Vec<(i32, i32)> = save.items.iter().map(|i| (i.item_table_id, i.count)).collect();
        assert_eq!(tickets, vec![(311, 1), (312, 1), (313, 1), (314, 1), (315, 1)]);
        // Every prologue hero in tutorial_gacha has a matching contract ticket in StartPack (311..=315).
        let found = s.tutorial_gacha(ACC).unwrap();
        let tables = crate::gacha_tables::gacha_tables();
        for w in &found {
            let rarity = crate::game_tables::tables().hero(w.hero_table_id).unwrap().rarity;
            let ticket_id =
                *tables.contract_tickets.iter().find(|(_, r)| **r == rarity).expect("ticket for rarity").0;
            assert!(save.items.iter().any(|i| i.item_table_id == ticket_id));
        }
        // Hiring the partner (slot 4, hero 7 = Yeon Chae-young) with her matching ticket succeeds and advances tutorial.
        let partner_rarity = crate::game_tables::tables().hero(found[4].hero_table_id).unwrap().rarity;
        let partner_ticket_id = *tables.contract_tickets.iter().find(|(_, r)| **r == partner_rarity).unwrap().0;
        let ticket_idx = save.items.iter().find(|i| i.item_table_id == partner_ticket_id).unwrap().item_idx;
        s.contract_gacha(ACC, found[4].waiting_idx, Payment { kind: 3, ticket_idx }).unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.tutorial_step, 2);

        // A v16 save stuck at tutorial_step = 1 with zero tickets gets repaired on open.
        let (_dir2, s2) = store();
        s2.load_account_bundle(ACC).unwrap();
        set(&s2, "UPDATE accounts SET registered = 1, tutorial_step = 1; PRAGMA user_version = 16;");
        let s2 = NormalizedStore::open(s2.db_path()).unwrap();
        let repaired: Vec<(i32, i32)> =
            s2.load_account_bundle(ACC).unwrap().items.iter().map(|i| (i.item_table_id, i.count)).collect();
        assert_eq!(repaired, vec![(311, 1), (312, 1), (313, 1), (314, 1), (315, 1)]);
    }

    #[test]
    fn a_save_that_was_stuck_after_the_name_is_repaired() {
        let (_dir, s) = store();
        s.load_account_bundle(ACC).unwrap();
        let stuck = "UPDATE accounts SET registered = 1, tutorial_step = 0; PRAGMA user_version = 8;";
        set(&s, stuck);
        let s = NormalizedStore::open(s.db_path()).unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.tutorial_step, 1);
        // A save with progress has its heroes already or gets them in the lobby.
        grant(&s, Good::Hero { id: 12, count: 1 });
        set(&s, stuck);
        let s = NormalizedStore::open(s.db_path()).unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.tutorial_step, 0);
    }

    #[test]
    fn other_heroes_are_no_tutorial_heroes() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.add_tutorial_heroes(ACC, &[10, 42])), GameError::NoTutorialHero);
        let save = s.load_account_bundle(ACC).unwrap();
        assert_eq!((save.account.tutorial_step, save.heroes.len()), (0, 1));
    }

    #[test]
    fn a_new_save_never_reuses_a_uid() {
        let (_dir, s) = store();
        let uid = || s.load_account_bundle(ACC).unwrap().account.uid;
        let first = uid();
        assert!(first > 1_700_000_000);
        s.gm_reset_account(ACC).unwrap();
        assert!(uid() > first);
    }
}

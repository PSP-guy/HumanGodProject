//! The tribute grows with time, also while the game is closed, for one day at most. A boost pays some hours at once.

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};

use crate::dto::HeroLvExpData;
use crate::game_error::GameError;
use crate::game_tables::PROTAGONIST;
use crate::mission_tables::mission_tables;
use crate::reset_clock::{day_number, DAY_MS};
use crate::storage::goals::{count, Deed};
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::mail_ops::put_mail;
use crate::storage::reward_ops::add_experience;
use crate::storage::{byte, now_ms, word, NormalizedStore};

const MINUTE_MS: i64 = 60_000;
const REVIEW_MAIL_DAYS: u32 = 30;

#[derive(Debug, Clone, Copy, Default)]
pub struct TributeState {
    pub collected_at: i64,
    /// Used today.
    pub boosts: u8,
}

pub(super) fn load_tribute(conn: &Connection, uid: i64, now: i64) -> Result<TributeState> {
    let sql = "SELECT tribute_at_ms, created_at_ms, boost_day, boosts FROM accounts WHERE uid = ?1";
    Ok(conn.query_row(sql, [uid], |r| {
        let (at, created): (i64, i64) = (r.get(0)?, r.get(1)?);
        Ok(TributeState {
            // A time ahead means the clock was set back.
            collected_at: if at > 0 { at } else { created }.min(now),
            boosts: if r.get::<_, i64>(2)? == day_number(now) { byte(r, 3)? } else { 0 },
        })
    })?)
}

/// What a tribute paid.
#[derive(Debug)]
pub struct TributePaid {
    pub changes: Changes,
    pub levels: Vec<HeroLvExpData>,
    pub state: TributeState,
}

fn pay(tx: &Transaction, uid: i64, minutes: i64) -> Result<(Changes, Vec<HeroLvExpData>)> {
    let faith = tx.query_row("SELECT faith_lv FROM accounts WHERE uid = ?1", [uid], |r| word(r, 0))?;
    let (goods, exp) = mission_tables().tribute(faith, minutes);
    if goods.is_empty() && exp == 0 {
        return Err(GameError::NoTribute.into());
    }
    let changes = ledger::grant(tx, uid, &goods)?;
    let sql = "SELECT hero_idx, exp FROM heroes WHERE uid = ?1 AND hero_table_id = ?2";
    let (main, before): (i64, i32) = tx.query_row(sql, params![uid, PROTAGONIST], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut levels = add_experience(tx, uid, &[main], 0, exp)?;
    // For experience that did not change the client would show an older gain as this one.
    levels.retain(|h| h.exp != before);
    count(tx, uid, Deed::TakeTribute, 1)?;
    count(tx, uid, Deed::TributeMinutes, minutes)?;
    Ok((changes, levels.into_iter().map(|h| HeroLvExpData { hero_idx: h.hero_idx, lv: h.lv, exp: h.exp }).collect()))
}

impl NormalizedStore {
    pub fn take_tribute(&self, account_id: &str) -> Result<TributePaid> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let state = load_tribute(tx, uid, now)?;
            let minutes = (now - state.collected_at).min(DAY_MS) / MINUTE_MS;
            if minutes == 0 {
                return Err(GameError::TributeTooEarly.into());
            }
            let (changes, levels) = pay(tx, uid, minutes)?;
            tx.execute("UPDATE accounts SET tribute_at_ms = ?1 WHERE uid = ?2", [now, uid])?;
            Ok(TributePaid { changes, levels, state: TributeState { collected_at: now, ..state } })
        })
    }

    /// The tribute that waits stays as it is.
    pub fn boost_tribute(&self, account_id: &str) -> Result<TributePaid> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let state = load_tribute(tx, uid, now)?;
            let price = mission_tables().boost_price(state.boosts).ok_or(GameError::TributeBoostLimit)?;
            let paid = ledger::consume_crystals(tx, uid, price)?;
            let (changes, levels) = pay(tx, uid, mission_tables().values.boost_hours * 60)?;
            let boosts = state.boosts + 1;
            let sql = "UPDATE accounts SET boost_day = ?1, boosts = ?2 WHERE uid = ?3";
            tx.execute(sql, params![day_number(now), boosts, uid])?;
            Ok(TributePaid { changes: changes.after_paying(paid), levels, state: TributeState { boosts, ..state } })
        })
    }

    /// The thanks for a review. There is no shop page to check, so asking is enough.
    pub fn reward_review(&self, account_id: &str) -> Result<()> {
        self.change(account_id, |tx, uid| {
            let values = &mission_tables().values;
            let sql = "SELECT faith_lv, review_done FROM accounts WHERE uid = ?1";
            let (faith, done) = tx.query_row(sql, [uid], |r| Ok((word(r, 0)?, r.get::<_, bool>(1)?)))?;
            if done {
                return Err(GameError::ReviewPaid.into());
            }
            if faith < values.review_faith {
                return Err(GameError::InvalidValues.into());
            }
            tx.execute("UPDATE accounts SET review_done = 1 WHERE uid = ?1", [uid])?;
            let reward = [Good::CashFree(values.review_crystals)];
            put_mail(tx, uid, "评价奖励", "感谢您的评价！", &reward, REVIEW_MAIL_DAYS)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    const START: i64 = 1_798_076_574_000;

    fn fixture() -> (Dir, NormalizedStore) {
        let (dir, s) = store();
        CLOCK.set(Some(START));
        s.load_login_bundle(ACC).unwrap();
        set(&s, &format!("UPDATE accounts SET created_at_ms = {START}, cash = 0, cash_free = 1000"));
        (dir, s)
    }

    #[test]
    fn tribute_grows_for_a_day() {
        let (_dir, s) = fixture();
        assert_eq!(refusal(s.take_tribute(ACC)), GameError::TributeTooEarly);
        CLOCK.set(Some(START + 59_999));
        assert_eq!(refusal(s.take_tribute(ACC)), GameError::TributeTooEarly);
        let hour = START + 60 * MINUTE_MS;
        CLOCK.set(Some(hour));
        // Logging in again does not start it over.
        s.load_login_bundle(ACC).unwrap();
        let (goods, exp) = mission_tables().tribute(1, 60);
        let paid = s.take_tribute(ACC).unwrap();
        assert_eq!((Good::Gold(paid.changes.wealth.changed_gold), paid.state.collected_at), (goods[0], hour));
        assert_eq!((paid.levels.len(), paid.levels[0].exp), (1, exp));
        assert_eq!(refusal(s.take_tribute(ACC)), GameError::TributeTooEarly);

        CLOCK.set(Some(hour + 100 * DAY_MS));
        let full = mission_tables().tribute(1, 24 * 60).0;
        assert_eq!(Good::Gold(s.take_tribute(ACC).unwrap().changes.wealth.changed_gold), full[0]);
        // A clock that was set back starts from there.
        CLOCK.set(Some(START));
        assert_eq!(refusal(s.take_tribute(ACC)), GameError::TributeTooEarly);
    }

    #[test]
    fn a_full_protagonist_gets_goods_but_no_experience() {
        let (_dir, s) = fixture();
        set(&s, "UPDATE heroes SET lv = 60");
        // The first one fills in the experience that this level lacked.
        assert_eq!(s.boost_tribute(ACC).unwrap().levels.len(), 1);
        let paid = s.boost_tribute(ACC).unwrap();
        assert!(paid.levels.is_empty() && paid.changes.wealth.changed_gold > 0);
    }

    #[test]
    fn boosts_get_dearer_and_end() {
        let (_dir, s) = fixture();
        let price = |r: Result<TributePaid>| -r.unwrap().changes.wealth.changed_cash_free;
        let prices: Vec<_> = (0..6).map(|_| price(s.boost_tribute(ACC))).collect();
        assert_eq!(prices, [15, 30, 30, 50, 50, 50]);
        assert_eq!(refusal(s.boost_tribute(ACC)), GameError::TributeBoostLimit);
        let state = s.load_account_bundle(ACC).unwrap().missions.tribute;
        assert_eq!((state.boosts, state.collected_at), (6, START));
        CLOCK.set(Some(START + DAY_MS));
        set(&s, "UPDATE accounts SET cash_free = 14");
        assert_eq!(refusal(s.boost_tribute(ACC)), GameError::NotEnoughCash);
        set(&s, "UPDATE accounts SET cash_free = 15");
        assert_eq!(price(s.boost_tribute(ACC)), 15);
    }

    #[test]
    fn the_review_reward_comes_once_by_mail() {
        let (_dir, s) = fixture();
        assert_eq!(refusal(s.reward_review(ACC)), GameError::InvalidValues);
        set(&s, "UPDATE accounts SET faith_lv = 15");
        s.reward_review(ACC).unwrap();
        assert_eq!(refusal(s.reward_review(ACC)), GameError::ReviewPaid);
        assert_eq!(s.mail_count(ACC).unwrap(), 1);
        assert!(s.load_account_bundle(ACC).unwrap().missions.review_done);
    }
}

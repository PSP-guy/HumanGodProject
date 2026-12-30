//! Attendance: rewards for the days on which the player was there. The days need not follow each other.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::dto::AttendanceData;
use crate::game_error::GameError;
use crate::mission_tables::{goods, mission_tables, Welcome};
use crate::reset_clock::day_number;
use crate::shop_tables::Ware;
use crate::storage::event_ops::current_event;
use crate::storage::ledger::{self, Changes};
use crate::storage::{byte, now_ms, NormalizedStore};

/// The kind of the attendance everybody has; the others are those of `Welcome`.
const REGULAR: u8 = 0;
/// The attendance of a live event, with the id of the event.
pub(super) const EVENT: u8 = 3;

/// The attendance of a new or returning player.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WelcomeState {
    pub kind: u8,
    pub started_at: i64,
    pub day: u8,
    pub paid: u8,
}

/// Days the player was there and days that are paid.
pub(super) fn load(conn: &Connection, uid: i64, kind: u8, id: u16) -> Result<(u8, u8)> {
    let sql = "SELECT days, paid FROM attendances WHERE uid = ?1 AND kind = ?2 AND id = ?3";
    let row = conn.query_row(sql, params![uid, kind, id], |r| Ok((byte(r, 0)?, byte(r, 1)?)));
    Ok(row.optional()?.unwrap_or_default())
}

/// The welcome that is open now, and since when.
fn open_welcome(conn: &Connection, uid: i64, now: i64) -> Result<Option<(&'static Welcome, i64)>> {
    let sql = "SELECT created_at_ms, comeback_ms FROM accounts WHERE uid = ?1";
    let (created, comeback) = conn.query_row(sql, [uid], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let find = |(kind, start)| mission_tables().welcome(kind).filter(|w| w.is_open(start, now)).map(|w| (w, start));
    Ok([(Welcome::RETURNING, comeback), (Welcome::NEW, created)].into_iter().find_map(find))
}

/// Counts today, once. Called at the login and when a new day begins during the game.
pub(super) fn visit(tx: &Transaction, uid: i64, now: i64) -> Result<()> {
    let today = day_number(now);
    let last: i64 = tx.query_row("SELECT visit_day FROM accounts WHERE uid = ?1", [uid], |r| r.get(0))?;
    if last > 0 && today - last >= mission_tables().values.comeback_days {
        tx.execute("UPDATE accounts SET comeback_ms = ?1 WHERE uid = ?2", [now, uid])?;
        tx.execute("DELETE FROM attendances WHERE uid = ?1 AND kind = ?2", params![uid, Welcome::RETURNING])?;
    }
    tx.execute("UPDATE accounts SET visit_day = ?1 WHERE uid = ?2", [today, uid])?;
    let regular = mission_tables().attendance(now).map(|a| (REGULAR, a.id));
    let welcome = open_welcome(tx, uid, now)?.map(|(w, _)| (w.kind, 0));
    let event = current_event(tx, uid, now)?.filter(|e| e.is_open(now)).map(|e| (EVENT, e.id));
    for (kind, id) in regular.into_iter().chain(welcome).chain(event) {
        tx.execute(
            "INSERT INTO attendances (uid, kind, id, days, last_day) VALUES (?1, ?2, ?3, 1, ?4)
             ON CONFLICT(uid, kind, id) DO UPDATE SET days = days + 1, last_day = excluded.last_day
                 WHERE last_day != excluded.last_day",
            params![uid, kind, id, today],
        )?;
    }
    Ok(())
}

/// All zero while no attendance is running. The one of events ended in 2024 and has no successor.
pub(super) fn regular(conn: &Connection, uid: i64, now: i64) -> Result<AttendanceData> {
    let Some(row) = mission_tables().attendance(now) else { return Ok(AttendanceData::default()) };
    let (day, paid) = load(conn, uid, REGULAR, row.id)?;
    Ok(AttendanceData {
        regular_attendance_table_id: row.id,
        regular_attendance_day: day.min(row.days.len() as u8),
        regular_get_reward_cnt: paid,
        ..Default::default()
    })
}

pub(super) fn welcome(conn: &Connection, uid: i64, now: i64) -> Result<Option<WelcomeState>> {
    let Some((row, started_at)) = open_welcome(conn, uid, now)? else { return Ok(None) };
    let (day, paid) = load(conn, uid, row.kind, 0)?;
    Ok(Some(WelcomeState { kind: row.kind, started_at, day: day.min(row.days.len() as u8), paid }))
}

/// Pays the days up to `day` that are not paid yet.
pub(super) fn claim_days(
    tx: &Transaction,
    uid: i64,
    kind: u8,
    id: u16,
    rewards: &[Vec<Ware>],
    day: u8,
) -> Result<Changes> {
    let (days, paid) = load(tx, uid, kind, id)?;
    if usize::from(day) > rewards.len() {
        return Err(GameError::AttendanceDayMax.into());
    }
    if day > days {
        return Err(GameError::AttendanceTooEarly.into());
    }
    if day <= paid {
        return Err(GameError::AttendancePaid.into());
    }
    let sql = "UPDATE attendances SET paid = ?1 WHERE uid = ?2 AND kind = ?3 AND id = ?4";
    tx.execute(sql, params![day, uid, kind, id])?;
    ledger::grant(tx, uid, &goods(rewards[usize::from(paid)..usize::from(day)].iter().flatten()))
}

impl NormalizedStore {
    /// A new day has begun while the game was running.
    pub fn visit(&self, account_id: &str) -> Result<()> {
        self.change(account_id, |tx, uid| visit(tx, uid, now_ms()))
    }

    /// Pays all open days up to `day`. `welcome` is 0 for the attendance everybody has.
    pub fn claim_attendance(&self, account_id: &str, id: u16, welcome: u8, day: u8) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let (id, rewards): (u16, &[Vec<Ware>]) = if welcome == REGULAR {
                let row = mission_tables().attendance(now).filter(|a| a.id == id);
                let row = row.ok_or(GameError::AttendanceOver)?;
                (row.id, &row.days)
            } else {
                let open = open_welcome(tx, uid, now)?.filter(|(w, _)| w.kind == welcome);
                (0, &open.ok_or(GameError::NoWelcome)?.0.days)
            };
            claim_days(tx, uid, welcome, id, rewards, day)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reset_clock::DAY_MS;
    use crate::storage::test_support::*;

    #[test]
    fn attendance_counts_days_of_play() {
        let (_dir, s) = store();
        let start = mission_tables().season_time().start;
        let id = mission_tables().attendance(start).unwrap().id;
        let shown = || {
            let a = s.load_account_bundle(ACC).unwrap().missions.attendance;
            (a.regular_attendance_table_id, a.regular_attendance_day, a.regular_get_reward_cnt)
        };
        CLOCK.set(Some(start));
        (0..3).for_each(|_| drop(s.load_login_bundle(ACC).unwrap()));
        assert_eq!(shown(), (id, 1, 0));
        assert_eq!(refusal(s.claim_attendance(ACC, id, 0, 2)), GameError::AttendanceTooEarly);
        assert_eq!(refusal(s.claim_attendance(ACC, id, 0, 0)), GameError::AttendancePaid);
        assert_eq!(refusal(s.claim_attendance(ACC, id + 1, 0, 1)), GameError::AttendanceOver);
        // Days without the game do not count and do not matter.
        for day in [3, 4, 9] {
            CLOCK.set(Some(start + day * DAY_MS));
            s.visit(ACC).unwrap();
        }
        assert_eq!(shown(), (id, 4, 0));
        let gold = s.claim_attendance(ACC, id, 0, 4).unwrap().wealth.changed_gold;
        assert_eq!(gold, 50_000 + 100_000, "the gold of days 2 and 4");
        assert_eq!(shown(), (id, 4, 4));
        assert_eq!(refusal(s.claim_attendance(ACC, id, 0, 4)), GameError::AttendancePaid);
        for day in 10..15 {
            CLOCK.set(Some(start + day * DAY_MS));
            s.visit(ACC).unwrap();
        }
        assert_eq!(shown(), (id, 7, 4));
        assert_eq!(refusal(s.claim_attendance(ACC, id, 0, 8)), GameError::AttendanceDayMax);
        s.claim_attendance(ACC, id, 0, 7).unwrap();
    }

    #[test]
    fn new_and_returning_players_get_their_own_attendance() {
        let (_dir, s) = store();
        let start = mission_tables().season_time().start;
        let shown = || s.load_account_bundle(ACC).unwrap().missions.welcome;
        CLOCK.set(Some(start));
        s.load_login_bundle(ACC).unwrap();
        set(&s, &format!("UPDATE accounts SET created_at_ms = {start}"));
        s.visit(ACC).unwrap();
        assert_eq!(shown(), Some(WelcomeState { kind: Welcome::NEW, started_at: start, day: 1, paid: 0 }));
        assert_eq!(refusal(s.claim_attendance(ACC, 0, Welcome::RETURNING, 1)), GameError::NoWelcome);
        assert_eq!(s.claim_attendance(ACC, 0, Welcome::NEW, 1).unwrap().items.len(), 1);
        assert_eq!(refusal(s.claim_attendance(ACC, 0, Welcome::NEW, 1)), GameError::AttendancePaid);

        let last = start + 29 * DAY_MS;
        CLOCK.set(Some(last));
        set(&s, &format!("UPDATE accounts SET visit_day = {}", day_number(last) - 27));
        s.visit(ACC).unwrap();
        assert_eq!(shown().unwrap().day, 2);
        CLOCK.set(Some(last + 2 * DAY_MS));
        s.visit(ACC).unwrap();
        assert_eq!(shown(), None);

        let back = last + 30 * DAY_MS;
        CLOCK.set(Some(back));
        s.visit(ACC).unwrap();
        assert_eq!(shown(), Some(WelcomeState { kind: Welcome::RETURNING, started_at: back, day: 1, paid: 0 }));
        s.claim_attendance(ACC, 0, Welcome::RETURNING, 1).unwrap();
        // Another long absence starts it once more.
        CLOCK.set(Some(back + 28 * DAY_MS));
        s.visit(ACC).unwrap();
        assert_eq!((shown().unwrap().day, shown().unwrap().paid), (1, 0));
    }
}

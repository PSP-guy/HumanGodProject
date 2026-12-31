//! Tickets for daily stages, bosses and events. Every day fills them up; bought ones stay.

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::{ContentsTicketData, ResultWealthData};
use crate::game_error::GameError;
use crate::reset_clock::day_number;
use crate::stage_tables::{stage_tables, BOSS_TICKET};
use crate::storage::ledger;
use crate::storage::{byte, now_ms, NormalizedStore};

/// The client sells no more above this number.
const MAX_TICKETS: u8 = 99;

/// Tickets and purchases of today.
fn today(tx: &Transaction, uid: i64, kind: u8, now: i64) -> Result<(u8, u8)> {
    let full = stage_tables().tickets.get(&kind).copied().unwrap_or(0);
    let sql = "SELECT count, bought, day FROM tickets WHERE uid = ?1 AND kind = ?2";
    let saved: Option<(u8, u8, i64)> =
        tx.query_row(sql, params![uid, kind], |r| Ok((byte(r, 0)?, byte(r, 1)?, r.get(2)?))).optional()?;
    Ok(match saved {
        Some((count, bought, day)) if day == day_number(now) => (count, bought),
        Some((count, ..)) => (count.max(full), 0),
        None => (full, 0),
    })
}

fn save(tx: &Transaction, uid: i64, kind: u8, count: u8, bought: u8, now: i64) -> Result<ContentsTicketData> {
    super::write_one(
        tx,
        "INSERT OR REPLACE INTO tickets (uid, kind, count, bought, day) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![uid, kind, count, bought, day_number(now)],
    )?;
    Ok(ContentsTicketData { contents_ticket_type: kind, count })
}

/// Every kind of ticket, and the boss tickets bought today.
pub(super) fn load_tickets(tx: &Transaction, uid: i64, now: i64) -> Result<(Vec<ContentsTicketData>, u8)> {
    let mut kinds: Vec<u8> = stage_tables().tickets.keys().copied().collect();
    kinds.sort_unstable();
    let count = |kind| Ok(ContentsTicketData { contents_ticket_type: kind, count: today(tx, uid, kind, now)?.0 });
    let tickets = kinds.into_iter().map(count).collect::<Result<_>>()?;
    Ok((tickets, today(tx, uid, BOSS_TICKET, now)?.1))
}

/// A battle needs its ticket at the start, but only a victory uses it up.
pub(super) fn require_ticket(tx: &Transaction, uid: i64, (kind, number): (u8, u8), now: i64) -> Result<()> {
    if kind != 0 && today(tx, uid, kind, now)?.0 < number {
        return Err(GameError::NotEnoughTickets.into());
    }
    Ok(())
}

pub(super) fn use_ticket(
    tx: &Transaction,
    uid: i64,
    (kind, number): (u8, u8),
    now: i64,
) -> Result<Vec<ContentsTicketData>> {
    if kind == 0 {
        return Ok(Vec::new());
    }
    let (count, bought) = today(tx, uid, kind, now)?;
    let left = count.checked_sub(number).ok_or(GameError::NotEnoughTickets)?;
    Ok(vec![save(tx, uid, kind, left, bought, now)?])
}

/// Adds stage tickets (for example from daily membership rewards), capped at `MAX_TICKETS`.
pub(super) fn grant_ticket(
    tx: &Transaction,
    uid: i64,
    kind: u8,
    number: u8,
    now: i64,
) -> Result<ContentsTicketData> {
    let (count, bought) = today(tx, uid, kind, now)?;
    let next = count.saturating_add(number).min(MAX_TICKETS);
    save(tx, uid, kind, next, bought, now)
}

impl NormalizedStore {
    /// Buys one boss ticket. The price rises with every purchase of the day.
    pub fn buy_ticket(&self, account_id: &str, kind: u8) -> Result<(ResultWealthData, ContentsTicketData, u8)> {
        self.change(account_id, |tx, uid| {
            if kind != BOSS_TICKET {
                return Err(GameError::TicketNotForSale.into());
            }
            let now = now_ms();
            let (count, bought) = today(tx, uid, kind, now)?;
            let price = stage_tables().boss_ticket_prices.get(usize::from(bought)).ok_or(GameError::TicketBuyLimit)?;
            if count >= MAX_TICKETS {
                return Err(GameError::TooManyTickets.into());
            }
            let wealth = ledger::consume_crystals(tx, uid, *price)?.wealth;
            Ok((wealth, save(tx, uid, kind, count + 1, bought + 1, now)?, bought + 1))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reset_clock::DAY_MS;
    use crate::storage::test_support::*;

    #[test]
    fn a_new_day_fills_tickets_up_but_never_takes_any_away() {
        let (_dir, s) = store();
        let now = now_ms();
        let count = |at| s.change(ACC, |tx, uid| today(tx, uid, 1, at)).unwrap().0;
        let pay = |n, at| s.change(ACC, |tx, uid| use_ticket(tx, uid, (1, n), at));
        assert_eq!(count(now), 3);
        assert_eq!(pay(2, now).unwrap()[0].count, 1);
        assert_eq!(refusal(pay(2, now)), GameError::NotEnoughTickets);
        assert_eq!(refusal(s.change(ACC, |tx, uid| require_ticket(tx, uid, (1, 2), now))), GameError::NotEnoughTickets);
        assert_eq!((count(now), count(now + DAY_MS), count(now - DAY_MS)), (1, 3, 3));
        set(&s, "UPDATE tickets SET count = 7");
        assert_eq!(count(now + DAY_MS), 7);
        assert!(pay(0, now).is_ok() && s.change(ACC, |tx, uid| use_ticket(tx, uid, (0, 0), now)).unwrap().is_empty());
    }

    #[test]
    fn five_boss_tickets_a_day_at_rising_prices() {
        let (_dir, s) = store();
        s.current_wealth(ACC).unwrap();
        set(&s, "UPDATE accounts SET cash_free = 200, cash = 0");
        assert_eq!(refusal(s.buy_ticket(ACC, 1)), GameError::TicketNotForSale);
        let paid: Vec<_> = (0..5).map(|_| s.buy_ticket(ACC, 2).unwrap()).collect();
        assert_eq!(paid.iter().map(|p| -p.0.changed_cash_free).collect::<Vec<_>>(), [15, 15, 30, 50, 50]);
        assert_eq!((paid[4].1.count, paid[4].2), (8, 5));
        assert_eq!(refusal(s.buy_ticket(ACC, 2)), GameError::TicketBuyLimit);
        set(&s, "UPDATE tickets SET day = day - 1");
        set(&s, "UPDATE accounts SET cash_free = 14");
        assert_eq!(refusal(s.buy_ticket(ACC, 2)), GameError::NotEnoughCash);
        set(&s, "UPDATE accounts SET cash_free = 15; UPDATE tickets SET count = 99");
        assert_eq!(refusal(s.buy_ticket(ACC, 2)), GameError::TooManyTickets);
        set(&s, "UPDATE tickets SET count = 98");
        assert_eq!(s.buy_ticket(ACC, 2).unwrap().1.count, 99);
    }
}

//! Money and inventory.

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::{ChangedItemData, ResultWealthData};
use crate::game_error::GameError;
use crate::storage::ledger::{self, Good};
use crate::storage::NormalizedStore;

/// Takes `count` of the item the client calls `item_idx`.
pub(super) fn consume_item(tx: &Transaction, uid: i64, item_idx: i64, count: i32) -> Result<ChangedItemData> {
    let id = tx
        .query_row("SELECT item_table_id FROM items WHERE uid = ?1 AND item_idx = ?2", params![uid, item_idx], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or(GameError::NotEnoughItems)?;
    Ok(ledger::consume(tx, uid, &[Good::Item { id, count }])?.items.remove(0))
}

impl NormalizedStore {
    pub fn current_wealth(&self, account_id: &str) -> Result<ResultWealthData> {
        let acc = self.get_or_create_account(account_id, "Commander")?;
        Ok(ResultWealthData {
            gold: acc.gold,
            changed_gold: 0,
            cash: acc.cash,
            changed_cash: 0,
            cash_free: acc.cash_free,
            changed_cash_free: 0,
        })
    }
}

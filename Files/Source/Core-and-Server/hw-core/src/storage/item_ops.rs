//! Using items from the bag: boxes, the name change ticket and background tickets.

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::ChangedItemData;
use crate::game_error::GameError;
use crate::item_tables::{item_tables, BoxKind, ItemBox};
use crate::random;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::{now_ms, NormalizedStore};

/// Limits of the client: the largest stack, and the counter of the choice window.
const MAX_USE: i32 = 9999;
const MAX_CHOICES: i32 = 99;

/// What the player decided in the window of the item.
#[derive(Debug, Clone, Default)]
pub struct Choice {
    /// Line of the box, counted from 0, and how many boxes to spend on it.
    pub slots: Vec<(i8, i8)>,
    /// Surname and name. An empty part stays as it is.
    pub names: Option<(String, String)>,
}

/// What came out of the boxes. The player chooses only in `Select`.
pub(super) fn contents(
    item_box: &ItemBox,
    count: i32,
    slots: &[(i8, i8)],
    faith_lv: i32,
) -> Result<Vec<Good>, GameError> {
    let mut opened = Vec::new();
    match item_box.kind {
        BoxKind::Random => {
            let mut hits = vec![0; item_box.goods.len()];
            for _ in 0..count {
                hits[random::weighted(item_box.weights.iter().copied()).ok_or(GameError::BrokenBox)?] += 1;
            }
            opened.extend(item_box.goods.iter().zip(hits).filter(|(_, hits)| *hits > 0));
        }
        BoxKind::Bundle => opened.extend(item_box.goods.iter().map(|ware| (ware, count))),
        BoxKind::Select => {
            if count > MAX_CHOICES {
                return Err(GameError::TooManyBoxes);
            }
            if slots.iter().any(|(_, n)| *n < 1) || slots.iter().map(|(_, n)| i32::from(*n)).sum::<i32>() != count {
                return Err(GameError::WrongChoiceCount);
            }
            for &(slot, n) in slots {
                let ware = usize::try_from(slot).ok().and_then(|i| item_box.goods.get(i));
                opened.push((ware.ok_or(GameError::UnknownBoxSlot)?, n.into()));
            }
        }
        BoxKind::Tribute => {
            let collected = |id| item_tables().tribute(faith_lv, id, item_box.hours).saturating_mul(count);
            let goods = item_box.goods.iter().filter_map(|ware| match ware.times(1)? {
                Good::Item { id, .. } => (collected(id) > 0).then_some(Good::Item { id, count: collected(id) }),
                Good::Gold(_) => (collected(0) > 0).then_some(Good::Gold(collected(0).into())),
                _ => None,
            });
            let goods: Vec<_> = goods.collect();
            // An unknown level must not swallow the box.
            return if goods.is_empty() { Err(GameError::BrokenBox) } else { Ok(goods) };
        }
    }
    opened.into_iter().map(|(ware, n)| ware.times(n).ok_or(GameError::BrokenBox)).collect()
}

pub(super) fn item_id(tx: &Transaction, uid: i64, item_idx: i64) -> Result<i32> {
    let mut stmt = tx.prepare("SELECT item_table_id FROM items WHERE uid = ?1 AND item_idx = ?2")?;
    let id = stmt.query_row(params![uid, item_idx], |r| r.get(0)).optional()?;
    Ok(id.ok_or(GameError::NotEnoughItems)?)
}

impl NormalizedStore {
    /// Uses up `count` of an item. Names in the result are the ones that were changed.
    pub fn use_item(&self, account_id: &str, item_idx: i64, count: i32, choice: &Choice) -> Result<Changes> {
        let account = self.get_or_create_account(account_id, "Commander")?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let id = item_id(&tx, account.uid, item_idx)?;
        // Before anything is opened: this also proves that the player has them.
        let mut used = ledger::consume(&tx, account.uid, &[Good::Item { id, count }])?;
        if let Some(item_box) = item_tables().item_box(id) {
            if count > MAX_USE {
                return Err(GameError::TooManyBoxes.into());
            }
            let goods = contents(item_box, count, &choice.slots, account.faith_lv.into())?;
            let gained = ledger::grant(&tx, account.uid, &goods)?;
            used.items.extend(gained.items);
            used = Changes { items: used.items, ..gained };
        } else if item_tables().changes_name(id) {
            let (surname, name) = choice.names.as_ref().ok_or(GameError::InvalidValues)?;
            if count != 1 || (surname.is_empty() && name.is_empty()) {
                return Err(GameError::InvalidValues.into());
            }
            tx.execute(
                "UPDATE accounts SET ser_name = CASE ?1 WHEN '' THEN ser_name ELSE ?1 END,
                     nickname = CASE ?2 WHEN '' THEN nickname ELSE ?2 END, updated_at_ms = ?3 WHERE uid = ?4",
                params![surname, name, now_ms(), account.uid],
            )?;
        } else {
            return Err(GameError::NotUsable.into());
        }
        tx.commit()?;
        Ok(used)
    }

    /// Trades a background ticket for its background and returns the ticket's new count.
    pub fn unlock_lobby(&self, account_id: &str, lobby_id: i32, item_idx: i64) -> Result<ChangedItemData> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let id = item_id(&tx, uid, item_idx)?;
        if item_tables().lobby_of(id) != Some(lobby_id) {
            return Err(GameError::UnknownLobby.into());
        }
        let mut paid = ledger::consume(&tx, uid, &[Good::Item { id, count: 1 }])?;
        ledger::grant(&tx, uid, &[Good::Lobby(lobby_id)])?;
        tx.commit()?;
        Ok(paid.items.remove(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn open(s: &NormalizedStore, idx: i64, count: i32, slots: &[(i8, i8)]) -> Result<Changes> {
        s.use_item(ACC, idx, count, &Choice { slots: slots.to_vec(), names: None })
    }

    fn items(c: &Changes) -> Vec<(i32, i32, i32)> {
        c.items.iter().map(|i| (i.item_table_id, i.count, i.changed_count)).collect()
    }

    #[test]
    fn a_choice_gives_exactly_what_was_chosen() {
        let (_dir, s) = store();
        let idx = give(&s, 5031, 5);
        let got = open(&s, idx, 3, &[(1, 2), (5, 1)]).unwrap();
        assert_eq!(items(&got), [(5031, 2, -3), (4002, 2, 2), (4006, 1, 1)]);
    }

    #[test]
    fn an_impossible_choice_costs_nothing() {
        let (_dir, s) = store();
        let idx = give(&s, 5031, 200);
        for (count, slots, code) in [
            (1, &[][..], GameError::WrongChoiceCount),
            (2, &[(0, 1)][..], GameError::WrongChoiceCount),
            (1, &[(0, 2), (1, -1)][..], GameError::WrongChoiceCount),
            (1, &[(-1, 1)][..], GameError::UnknownBoxSlot),
            (1, &[(20, 1)][..], GameError::UnknownBoxSlot),
            (100, &[(0, 100)][..], GameError::TooManyBoxes),
            (0, &[][..], GameError::InvalidValues),
            (201, &[(0, 1)][..], GameError::NotEnoughItems),
        ] {
            assert_eq!(refusal(open(&s, idx, count, slots)), code, "{count} {slots:?}");
        }
        assert_eq!((count_of(&s, 5031), count_of(&s, 4001)), (200, 0));
    }

    #[test]
    fn bundles_hold_everything_and_boxes_inside_stay_closed() {
        let (_dir, s) = store();
        let idx = give(&s, 5038, 2);
        let got = open(&s, idx, 2, &[]).unwrap();
        assert_eq!(items(&got), [(5038, 0, -2), (5027, 10, 10), (5033, 10, 10), (5040, 2, 2)]);
        assert_eq!((got.wealth.changed_gold, got.wealth.gold), (1_000_000, 1_015_000));
    }

    #[test]
    fn tribute_boxes_leave_out_what_the_level_does_not_collect() {
        let (_dir, s) = store();
        let idx = give(&s, 5025, 4);
        assert_eq!(items(&open(&s, idx, 3, &[]).unwrap()), [(5025, 1, -3), (66, 54, 54)]);
        s.connect().unwrap().execute("UPDATE accounts SET faith_lv = 200", []).unwrap();
        assert_eq!(refusal(open(&s, idx, 1, &[])), GameError::BrokenBox);
        assert_eq!(count_of(&s, 5025), 1);
    }

    /// Boxes in the bag of a save from before they opened by themselves.
    fn old_stigma_boxes(s: &NormalizedStore, count: i32) -> i64 {
        let idx = give(s, 13, count);
        set(s, &format!("UPDATE items SET item_table_id = 5007 WHERE item_idx = {idx}"));
        idx
    }

    #[test]
    fn instant_boxes_open_by_themselves() {
        let (_dir, s) = store();
        let got = grant(&s, Good::Item { id: 5007, count: 3 });
        assert!(got.items.is_empty() && got.weapons.len() == 3 && count_of(&s, 5007) == 0);
        let many = s.change(ACC, |tx, uid| ledger::grant(tx, uid, &[Good::Item { id: 5007, count: i32::MAX }]));
        assert_eq!(refusal(many), GameError::InvalidValues);
    }

    #[test]
    fn stigmata_keep_their_random_options() {
        let (_dir, s) = store();
        let idx = old_stigma_boxes(&s, 250);
        let mut got = open(&s, idx, 250, &[]).unwrap().weapons;
        assert_eq!(got.len(), 250);
        assert!(got.iter().all(|w| (120011..=120014).contains(&w.inheritance_table_id)));
        assert!(got.iter().all(|w| w.random_option_id1 > 0 && w.random_option_value1 > 0 && w.random_option_id2 == 0));
        got.sort_by_key(|w| w.inheritance_idx);
        let saved: Vec<_> = s.load_account_bundle(ACC).unwrap().weapons.into_iter().map(|w| w.data).collect();
        assert_eq!(saved, got);
    }

    #[test]
    fn a_hero_who_is_already_there_becomes_material() {
        let (_dir, s) = store();
        // Line 0 is hero 47.
        let idx = give(&s, 5040, 3);
        let got = open(&s, idx, 2, &[(0, 2)]).unwrap();
        let (material, amount) = item_tables().duplicate_hero(47).unwrap();
        assert_eq!(got.heroes.iter().map(|h| h.hero_table_id).collect::<Vec<_>>(), [47]);
        assert_eq!(items(&got), [(5040, 1, -2), (material, amount, amount)]);
        let again = open(&s, idx, 1, &[(0, 1)]).unwrap();
        assert!(again.heroes.is_empty());
        assert_eq!(items(&again), [(5040, 0, -1), (material, 2 * amount, amount)]);
        let owned = s.load_account_bundle(ACC).unwrap().heroes;
        assert_eq!(owned.iter().find(|h| h.hero_table_id == 47), Some(&got.heroes[0]));
    }

    #[test]
    fn only_the_right_items_can_be_used() {
        let (_dir, s) = store();
        let (potion, ticket) = (give(&s, 911, 2), give(&s, 65, 3));
        assert_eq!(refusal(open(&s, potion, 1, &[])), GameError::NotUsable);
        assert_eq!(refusal(open(&s, 999, 1, &[])), GameError::NotEnoughItems);
        let rename = |count, surname: &str, name: &str| {
            let names = Some((surname.to_string(), name.to_string()));
            s.use_item(ACC, ticket, count, &Choice { slots: vec![], names })
        };
        assert_eq!(refusal(open(&s, ticket, 1, &[])), GameError::InvalidValues);
        assert_eq!(refusal(rename(1, "", "")), GameError::InvalidValues);
        assert_eq!(refusal(rename(2, "a", "b")), GameError::InvalidValues);
        rename(1, "", "Nova").unwrap();
        let account = s.load_account_bundle(ACC).unwrap().account;
        assert_eq!((account.ser_name.as_str(), account.nickname.as_str()), ("Local", "Nova"));
        assert_eq!((count_of(&s, 911), count_of(&s, 65)), (2, 2));
    }

    #[test]
    fn a_box_that_cannot_be_delivered_stays_closed() {
        let (_dir, s) = store();
        let stigmata = old_stigma_boxes(&s, 1001);
        assert_eq!(refusal(open(&s, stigmata, 1001, &[])), GameError::InvalidValues, "more than one request may add");
        let bundle = give(&s, 5038, 1);
        let full = i32::MAX;
        give(&s, 5027, full);
        assert_eq!(refusal(open(&s, bundle, 1, &[])), GameError::TooManyItems);
        let bag = (count_of(&s, 5007), count_of(&s, 5038), count_of(&s, 5033), count_of(&s, 5027));
        assert_eq!(bag, (1001, 1, 0, full));
        assert!(s.load_account_bundle(ACC).unwrap().weapons.is_empty());
        assert_eq!(s.current_wealth(ACC).unwrap().gold, 15_000);
    }

    #[test]
    fn a_used_up_item_leaves_the_bag_and_returns_with_its_index() {
        let (_dir, s) = store();
        let idx = give(&s, 5031, 1);
        open(&s, idx, 1, &[(0, 1)]).unwrap();
        assert!(s.load_account_bundle(ACC).unwrap().items.iter().all(|i| i.item_table_id != 5031));
        assert_eq!(refusal(open(&s, idx, 1, &[(0, 1)])), GameError::NotEnoughItems);
        assert_eq!(give(&s, 5031, 1), idx, "the client still knows the old index");
    }

    #[test]
    fn a_background_from_the_shop_keeps_the_ticket() {
        let (_dir, s) = store();
        let idx = give(&s, 9001, 1);
        s.buy_limited(ACC, 170, 1).unwrap();
        assert_eq!(refusal(s.unlock_lobby(ACC, 14, idx)), GameError::LobbyOwned);
        assert_eq!(refusal(open(&s, idx, 1, &[])), GameError::NotUsable, "tickets have their own request");
        assert_eq!(count_of(&s, 9001), 1);
    }

    #[test]
    fn a_background_ticket_works_once_and_for_its_own_background() {
        let (_dir, s) = store();
        let idx = give(&s, 9001, 2);
        assert_eq!(refusal(s.unlock_lobby(ACC, 15, idx)), GameError::UnknownLobby);
        assert_eq!(s.unlock_lobby(ACC, 14, idx).unwrap().count, 1);
        assert_eq!(refusal(s.unlock_lobby(ACC, 14, idx)), GameError::LobbyOwned);
        assert_eq!(count_of(&s, 9001), 1);
        assert_eq!(s.load_shop_state(ACC).unwrap().lobbies, [14]);
    }
}

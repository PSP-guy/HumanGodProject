//! Common traits: the store, making and taking them apart, and the six places of each hero.

use std::collections::{BTreeMap, HashSet};

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::{ChangedItemData, ChangedTraitInventoryData, HeroTraitData, TraitInventoryData};
use crate::game_error::GameError;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::growth_tables;
use crate::random;
use crate::storage::hero_ops::load_hero;
use crate::storage::item_ops::item_id;
use crate::storage::ledger::{self, Good};
use crate::storage::{word, NormalizedStore};

pub(super) const PLACES: std::ops::RangeInclusive<u8> = 1..=6;
/// Limit of the client for one kind of trait.
const MAX_STORED: i64 = 50_000;

/// Changes the points and returns the new total.
fn add_points(tx: &Transaction, uid: i64, change: i64) -> Result<i32> {
    let now: i64 = tx.query_row("SELECT trait_point FROM accounts WHERE uid = ?1", [uid], |r| r.get(0))?;
    let total = now + change;
    if total < 0 {
        return Err(GameError::NotEnoughTraitPoints.into());
    }
    if change > 0 && total > i64::from(growth_tables().values.trait_point_max) {
        return Err(GameError::TooManyTraitPoints.into());
    }
    tx.execute("UPDATE accounts SET trait_point = ?1 WHERE uid = ?2", params![total, uid])?;
    Ok(total as i32)
}

fn add_stored(tx: &Transaction, uid: i64, trait_id: u16, change: i32) -> Result<ChangedTraitInventoryData> {
    let sql = "SELECT count FROM traits WHERE uid = ?1 AND trait_id = ?2";
    let now: i64 = tx.query_row(sql, params![uid, trait_id], |r| r.get(0)).optional()?.unwrap_or(0);
    let count = now + i64::from(change);
    if count < 0 {
        return Err(GameError::NotEnoughTraits.into());
    }
    if change > 0 && count > MAX_STORED {
        return Err(GameError::WrongTraitCount.into());
    }
    tx.execute(
        "INSERT INTO traits (uid, trait_id, count) VALUES (?1, ?2, ?3)
         ON CONFLICT(uid, trait_id) DO UPDATE SET count = excluded.count",
        params![uid, trait_id, count],
    )?;
    Ok(ChangedTraitInventoryData { trait_table_id: trait_id, count: count as u16, changed_count: change })
}

/// Puts harvested traits into the store. What does not fit is lost, so a full store never blocks a harvest.
pub(super) fn store_harvest(tx: &Transaction, uid: i64, traits: &[u16]) -> Result<Vec<ChangedTraitInventoryData>> {
    let mut counts: BTreeMap<u16, i64> = BTreeMap::new();
    traits.iter().for_each(|id| *counts.entry(*id).or_default() += 1);
    let mut changed = Vec::new();
    for (id, count) in counts {
        let sql = "SELECT count FROM traits WHERE uid = ?1 AND trait_id = ?2";
        let have: i64 = tx.query_row(sql, params![uid, id], |r| r.get(0)).optional()?.unwrap_or(0);
        let fits = count.min(MAX_STORED - have);
        if fits > 0 {
            changed.push(add_stored(tx, uid, id, fits as i32)?);
        }
    }
    Ok(changed)
}

fn traits_of(tx: &Transaction, uid: i64, hero_idx: i64) -> Result<Vec<HeroTraitData>> {
    let traits = load_hero(tx, uid, hero_idx)?.hero_capability_data.and_then(|c| c.common_trait_datas);
    Ok(traits.into_iter().flatten().flatten().map(|t| *t).collect())
}

/// Removes a trait from a hero, only if it is the one the client means.
fn take_from_hero(tx: &Transaction, uid: i64, hero_idx: i64, wanted: &HeroTraitData) -> Result<()> {
    if !traits_of(tx, uid, hero_idx)?.contains(wanted) {
        return Err(GameError::TraitMissing.into());
    }
    tx.execute("DELETE FROM hero_traits WHERE hero_idx = ?1 AND pos = ?2", params![hero_idx, wanted.pos_idx])?;
    Ok(())
}

fn consume_one_of(
    tx: &Transaction,
    uid: i64,
    item_idx: i64,
    allowed: &HashSet<i32>,
    refusal: GameError,
) -> Result<ChangedItemData> {
    let id = item_id(tx, uid, item_idx)?;
    if !allowed.contains(&id) {
        return Err(refusal.into());
    }
    Ok(ledger::consume(tx, uid, &[Good::Item { id, count: 1 }])?.items.remove(0))
}

/// Traits that changed in the store, and the new points.
pub type TraitChanges = (Vec<ChangedTraitInventoryData>, i32);

impl NormalizedStore {
    pub fn stored_traits(&self, account_id: &str) -> Result<Vec<TraitInventoryData>> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let conn = self.connect()?;
        let mut stmt =
            conn.prepare("SELECT trait_id, count FROM traits WHERE uid = ?1 AND count > 0 ORDER BY trait_id")?;
        let rows =
            stmt.query_map([uid], |r| Ok(TraitInventoryData { trait_table_id: word(r, 0)?, count: word(r, 1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn use_trait_points(&self, account_id: &str, item_idx: i64, count: i32) -> Result<(ChangedItemData, i32)> {
        self.change(account_id, |tx, uid| {
            let id = item_id(tx, uid, item_idx)?;
            let value = *growth_tables().trait_point_items.get(&id).ok_or(GameError::WrongItemKind)?;
            let paid = ledger::consume(tx, uid, &[Good::Item { id, count }])?.items.remove(0);
            Ok((paid, add_points(tx, uid, i64::from(value) * i64::from(count))?))
        })
    }

    pub fn create_traits(&self, account_id: &str, rarity: u8, count: u16) -> Result<TraitChanges> {
        self.change(account_id, |tx, uid| {
            let cost = usize::from(rarity).checked_sub(1).and_then(|i| growth_tables().values.trait_cost.get(i));
            let cost = i64::from(*cost.ok_or(GameError::UnknownTrait)?);
            if count == 0 {
                return Err(GameError::WrongTraitCount.into());
            }
            let points = add_points(tx, uid, -cost * i64::from(count))?;
            let pool = growth_tables().trait_pool(rarity);
            let mut made: BTreeMap<u16, i32> = BTreeMap::new();
            for _ in 0..count {
                let drawn = random::weighted(pool.iter().map(|t| t.1)).ok_or(GameError::UnknownTrait)?;
                *made.entry(pool[drawn].0).or_default() += 1;
            }
            let made = made.into_iter().map(|(id, n)| add_stored(tx, uid, id, n)).collect::<Result<_>>()?;
            Ok((made, points))
        })
    }

    pub fn disassemble_traits(&self, account_id: &str, traits: &[(u16, u16)]) -> Result<TraitChanges> {
        self.change(account_id, |tx, uid| {
            if traits.is_empty() {
                return Err(GameError::NoTraits.into());
            }
            let mut seen = HashSet::new();
            let (mut points, mut changed) = (0, Vec::new());
            for &(id, count) in traits {
                if !seen.insert(id) {
                    return Err(GameError::RepeatedTrait.into());
                }
                if count == 0 {
                    return Err(GameError::NotEnoughTraits.into());
                }
                let rarity = growth_tables().trait_rarity(id).ok_or(GameError::UnknownTrait)?;
                let value = growth_tables().values.trait_give.get(usize::from(rarity).wrapping_sub(1));
                points += i64::from(*value.ok_or(GameError::UnknownTrait)?) * i64::from(count);
                changed.push(add_stored(tx, uid, id, -i32::from(count))?);
            }
            Ok((changed, add_points(tx, uid, points)?))
        })
    }

    /// Moves a trait between two heroes, or between a hero and the store, which is hero 0.
    /// Like in the original game, a trait of the second hero that is in the way is overwritten;
    /// from the store, the place must be empty and the move is free.
    pub fn move_trait(
        &self,
        account_id: &str,
        (from, source): (i64, HeroTraitData),
        (to, place): (i64, u8),
        item_idx: i64,
    ) -> Result<(Option<ChangedItemData>, Vec<ChangedTraitInventoryData>)> {
        self.change(account_id, |tx, uid| {
            if from == to {
                return Err(GameError::WrongTraitHeroes.into());
            }
            if growth_tables().trait_rarity(source.trait_id).is_none() {
                return Err(GameError::UnknownTrait.into());
            }
            let mut stored = Vec::new();
            if from == 0 {
                stored.push(add_stored(tx, uid, source.trait_id, -1)?);
            } else {
                take_from_hero(tx, uid, from, &source)?;
            }
            if to == 0 {
                stored.push(add_stored(tx, uid, source.trait_id, 1)?);
            } else {
                if !PLACES.contains(&place) {
                    return Err(GameError::WrongTraitPlace.into());
                }
                if load_hero(tx, uid, to)?.hero_table_id == PROTAGONIST {
                    return Err(GameError::WrongTraitTarget.into());
                }
                let there = traits_of(tx, uid, to)?;
                if there.iter().any(|t| t.trait_id == source.trait_id || (from == 0 && t.pos_idx == place)) {
                    return Err(GameError::WrongTraitTarget.into());
                }
                tx.execute(
                    "INSERT OR REPLACE INTO hero_traits (hero_idx, pos, trait_id) VALUES (?1, ?2, ?3)",
                    params![to, place, source.trait_id],
                )?;
            }
            if from == 0 {
                return Ok((None, stored));
            }
            let allowed = &growth_tables().trait_transfer_items;
            let paid = consume_one_of(tx, uid, item_idx, allowed, GameError::WrongTraitTransferItem)?;
            Ok((Some(paid), stored))
        })
    }

    pub fn delete_trait(
        &self,
        account_id: &str,
        hero_idx: i64,
        gone: &HeroTraitData,
        item_idx: i64,
    ) -> Result<ChangedItemData> {
        self.change(account_id, |tx, uid| {
            take_from_hero(tx, uid, hero_idx, gone)?;
            consume_one_of(tx, uid, item_idx, &growth_tables().trait_delete_items, GameError::WrongTraitDeleteItem)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn points(s: &NormalizedStore) -> i32 {
        s.load_account_bundle(ACC).unwrap().account.trait_point
    }

    fn stored(s: &NormalizedStore) -> Vec<(u16, u16)> {
        s.stored_traits(ACC).unwrap().iter().map(|t| (t.trait_table_id, t.count)).collect()
    }

    fn worn(s: &NormalizedStore, hero: i64) -> Vec<(u8, u16)> {
        let traits = saved_hero(s, hero).hero_capability_data.unwrap().common_trait_datas.unwrap();
        traits.iter().flatten().map(|t| (t.pos_idx, t.trait_id)).collect()
    }

    fn at(pos_idx: u8, trait_id: u16) -> HeroTraitData {
        HeroTraitData { pos_idx, trait_id }
    }

    #[test]
    fn points_become_traits_and_traits_become_points() {
        let (_dir, s) = store();
        let idx = give(&s, 504, 101);
        assert_eq!(refusal(s.use_trait_points(ACC, idx, 101)), GameError::TooManyTraitPoints);
        assert_eq!(refusal(s.use_trait_points(ACC, idx, 0)), GameError::InvalidValues);
        assert_eq!(refusal(s.use_trait_points(ACC, give(&s, 66, 1), 1)), GameError::WrongItemKind);
        assert_eq!((count_of(&s, 504), points(&s)), (101, 0));
        let (paid, total) = s.use_trait_points(ACC, idx, 100).unwrap();
        assert_eq!((paid.count, total), (1, 3_000_000));

        let (made, left) = s.create_traits(ACC, 1, 500).unwrap();
        assert_eq!((made.iter().map(|t| t.changed_count).sum::<i32>(), left), (500, 3_000_000 - 2000));
        assert!(made.iter().all(|t| growth_tables().trait_rarity(t.trait_table_id) == Some(1)));
        let all = stored(&s);
        assert_eq!(all.iter().map(|t| i32::from(t.1)).sum::<i32>(), 500);
        assert_eq!(s.disassemble_traits(ACC, &all).unwrap().1, 3_000_000 - 1000);
        assert!(stored(&s).is_empty());
    }

    #[test]
    fn impossible_trait_orders_change_nothing() {
        let (_dir, s) = store();
        for rarity in [0, 8, 255] {
            assert_eq!(refusal(s.create_traits(ACC, rarity, 1)), GameError::UnknownTrait);
        }
        assert_eq!(refusal(s.create_traits(ACC, 1, 0)), GameError::WrongTraitCount);
        assert_eq!(refusal(s.create_traits(ACC, 7, 1)), GameError::NotEnoughTraitPoints);
        let id = growth_tables().trait_pool(7)[0].0;
        set(&s, &format!("INSERT INTO traits SELECT uid, {id}, 3 FROM accounts"));
        for (order, code) in [
            (&[][..], GameError::NoTraits),
            (&[(id, 0)][..], GameError::NotEnoughTraits),
            (&[(id, 4)][..], GameError::NotEnoughTraits),
            (&[(id, 1), (id, 1)][..], GameError::RepeatedTrait),
            (&[(65001, 1)][..], GameError::UnknownTrait),
        ] {
            assert_eq!(refusal(s.disassemble_traits(ACC, order)), code);
        }
        set(&s, "UPDATE accounts SET trait_point = 2990000");
        assert_eq!(refusal(s.disassemble_traits(ACC, &[(id, 1)])), GameError::TooManyTraitPoints);
        assert_eq!((stored(&s), points(&s)), (vec![(id, 3)], 2_990_000));
    }

    #[test]
    fn traits_travel_between_the_store_and_heroes() {
        let (_dir, s) = store();
        let (one, two) = (hero(&s, 2, 1, 3), hero(&s, 3, 1, 3));
        set(&s, "DELETE FROM hero_traits");
        let (mover, remover) = (give(&s, 259, 10), give(&s, 258, 1));
        let pool = growth_tables().trait_pool(1);
        let (a, b) = (pool[0].0, pool[1].0);
        set(&s, &format!("INSERT INTO traits SELECT uid, {a}, 2 FROM accounts; INSERT INTO traits SELECT uid, {b}, 1 FROM accounts"));

        let (paid, changed) = s.move_trait(ACC, (0, at(0, a)), (one, 1), 0).unwrap();
        assert!(paid.is_none(), "the client sends no item when it takes a trait from the store");
        assert_eq!((changed[0].count, changed[0].changed_count), (1, -1));
        // The same trait twice, an occupied place, places that do not exist.
        assert_eq!(refusal(s.move_trait(ACC, (0, at(0, a)), (one, 2), mover)), GameError::WrongTraitTarget);
        assert_eq!(refusal(s.move_trait(ACC, (0, at(0, b)), (one, 1), mover)), GameError::WrongTraitTarget);
        for place in [0, 7] {
            assert_eq!(refusal(s.move_trait(ACC, (0, at(0, b)), (one, place), mover)), GameError::WrongTraitPlace);
        }
        s.move_trait(ACC, (0, at(0, b)), (two, 6), mover).unwrap();
        assert_eq!(refusal(s.move_trait(ACC, (0, at(0, b)), (one, 3), mover)), GameError::NotEnoughTraits);

        // From hero to hero: the trait in the way is overwritten.
        assert_eq!(refusal(s.move_trait(ACC, (one, at(2, a)), (two, 6), mover)), GameError::TraitMissing);
        assert_eq!(refusal(s.move_trait(ACC, (one, at(1, a)), (one, 2), mover)), GameError::WrongTraitHeroes);
        assert_eq!(refusal(s.move_trait(ACC, (one, at(1, a)), (two, 6), remover)), GameError::WrongTraitTransferItem);
        s.move_trait(ACC, (one, at(1, a)), (two, 6), mover).unwrap();
        assert_eq!((worn(&s, one), worn(&s, two)), (vec![], vec![(6, a)]));

        let (_, changed) = s.move_trait(ACC, (two, at(6, a)), (0, 0), mover).unwrap();
        assert_eq!((changed[0].count, changed[0].changed_count), (2, 1));
        s.move_trait(ACC, (0, at(0, a)), (two, 6), mover).unwrap();
        assert_eq!(refusal(s.delete_trait(ACC, two, &at(6, a), mover)), GameError::WrongTraitDeleteItem);
        assert_eq!(refusal(s.delete_trait(ACC, two, &at(6, b), remover)), GameError::TraitMissing);
        assert_eq!(s.delete_trait(ACC, two, &at(6, a), remover).unwrap().count, 0);
        assert_eq!((worn(&s, two), count_of(&s, 259), stored(&s)), (vec![], 8, vec![(a, 1)]));
    }

    #[test]
    fn without_the_item_the_trait_stays() {
        let (_dir, s) = store();
        let one = hero(&s, 2, 1, 3);
        set(&s, "DELETE FROM hero_traits");
        let mover = give(&s, 259, 1);
        let a = growth_tables().trait_pool(1)[0].0;
        set(&s, &format!("INSERT INTO traits SELECT uid, {a}, 1 FROM accounts"));
        s.move_trait(ACC, (0, at(0, a)), (one, 1), 0).unwrap();
        assert_eq!(s.move_trait(ACC, (one, at(1, a)), (0, 0), mover).unwrap().0.unwrap().count, 0);
        s.move_trait(ACC, (0, at(0, a)), (one, 1), 0).unwrap();
        assert_eq!(refusal(s.move_trait(ACC, (one, at(1, a)), (0, 0), mover)), GameError::NotEnoughItems);
        assert_eq!((worn(&s, one), stored(&s)), (vec![(1, a)], vec![]));
    }
}

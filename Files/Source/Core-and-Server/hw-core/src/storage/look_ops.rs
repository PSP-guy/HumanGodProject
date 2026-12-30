//! How heroes look: costumes, body size and accessories. Also the oil of the massage room.

use anyhow::Result;
use rusqlite::{params, Transaction};

use crate::dto::{ChangedHeroAccessoryData, ChangedItemData, HeroAccessorySlotData, HeroData};
use crate::game_error::GameError;
use crate::growth_tables::growth_tables;
use crate::storage::hero_ops::load_hero;
use crate::storage::item_ops::item_id;
use crate::storage::ledger::{self, Good};
use crate::storage::{now_ms, NormalizedStore};

const MAX_ACCESSORIES: usize = 8;
const MAX_ACCESSORY_COST: i32 = 8;
/// Highest body size of the client.
const MAX_BODY_SIZE: u8 = 6;
const OIL_MS: i64 = 300_000;

/// The costumes that the item unlocks for this hero, and the friendship it brings. `None` if it is no costume.
/// When the hero already owns every costume granted by the item, returns `Some((vec![], friendship))` so the caller
/// consumes the item and grants friendship points without replaying the unlock cutscene (matching `LocalizingText.4008`).
pub(super) fn unlock_skins(tx: &Transaction, uid: i64, hero: &HeroData, item: i32) -> Result<Option<(Vec<u16>, u16)>> {
    let skins = growth_tables().skins_of(item);
    if skins.is_empty() {
        return Ok(None);
    }
    let matching: Vec<_> = skins.into_iter().filter(|(_, skin)| skin.0 == hero.hero_table_id).collect();
    if matching.is_empty() {
        // Costume belongs to a different hero: keep the item in the bag.
        return Err(GameError::WrongHeroForItem.into());
    }
    let mut unlocked = Vec::new();
    let mut friendship = 0;
    for (id, skin) in matching {
        friendship = friendship.max(skin.3);
        let new = tx.execute(
            "INSERT OR IGNORE INTO hero_skins (uid, hero_idx, skin_table_id) VALUES (?1, ?2, ?3)",
            params![uid, hero.hero_idx, id],
        )?;
        if new > 0 {
            unlocked.push(id);
        }
    }
    Ok(Some((unlocked, friendship)))
}

/// Moves an accessory between the bag and a hero. Worn ones are not in the count of the bag.
fn add_accessory(tx: &Transaction, uid: i64, id: u16, change: i32) -> Result<ChangedHeroAccessoryData> {
    let sql = "UPDATE accessories SET count = count + ?1
               WHERE uid = ?2 AND table_id = ?3 AND count + ?1 >= 0 RETURNING count";
    let count = tx.prepare(sql)?.query_map(params![change, uid, id], |r| r.get(0))?.next();
    let count = count.transpose()?.ok_or(GameError::NoFreeAccessory)?;
    Ok(ChangedHeroAccessoryData { accessory_table_id: id, count, changed_count: change })
}

/// Puts on a costume the hero owns; 0 takes it off. Costumes without an item are free.
pub(super) fn wear_skin(tx: &Transaction, uid: i64, hero: &HeroData, skin_id: u16) -> Result<()> {
    let hero_idx = hero.hero_idx;
    if skin_id > 0 {
        let skin = growth_tables().skin(skin_id).filter(|s| s.0 == hero.hero_table_id);
        let free = skin.ok_or(GameError::InvalidValues)?.1 == 0;
        let sql = "SELECT 1 FROM hero_skins WHERE hero_idx = ?1 AND skin_table_id = ?2";
        if !free && !tx.prepare(sql)?.exists(params![hero_idx, skin_id])? {
            return Err(GameError::InvalidValues.into());
        }
    }
    tx.execute("UPDATE hero_skins SET is_equip = 0 WHERE hero_idx = ?1", [hero_idx])?;
    if skin_id > 0 {
        tx.execute(
            "INSERT INTO hero_skins (uid, hero_idx, skin_table_id, is_equip) VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(uid, hero_idx, skin_table_id) DO UPDATE SET is_equip = 1",
            params![uid, hero_idx, skin_id],
        )?;
    }
    Ok(())
}

impl NormalizedStore {
    pub fn equip_skin(&self, account_id: &str, hero_idx: i64, skin_id: u16) -> Result<()> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            wear_skin(tx, uid, &hero, skin_id)
        })
    }

    pub fn change_body_size(&self, account_id: &str, hero_idx: i64, skin_id: u16, size: u8) -> Result<()> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            let skin = growth_tables().skin(skin_id).filter(|s| s.0 == hero.hero_table_id && s.2);
            skin.ok_or(GameError::BodySizeFixed)?;
            if size > MAX_BODY_SIZE {
                return Err(GameError::WrongBodySize.into());
            }
            tx.execute("UPDATE heroes SET body_size = ?1 WHERE hero_idx = ?2", params![size, hero_idx])?;
            Ok(())
        })
    }

    /// Fills one accessory slot, or empties it with table id 0. Returns what changed in the bag.
    pub fn wear_accessory(
        &self,
        account_id: &str,
        hero_idx: i64,
        mut slot: HeroAccessorySlotData,
    ) -> Result<(HeroData, HeroAccessorySlotData, Vec<ChangedHeroAccessoryData>)> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            if !growth_tables().hero(hero.hero_table_id).is_some_and(|g| g.accessories) {
                return Err(GameError::HeroWithoutAccessories.into());
            }
            if usize::from(slot.slot_idx) >= MAX_ACCESSORIES {
                return Err(GameError::TooManyAccessories.into());
            }
            let worn = hero.hero_accessory_slot_datas.iter().flatten().flatten();
            let (old, others): (Vec<_>, Vec<_>) = worn.partition(|w| w.slot_idx == slot.slot_idx);
            let mut changed = Vec::new();
            let before = old.first().map_or(0, |w| w.accessory_table_id);
            let after = slot.accessory_table_id;
            if before != after {
                if before > 0 {
                    changed.push(add_accessory(tx, uid, before, 1)?);
                }
                if after > 0 {
                    changed.push(add_accessory(tx, uid, after, -1)?);
                }
            }
            tx.execute(
                "DELETE FROM hero_accessories WHERE hero_idx = ?1 AND slot = ?2",
                params![hero_idx, slot.slot_idx],
            )?;
            if after > 0 {
                let row = growth_tables().accessory(after).ok_or(GameError::WrongAccessory)?;
                if !row.bones.contains(&slot.born_type) {
                    return Err(GameError::WrongAccessory.into());
                }
                let cost = |id| growth_tables().accessory(id).map_or(0, |a| a.cost);
                if row.cost + others.iter().map(|w| cost(w.accessory_table_id)).sum::<i32>() > MAX_ACCESSORY_COST {
                    return Err(GameError::AccessoryCost.into());
                }
                let position = [&mut slot.position_x, &mut slot.position_y, &mut slot.position_z];
                for (axis, value) in position.into_iter().enumerate() {
                    *value = i32::from(*value).clamp(row.position[0][axis], row.position[1][axis]) as i16;
                }
                let size = [&mut slot.size_x, &mut slot.size_y, &mut slot.size_z];
                for (axis, value) in size.into_iter().enumerate() {
                    *value = i32::from(*value).clamp(row.scale[0][axis], row.scale[1][axis]) as u16;
                }
                tx.execute(
                    "INSERT INTO hero_accessories (hero_idx, slot, table_id, bone, px, py, pz, rx, ry, rz, sx, sy, sz)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        hero_idx,
                        slot.slot_idx,
                        after,
                        slot.born_type,
                        slot.position_x,
                        slot.position_y,
                        slot.position_z,
                        slot.rotation_x,
                        slot.rotation_y,
                        slot.rotation_z,
                        slot.size_x,
                        slot.size_y,
                        slot.size_z
                    ],
                )?;
            }
            Ok((hero, slot, changed))
        })
    }

    /// Oil works for five minutes on one hero, the last one, as in the client. Returns the hero's table id and when it was used.
    pub fn use_oil(&self, account_id: &str, hero_idx: i64, item_idx: i64) -> Result<(i32, i64, ChangedItemData)> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            let id = item_id(tx, uid, item_idx)?;
            if id != growth_tables().values.oil_item {
                return Err(GameError::WrongItemKind.into());
            }
            if !growth_tables().secret_rooms(hero.hero_table_id, hero.friendship_lv)[0] {
                return Err(GameError::OilNeedsFriendship.into());
            }
            let hero = hero.hero_table_id;
            let now = now_ms();
            let sql = "SELECT oil_hero_id, oil_at_ms FROM accounts WHERE uid = ?1";
            let (last_hero, since): (i32, i64) = tx.query_row(sql, [uid], |r| Ok((r.get(0)?, r.get(1)?)))?;
            // A time in the future comes from a clock that was set back and must not block the player.
            if last_hero == hero && (since..since + OIL_MS).contains(&now) {
                return Err(GameError::OilActive.into());
            }
            let paid = ledger::consume(tx, uid, &[Good::Item { id, count: 1 }])?.items.remove(0);
            tx.execute("UPDATE accounts SET oil_hero_id = ?1, oil_at_ms = ?2 WHERE uid = ?3", params![hero, now, uid])?;
            Ok((hero, now, paid))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn slot(slot_idx: u8, accessory_table_id: u16) -> HeroAccessorySlotData {
        HeroAccessorySlotData { slot_idx, accessory_table_id, born_type: 1, size_x: 1000, ..Default::default() }
    }

    fn free(s: &NormalizedStore, id: u16) -> i32 {
        s.accessories(ACC).unwrap().iter().find(|a| a.accessory_table_id == id).map_or(0, |a| a.count)
    }

    #[test]
    fn an_accessory_is_either_worn_or_in_the_bag() {
        let (_dir, s) = store();
        let (one, two) = (hero(&s, 2, 1, 3), hero(&s, 3, 1, 3));
        grant(&s, Good::Accessory { id: 1000, count: 1 });
        grant(&s, Good::Accessory { id: 1013, count: 1 });
        let (_, saved, changed) = s.wear_accessory(ACC, one, slot(0, 1000)).unwrap();
        assert_eq!((changed[0].count, changed[0].changed_count), (0, -1));
        assert_eq!((saved.size_x, saved.size_y), (1000, 100), "sizes stay within the table");
        assert_eq!(saved_hero(&s, one).hero_accessory_slot_datas.unwrap(), [Some(Box::new(saved))]);
        assert_eq!(refusal(s.wear_accessory(ACC, two, slot(0, 1000))), GameError::NoFreeAccessory);
        // Moving it around does not need another one.
        assert!(s
            .wear_accessory(ACC, one, HeroAccessorySlotData { position_x: 5, ..slot(0, 1000) })
            .unwrap()
            .2
            .is_empty());
        let swapped = s.wear_accessory(ACC, one, slot(0, 1013)).unwrap().2;
        assert_eq!(swapped.iter().map(|c| (c.accessory_table_id, c.count)).collect::<Vec<_>>(), [(1000, 1), (1013, 0)]);
        s.wear_accessory(ACC, one, slot(0, 0)).unwrap();
        assert_eq!((free(&s, 1000), free(&s, 1013)), (1, 1));
        assert!(saved_hero(&s, one).hero_accessory_slot_datas.unwrap().is_empty());
    }

    #[test]
    fn accessories_have_limits() {
        let (_dir, s) = store();
        let h = hero(&s, 2, 1, 3);
        grant(&s, Good::Accessory { id: 2008, count: 9 });
        for i in 0..4 {
            s.wear_accessory(ACC, h, slot(i, 2008)).unwrap();
        }
        assert_eq!(refusal(s.wear_accessory(ACC, h, slot(4, 2008))), GameError::AccessoryCost);
        assert_eq!(refusal(s.wear_accessory(ACC, h, slot(8, 2008))), GameError::TooManyAccessories);
        assert_eq!(
            refusal(s.wear_accessory(ACC, h, HeroAccessorySlotData { born_type: 99, ..slot(0, 2008) })),
            GameError::WrongAccessory
        );
        assert_eq!(refusal(s.wear_accessory(ACC, h, slot(0, 9))), GameError::NoFreeAccessory);
        assert_eq!(refusal(s.wear_accessory(ACC, 999, slot(0, 2008))), GameError::UnknownHero);
        let bare = (2..77).find(|id| growth_tables().hero(*id).is_some_and(|g| !g.accessories)).unwrap();
        let bare = hero(&s, bare, 1, 3);
        assert_eq!(refusal(s.wear_accessory(ACC, bare, slot(0, 2008))), GameError::HeroWithoutAccessories);
        assert_eq!(free(&s, 2008), 5);
    }

    #[test]
    fn a_costume_must_be_owned_by_the_right_hero() {
        let (_dir, s) = store();
        let (two, three) = (hero(&s, 2, 1, 3), hero(&s, 3, 1, 3));
        // Costume 66 belongs to hero 3 and comes from item 2019.
        assert_eq!(refusal(s.equip_skin(ACC, three, 66)), GameError::InvalidValues);
        let gift = give(&s, 2019, 3);
        set(&s, "UPDATE heroes SET friendship_lv = 1");
        assert_eq!(refusal(s.present_item_to_hero(ACC, two, gift, 1)), GameError::WrongHeroForItem);
        assert_eq!(refusal(s.present_item_to_hero(ACC, three, gift, 2)), GameError::InvalidValues);
        let (paid, score, skins) = s.present_item_to_hero(ACC, three, gift, 1).unwrap();
        assert_eq!((paid.count, score, skins), (2, 100, vec![66]));
        // Already owned costume: consumes item, grants +100 friendship, returns empty newly-unlocked skin list.
        let (paid, score, skins) = s.present_item_to_hero(ACC, three, gift, 1).unwrap();
        assert_eq!((paid.count, score, skins), (1, 200, vec![]));
        assert_eq!(count_of(&s, 2019), 1);
        // At max friendship, duplicate costume is still consumed without raising score past the cap (`LocalizingText.4008`).
        set(&s, "UPDATE heroes SET friendship_lv = 5, friendship_score = 2000");
        let (paid, score, skins) = s.present_item_to_hero(ACC, three, gift, 1).unwrap();
        assert_eq!((paid.count, score, skins), (0, 2000, vec![]));
        assert_eq!(count_of(&s, 2019), 0);
        s.equip_skin(ACC, three, 66).unwrap();
        assert_eq!(refusal(s.equip_skin(ACC, two, 66)), GameError::InvalidValues);
        let worn =
            |s: &NormalizedStore| s.load_account_bundle(ACC).unwrap().skins.iter().filter(|k| k.is_equip > 0).count();
        assert_eq!(worn(&s), 1);
        s.equip_skin(ACC, three, 0).unwrap();
        assert_eq!(worn(&s), 0);
    }

    #[test]
    fn presents_count_like_in_the_client() {
        let (_dir, s) = store();
        // Hero 4 loves 4003 (+20) and likes 4015 (+10).
        let (four, six) = (hero(&s, 4, 1, 3), hero(&s, 6, 1, 3));
        let tables = growth_tables();
        let plain = tables.gift_value(6, 4003).unwrap();
        assert_eq!(tables.gift_value(4, 4003), Some(plain + 20));
        assert_eq!(tables.gift_value(4, 4015), tables.gift_value(6, 4015).map(|v| v + 10));
        let gift = give(&s, 4003, 900);
        let bond = |idx| (saved_hero(&s, idx).friendship_lv, saved_hero(&s, idx).friendship_score);
        // Official client allows gifting at Lv0 and overflowing past Lv1 cap (200) up to overall max (2000),
        // while keeping friendship_lv gated by friendship events.
        let one_gift = plain as u16 + 20;
        assert_eq!(s.present_item_to_hero(ACC, four, gift, 1).unwrap().1, one_gift);
        assert_eq!(bond(four), (0, one_gift));
        set(&s, "UPDATE heroes SET friendship_lv = 1, friendship_score = 0");
        assert_eq!(s.present_item_to_hero(ACC, four, gift, 1).unwrap().1, one_gift);
        assert_eq!(s.present_item_to_hero(ACC, four, gift, 100).unwrap().1, 2000);
        assert_eq!(bond(four), (1, 2000));
        assert_eq!(refusal(s.present_item_to_hero(ACC, four, gift, 1)), GameError::FriendshipFull);
        // Hero 6 has no friendship at all.
        assert_eq!(refusal(s.present_item_to_hero(ACC, six, gift, 1)), GameError::FriendshipFull);
        // Out-of-range levels/scores are clamped against [level_start, overall_max], preserving valid overflow points.
        set(&s, "UPDATE heroes SET friendship_lv = 10, friendship_score = 0");
        assert_eq!(bond(four), (5, 2000));
        set(&s, "UPDATE heroes SET friendship_lv = 2, friendship_score = 1500");
        assert_eq!(bond(four), (2, 1500));
        set(&s, "UPDATE heroes SET friendship_lv = 2, friendship_score = 5000");
        assert_eq!(bond(four), (2, 2000));
        assert_eq!(refusal(s.present_item_to_hero(ACC, four, give(&s, 1002, 1), 1)), GameError::WrongItemKind);
    }

    #[test]
    fn body_size_needs_a_costume_that_allows_it() {
        let (_dir, s) = store();
        let (id, hero_id) = (1..=u16::MAX)
            .find_map(|id| growth_tables().skin(id).filter(|k| k.2 && k.0 > 1).map(|k| (id, k.0)))
            .unwrap();
        let h = hero(&s, hero_id, 1, 1);
        s.change_body_size(ACC, h, id, 3).unwrap();
        assert_eq!(refusal(s.change_body_size(ACC, h, id, 7)), GameError::WrongBodySize);
        assert_eq!(refusal(s.change_body_size(ACC, h, 66, 2)), GameError::BodySizeFixed);
        assert_eq!(saved_hero(&s, h).body_size, 3);
    }

    #[test]
    fn oil_works_for_five_minutes_on_one_hero() {
        let (_dir, s) = store();
        let (h, other) = (hero(&s, 10, 1, 3), hero(&s, 7, 1, 3));
        let oil = give(&s, 257, 4);
        set(&s, "UPDATE heroes SET friendship_lv = 1");
        assert_eq!(refusal(s.use_oil(ACC, h, oil)), GameError::OilNeedsFriendship);
        set(&s, "UPDATE heroes SET friendship_lv = 2");
        assert_eq!(refusal(s.use_oil(ACC, h, give(&s, 66, 1))), GameError::WrongItemKind);
        assert_eq!(s.use_oil(ACC, h, oil).unwrap().0, 10);
        assert_eq!(refusal(s.use_oil(ACC, h, oil)), GameError::OilActive);
        assert_eq!(s.use_oil(ACC, other, oil).unwrap().0, 7);
        s.use_oil(ACC, h, oil).unwrap();
        assert_eq!(refusal(s.use_oil(ACC, h, oil)), GameError::OilActive);
        assert_eq!(count_of(&s, 257), 1);
        give(&s, 257, 1);
        set(&s, "UPDATE accounts SET oil_at_ms = oil_at_ms - 300001");
        s.use_oil(ACC, h, oil).unwrap();
        set(&s, "UPDATE accounts SET oil_at_ms = oil_at_ms + 86400000");
        assert_eq!(s.use_oil(ACC, h, oil).unwrap().2.count, 0);
    }
}

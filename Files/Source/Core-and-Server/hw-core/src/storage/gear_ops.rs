//! Weapons and stigmata: wearing, locking, upgrading, new options and taking apart.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};

use crate::dto::{ChangedItemData, HeroData, InheritanceChangeEquipData, InheritanceData};
use crate::game_error::GameError;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::{growth_tables, GearRow};
use crate::item_tables::item_tables;
use crate::storage::growth_ops::{enough, offered};
use crate::storage::hero_ops::load_hero;
use crate::storage::item_ops::item_id;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::{byte, word, NormalizedStore, OwnedWeapon};

/// Slots of the protocol. A stigma of place 1 to 4 goes into slot 2 to 5.
pub const WEAPON: u8 = 1;
pub const WEAPON_SKIN: u8 = 6;

/// All equipment of the account, or only the piece with index `only`. The protagonist wears what is in a party.
pub(super) fn load_gear(conn: &Connection, uid: i64, only: Option<i64>) -> Result<Vec<OwnedWeapon>> {
    let mut stmt = conn.prepare(
        "SELECT inheritance_idx, table_id,
                CASE WHEN p.slot IS NULL THEN equip_hero_idx
                     ELSE (SELECT hero_idx FROM heroes h WHERE h.uid = i.uid AND hero_table_id = ?3) END,
                IFNULL(p.slot + 2, equip_slot), lv, exp, skill_lv, is_lock, option1_id,
                option1_value, option2_id, option2_value, option3_id, option3_value, option_slot
         FROM inheritances i
         LEFT JOIN (SELECT DISTINCT inheritance_idx, slot FROM party_gear WHERE uid = ?1) p USING (inheritance_idx)
         WHERE uid = ?1 AND (?2 IS NULL OR inheritance_idx = ?2) ORDER BY inheritance_idx",
    )?;
    let gear = stmt.query_map(params![uid, only, PROTAGONIST], |r| {
        let data = InheritanceData {
            inheritance_idx: r.get(0)?,
            inheritance_table_id: r.get(1)?,
            equip_slot: byte(r, 3)?,
            lv: byte(r, 4)?,
            exp: word(r, 5)?,
            skill_lv: byte(r, 6)?,
            is_lock: byte(r, 7)?,
            random_option_id1: word(r, 8)?,
            random_option_value1: word(r, 9)?,
            random_option_id2: word(r, 10)?,
            random_option_value2: word(r, 11)?,
            random_option_id3: word(r, 12)?,
            random_option_value3: word(r, 13)?,
            selected_random_option_slot: byte(r, 14)?,
        };
        Ok(OwnedWeapon { data, hero_idx: r.get(2)? })
    })?;
    Ok(gear.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn owned_gear(tx: &Transaction, uid: i64, idx: i64) -> Result<(OwnedWeapon, &'static GearRow)> {
    let gear = load_gear(tx, uid, Some(idx))?.pop().ok_or(GameError::UnknownGear)?;
    let row = growth_tables().gear(gear.data.inheritance_table_id).ok_or(GameError::UnknownGear)?;
    Ok((gear, row))
}

/// Whether the protagonist wears this in some party.
fn in_party(tx: &Transaction, idx: i64) -> Result<bool> {
    Ok(tx.prepare_cached("SELECT 1 FROM party_gear WHERE inheritance_idx = ?1")?.exists([idx])?)
}

/// Refuses equipment that would be missed.
fn expendable(gear: &OwnedWeapon) -> Result<(), GameError> {
    if gear.data.is_lock != 0 {
        return Err(GameError::GearLocked);
    }
    if gear.hero_idx != 0 {
        return Err(GameError::GearWorn);
    }
    Ok(())
}

/// Takes a piece out of the save unless it would be missed.
pub(super) fn discard(tx: &Transaction, uid: i64, idx: i64) -> Result<(OwnedWeapon, &'static GearRow)> {
    let (gear, row) = owned_gear(tx, uid, idx)?;
    expendable(&gear)?;
    tx.execute("DELETE FROM inheritances WHERE inheritance_idx = ?1", [idx])?;
    Ok((gear, row))
}

/// Weapons that the class of the hero cannot carry go back into the bag.
pub(super) fn take_off_unfit(tx: &Transaction, uid: i64, hero_idx: i64) -> Result<()> {
    let hero = load_hero(tx, uid, hero_idx)?;
    for gear in load_gear(tx, uid, None)?.iter().filter(|g| g.hero_idx == hero_idx) {
        let row = growth_tables().gear(gear.data.inheritance_table_id);
        if row.is_some_and(|row| row.is_weapon() && check_fit(&hero, row, gear.data.equip_slot).is_err()) {
            tx.execute(
                "UPDATE inheritances SET equip_hero_idx = 0, equip_slot = 0 WHERE inheritance_idx = ?1",
                [gear.data.inheritance_idx],
            )?;
        }
    }
    Ok(())
}

/// Whether the hero can wear this in the slot.
fn check_fit(hero: &HeroData, gear: &GearRow, slot: u8) -> Result<(), GameError> {
    if !(WEAPON..=WEAPON_SKIN).contains(&slot) {
        return Err(GameError::WrongGearSlot);
    }
    if !gear.is_weapon() {
        return if slot == gear.sub + 1 { Ok(()) } else { Err(GameError::GearDoesNotFit) };
    }
    let class = hero.selected_class_types.iter().flatten().rfind(|c| **c > 0);
    let weapon = class.and_then(|c| growth_tables().classes.get(c)).map(|c| c.weapon);
    if weapon != Some(gear.sub) || !matches!(slot, WEAPON | WEAPON_SKIN) {
        return Err(GameError::GearDoesNotFit);
    }
    let worn = hero.hero_capability_data.iter().flat_map(|c| &c.equip_inheritance_datas).flatten().flatten();
    if slot == WEAPON_SKIN && !worn.into_iter().any(|e| e.equip_slot == WEAPON_SKIN) {
        return Err(GameError::SkinSlotClosed);
    }
    Ok(())
}

/// A rolled option that waits for the decision of the player: equipment, stat and value.
/// It is void when the equipment is gone.
fn pending_option(tx: &Transaction, uid: i64) -> Result<Option<(i64, u16, u16)>> {
    let found = tx.query_row(
        "SELECT new_option_gear, new_option_id, new_option_value,
                EXISTS (SELECT 1 FROM inheritances i WHERE i.uid = a.uid AND i.inheritance_idx = new_option_gear)
         FROM accounts a WHERE uid = ?1",
        [uid],
        |r| Ok(r.get::<_, bool>(3)?.then_some((r.get(0)?, word(r, 1)?, word(r, 2)?))),
    )?;
    Ok(found)
}

/// What the player sees after a decision about a new option.
#[derive(Debug, PartialEq, Eq)]
pub struct OptionResult {
    pub inheritance_idx: i64,
    pub slot: u8,
    pub stat: u16,
    pub value: u16,
}

impl NormalizedStore {
    /// Puts equipment on a hero, or empties a slot with equipment 0; all or nothing. Something that another
    /// hero wears moves over. The answer also names what had to leave a slot.
    pub fn equip_gear(
        &self,
        account_id: &str,
        hero_idx: i64,
        orders: &[(i64, u8)],
    ) -> Result<Vec<InheritanceChangeEquipData>> {
        self.change(account_id, |tx, uid| {
            if orders.is_empty() {
                return Err(GameError::NoGear.into());
            }
            let hero = load_hero(tx, uid, hero_idx)?;
            if hero.hero_table_id == PROTAGONIST {
                return Err(GameError::ProtagonistGear.into());
            }
            let mut changed: Vec<InheritanceChangeEquipData> = Vec::new();
            for &(idx, slot) in orders {
                if idx != 0 {
                    let (gear, row) = owned_gear(tx, uid, idx)?;
                    if gear.hero_idx != 0 && in_party(tx, idx)? {
                        return Err(GameError::GearWorn.into());
                    }
                    check_fit(&hero, row, slot)?;
                }
                let before = changed.len();
                let mut stmt = tx.prepare_cached(
                    "UPDATE inheritances SET equip_hero_idx = 0, equip_slot = 0
                     WHERE uid = ?1 AND equip_hero_idx = ?2 AND equip_slot = ?3 AND inheritance_idx <> ?4
                     RETURNING inheritance_idx",
                )?;
                for old in stmt.query_map(params![uid, hero_idx, slot, idx], |r| r.get(0))? {
                    changed.push(InheritanceChangeEquipData { inheritance_idx: old?, equip_slot: 0 });
                }
                if idx == 0 {
                    if changed.len() == before {
                        return Err(GameError::GearNotWorn.into());
                    }
                    continue;
                }
                tx.execute(
                    "UPDATE inheritances SET equip_hero_idx = ?1, equip_slot = ?2 WHERE inheritance_idx = ?3",
                    params![hero_idx, slot, idx],
                )?;
                changed.push(InheritanceChangeEquipData { inheritance_idx: idx, equip_slot: slot });
            }
            Ok(changed)
        })
    }

    /// Repeating the same state is fine, so a client that is behind cannot get stuck.
    pub fn set_gear_lock(&self, account_id: &str, idx: i64, lock: bool) -> Result<()> {
        self.change(account_id, |tx, uid| {
            let sql = "UPDATE inheritances SET is_lock = ?1 WHERE uid = ?2 AND inheritance_idx = ?3";
            if tx.execute(sql, params![lock, uid, idx])? == 0 {
                return Err(GameError::UnknownGear.into());
            }
            Ok(())
        })
    }

    /// Spends experience items or one ticket. Items that would be wasted stay in the bag.
    pub fn upgrade_gear(&self, account_id: &str, idx: i64, items: &[(i64, i32)]) -> Result<(InheritanceData, Changes)> {
        self.change(account_id, |tx, uid| {
            let tables = growth_tables();
            let (OwnedWeapon { mut data, .. }, row) = owned_gear(tx, uid, idx)?;
            let offers = offered(tx, uid, items)?;
            if data.lv >= row.max_lv {
                return Err(GameError::GearMaxLevel.into());
            }
            let mut price = Vec::new();
            if let Some((&id, &(grade, lv))) = offers.keys().find_map(|id| tables.weapon_tickets.get_key_value(id)) {
                if offers.len() > 1 || offers[&id] != 1 || !row.is_weapon() {
                    return Err(GameError::WrongGearMaterial.into());
                }
                if grade != row.grade {
                    return Err(GameError::TicketGrade.into());
                }
                let lv = lv.min(row.max_lv);
                if data.lv >= lv {
                    return Err(GameError::TicketLevelReached.into());
                }
                (data.lv, data.exp) = (lv, 0);
                price.push(Good::Item { id, count: 1 });
            } else {
                let mut spent = 0;
                let mut fits = false;
                for (&id, &count) in &offers {
                    let (value, max) = if row.is_weapon() {
                        let &(value, from, to) =
                            tables.weapon_exp_items.get(&id).ok_or(GameError::WrongGearMaterial)?;
                        if !(from..=to).contains(&data.lv) {
                            continue;
                        }
                        (value, row.max_lv.min(to + 1))
                    } else {
                        (*tables.stigma_exp_items.get(&id).ok_or(GameError::WrongGearMaterial)?, row.max_lv)
                    };
                    fits = true;
                    let count = enough(tables.gear_need(row, data.lv, data.exp, max), value, count);
                    if count > 0 {
                        let exp = value * i64::from(count);
                        (data.lv, data.exp) = tables.raise_gear(row, data.lv, exp + i64::from(data.exp), max);
                        spent += exp;
                        price.push(Good::Item { id, count });
                    }
                }
                if !fits {
                    return Err(GameError::WrongGearLevel.into());
                }
                let rate = if row.is_weapon() { tables.values.weapon_exp_gold } else { tables.values.stigma_exp_gold };
                if spent > 0 {
                    price.push(Good::Gold(spent * rate));
                }
            }
            let changes = ledger::consume(tx, uid, &price)?;
            tx.execute(
                "UPDATE inheritances SET lv = ?1, exp = ?2 WHERE inheritance_idx = ?3",
                params![data.lv, data.exp, idx],
            )?;
            Ok((data, changes))
        })
    }

    /// Raises the skill of a weapon by using up another one of the same kind. Returns the new level.
    pub fn upgrade_gear_skill(&self, account_id: &str, idx: i64, material_idx: i64) -> Result<u8> {
        self.change(account_id, |tx, uid| {
            let (weapon, row) = owned_gear(tx, uid, idx)?;
            let (material, _) = owned_gear(tx, uid, material_idx)?;
            if !row.skill {
                return Err(GameError::WeaponWithoutSkill.into());
            }
            if idx == material_idx || material.data.inheritance_table_id != weapon.data.inheritance_table_id {
                return Err(GameError::WrongGearMaterial.into());
            }
            expendable(&material)?;
            if weapon.data.skill_lv >= growth_tables().values.max_weapon_skill {
                return Err(GameError::GearMaxLevel.into());
            }
            let lv = weapon.data.skill_lv.max(1) + 1;
            tx.execute("DELETE FROM inheritances WHERE inheritance_idx = ?1", [material_idx])?;
            tx.execute("UPDATE inheritances SET skill_lv = ?1 WHERE inheritance_idx = ?2", params![lv, idx])?;
            Ok(lv)
        })
    }

    /// Rolls one option of a stigma again. From then on only this option can be rolled, and the old one
    /// stays until the player decides.
    pub fn reroll_option(
        &self,
        account_id: &str,
        idx: i64,
        slot: u8,
        item_idx: i64,
    ) -> Result<(ChangedItemData, OptionResult)> {
        self.change(account_id, |tx, uid| {
            let (gear, _) = owned_gear(tx, uid, idx)?;
            let data = &gear.data;
            let options = [data.random_option_id1, data.random_option_id2, data.random_option_id3];
            let filled = usize::from(slot).checked_sub(1).and_then(|i| options.get(i)).is_some_and(|stat| *stat > 0);
            if !filled || ![0, slot].contains(&data.selected_random_option_slot) {
                return Err(GameError::WrongOptionSlot.into());
            }
            if pending_option(tx, uid)?.is_some() {
                return Err(GameError::RerollPending.into());
            }
            let id = item_id(tx, uid, item_idx)?;
            if id != growth_tables().values.reroll_item {
                return Err(GameError::WrongRerollItem.into());
            }
            let paid = ledger::consume(tx, uid, &[Good::Item { id, count: 1 }])?.items.remove(0);
            let mut others = options.to_vec();
            others.remove(usize::from(slot) - 1);
            let (stat, value) = item_tables().roll_option(data.inheritance_table_id, &others);
            tx.execute("UPDATE inheritances SET option_slot = ?1 WHERE inheritance_idx = ?2", params![slot, idx])?;
            tx.execute(
                "UPDATE accounts SET new_option_gear = ?1, new_option_id = ?2, new_option_value = ?3 WHERE uid = ?4",
                params![idx, stat, value, uid],
            )?;
            Ok((paid, OptionResult { inheritance_idx: idx, slot, stat, value }))
        })
    }

    /// Takes or drops the rolled option and returns the option the stigma has afterwards.
    pub fn decide_option(&self, account_id: &str, take: bool) -> Result<OptionResult> {
        self.change(account_id, |tx, uid| {
            let (idx, stat, value) = pending_option(tx, uid)?.ok_or(GameError::NoRerolledOption)?;
            let slot = owned_gear(tx, uid, idx)?.0.data.selected_random_option_slot;
            if !(1..=3).contains(&slot) {
                return Err(GameError::WrongOptionSlot.into());
            }
            if take {
                let sql = format!(
                    "UPDATE inheritances SET option{slot}_id = ?1, option{slot}_value = ?2 WHERE inheritance_idx = ?3"
                );
                tx.execute(&sql, params![stat, value, idx])?;
            }
            tx.execute(
                "UPDATE accounts SET new_option_gear = 0, new_option_id = 0, new_option_value = 0 WHERE uid = ?1",
                [uid],
            )?;
            let sql =
                format!("SELECT option{slot}_id, option{slot}_value FROM inheritances WHERE inheritance_idx = ?1");
            let (stat, value) = tx.query_row(&sql, [idx], |r| Ok((word(r, 0)?, word(r, 1)?)))?;
            Ok(OptionResult { inheritance_idx: idx, slot, stat, value })
        })
    }

    /// Turns equipment into materials, all or nothing. Returns the pieces that are gone.
    pub fn disassemble_gear(&self, account_id: &str, idxs: &[i64]) -> Result<(Vec<i64>, Changes)> {
        self.change(account_id, |tx, uid| {
            let mut seen = HashSet::new();
            let gone: Vec<i64> = idxs.iter().copied().filter(|idx| seen.insert(*idx)).collect();
            if gone.is_empty() {
                return Err(GameError::NoGear.into());
            }
            if gone.len() > growth_tables().values.max_disassemble {
                return Err(GameError::InvalidValues.into());
            }
            let mut parts = Vec::new();
            for idx in &gone {
                let (gear, row) = discard(tx, uid, *idx)?;
                let items = growth_tables().disassemble(row, gear.data.lv, gear.data.exp);
                parts.extend(items.into_iter().map(|(id, count)| Good::Item { id, count }));
            }
            Ok((gone, ledger::grant(tx, uid, &parts)?))
        })
    }

    /// Opens the weapon skin slot of a hero with a ticket, or with crystals when `item_idx` is 0.
    pub fn open_skin_slot(&self, account_id: &str, hero_idx: i64, item_idx: i64) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            if load_hero(tx, uid, hero_idx)?.hero_table_id == PROTAGONIST {
                return Err(GameError::NoSkinSlot.into());
            }
            let sql = "UPDATE heroes SET weapon_skin_slot = 1 WHERE hero_idx = ?1 AND weapon_skin_slot = 0";
            if tx.execute(sql, [hero_idx])? == 0 {
                return Err(GameError::SkinSlotOpen.into());
            }
            let values = &growth_tables().values;
            if item_idx <= 0 {
                return ledger::consume_crystals(tx, uid, values.skin_slot_price);
            }
            let id = item_id(tx, uid, item_idx)?;
            if id != values.skin_slot_ticket {
                return Err(GameError::WrongSkinSlotItem.into());
            }
            ledger::consume(tx, uid, &[Good::Item { id, count: 1 }])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn saved(s: &NormalizedStore, idx: i64) -> OwnedWeapon {
        s.load_account_bundle(ACC).unwrap().weapons.into_iter().find(|w| w.data.inheritance_idx == idx).unwrap()
    }

    /// Two weapons of hero 2 and one that does not fit.
    fn armory(s: &NormalizedStore) -> (i64, i64, i64, i64) {
        let t = growth_tables();
        let h = hero(s, 2, 1, 3);
        let kind = t.classes[&saved_hero(s, h).selected_class_types.unwrap()[0]].weapon;
        let other = if kind == 10 { 11 } else { 10 };
        (h, weapon(s, t.weapon_for(kind)), weapon(s, t.weapon_for(kind)), weapon(s, t.weapon_for(other)))
    }

    fn worn(s: &NormalizedStore, hero: i64) -> Vec<(u8, i64)> {
        let worn = saved_hero(s, hero).hero_capability_data.unwrap().equip_inheritance_datas.unwrap();
        worn.iter().flatten().map(|w| (w.equip_slot, w.inheritance_idx)).collect()
    }

    fn pairs(changed: Vec<InheritanceChangeEquipData>) -> Vec<(i64, u8)> {
        changed.iter().map(|c| (c.inheritance_idx, c.equip_slot)).collect()
    }

    #[test]
    fn equipment_goes_only_where_it_fits() {
        let (_dir, s) = store();
        let (h, one, two, wrong) = armory(&s);
        let brooch = weapon(&s, 120011);
        let place = growth_tables().gear(120011).unwrap().sub + 1;
        assert_eq!(pairs(s.equip_gear(ACC, h, &[(one, 1), (brooch, place)]).unwrap()), [(one, 1), (brooch, place)]);
        assert_eq!(worn(&s, h), [(1, one), (place, brooch)]);
        for (order, code) in [
            (&[][..], GameError::NoGear),
            (&[(two, 0)][..], GameError::WrongGearSlot),
            (&[(0, 0)][..], GameError::GearNotWorn),
            (&[(0, 1), (0, 1)][..], GameError::GearNotWorn),
            (&[(two, 7)][..], GameError::WrongGearSlot),
            (&[(two, 2)][..], GameError::GearDoesNotFit),
            (&[(wrong, 1)][..], GameError::GearDoesNotFit),
            (&[(brooch, 1)][..], GameError::GearDoesNotFit),
            (&[(two, 6)][..], GameError::SkinSlotClosed),
            (&[(two, 1), (999, 1)][..], GameError::UnknownGear),
        ] {
            assert_eq!(refusal(s.equip_gear(ACC, h, order)), code, "{order:?}");
        }
        assert_eq!(refusal(s.equip_gear(ACC, protagonist(&s), &[(two, 1)])), GameError::ProtagonistGear);
        assert_eq!(worn(&s, h), [(1, one), (place, brooch)], "a refused order changes nothing");
        assert_eq!(pairs(s.equip_gear(ACC, h, &[(two, 1)]).unwrap()), [(one, 0), (two, 1)]);
        assert_eq!(pairs(s.equip_gear(ACC, h, &[(0, 1)]).unwrap()), [(two, 0)]);
        assert_eq!((worn(&s, h), saved(&s, two).hero_idx), (vec![(place, brooch)], 0));
    }

    #[test]
    fn a_weapon_moves_from_one_hero_to_another() {
        let (_dir, s) = store();
        let (h, one, ..) = armory(&s);
        let class = saved_hero(&s, h).selected_class_types.unwrap()[0];
        let kind = growth_tables().classes[&class].weapon;
        let twin = (3..77).find(|id| {
            let first = growth_tables().hero(*id).map(|g| g.steps[0].classes[0]);
            first.is_some_and(|c| growth_tables().classes[&c].weapon == kind)
        });
        let other = hero(&s, twin.unwrap(), 1, 3);
        s.equip_gear(ACC, h, &[(one, 1)]).unwrap();
        s.equip_gear(ACC, other, &[(one, 1)]).unwrap();
        assert_eq!((worn(&s, h), worn(&s, other)), (vec![], vec![(1, one)]));
    }

    #[test]
    fn the_skin_slot_opens_once_with_a_ticket_or_crystals() {
        let (_dir, s) = store();
        let (h, one, two, _) = armory(&s);
        let (ticket, other) = (give(&s, 150, 1), give(&s, 66, 1));
        assert_eq!(refusal(s.open_skin_slot(ACC, h, other)), GameError::WrongSkinSlotItem);
        assert!(worn(&s, h).is_empty(), "a refused ticket must not open the slot");
        assert_eq!(s.open_skin_slot(ACC, h, ticket).unwrap().items[0].count, 0);
        assert_eq!(worn(&s, h), [(6, 0)]);
        assert_eq!(refusal(s.open_skin_slot(ACC, h, 0)), GameError::SkinSlotOpen);
        s.equip_gear(ACC, h, &[(one, 1), (two, 6)]).unwrap();
        assert_eq!(worn(&s, h), [(1, one), (6, two)]);
        assert_eq!(refusal(s.open_skin_slot(ACC, protagonist(&s), 0)), GameError::NoSkinSlot);
        let second = hero(&s, 3, 1, 3);
        assert_eq!(s.open_skin_slot(ACC, second, 0).unwrap().wealth.changed_cash_free, -180);
    }

    #[test]
    fn weapons_need_the_items_of_their_level() {
        let (_dir, s) = store();
        let sword = weapon(&s, growth_tables().weapon_for(10));
        let (low, high) = (give(&s, 240, 9999), give(&s, 243, 9999));
        set(&s, "UPDATE accounts SET gold = 10000000");
        assert_eq!(refusal(s.upgrade_gear(ACC, sword, &[(high, 1)])), GameError::WrongGearLevel);
        assert_eq!(refusal(s.upgrade_gear(ACC, sword, &[(give(&s, 241, 1), 1)])), GameError::WrongGearMaterial);
        assert_eq!(refusal(s.upgrade_gear(ACC, sword, &[])), GameError::InvalidValues);
        assert_eq!(refusal(s.upgrade_gear(ACC, sword, &[(low, -1)])), GameError::InvalidValues);

        let (data, changes) = s.upgrade_gear(ACC, sword, &[(low, 9999)]).unwrap();
        assert_eq!((data.lv, data.exp), (10, 0));
        let used = -changes.items[0].changed_count;
        assert!(used < 9999, "the rest stays in the bag");
        assert_eq!(changes.wealth.changed_gold, -500 * i64::from(used));
        assert_eq!(refusal(s.upgrade_gear(ACC, sword, &[(low, 1)])), GameError::WrongGearLevel);
        s.upgrade_gear(ACC, sword, &[(high, 1)]).unwrap();
        let t = growth_tables();
        let expected = t.raise_gear(t.gear(t.weapon_for(10)).unwrap(), 10, 1000, 20);
        assert_eq!((saved(&s, sword).data.lv, saved(&s, sword).data.exp), expected);
        set(&s, "UPDATE accounts SET gold = 1");
        assert_eq!(refusal(s.upgrade_gear(ACC, sword, &[(high, 1)])), GameError::NotEnoughGold);
        assert_eq!(count_of(&s, 243), 9998);
    }

    #[test]
    fn a_ticket_works_for_its_grade_only() {
        let (_dir, s) = store();
        let t = growth_tables();
        let graded = |grade| {
            (200_000..220_000)
                .find(|id| t.gear(*id).is_some_and(|g| g.is_weapon() && g.grade == grade && g.max_lv == 60))
        };
        let (second, third) = (weapon(&s, graded(2).unwrap()), weapon(&s, graded(3).unwrap()));
        let ticket = give(&s, 264, 5);
        assert_eq!(refusal(s.upgrade_gear(ACC, third, &[(ticket, 1)])), GameError::TicketGrade);
        assert_eq!(refusal(s.upgrade_gear(ACC, second, &[(ticket, 2)])), GameError::WrongGearMaterial);
        assert_eq!(s.upgrade_gear(ACC, second, &[(ticket, 1)]).unwrap().0.lv, 60);
        assert_eq!(refusal(s.upgrade_gear(ACC, second, &[(ticket, 1)])), GameError::GearMaxLevel);
        assert_eq!(count_of(&s, 264), 4);
    }

    #[test]
    fn stigmata_reach_their_own_limit() {
        let (_dir, s) = store();
        let stigma = weapon(&s, 120011);
        let items = give(&s, 261, 9999);
        set(&s, "UPDATE accounts SET gold = 1000000000");
        let (data, changes) = s.upgrade_gear(ACC, stigma, &[(items, 9999)]).unwrap();
        assert_eq!((data.lv, data.exp), (growth_tables().gear(120011).unwrap().max_lv, 0));
        assert_eq!(changes.wealth.changed_gold, 10_000 * i64::from(changes.items[0].changed_count));
        assert_eq!(refusal(s.upgrade_gear(ACC, stigma, &[(items, 1)])), GameError::GearMaxLevel);
    }

    #[test]
    fn a_weapon_skill_uses_up_a_free_twin() {
        let (_dir, s) = store();
        let t = growth_tables();
        let id = (200_000..220_000).find(|id| t.gear(*id).is_some_and(|g| g.skill)).unwrap();
        let plain = t.weapon_for(10);
        let (one, two, other) = (weapon(&s, id), weapon(&s, id), weapon(&s, plain));
        assert_eq!(refusal(s.upgrade_gear_skill(ACC, one, one)), GameError::WrongGearMaterial);
        assert_eq!(refusal(s.upgrade_gear_skill(ACC, one, other)), GameError::WrongGearMaterial);
        s.set_gear_lock(ACC, two, true).unwrap();
        assert_eq!(refusal(s.upgrade_gear_skill(ACC, one, two)), GameError::GearLocked);
        s.set_gear_lock(ACC, two, false).unwrap();
        assert_eq!(s.upgrade_gear_skill(ACC, one, two).unwrap(), 2);
        assert_eq!(refusal(s.upgrade_gear_skill(ACC, one, two)), GameError::UnknownGear);
        for lv in 3..=5 {
            assert_eq!(s.upgrade_gear_skill(ACC, one, weapon(&s, id)).unwrap(), lv);
        }
        let last = weapon(&s, id);
        assert_eq!(refusal(s.upgrade_gear_skill(ACC, one, last)), GameError::GearMaxLevel);
        assert_eq!(saved(&s, last).data.skill_lv, 1);
    }

    #[test]
    fn a_new_option_waits_for_a_decision_and_fixes_the_slot() {
        let (_dir, s) = store();
        let stigma = weapon(&s, 120011);
        let dice = give(&s, 242, 3);
        let before = saved(&s, stigma).data;
        assert_eq!(refusal(s.decide_option(ACC, true)), GameError::NoRerolledOption);
        for slot in [0, 2, 4] {
            assert_eq!(refusal(s.reroll_option(ACC, stigma, slot, dice)), GameError::WrongOptionSlot);
        }
        assert_eq!(refusal(s.reroll_option(ACC, stigma, 1, give(&s, 66, 1))), GameError::WrongRerollItem);
        let (paid, rolled) = s.reroll_option(ACC, stigma, 1, dice).unwrap();
        assert_eq!(paid.count, 2);
        assert_eq!(refusal(s.reroll_option(ACC, stigma, 1, dice)), GameError::RerollPending);
        let waiting = s.load_account_bundle(ACC).unwrap().account.new_option;
        assert_eq!(waiting, (stigma, rolled.stat, rolled.value), "a restart must not lose it");

        let kept = s.decide_option(ACC, false).unwrap();
        assert_eq!((kept.stat, kept.value), (before.random_option_id1, before.random_option_value1));
        let (_, rolled) = s.reroll_option(ACC, stigma, 1, dice).unwrap();
        assert_eq!(s.decide_option(ACC, true).unwrap(), rolled);
        let after = saved(&s, stigma).data;
        assert_eq!((after.random_option_id1, after.random_option_value1), (rolled.stat, rolled.value));
        assert_eq!(after.selected_random_option_slot, 1);
        // The option of a stigma that is gone does not block the next one.
        s.reroll_option(ACC, stigma, 1, dice).unwrap();
        s.disassemble_gear(ACC, &[stigma]).unwrap();
        assert_eq!(refusal(s.decide_option(ACC, true)), GameError::NoRerolledOption);
        s.reroll_option(ACC, weapon(&s, 120011), 1, give(&s, 242, 1)).unwrap();
    }

    #[test]
    fn only_free_equipment_is_taken_apart() {
        let (_dir, s) = store();
        let (h, one, two, three) = armory(&s);
        s.equip_gear(ACC, h, &[(one, 1)]).unwrap();
        s.set_gear_lock(ACC, two, true).unwrap();
        assert_eq!(refusal(s.disassemble_gear(ACC, &[three, one])), GameError::GearWorn);
        assert_eq!(refusal(s.disassemble_gear(ACC, &[three, two])), GameError::GearLocked);
        assert_eq!(refusal(s.disassemble_gear(ACC, &[three, 999])), GameError::UnknownGear);
        assert_eq!(refusal(s.disassemble_gear(ACC, &[])), GameError::NoGear);
        assert_eq!(refusal(s.disassemble_gear(ACC, &(0..101).collect::<Vec<_>>())), GameError::InvalidValues);
        assert_eq!(s.load_account_bundle(ACC).unwrap().weapons.len(), 3);
        let (gone, changes) = s.disassemble_gear(ACC, &[three, three]).unwrap();
        assert_eq!(gone, [three]);
        assert!(!changes.items.is_empty());
        assert_eq!(refusal(s.set_gear_lock(ACC, three, true)), GameError::UnknownGear);
    }
}

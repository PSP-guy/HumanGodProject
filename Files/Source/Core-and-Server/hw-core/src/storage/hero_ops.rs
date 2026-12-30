//! Loading heroes, locking and retiring them.

use anyhow::{Context, Result};
use rusqlite::{params, Connection, Row, Transaction};

use crate::dto::{
    HeroAccessorySlotData, HeroCapabilityData, HeroData, HeroDemiGodData, HeroEquipData, HeroPartyData, HeroSkillData,
    HeroTraitData, InheritanceData,
};
use crate::gacha_tables::{gacha_tables, Recruit};
use crate::game_error::GameError;
use crate::game_tables::{complete_hero, tables, PROTAGONIST};
use crate::growth_tables::growth_tables;
use crate::storage::battle_state::BattleKind;
use crate::storage::gear_ops::{load_gear, WEAPON_SKIN};
use crate::storage::goals::{count, Deed};
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::{byte, word, NormalizedStore};

/// Places of the inborn traits that are rolled for mercenaries.
const PERSONAL: u8 = 0;
const EXPERT: u8 = 2;

/// Every hero of the account, or only the one with index `only`, with everything the save knows about them.
pub(super) fn load_heroes(conn: &Connection, uid: i64, only: Option<i64>) -> Result<Vec<HeroData>> {
    fn rows<T>(
        conn: &Connection,
        sql: &str,
        hero_idx: i64,
        read: fn(&Row) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<Option<Vec<Option<Box<T>>>>> {
        let mut stmt = conn.prepare_cached(sql)?;
        let found = stmt.query_map([hero_idx], |r| Ok(Some(Box::new(read(r)?))))?;
        found.collect::<rusqlite::Result<_>>().map(Some)
    }

    let mut stmt = conn.prepare(
        "SELECT hero_idx, hero_table_id, lv, exp, friendship_lv, friendship_score, rarity_level, class_grade,
                is_lock, body_size, weapon_skin_slot, demigod_group, demigod_skill, demigod_skill_lv,
                name_id, personal_trait, expert_trait
         FROM heroes WHERE uid = ?1 AND (?2 IS NULL OR hero_idx = ?2) ORDER BY hero_idx",
    )?;
    let heroes = stmt.query_map(params![uid, only], |r| {
        let hero_idx = r.get(0)?;
        let demigod = HeroDemiGodData {
            demi_god_group_id: byte(r, 11)?,
            demi_god_dominion_skill_id: r.get(12)?,
            demi_god_dominion_skill_level: byte(r, 13)?,
        };
        let mut classes = conn.prepare_cached("SELECT step, class_id FROM hero_classes WHERE hero_idx = ?1")?;
        let mut chosen = vec![0; 3];
        for row in classes.query_map([hero_idx], |r| Ok((byte(r, 0)?, word(r, 1)?)))? {
            let (step, class) = row?;
            if let Some(slot) = chosen.get_mut(usize::from(step)) {
                *slot = class;
            }
        }
        let mut worn: Vec<Option<Box<HeroEquipData>>> = rows(
            conn,
            "SELECT equip_slot, inheritance_idx FROM inheritances
             WHERE equip_hero_idx = ?1 AND equip_slot > 0 GROUP BY equip_slot ORDER BY equip_slot",
            hero_idx,
            |r| Ok(HeroEquipData { equip_slot: byte(r, 0)?, inheritance_idx: r.get(1)? }),
        )?
        .unwrap_or_default();
        // An empty entry tells the client that the slot is open.
        if r.get::<_, i64>(10)? > 0 && !worn.iter().flatten().any(|w| w.equip_slot == WEAPON_SKIN) {
            worn.push(Some(Box::new(HeroEquipData { equip_slot: WEAPON_SKIN, inheritance_idx: 0 })));
        }
        let mut hero = HeroData {
            hero_idx,
            hero_table_id: r.get(1)?,
            lv: byte(r, 2)?.max(1),
            exp: r.get(3)?,
            friendship_lv: byte(r, 4)?,
            friendship_score: word(r, 5)?,
            rarity_level: byte(r, 6)?.max(1),
            class_grade: byte(r, 7)?.min(3) as i8,
            is_lock: byte(r, 8)?.min(1),
            body_size: byte(r, 9)?,
            name_table_id: word(r, 14)?,
            selected_class_types: Some(chosen),
            hero_skill_datas: rows(
                conn,
                "SELECT skill_id, lv FROM hero_skills WHERE hero_idx = ?1 ORDER BY skill_id",
                hero_idx,
                |r| Ok(HeroSkillData { skill_table_id: r.get(0)?, skill_lv: byte(r, 1)? }),
            )?,
            hero_capability_data: Some(Box::new(HeroCapabilityData {
                inherent_trait_datas: Some(vec![
                    Some(Box::new(HeroTraitData { pos_idx: PERSONAL, trait_id: word(r, 15)? })),
                    Some(Box::new(HeroTraitData { pos_idx: EXPERT, trait_id: word(r, 16)? })),
                ]),
                common_trait_datas: rows(
                    conn,
                    // The protagonist (1) has no places for them in the game, only an old launcher could fill some.
                    "SELECT pos, trait_id FROM hero_traits JOIN heroes USING (hero_idx)
                     WHERE hero_idx = ?1 AND hero_table_id <> 1 ORDER BY pos",
                    hero_idx,
                    |r| Ok(HeroTraitData { pos_idx: byte(r, 0)?, trait_id: word(r, 1)? }),
                )?,
                equip_inheritance_datas: Some(worn),
            })),
            hero_demi_god_data: Some(
                Some(demigod).filter(|d| d.demi_god_group_id > 0).map(|d| Some(Box::new(d))).into_iter().collect(),
            ),
            hero_accessory_slot_datas: rows(
                conn,
                "SELECT slot, table_id, bone, px, py, pz, rx, ry, rz, sx, sy, sz
                 FROM hero_accessories WHERE hero_idx = ?1 ORDER BY slot",
                hero_idx,
                |r| {
                    Ok(HeroAccessorySlotData {
                        slot_idx: byte(r, 0)?,
                        accessory_table_id: word(r, 1)?,
                        born_type: byte(r, 2)?,
                        position_x: r.get(3)?,
                        position_y: r.get(4)?,
                        position_z: r.get(5)?,
                        rotation_x: word(r, 6)?,
                        rotation_y: word(r, 7)?,
                        rotation_z: word(r, 8)?,
                        size_x: word(r, 9)?,
                        size_y: word(r, 10)?,
                        size_z: word(r, 11)?,
                    })
                },
            )?,
        };
        complete_hero(&mut hero);
        Ok(hero)
    })?;
    Ok(heroes.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn load_hero(tx: &Transaction, uid: i64, hero_idx: i64) -> Result<HeroData> {
    Ok(load_heroes(tx, uid, Some(hero_idx))?.pop().ok_or(GameError::UnknownHero)?)
}

/// Adds a hero with the traits it brings along; a mercenary comes with those of `recruit`. There is only one of each
/// guard: a second one changes nothing and returns `None`.
pub(super) fn insert_hero(conn: &Connection, uid: i64, id: i32, recruit: Option<&Recruit>) -> Result<Option<i64>> {
    let gacha = gacha_tables();
    let none = Recruit::default();
    let known = recruit.unwrap_or(&none);
    let added = conn.execute(
        "INSERT OR IGNORE INTO heroes (uid, hero_table_id, rarity_level, mercenary, name_id, personal_trait, expert_trait)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            uid,
            id,
            gacha.hero_rarity(id, recruit),
            gacha.is_mercenary(id),
            known.name,
            known.personal,
            known.expert
        ],
    )?;
    if added == 0 {
        // Only a guard already in this account may be converted to duplicate materials.
        let owned = !gacha.is_mercenary(id)
            && conn
                .prepare("SELECT 1 FROM heroes WHERE uid = ?1 AND hero_table_id = ?2 AND mercenary = 0")?
                .exists(params![uid, id])?;
        anyhow::ensure!(owned, "hero reward was not saved");
        return Ok(None);
    }
    let hero_idx = conn.last_insert_rowid();
    if gacha.is_mercenary(id) {
        count(conn, uid, Deed::GetMercenary, 1)?;
    }
    learn_traits(conn, hero_idx, if recruit.is_some() { &known.common } else { gacha.guard_traits(id) })?;
    Ok(Some(hero_idx))
}

/// Common traits of a hero without any. Their places count from 1.
pub(super) fn learn_traits(conn: &Connection, hero_idx: i64, traits: &[u16]) -> Result<()> {
    for (place, id) in (1..).zip(traits) {
        conn.execute(
            "INSERT INTO hero_traits (hero_idx, pos, trait_id) VALUES (?1, ?2, ?3)",
            params![hero_idx, place, id],
        )?;
    }
    Ok(())
}

/// What changed when heroes retired.
#[derive(Debug)]
pub struct Retired {
    pub changes: Changes,
    pub parties: Vec<HeroPartyData>,
    pub gear: Vec<InheritanceData>,
}

impl NormalizedStore {
    pub fn add_hero(&self, account_id: &str, hero_table_id: i32) -> Result<HeroData> {
        tables().hero(hero_table_id).with_context(|| format!("没有编号为 {hero_table_id} 的角色"))?;
        self.change(account_id, |tx, uid| {
            let recruit = gacha_tables().recruit(hero_table_id, true);
            let idx = insert_hero(tx, uid, hero_table_id, recruit.as_ref())?;
            load_hero(tx, uid, idx.with_context(|| format!("已经拥有角色 {hero_table_id}"))?)
        })
    }

    /// Repeating the same state is fine, so a client that is behind cannot get stuck.
    pub fn set_hero_lock(&self, account_id: &str, hero_idx: i64, lock: bool) -> Result<()> {
        self.change(account_id, |tx, uid| {
            let found = tx.execute(
                "UPDATE heroes SET is_lock = ?1 WHERE uid = ?2 AND hero_idx = ?3",
                params![lock, uid, hero_idx],
            )?;
            if found == 0 {
                return Err(GameError::UnknownHero.into());
            }
            Ok(())
        })
    }

    /// Which of massage room, bathroom and bedroom are open for the hero.
    pub fn secret_rooms(&self, account_id: &str, hero_idx: i64) -> Result<[bool; 3]> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            Ok(growth_tables().secret_rooms(hero.hero_table_id, hero.friendship_lv))
        })
    }

    /// Sends mercenaries away for shards, all or none. Their equipment and accessories go back into the bag.
    pub fn retire_heroes(&self, account_id: &str, hero_idxs: &[i64]) -> Result<Retired> {
        let mut heroes = hero_idxs.to_vec();
        heroes.sort_unstable();
        heroes.dedup();
        let values = &growth_tables().values;
        if heroes.is_empty() || heroes.len() > values.max_retire {
            return Err(GameError::WrongRetireCount.into());
        }
        let retired = self.change(account_id, |tx, uid| {
            let mut shards = Vec::new();
            let mut undressed = Vec::new();
            for &idx in &heroes {
                let hero = load_hero(tx, uid, idx)?;
                let growth = growth_tables().hero(hero.hero_table_id).filter(|g| g.mercenary);
                let growth = growth.ok_or(GameError::NotMercenary)?;
                if hero.is_lock != 0 {
                    return Err(GameError::HeroLocked.into());
                }
                if tx.prepare("SELECT 1 FROM hero_skins WHERE hero_idx = ?1")?.exists([idx])? {
                    return Err(GameError::RetireWithSkin.into());
                }
                let away = "SELECT 1 FROM battle_heroes h JOIN active_battles b USING(stage_key)
                            WHERE h.hero_idx = ?1 AND b.battle_kind = ?2";
                if tx.prepare(away)?.exists(params![idx, BattleKind::Dungeon.name()])? {
                    return Err(GameError::HeroInDungeon.into());
                }
                let count =
                    values.retire_shards.get(usize::from(hero.rarity_level) - 1).or(values.retire_shards.last());
                if let Some(&count) = count.filter(|_| growth.shard > 0) {
                    shards.push(Good::Item { id: growth.shard, count });
                }
                for slot in hero.hero_accessory_slot_datas.iter().flatten().flatten() {
                    tx.execute(
                        "UPDATE accessories SET count = count + 1 WHERE uid = ?1 AND table_id = ?2",
                        params![uid, slot.accessory_table_id],
                    )?;
                }
                let mut stmt = tx.prepare(
                    "UPDATE inheritances SET equip_hero_idx = 0, equip_slot = 0 WHERE uid = ?1 AND equip_hero_idx = ?2
                     RETURNING inheritance_idx",
                )?;
                for gear in stmt.query_map(params![uid, idx], |r| r.get::<_, i64>(0))? {
                    undressed.push(gear?);
                }
                tx.execute(
                    "UPDATE accounts SET lobby_hero_idx =
                         (SELECT hero_idx FROM heroes WHERE uid = ?1 AND hero_table_id = ?3)
                     WHERE uid = ?1 AND lobby_hero_idx = ?2",
                    params![uid, idx, PROTAGONIST],
                )?;
                tx.execute("DELETE FROM heroes WHERE uid = ?1 AND hero_idx = ?2", params![uid, idx])?;
            }
            let mut gear = Vec::new();
            for idx in undressed {
                gear.extend(load_gear(tx, uid, Some(idx))?.into_iter().map(|g| g.data));
            }
            Ok(Retired { changes: ledger::grant(tx, uid, &shards)?, gear, parties: Vec::new() })
        })?;
        Ok(Retired { parties: self.load_account_bundle(account_id)?.parties, ..retired })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::gear_ops::WEAPON;
    use crate::storage::test_support::*;

    #[test]
    fn a_retired_mercenary_leaves_everything_behind() {
        let (_dir, s) = store();
        let merc = hero(&s, 501, 1, 3);
        let sword = {
            let class = saved_hero(&s, merc).selected_class_types.unwrap()[0];
            weapon(&s, growth_tables().weapon_for(growth_tables().classes[&class].weapon))
        };
        s.equip_gear(ACC, merc, &[(sword, WEAPON)]).unwrap();
        set(
            &s,
            &format!(
                "INSERT INTO party_heroes SELECT uid, 1, 2, {merc}, 3 FROM accounts; UPDATE accounts SET lobby_hero_idx = {merc}"
            ),
        );

        s.set_hero_lock(ACC, merc, true).unwrap();
        assert_eq!(refusal(s.retire_heroes(ACC, &[merc])), GameError::HeroLocked);
        s.set_hero_lock(ACC, merc, false).unwrap();
        let gone = s.retire_heroes(ACC, &[merc, merc]).unwrap();
        assert_eq!(gone.changes.items.iter().map(|i| i.count).collect::<Vec<_>>(), [9]);
        assert_eq!((gone.gear[0].inheritance_idx, gone.gear[0].equip_slot), (sword, 0));
        assert_eq!((gone.parties[0].hero_slot2, gone.parties[0].hero_slot3), (0, 0));
        let b = s.load_account_bundle(ACC).unwrap();
        assert_eq!((b.heroes.len(), b.account.lobby_hero_idx), (1, b.heroes[0].hero_idx));
        assert_eq!(refusal(s.retire_heroes(ACC, &[merc])), GameError::UnknownHero);
    }

    #[test]
    fn an_old_save_gets_room_for_mercenaries_and_the_missing_traits() {
        let (_dir, s) = store();
        let (merc, guard, changed) = (hero(&s, 501, 7, 3), hero(&s, 2, 5, 3), hero(&s, 3, 1, 3));
        let sword = weapon(&s, 201_502);
        // The heroes of version 8: one per table id, no names, and traits only where the player put some.
        set(
            &s,
            &format!(
                "PRAGMA foreign_keys = OFF;
                 CREATE TABLE old (hero_idx INTEGER PRIMARY KEY AUTOINCREMENT, uid INTEGER NOT NULL,
                     hero_table_id INTEGER NOT NULL, lv INTEGER NOT NULL, rarity_level INTEGER NOT NULL,
                     UNIQUE(uid, hero_table_id));
                 INSERT INTO old SELECT hero_idx, uid, hero_table_id, lv, rarity_level FROM heroes;
                 DROP TABLE heroes; ALTER TABLE old RENAME TO heroes;
                 DELETE FROM hero_traits; INSERT INTO hero_traits VALUES ({changed}, 2, 128);
                 UPDATE inheritances SET equip_hero_idx = {merc}, equip_slot = 1 WHERE inheritance_idx = {sword};
                 PRAGMA user_version = 8;"
            ),
        );
        let s = NormalizedStore::open(s.db_path()).unwrap();
        let known = |idx| {
            let capability = saved_hero(&s, idx).hero_capability_data.unwrap();
            capability.common_trait_datas.unwrap().into_iter().flatten().map(|t| t.trait_id).collect::<Vec<_>>()
        };
        let old = saved_hero(&s, merc);
        assert_eq!((old.lv, old.rarity_level), (7, 3));
        assert!(old.name_table_id > 0 && !known(merc).is_empty());
        assert_eq!(old.hero_capability_data.unwrap().equip_inheritance_datas.unwrap().len(), 1);
        assert_eq!((known(guard), known(changed)), (gacha_tables().guard_traits(2).to_vec(), vec![128]));
        assert_ne!(hero(&s, 501, 1, 1), merc);
        assert!(grant(&s, Good::Hero { id: 2, count: 1 }).heroes.is_empty());
        let broken: i64 =
            s.connect().unwrap().query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get(0)).unwrap();
        assert_eq!(broken, 0);
    }

    #[test]
    fn one_wrong_hero_keeps_the_others() {
        let (_dir, s) = store();
        let (merc, friend) = (hero(&s, 501, 1, 3), hero(&s, 2, 1, 3));
        assert_eq!(refusal(s.retire_heroes(ACC, &[merc, friend])), GameError::NotMercenary);
        assert_eq!(refusal(s.retire_heroes(ACC, &[merc, protagonist(&s)])), GameError::NotMercenary);
        assert_eq!(refusal(s.retire_heroes(ACC, &[])), GameError::WrongRetireCount);
        assert_eq!(refusal(s.retire_heroes(ACC, &(0..101).collect::<Vec<_>>())), GameError::WrongRetireCount);
        set(&s, &format!("INSERT INTO hero_skins (uid, hero_idx, skin_table_id) SELECT uid, {merc}, 1 FROM accounts"));
        assert_eq!(refusal(s.retire_heroes(ACC, &[merc])), GameError::RetireWithSkin);
        assert_eq!(s.load_account_bundle(ACC).unwrap().heroes.len(), 3);
        assert_eq!(refusal(s.set_hero_lock(ACC, 999, true)), GameError::UnknownHero);
    }
}

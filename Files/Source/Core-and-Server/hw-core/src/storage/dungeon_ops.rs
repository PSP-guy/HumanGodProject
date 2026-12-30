//! Dungeons: a party walks through rooms, opens chests, moves switches and fights. A visit lasts until the client ends
//! it, also over restarts. Chests stay open for good; everything else starts over with the next visit.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::{BattleInfo, DungeonData, DungeonHeroData, DungeonObjectData, DungeonPlayInfoData, EventRewardData};
use crate::game_error::GameError;
use crate::stage_tables::{stage_tables, Dungeon, DungeonObject};
use crate::storage::battle_state::{check_party, finish_battle, load_rounds, start_battle, BattleKind};
use crate::storage::reward_ops::Gains;
use crate::storage::stage_ops::{opened, require_cleared};
use crate::storage::{byte, word, NormalizedStore};

#[derive(Debug)]
pub struct DungeonStart {
    pub play: DungeonPlayInfoData,
    pub objects: Vec<DungeonObjectData>,
    /// Rounds of a battle that was interrupted.
    pub rounds: Vec<BattleInfo>,
}

#[derive(Debug)]
pub struct DungeonUse {
    pub play: DungeonPlayInfoData,
    pub status: u8,
    pub reward: EventRewardData,
}

#[derive(Debug)]
pub struct DungeonEnd {
    pub is_clear: bool,
    pub is_all_clear: bool,
    /// Stages that this victory opened.
    pub opened: Vec<i32>,
    pub reward: EventRewardData,
}

pub(super) fn load_dungeons(tx: &Transaction, uid: i64) -> Result<Vec<DungeonData>> {
    let mut rows = tx.prepare("SELECT dungeon_id, all_clear FROM dungeon_clears WHERE uid = ?1 ORDER BY 1")?;
    let rows = rows.query_map([uid], |r| {
        Ok(DungeonData { dungeon_table_id: word(r, 0)?, is_clear: 1, is_all_clear: byte(r, 1)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn find(id: u16) -> Result<&'static Dungeon, GameError> {
    stage_tables().dungeons.get(&id).ok_or(GameError::UnknownDungeon)
}

/// State of a running visit.
fn load_visit(tx: &Transaction, uid: i64, key: i64) -> Result<DungeonPlayInfoData> {
    let sql = "SELECT stage_id, detail, latest_object, return_count FROM active_battles
               WHERE stage_key = ?1 AND uid = ?2 AND battle_kind = ?3";
    let visit = tx.query_row(sql, params![key, uid, BattleKind::Dungeon.name()], |r| {
        Ok(DungeonPlayInfoData {
            dungeon_key: key,
            dungeon_table_id: word(r, 0)?,
            dungeon_battle_object_id: word(r, 1)?,
            latest_object_table_id: word(r, 2)?,
            round_return_count: byte(r, 3)?,
            dungeon_buff_datas: Some(Vec::new()),
            dungeon_hero_datas: None,
        })
    });
    let mut visit = visit.optional()?.ok_or(GameError::UnknownDungeonVisit)?;
    let mut heroes = tx.prepare("SELECT hero_idx, hp FROM battle_heroes WHERE stage_key = ?1 ORDER BY rowid")?;
    let heroes = heroes
        .query_map([key], |r| Ok(Some(Box::new(DungeonHeroData { hero_idx: r.get(0)?, hp: r.get(1)? }))))?
        .collect::<rusqlite::Result<_>>()?;
    visit.dungeon_hero_datas = Some(heroes);
    Ok(visit)
}

/// The object must belong to the dungeon of the visit.
fn find_object(visit: &DungeonPlayInfoData, id: u16) -> Result<&'static DungeonObject, GameError> {
    let known = find(visit.dungeon_table_id)?.objects().any(|o| o == id);
    stage_tables().dungeon_objects.get(&id).filter(|_| known).ok_or(GameError::UnknownDungeonObject)
}

fn load_objects(tx: &Transaction, uid: i64, dungeon: u16) -> Result<HashMap<u16, u8>> {
    let mut rows = tx.prepare("SELECT object_id, status FROM dungeon_objects WHERE uid = ?1 AND dungeon_id = ?2")?;
    let rows = rows.query_map(params![uid, dungeon], |r| Ok((word(r, 0)?, byte(r, 1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn save_object(tx: &Transaction, uid: i64, visit: &DungeonPlayInfoData, object: u16, status: u8) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO dungeon_objects (uid, dungeon_id, object_id, status) VALUES (?1, ?2, ?3, ?4)",
        params![uid, visit.dungeon_table_id, object, status],
    )?;
    let sql = "UPDATE active_battles SET latest_object = ?1 WHERE stage_key = ?2";
    tx.execute(sql, params![object, visit.dungeon_key])?;
    Ok(())
}

/// Remembers which monsters the party fights, 0 = none. Rounds of an older battle are of no use any more.
fn set_fight(tx: &Transaction, key: i64, object: u16) -> Result<()> {
    tx.execute("DELETE FROM battle_rounds WHERE stage_key = ?1", [key])?;
    tx.execute("UPDATE active_battles SET detail = ?1 WHERE stage_key = ?2", params![object, key])?;
    Ok(())
}

impl NormalizedStore {
    /// `heroes` are pairs of hero and health.
    pub fn enter_dungeon(&self, account_id: &str, id: u16, heroes: &[(i64, i32)]) -> Result<DungeonStart> {
        self.change(account_id, |tx, uid| {
            let dungeon = find(id)?;
            require_cleared(tx, uid, dungeon.stage, 0)?;
            let finished = "SELECT 1 FROM dungeon_clears WHERE uid = ?1 AND dungeon_id = ?2 AND all_clear = 1";
            if tx.prepare(finished)?.exists(params![uid, id])? {
                return Err(GameError::DungeonFinished.into());
            }
            let party: Vec<i64> = heroes.iter().map(|h| h.0).collect();
            let party = check_party(tx, uid, &party, 1, &[])?;
            let key = start_battle(tx, uid, BattleKind::Dungeon, id.into(), 0, &party)?;
            for (hero, hp) in heroes {
                let sql = "UPDATE battle_heroes SET hp = ?1, max_hp = ?1 WHERE stage_key = ?2 AND hero_idx = ?3";
                tx.execute(sql, params![(*hp).max(1), key, hero])?;
            }
            for object in load_objects(tx, uid, id)?.into_keys().filter(|o| dungeon.resets(*o)) {
                let sql = "DELETE FROM dungeon_objects WHERE uid = ?1 AND dungeon_id = ?2 AND object_id = ?3";
                tx.execute(sql, params![uid, id, object])?;
            }
            visit_start(tx, uid, key)
        })
    }

    /// Continues a visit after a restart.
    pub fn continue_dungeon(&self, account_id: &str, key: i64) -> Result<DungeonStart> {
        self.change(account_id, |tx, uid| visit_start(tx, uid, key))
    }

    /// Opens a chest, heals the party or moves a switch to `position`. Using something up twice pays nothing.
    pub fn use_dungeon_object(&self, account_id: &str, key: i64, id: u16, position: u8) -> Result<DungeonUse> {
        self.change(account_id, |tx, uid| {
            let visit = load_visit(tx, uid, key)?;
            let object = find_object(&visit, id)?;
            let old = load_objects(tx, uid, visit.dungeon_table_id)?.get(&id).copied().unwrap_or(0);
            let mut gains = Gains::default();
            let status = if object.steps > 0 {
                position.min(object.steps - 1)
            } else if object.is_battle() {
                return Err(GameError::WrongDungeonObject.into());
            } else if old < object.uses {
                match object.events.get(usize::from(old)) {
                    Some((DungeonObject::REWARD, reward)) => gains = Gains::roll([*reward])?,
                    // The only healing in the game restores more than everything.
                    Some((DungeonObject::HEAL, _)) => {
                        tx.execute("UPDATE battle_heroes SET hp = max_hp WHERE stage_key = ?1", [key])?;
                    }
                    _ => {}
                }
                old + 1
            } else {
                old
            };
            save_object(tx, uid, &visit, id, status)?;
            Ok(DungeonUse { reward: gains.pay(tx, uid, &[])?, status, play: load_visit(tx, uid, key)? })
        })
    }

    /// Starting the same battle again is a new try.
    pub fn start_dungeon_battle(&self, account_id: &str, key: i64, id: u16) -> Result<DungeonPlayInfoData> {
        self.change(account_id, |tx, uid| {
            let visit = load_visit(tx, uid, key)?;
            if !find_object(&visit, id)?.is_battle() {
                return Err(GameError::WrongDungeonObject.into());
            }
            set_fight(tx, key, id)?;
            load_visit(tx, uid, key)
        })
    }

    /// The client asks for this only after a victory. `heroes` are pairs of hero and health that is left.
    pub fn end_dungeon_battle(
        &self,
        account_id: &str,
        key: i64,
        id: u16,
        heroes: &[(i64, i32)],
    ) -> Result<(DungeonPlayInfoData, u8)> {
        self.change(account_id, |tx, uid| {
            let visit = load_visit(tx, uid, key)?;
            let object = find_object(&visit, id)?;
            if visit.dungeon_battle_object_id != id {
                return Err(GameError::UnknownBattle.into());
            }
            for (hero, hp) in heroes {
                let sql = "UPDATE battle_heroes SET hp = MIN(?1, max_hp) WHERE stage_key = ?2 AND hero_idx = ?3";
                tx.execute(sql, params![(*hp).max(0), key, hero])?;
            }
            save_object(tx, uid, &visit, id, object.uses)?;
            set_fight(tx, key, 0)?;
            // The client marks the monsters that this answer names as fought, so the fight that is over stays in it.
            Ok((DungeonPlayInfoData { dungeon_battle_object_id: id, ..load_visit(tx, uid, key)? }, object.uses))
        })
    }

    /// Ends a visit, also when the player gives up. Only the first clear pays.
    pub fn end_dungeon(&self, account_id: &str, key: i64) -> Result<DungeonEnd> {
        self.change(account_id, |tx, uid| {
            load_visit(tx, uid, key)?;
            let visit = finish_battle(tx, uid, key, BattleKind::Dungeon)?;
            let id = visit.id as u16;
            let dungeon = find(id)?;
            let objects = load_objects(tx, uid, id)?;
            let status = |id: u16| objects.get(&id).copied().unwrap_or(0);
            let is_clear = dungeon.is_clear(status);
            let is_all_clear = is_clear && dungeon.is_all_clear(status);

            let open_before = opened(tx, uid)?;
            let known = "SELECT 1 FROM dungeon_clears WHERE uid = ?1 AND dungeon_id = ?2";
            let first = is_clear && !tx.prepare(known)?.exists(params![uid, id])?;
            if is_clear {
                tx.execute(
                    "INSERT INTO dungeon_clears (uid, dungeon_id, all_clear) VALUES (?1, ?2, ?3)
                     ON CONFLICT(uid, dungeon_id) DO UPDATE SET all_clear = MAX(all_clear, excluded.all_clear)",
                    params![uid, id, is_all_clear],
                )?;
            }
            let mut opened = opened(tx, uid)?;
            opened.retain(|id| !open_before.contains(id));
            let reward = Gains::roll(first.then_some(dungeon.reward))?.pay(tx, uid, &visit.heroes)?;
            Ok(DungeonEnd { is_clear, is_all_clear, opened, reward })
        })
    }
}

/// Objects without a row were not touched yet. The client needs every object: it never adds one to this list, so a
/// monster that is missing here counts as alive even after its battle, and its door stays shut.
fn visit_start(tx: &Transaction, uid: i64, key: i64) -> Result<DungeonStart> {
    let rounds = load_rounds(tx, uid, key)?.0;
    if rounds.is_empty() {
        // A fight without a saved round cannot go on. The party stands in front of the monsters again.
        set_fight(tx, key, 0)?;
    }
    let play = load_visit(tx, uid, key)?;
    let dungeon_table_id = play.dungeon_table_id;
    let mut objects: HashMap<u16, u8> = find(dungeon_table_id)?.objects().map(|id| (id, 0)).collect();
    objects.extend(load_objects(tx, uid, dungeon_table_id)?);
    let mut objects: Vec<_> = objects.into_iter().collect();
    objects.sort_unstable();
    let objects = objects.into_iter().map(|(dungeon_object_table_id, object_status)| DungeonObjectData {
        dungeon_table_id,
        dungeon_object_table_id,
        object_status,
    });
    Ok(DungeonStart { objects: objects.collect(), rounds, play })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn ready() -> (Dir, NormalizedStore, Vec<(i64, i32)>) {
        let (dir, s) = store();
        let heroes = vec![(protagonist(&s), 900), (hero(&s, 2, 1, 3), 700)];
        set(&s, "INSERT INTO stage_clears SELECT uid, 25, 1, 1 FROM accounts");
        (dir, s, heroes)
    }

    fn enter(s: &NormalizedStore, heroes: &[(i64, i32)]) -> i64 {
        s.enter_dungeon(ACC, 1, heroes).unwrap().play.dungeon_key
    }

    fn health(play: &DungeonPlayInfoData) -> Vec<i32> {
        play.dungeon_hero_datas.iter().flatten().flatten().map(|h| h.hp).collect()
    }

    fn fight(s: &NormalizedStore, key: i64, object: u16) {
        s.start_dungeon_battle(ACC, key, object).unwrap();
        s.end_dungeon_battle(ACC, key, object, &[]).unwrap();
    }

    /// The goals of the main rooms: two switches and the last monsters.
    fn main_rooms(s: &NormalizedStore, key: i64) {
        s.use_dungeon_object(ACC, key, 143, 1).unwrap();
        s.use_dungeon_object(ACC, key, 142, 1).unwrap();
        fight(s, key, 42);
    }

    #[test]
    fn a_dungeon_pays_its_first_clear_and_opens_the_story() {
        let (_dir, s, heroes) = ready();
        let key = enter(&s, &heroes);
        assert_eq!(s.load_account_bundle(ACC).unwrap().stages.playing, (2, key));
        main_rooms(&s, key);
        let end = s.end_dungeon(ACC, key).unwrap();
        assert_eq!((end.is_clear, end.is_all_clear), (true, false));
        assert!(end.opened.contains(&26));
        assert_eq!(end.reward.result_wealth.unwrap().changed_gold, 20_000);
        assert_eq!(refusal(s.end_dungeon(ACC, key)), GameError::UnknownDungeonVisit);
        let state = s.load_account_bundle(ACC).unwrap().stages;
        assert_eq!((state.playing, state.dungeons[0].is_clear, state.dungeons[0].is_all_clear), ((0, 0), 1, 0));

        let key = enter(&s, &heroes);
        main_rooms(&s, key);
        let again = s.end_dungeon(ACC, key).unwrap();
        assert_eq!((again.is_clear, again.reward.result_wealth.unwrap().changed_gold), (true, 0));
        assert!(again.opened.is_empty());
    }

    #[test]
    fn giving_up_pays_nothing_and_opens_nothing() {
        let (_dir, s, heroes) = ready();
        let key = enter(&s, &heroes);
        fight(&s, key, 42);
        let end = s.end_dungeon(ACC, key).unwrap();
        assert_eq!((end.is_clear, end.opened.len(), end.reward.result_wealth.unwrap().changed_gold), (false, 0, 0));
        assert!(s.load_account_bundle(ACC).unwrap().stages.dungeons.is_empty());
    }

    #[test]
    fn chests_stay_open_and_the_rest_starts_over() {
        let (_dir, s, heroes) = ready();
        let key = enter(&s, &heroes);
        let open = |key, chest| s.use_dungeon_object(ACC, key, chest, 0).unwrap();
        let gold = |u: &DungeonUse| u.reward.result_wealth.as_ref().unwrap().changed_gold;
        let (first, second) = (open(key, 38), open(key, 38));
        assert_eq!((gold(&first), first.status, gold(&second), second.status), (100_000, 1, 0, 1));
        s.use_dungeon_object(ACC, key, 143, 1).unwrap();
        s.end_dungeon(ACC, key).unwrap();

        let start = s.enter_dungeon(ACC, 1, &heroes).unwrap();
        let left: Vec<_> = start.objects.iter().map(|o| (o.dungeon_object_table_id, o.object_status)).collect();
        assert_eq!(left.iter().filter(|o| o.1 > 0).collect::<Vec<_>>(), [&(38, 1)]);
        // The client marks a beaten monster only when the start named it.
        for object in [36, 37, 42, 90, 91, 142, 143, 39] {
            assert!(left.contains(&(object, 0)), "{object} is missing");
        }
        let mut once = left.clone();
        once.dedup_by_key(|o| o.0);
        assert_eq!(once, left);
        let key = start.play.dungeon_key;
        assert_eq!(gold(&open(key, 38)), 0);
        // Everything found: there is no reason to come back.
        for chest in [169, 170, 39] {
            open(key, chest);
        }
        s.use_dungeon_object(ACC, key, 40, 1).unwrap();
        main_rooms(&s, key);
        assert!(s.end_dungeon(ACC, key).unwrap().is_all_clear);
        assert_eq!(refusal(s.enter_dungeon(ACC, 1, &heroes)), GameError::DungeonFinished);
    }

    #[test]
    fn wounds_stay_until_the_party_is_healed() {
        let (_dir, s, heroes) = ready();
        let key = enter(&s, &heroes);
        s.start_dungeon_battle(ACC, key, 36).unwrap();
        s.save_round(ACC, key, 0, 1, "round").unwrap();
        let start = s.continue_dungeon(ACC, key).unwrap();
        assert_eq!((start.play.dungeon_battle_object_id, start.rounds.len()), (36, 1));
        let left = [(heroes[0].0, 5000), (heroes[1].0, -3)];
        // A fight that broke off before its first round has nothing to go back to: the party stands in front of it.
        s.start_dungeon_battle(ACC, key, 37).unwrap();
        let start = s.continue_dungeon(ACC, key).unwrap();
        assert_eq!((start.play.dungeon_battle_object_id, start.rounds.len()), (0, 0));
        assert_eq!(refusal(s.end_dungeon_battle(ACC, key, 37, &left)), GameError::UnknownBattle);
        s.start_dungeon_battle(ACC, key, 36).unwrap();
        let (play, status) = s.end_dungeon_battle(ACC, key, 36, &left).unwrap();
        assert_eq!((health(&play), status, play.latest_object_table_id), (vec![900, 0], 1, 36));
        assert_eq!(play.dungeon_battle_object_id, 36, "or the client leaves the monsters alive");
        assert_eq!(refusal(s.end_dungeon_battle(ACC, key, 36, &left)), GameError::UnknownBattle);
        let start = s.continue_dungeon(ACC, key).unwrap();
        assert_eq!((start.play.dungeon_battle_object_id, start.rounds.len()), (0, 0));
        assert_eq!(health(&s.use_dungeon_object(ACC, key, 41, 0).unwrap().play), [900, 700]);
    }

    #[test]
    fn a_mercenary_cannot_leave_during_a_dungeon() {
        let (_dir, s, mut heroes) = ready();
        let merc = hero(&s, 501, 1, 3);
        heroes.push((merc, 100));
        let key = enter(&s, &heroes);
        assert_eq!(refusal(s.retire_heroes(ACC, &[merc])), GameError::HeroInDungeon);
        s.end_dungeon(ACC, key).unwrap();
        s.retire_heroes(ACC, &[merc]).unwrap();
    }

    #[test]
    fn only_objects_of_the_dungeon_can_be_used() {
        let (_dir, s, heroes) = ready();
        assert_eq!(refusal(s.enter_dungeon(ACC, 9, &heroes)), GameError::UnknownDungeon);
        assert_eq!(refusal(s.enter_dungeon(ACC, 2, &heroes)), GameError::StageClosed);
        let key = enter(&s, &heroes);
        let touch = |object, position| s.use_dungeon_object(ACC, key, object, position);
        assert_eq!(refusal(touch(94, 0)), GameError::UnknownDungeonObject);
        assert_eq!(refusal(touch(42, 0)), GameError::WrongDungeonObject);
        assert_eq!(refusal(s.start_dungeon_battle(ACC, key, 38)), GameError::WrongDungeonObject);
        assert_eq!(refusal(s.end_dungeon_battle(ACC, key, 42, &[])), GameError::UnknownBattle);
        assert_eq!(touch(143, 200).unwrap().status, 1);
        // The tables put the first door into no room and the entrance of room 4 into another dungeon.
        assert_eq!(touch(72, 1).unwrap().status, 1);
        assert_eq!((touch(43, 1).unwrap().status, refusal(touch(1, 0))), (1, GameError::UnknownDungeonObject));
        s.end_dungeon(ACC, key).unwrap();
        let start = s.enter_dungeon(ACC, 1, &heroes).unwrap();
        let door = start.objects.iter().find(|o| o.dungeon_object_table_id == 43).unwrap();
        assert_eq!(door.object_status, 0);
        let touch = |object, position| s.use_dungeon_object(ACC, start.play.dungeon_key, object, position);
        // Another battle ends the visit.
        s.start_plain_battle(ACC, BattleKind::Wargame, 1).unwrap();
        assert_eq!(refusal(touch(143, 1)), GameError::UnknownDungeonVisit);
        assert_eq!(refusal(s.continue_dungeon(ACC, key)), GameError::UnknownDungeonVisit);
    }
}

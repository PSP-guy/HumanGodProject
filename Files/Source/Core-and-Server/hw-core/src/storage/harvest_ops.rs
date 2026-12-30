//! Trait harvest: an area is recaptured in a battle, then heroes guard it for hours and bring back traits.
//! At the end monsters may attack; beating them pays more, giving up still pays the guards.

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use crate::dto::{ChangedTraitInventoryData, TraitHarvestData};
use crate::game_error::GameError;
use crate::growth_tables::growth_tables;
use crate::random;
use crate::stage_tables::{stage_tables, Harvest};
use crate::storage::battle_state::{check_party, finish_battle, start_battle, BattleKind};
use crate::storage::stage_ops::require_cleared;
use crate::storage::trait_ops::store_harvest;
use crate::storage::{byte, now_ms, NormalizedStore};

const MAX_GUARDS: usize = 9;
/// Smallest rarity of a guard.
const GUARD_RARITY: u8 = 5;

type HarvestReward = (TraitHarvestData, Vec<ChangedTraitInventoryData>);

/// `None` until the area is recaptured.
fn load(tx: &Transaction, uid: i64, id: u16) -> Result<Option<TraitHarvestData>> {
    let sql = "SELECT started_at_ms, monsters FROM harvests WHERE uid = ?1 AND harvest_id = ?2";
    let row = tx.query_row(sql, params![uid, id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((harvest_started_time, monster_group_id)) = row else { return Ok(None) };
    let mut data =
        TraitHarvestData { harvest_table_id: id, harvest_started_time, monster_group_id, ..Default::default() };
    let mut guards =
        tx.prepare("SELECT slot, hero_idx FROM harvest_guards WHERE uid = ?1 AND harvest_id = ?2 ORDER BY slot")?;
    for row in guards.query_map(params![uid, id], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)))? {
        let (slot, hero) = row?;
        if let Some(place) = slots(&mut data).into_iter().nth(slot.max(0) as usize) {
            *place = hero;
        }
    }
    Ok(Some(data))
}

fn slots(data: &mut TraitHarvestData) -> [&mut i64; MAX_GUARDS] {
    [
        &mut data.hero_idx1,
        &mut data.hero_idx2,
        &mut data.hero_idx3,
        &mut data.hero_idx4,
        &mut data.hero_idx5,
        &mut data.hero_idx6,
        &mut data.hero_idx7,
        &mut data.hero_idx8,
        &mut data.hero_idx9,
    ]
}

pub(super) fn load_harvests(tx: &Transaction, uid: i64) -> Result<Vec<TraitHarvestData>> {
    let mut ids: Vec<u16> = stage_tables().harvests.keys().copied().collect();
    ids.sort_unstable();
    let rows: Vec<_> = ids.into_iter().map(|id| load(tx, uid, id)).collect::<Result<_>>()?;
    Ok(rows.into_iter().flatten().collect())
}

fn find(id: u16) -> Result<&'static Harvest, GameError> {
    stage_tables().harvests.get(&id).ok_or(GameError::UnknownHarvest)
}

fn is_ready(harvest: &Harvest, data: &TraitHarvestData, now: i64) -> bool {
    now >= data.harvest_started_time + harvest.duration_s * 1000
}

/// Sends the guards home. The area stays recaptured.
fn clear(tx: &Transaction, uid: i64, id: u16) -> Result<()> {
    tx.execute("DELETE FROM harvest_guards WHERE uid = ?1 AND harvest_id = ?2", params![uid, id])?;
    tx.execute(
        "INSERT OR REPLACE INTO harvests (uid, harvest_id, started_at_ms, monsters) VALUES (?1, ?2, 0, 0)",
        params![uid, id],
    )?;
    Ok(())
}

/// Traits for the guards who are still there.
fn guard_traits(tx: &Transaction, harvest: &Harvest, data: &mut TraitHarvestData) -> Result<u32> {
    let mut count = 0;
    let mut demigod_paid = false;
    for idx in slots(data).into_iter().map(|idx| *idx).filter(|idx| *idx != 0) {
        let sql = "SELECT rarity_level, demigod_group FROM heroes WHERE hero_idx = ?1";
        let (rarity, demigod) = tx.query_row(sql, [idx], |r| Ok((byte(r, 0)?, byte(r, 1)? > 0)))?;
        let first_demigod = demigod && !demigod_paid;
        demigod_paid |= demigod;
        count += if first_demigod { harvest.demigod_traits } else { harvest.hero_traits };
        count += u32::from(rarity.saturating_sub(GUARD_RARITY)) * harvest.rarity_traits;
    }
    Ok(count)
}

/// Draws the rarity first and then one of its traits.
fn draw(odds: &[u32], count: u32) -> Vec<u16> {
    let one = || {
        let pool = growth_tables().trait_pool(random::weighted(odds.iter().copied())? as u8 + 1);
        Some(pool[random::weighted(pool.iter().map(|t| t.1))?].0)
    };
    (0..count).filter_map(|_| one()).collect()
}

impl NormalizedStore {
    /// The battle that recaptures an area, or the one against the monsters at the end of a guard.
    pub fn start_harvest_battle(&self, account_id: &str, id: u16, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            let harvest = find(id)?;
            require_cleared(tx, uid, stage_tables().harvest_stage, 0)?;
            if let Some(data) = load(tx, uid, id)? {
                let attacked = data.harvest_started_time > 0 && data.monster_group_id > 0;
                if !attacked || !is_ready(harvest, &data, now_ms()) {
                    return Err(GameError::NoHarvestBattle.into());
                }
            }
            let party = check_party(tx, uid, party, 1, &[])?;
            start_battle(tx, uid, BattleKind::Harvest, id.into(), 0, &party)
        })
    }

    /// Pays a victory, and the guards if there were any.
    pub fn end_harvest_battle(&self, account_id: &str, key: i64) -> Result<HarvestReward> {
        self.change(account_id, |tx, uid| {
            let id = finish_battle(tx, uid, key, BattleKind::Harvest)?.id as u16;
            let harvest = find(id)?;
            let mut traits = draw(&harvest.battle_odds, harvest.battle_traits);
            if let Some(mut data) = load(tx, uid, id)?.filter(|d| d.harvest_started_time > 0) {
                traits.extend(draw(&harvest.guard_odds, guard_traits(tx, harvest, &mut data)?));
            }
            clear(tx, uid, id)?;
            let data = load(tx, uid, id)?.ok_or(GameError::UnknownHarvest)?;
            Ok((data, store_harvest(tx, uid, &traits)?))
        })
    }

    /// The first hero must be a demigod. Whether monsters will come is decided now, as the client expects.
    pub fn start_guard(&self, account_id: &str, id: u16, heroes: &[i64]) -> Result<TraitHarvestData> {
        self.change(account_id, |tx, uid| {
            let harvest = find(id)?;
            let data = load(tx, uid, id)?.ok_or(GameError::HarvestNotCaptured)?;
            if data.harvest_started_time > 0 {
                return Err(GameError::HarvestStarted.into());
            }
            let heroes: Vec<i64> = heroes.iter().copied().filter(|idx| *idx > 0).collect();
            if heroes.is_empty() || heroes.len() > MAX_GUARDS {
                return Err(GameError::WrongGuardCount.into());
            }
            for (slot, idx) in heroes.iter().enumerate() {
                let sql = "SELECT hero_table_id, rarity_level, demigod_group FROM heroes
                           WHERE uid = ?1 AND hero_idx = ?2";
                let hero = tx.query_row(sql, [uid, *idx], |r| Ok((r.get(0)?, byte(r, 1)?, byte(r, 2)? > 0)));
                let (table_id, rarity, demigod): (i32, u8, bool) = hero.optional()?.ok_or(GameError::UnknownHero)?;
                let mercenary = growth_tables().hero(table_id).is_none_or(|h| h.mercenary);
                if mercenary || rarity < GUARD_RARITY || (slot == 0 && !demigod) {
                    return Err(GameError::HeroCannotGuard.into());
                }
                let added = tx.execute(
                    "INSERT OR IGNORE INTO harvest_guards (hero_idx, uid, harvest_id, slot) VALUES (?1, ?2, ?3, ?4)",
                    params![idx, uid, id, slot as i64],
                )?;
                if added == 0 {
                    return Err(GameError::HeroGuardsElsewhere.into());
                }
            }
            let attacked = random::below(100) < harvest.emergency_percent;
            let group = random::below(harvest.emergency_monsters.len() as u64) as usize;
            let monsters = if attacked { harvest.emergency_monsters[group] } else { 0 };
            tx.execute(
                "UPDATE harvests SET started_at_ms = ?1, monsters = ?2 WHERE uid = ?3 AND harvest_id = ?4",
                params![now_ms(), monsters, uid, id],
            )?;
            Ok(load(tx, uid, id)?.ok_or(GameError::UnknownHarvest)?)
        })
    }

    /// Pays the guards. The player may skip the monsters this way.
    pub fn end_guard(&self, account_id: &str, id: u16) -> Result<HarvestReward> {
        self.change(account_id, |tx, uid| {
            let harvest = find(id)?;
            let guarded = load(tx, uid, id)?.filter(|d| d.harvest_started_time > 0);
            let mut data = guarded.ok_or(GameError::HarvestNotStarted)?;
            if !is_ready(harvest, &data, now_ms()) {
                return Err(GameError::HarvestNotReady.into());
            }
            let traits = draw(&harvest.guard_odds, guard_traits(tx, harvest, &mut data)?);
            clear(tx, uid, id)?;
            let data = load(tx, uid, id)?.ok_or(GameError::UnknownHarvest)?;
            Ok((data, store_harvest(tx, uid, &traits)?))
        })
    }

    /// Calls the guards back without a reward.
    pub fn stop_guard(&self, account_id: &str, id: u16) -> Result<()> {
        self.change(account_id, |tx, uid| {
            load(tx, uid, id)?.filter(|d| d.harvest_started_time > 0).ok_or(GameError::HarvestNotStarted)?;
            clear(tx, uid, id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    /// A save that can start harvests: a demigod, two heroes of rarity 5 and 7.
    fn ready() -> (Dir, NormalizedStore, [i64; 3]) {
        let (dir, s) = store();
        let heroes = [hero(&s, 7, 1, 5), hero(&s, 2, 1, 5), hero(&s, 10, 1, 7)];
        set(&s, "UPDATE heroes SET demigod_group = 1 WHERE hero_table_id = 7");
        set(&s, "INSERT INTO stage_clears SELECT uid, 77, 1, 1 FROM accounts");
        (dir, s, heroes)
    }

    fn capture(s: &NormalizedStore, id: u16) -> HarvestReward {
        let key = s.start_harvest_battle(ACC, id, &[protagonist(s)]).unwrap();
        s.end_harvest_battle(ACC, key).unwrap()
    }

    fn total(traits: &[ChangedTraitInventoryData]) -> i32 {
        traits.iter().map(|t| t.changed_count).sum()
    }

    fn let_time_pass(s: &NormalizedStore, monsters: i32) {
        set(s, &format!("UPDATE harvests SET started_at_ms = started_at_ms - 72000000, monsters = {monsters}"));
    }

    #[test]
    fn an_area_is_recaptured_guarded_and_paid_once() {
        let (_dir, s, heroes) = ready();
        assert_eq!(refusal(s.start_guard(ACC, 1, &heroes)), GameError::HarvestNotCaptured);
        let (data, traits) = capture(&s, 1);
        assert_eq!((data.harvest_table_id, data.harvest_started_time, total(&traits)), (1, 0, 3));
        assert_eq!(refusal(s.start_harvest_battle(ACC, 1, &[])), GameError::NoHarvestBattle);
        assert_eq!(refusal(s.end_guard(ACC, 1)), GameError::HarvestNotStarted);

        let data = s.start_guard(ACC, 1, &heroes).unwrap();
        assert_eq!(
            [data.hero_idx1, data.hero_idx2, data.hero_idx3, data.hero_idx4],
            [heroes[0], heroes[1], heroes[2], 0]
        );
        assert_eq!(refusal(s.start_guard(ACC, 1, &heroes)), GameError::HarvestStarted);
        assert_eq!(refusal(s.end_guard(ACC, 1)), GameError::HarvestNotReady);
        assert_eq!(s.load_account_bundle(ACC).unwrap().stages.harvests[0], data);
        let_time_pass(&s, 0);
        assert_eq!(refusal(s.start_harvest_battle(ACC, 1, &[])), GameError::NoHarvestBattle);
        // Two for the demigod, one for each other hero, two for rarity 7.
        let (data, traits) = s.end_guard(ACC, 1).unwrap();
        assert_eq!((total(&traits), data.harvest_started_time, data.hero_idx1), (6, 0, 0));
        assert_eq!(refusal(s.end_guard(ACC, 1)), GameError::HarvestNotStarted);
    }

    #[test]
    fn monsters_pay_more_but_can_be_skipped() {
        let (_dir, s, heroes) = ready();
        capture(&s, 1);
        s.start_guard(ACC, 1, &heroes).unwrap();
        set(&s, "UPDATE harvests SET monsters = 140001");
        assert_eq!(refusal(s.start_harvest_battle(ACC, 1, &[])), GameError::NoHarvestBattle);
        let_time_pass(&s, 140_001);
        let (data, traits) = capture(&s, 1);
        assert_eq!((total(&traits), data.harvest_started_time, data.monster_group_id), (6 + 3, 0, 0));
        s.start_guard(ACC, 1, &heroes).unwrap();
        let_time_pass(&s, 140_001);
        let key = s.start_harvest_battle(ACC, 1, &[]).unwrap();
        s.drop_battle(ACC, key).unwrap();
        assert_eq!(total(&s.end_guard(ACC, 1).unwrap().1), 6);
        assert_eq!(refusal(s.end_harvest_battle(ACC, key)), GameError::UnknownBattle);
    }

    #[test]
    fn guards_must_fit() {
        let (_dir, s, [god, five, seven]) = ready();
        capture(&s, 1);
        capture(&s, 2);
        let four = hero(&s, 12, 1, 4);
        let mercenary = hero(&s, 501, 1, 5);
        let start = |id, heroes: &[i64]| s.start_guard(ACC, id, heroes);
        for wrong in [vec![five], vec![god, four], vec![god, mercenary]] {
            assert_eq!(refusal(start(1, &wrong)), GameError::HeroCannotGuard);
        }
        assert_eq!(refusal(start(1, &[])), GameError::WrongGuardCount);
        assert_eq!(refusal(start(1, &[god; 10])), GameError::WrongGuardCount);
        assert_eq!(refusal(start(1, &[god, god])), GameError::HeroGuardsElsewhere);
        assert_eq!(refusal(start(1, &[god, 999])), GameError::UnknownHero);
        assert_eq!(refusal(start(9, &[god])), GameError::UnknownHarvest);
        start(1, &[god, seven]).unwrap();
        assert_eq!(refusal(start(2, &[god])), GameError::HeroGuardsElsewhere);
        s.stop_guard(ACC, 1).unwrap();
        assert_eq!(refusal(s.stop_guard(ACC, 1)), GameError::HarvestNotStarted);
        start(2, &[god]).unwrap();
    }

    #[test]
    fn a_missing_guard_does_not_stop_the_others() {
        let (_dir, s, heroes) = ready();
        capture(&s, 1);
        s.start_guard(ACC, 1, &heroes).unwrap();
        let_time_pass(&s, 0);
        s.connect().unwrap().execute("DELETE FROM heroes WHERE hero_idx = ?1", [heroes[0]]).unwrap();
        assert_eq!(total(&s.end_guard(ACC, 1).unwrap().1), 1 + 3);
    }

    #[test]
    fn a_full_store_takes_what_fits() {
        let (_dir, s, heroes) = ready();
        capture(&s, 1);
        s.start_guard(ACC, 1, &heroes).unwrap();
        let_time_pass(&s, 0);
        let all: Vec<_> = (1..=7).flat_map(|r| growth_tables().trait_pool(r)).map(|t| t.0).collect();
        for id in all {
            set(&s, &format!("INSERT OR REPLACE INTO traits SELECT uid, {id}, 50000 FROM accounts"));
        }
        assert_eq!(total(&s.end_guard(ACC, 1).unwrap().1), 0);
        assert_eq!(refusal(s.end_guard(ACC, 1)), GameError::HarvestNotStarted);
    }
}

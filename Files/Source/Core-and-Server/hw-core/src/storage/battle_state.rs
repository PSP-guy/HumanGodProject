//! Battles that are running: who takes part, saved rounds, going back and continuing after a restart.
//! A battle ends exactly once, because ending it removes its row.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};

use crate::dto::{BattleInfo, ResultWealthData};
use crate::game_error::GameError;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::growth_tables;
use crate::stage_tables::stage_tables;
use crate::storage::event_ops::can_resume;
use crate::storage::ledger;
use crate::storage::{byte, now_ms, NormalizedStore};

/// The numbers are those of `EPlayingStageType` in the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattleKind {
    Stage = 1,
    Dungeon = 2,
    Daily = 3,
    Crack = 4,
    Boss = 5,
    EventStage = 6,
    EventChallenge = 7,
    BackStory = 8,
    EventDefence = 9,
    Wargame = 10,
    SpecialTraining = 11,
    Harvest = 12,
}

impl BattleKind {
    const ALL: [Self; 12] = [
        Self::Stage,
        Self::Dungeon,
        Self::Daily,
        Self::Crack,
        Self::Boss,
        Self::EventStage,
        Self::EventChallenge,
        Self::BackStory,
        Self::EventDefence,
        Self::Wargame,
        Self::SpecialTraining,
        Self::Harvest,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Stage => "stage",
            Self::Dungeon => "dungeon",
            Self::Daily => "daily",
            Self::Crack => "crack",
            Self::Boss => "boss",
            Self::EventStage => "event_stage",
            Self::EventChallenge => "event_challenge",
            Self::BackStory => "back_story",
            Self::EventDefence => "event_defence",
            Self::Wargame => "wargame",
            Self::SpecialTraining => "special_training",
            Self::Harvest => "harvest",
        }
    }
}

#[derive(Debug)]
pub(super) struct Battle {
    pub id: i32,
    /// Place in the daily list, boss difficulty, crack floor or the stage of an event.
    pub detail: i32,
    pub started_at_ms: i64,
    /// Own heroes who take part.
    pub heroes: Vec<i64>,
}

const MAX_HEROES: usize = 8;

/// Checks the own heroes of a party. Empty slots and lent heroes have no index and are left out.
/// `allowed` is the rule of the stage: 0 nobody, 1 everybody, 2 the protagonist only, 3 everybody else. The client sends the chosen party
/// to every stage, so heroes who stay at home by that rule are left out as well.
/// The first place is the one of the leader, who costs nothing: the protagonist or a demigod.
pub(super) fn check_party(tx: &Transaction, uid: i64, party: &[i64], allowed: u8, banned: &[i32]) -> Result<Vec<i64>> {
    let first = party.first().copied().unwrap_or(0);
    let party: Vec<i64> = party.iter().copied().filter(|idx| *idx > 0).collect();
    if party.iter().collect::<HashSet<_>>().len() != party.len() {
        return Err(GameError::RepeatedBattleHero.into());
    }
    if party.len() > MAX_HEROES {
        return Err(GameError::HeroNotAllowed.into());
    }
    // The rarity of the protagonist raises the limit even where he stays at home, like in the client.
    let sql = "SELECT rarity_level FROM heroes WHERE uid = ?1 AND hero_table_id = ?2";
    let leader = tx.query_row(sql, params![uid, PROTAGONIST], |r| byte(r, 0)).optional()?.unwrap_or(0);
    let limit = stage_tables().values.party_cost + i32::from(leader >= 2) + i32::from(leader >= 4);
    let mut hero = tx.prepare("SELECT hero_table_id, demigod_group FROM heroes WHERE uid = ?1 AND hero_idx = ?2")?;
    let mut fighting = Vec::new();
    let mut cost = 0;
    for idx in &party {
        let found = hero.query_row([uid, *idx], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i32>(1)? > 0))).optional()?;
        let (id, is_demigod) = found.ok_or(GameError::UnknownHero)?;
        if allowed == 0 || (allowed == 2 && id != PROTAGONIST) || (allowed == 3 && id == PROTAGONIST) {
            continue;
        }
        if banned.contains(&id) {
            return Err(GameError::HeroNotAllowed.into());
        }
        fighting.push(*idx);
        if !(is_demigod && *idx == first) {
            cost += growth_tables().hero(id).map_or(0, |h| h.cost());
        }
    }
    if cost > limit {
        return Err(GameError::OverHeroCost.into());
    }
    Ok(fighting)
}

/// Starts a battle and forgets an older one: the client plays only one at a time.
pub(super) fn start_battle(
    tx: &Transaction,
    uid: i64,
    kind: BattleKind,
    id: i32,
    detail: i32,
    heroes: &[i64],
) -> Result<i64> {
    tx.execute("DELETE FROM active_battles WHERE uid = ?1", [uid])?;
    super::write_one(
        tx,
        "INSERT INTO active_battles (uid, battle_kind, stage_id, detail, started_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![uid, kind.name(), id, detail, now_ms()],
    )?;
    let key = tx.last_insert_rowid();
    for hero in heroes {
        super::write_one(tx, "INSERT INTO battle_heroes (stage_key, hero_idx) VALUES (?1, ?2)", [key, *hero])?;
    }
    Ok(key)
}

/// Removes the battle and returns it. A second call finds nothing and is refused.
pub(super) fn finish_battle(tx: &Transaction, uid: i64, key: i64, kind: BattleKind) -> Result<Battle> {
    let mut heroes = tx.prepare("SELECT hero_idx FROM battle_heroes WHERE stage_key = ?1 ORDER BY rowid")?;
    let heroes = heroes.query_map([key], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let sql = "DELETE FROM active_battles WHERE stage_key = ?1 AND uid = ?2 AND battle_kind = ?3
               RETURNING stage_id, detail, started_at_ms";
    let battle = tx
        .query_row(sql, params![key, uid, kind.name()], |r| {
            Ok(Battle { id: r.get(0)?, detail: r.get(1)?, started_at_ms: r.get(2)?, heroes })
        })
        .optional()?;
    Ok(battle.ok_or(GameError::UnknownBattle)?)
}

/// Kind and key of a battle that can be continued, or zeros.
pub(super) fn resumable(conn: &Connection, uid: i64) -> Result<(i8, i64)> {
    let sql = "SELECT battle_kind, stage_key, stage_id, detail FROM active_battles b WHERE uid = ?1
               AND (battle_kind = 'dungeon' OR EXISTS (SELECT 1 FROM battle_rounds r WHERE r.stage_key = b.stage_key))
               ORDER BY stage_key DESC LIMIT 1";
    let row = |r: &Row| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?));
    let Some((name, key, id, detail)) = conn.query_row(sql, [uid], row).optional()? else { return Ok((0, 0)) };
    let kind = BattleKind::ALL.into_iter().find(|k| k.name() == name);
    let of_event = [BattleKind::EventStage, BattleKind::EventChallenge, BattleKind::EventDefence];
    Ok(match kind {
        Some(kind) if of_event.contains(&kind) && !can_resume(conn, uid, kind, id, detail)? => (0, 0),
        Some(kind) => (kind as i8, key),
        None => (0, 0),
    })
}

fn return_count(tx: &Transaction, uid: i64, key: i64) -> Result<Option<i32>> {
    let sql = "SELECT return_count FROM active_battles WHERE stage_key = ?1 AND uid = ?2";
    Ok(tx.query_row(sql, [key, uid], |r| r.get(0)).optional()?)
}

/// Nothing for a battle that is over.
pub(super) fn load_rounds(tx: &Transaction, uid: i64, key: i64) -> Result<(Vec<BattleInfo>, u8)> {
    let Some(count) = return_count(tx, uid, key)? else { return Ok((Vec::new(), 0)) };
    let mut rounds = tx.prepare("SELECT round, info FROM battle_rounds WHERE stage_key = ?1 ORDER BY round")?;
    let rounds = rounds.query_map([key], |r| Ok(BattleInfo { round: byte(r, 0)?, round_info: r.get(1)? }))?;
    Ok((rounds.collect::<rusqlite::Result<_>>()?, count.clamp(0, u8::MAX.into()) as u8))
}

impl NormalizedStore {
    /// For battles whose rules are not implemented yet.
    pub fn start_plain_battle(&self, account_id: &str, kind: BattleKind, id: i32) -> Result<i64> {
        self.change(account_id, |tx, uid| start_battle(tx, uid, kind, id, 0, &[]))
    }

    /// Saves the start of a round. In a crack the rounds start over on every floor.
    pub fn save_round(&self, account_id: &str, key: i64, floor: u16, round: u8, info: &str) -> Result<()> {
        self.change(account_id, |tx, uid| {
            return_count(tx, uid, key)?.ok_or(GameError::UnknownBattle)?;
            tx.execute("DELETE FROM battle_rounds WHERE stage_key = ?1 AND floor != ?2", params![key, floor])?;
            tx.execute(
                "INSERT OR REPLACE INTO battle_rounds (stage_key, round, floor, info) VALUES (?1, ?2, ?3, ?4)",
                params![key, round, floor, info],
            )?;
            Ok(())
        })
    }

    /// Saved rounds and how often the player went back. Nothing for a battle that is over.
    pub fn saved_rounds(&self, account_id: &str, key: i64) -> Result<(Vec<BattleInfo>, u8)> {
        self.change(account_id, |tx, uid| load_rounds(tx, uid, key))
    }

    /// Goes back to a saved round. The first times are free, then every time costs more crystals.
    pub fn return_to_round(&self, account_id: &str, key: i64, round: u8) -> Result<(ResultWealthData, u8)> {
        self.change(account_id, |tx, uid| {
            let count = return_count(tx, uid, key)?.ok_or(GameError::UnknownBattle)?;
            let saved = "SELECT 1 FROM battle_rounds WHERE stage_key = ?1 AND round = ?2";
            if !tx.prepare(saved)?.exists(params![key, round])? {
                return Err(GameError::UnknownRound.into());
            }
            tx.execute("DELETE FROM battle_rounds WHERE stage_key = ?1 AND round > ?2", params![key, round])?;
            tx.execute("UPDATE active_battles SET return_count = return_count + 1 WHERE stage_key = ?1", [key])?;
            let values = &stage_tables().values;
            let paid = count - values.free_returns;
            let price = if paid < 0 { 0 } else { values.return_price + values.return_price_step * paid };
            let changes = ledger::consume_crystals(tx, uid, price)?;
            Ok((changes.wealth, (count + 1).clamp(0, u8::MAX.into()) as u8))
        })
    }

    /// Forgets a battle the player gave up. Repeating it is harmless.
    pub fn drop_battle(&self, account_id: &str, key: i64) -> Result<()> {
        self.change(account_id, |tx, uid| {
            tx.execute("DELETE FROM active_battles WHERE stage_key = ?1 AND uid = ?2", [key, uid])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    #[test]
    fn a_battle_can_be_continued_and_given_up() {
        let (_dir, s) = store();
        let key = s.start_plain_battle(ACC, BattleKind::Wargame, 1).unwrap();
        let playing = || s.load_account_bundle(ACC).unwrap().stages.playing;
        assert_eq!(playing(), (0, 0), "nothing to continue before the first round");
        for round in 1..=3 {
            s.save_round(ACC, key, 0, round, &format!("round {round}")).unwrap();
        }
        s.save_round(ACC, key, 0, 3, "again").unwrap();
        assert_eq!(playing(), (10, key));
        let (rounds, count) = s.saved_rounds(ACC, key).unwrap();
        assert_eq!((rounds.len(), rounds[2].round_info.as_deref(), count), (3, Some("again"), 0));
        // The next floor of a crack starts over.
        s.save_round(ACC, key, 2, 1, "floor 2").unwrap();
        assert_eq!(s.saved_rounds(ACC, key).unwrap().0.len(), 1);

        s.drop_battle(ACC, key).unwrap();
        s.drop_battle(ACC, key).unwrap();
        assert_eq!((playing(), s.saved_rounds(ACC, key).unwrap().0.len()), ((0, 0), 0));
        assert_eq!(refusal(s.save_round(ACC, key, 0, 1, "")), GameError::UnknownBattle);
    }

    #[test]
    fn only_the_newest_battle_is_kept() {
        let (_dir, s) = store();
        let old = s.start_plain_battle(ACC, BattleKind::SpecialTraining, 1).unwrap();
        let new = s.start_plain_battle(ACC, BattleKind::SpecialTraining, 2).unwrap();
        assert_eq!(refusal(s.end_special_training(ACC, old, 5)), GameError::UnknownBattle);
        assert_eq!(s.end_special_training(ACC, new, 5).unwrap().record.special_traning_table_id, 2);
    }

    #[test]
    fn going_back_is_free_once_and_then_costs_more_each_time() {
        let (_dir, s) = store();
        let key = s.start_plain_battle(ACC, BattleKind::Wargame, 1).unwrap();
        (1..=5).for_each(|round| s.save_round(ACC, key, 0, round, "x").unwrap());
        set(&s, "UPDATE accounts SET cash_free = 20, cash = 0");
        assert_eq!(refusal(s.return_to_round(ACC, key, 9)), GameError::UnknownRound);
        let back = |round| s.return_to_round(ACC, key, round).map(|(w, n)| (w.changed_cash_free, n));
        assert_eq!([back(5).unwrap(), back(4).unwrap(), back(3).unwrap()], [(0, 1), (-5, 2), (-15, 3)]);
        assert_eq!(refusal(back(2)), GameError::NotEnoughCash);
        let (rounds, count) = s.saved_rounds(ACC, key).unwrap();
        assert_eq!((rounds.len(), count), (3, 3), "a refused return changes nothing");
    }

    #[test]
    fn parties_follow_the_rules_of_the_stage() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        let heroes: Vec<i64> = [2, 7, 10, 12, 17].map(|id| hero(&s, id, 1, 3)).into();
        let check = |party: &[i64], allowed, banned: &[i32]| {
            s.change(ACC, |tx, uid| check_party(tx, uid, party, allowed, banned))
        };
        assert_eq!(check(&[main, 0, -137, heroes[0]], 1, &[]).unwrap(), [main, heroes[0]]);
        assert_eq!(check(&[], 0, &[]).unwrap(), [0i64; 0]);
        assert_eq!(check(&[main], 2, &[]).unwrap(), [main]);
        assert_eq!(refusal(check(&[main, main], 1, &[])), GameError::RepeatedBattleHero);
        assert_eq!(refusal(check(&[main, 999], 1, &[])), GameError::UnknownHero);
        assert_eq!(check(&[main, heroes[0]], 2, &[]).unwrap(), [main]);
        assert_eq!(check(&[main, heroes[0]], 0, &[]).unwrap(), [0i64; 0]);
        assert_eq!(check(&[main, heroes[0]], 3, &[]).unwrap(), [heroes[0]]);
        assert_eq!(refusal(check(&[main, heroes[0]], 1, &[2])), GameError::HeroNotAllowed);
        assert_eq!(refusal(check(&[&[main], &heroes[..]].concat(), 1, &[])), GameError::OverHeroCost);
    }

    #[test]
    fn a_demigod_who_leads_costs_nothing() {
        let (_dir, s) = store();
        protagonist(&s);
        let party: Vec<i64> = [2, 7, 10, 12, 17].map(|id| hero(&s, id, 1, 3)).into();
        let check = |party: &[i64]| s.change(ACC, |tx, uid| check_party(tx, uid, party, 1, &[]));
        assert_eq!(refusal(check(&party)), GameError::OverHeroCost);
        set(&s, "UPDATE heroes SET demigod_group = 1 WHERE hero_table_id = 7");
        assert_eq!(refusal(check(&party)), GameError::OverHeroCost, "only the first place is free");
        set(&s, "UPDATE heroes SET demigod_group = 1 WHERE hero_table_id = 2");
        let limit = stage_tables().values.party_cost;
        let cost = |id| growth_tables().hero(id).unwrap().cost();
        let rest: i32 = [7, 10, 12, 17].map(cost).iter().sum();
        assert_eq!(check(&party).is_ok(), rest <= limit);
        assert_eq!(check(&party[..4]).unwrap(), party[..4]);
        assert!([2, 7, 10, 12].map(cost).iter().sum::<i32>() > limit, "with his cost it would be too much");
    }

    #[test]
    fn a_stronger_protagonist_leads_a_more_expensive_party() {
        let (_dir, s) = store();
        let cost = |id| growth_tables().hero(id).unwrap().cost();
        let rarity = |n| set(&s, &format!("UPDATE heroes SET rarity_level = {n} WHERE hero_table_id = 1"));
        let mut party = vec![protagonist(&s)];
        let mut sum = 0;
        for id in [2, 7, 12, 14] {
            sum += cost(id);
            party.push(hero(&s, id, 1, 3));
        }
        assert_eq!(sum, 17);
        let check = |allowed| s.change(ACC, |tx, uid| check_party(tx, uid, &party, allowed, &[]));
        rarity(1);
        assert_eq!(refusal(check(1)), GameError::OverHeroCost);
        assert_eq!(refusal(check(3)), GameError::OverHeroCost);
        rarity(2);
        check(1).unwrap();
        assert_eq!(check(3).unwrap(), party[1..], "his rarity counts even while he stays at home");
    }
}

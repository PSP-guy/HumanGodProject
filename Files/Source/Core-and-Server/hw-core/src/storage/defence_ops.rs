//! The defence battles of a live event. They come in rounds like the challenge, but need no battery, and each completed
//! goal pays once by itself.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

use crate::dto::{EventRewardData, LiveEventDWData, LiveEventDWStageEventData};
use crate::event_tables::{event, permanent_event, Defence, DefenceStage, Event, Running};
use crate::game_error::GameError;
use crate::mission_tables::goods;
use crate::storage::battle_state::{check_party, finish_battle, start_battle, BattleKind};
use crate::storage::event_ops::{current_event, load_clears, pack, unpack, ChallengeStage};
use crate::storage::ledger::{self, Changes};
use crate::storage::reward_ops::Gains;
use crate::storage::{byte, now_ms, NormalizedStore};

#[derive(Debug)]
pub struct DefenceEnd {
    pub stage: LiveEventDWStageEventData,
    pub reward: EventRewardData,
}

fn stage_data(at: ChallengeStage, goals: u8) -> LiveEventDWStageEventData {
    let goal = |bit: u8| goals >> bit & 1;
    LiveEventDWStageEventData {
        live_event_table_id: at.event,
        start_group_idx: at.round,
        stage_group_key: at.stage,
        stage_difficulty: at.difficulty,
        // The game marks this many rewards as received.
        reward_cnt: goals.count_ones() as i8,
        complete_basic_goal: goal(0),
        complete_additional_goal1: goal(1),
        complete_additional_goal2: goal(2),
        complete_additional_goal3: goal(3),
        complete_additional_goal4: goal(4),
    }
}

fn find(defence: &'static Defence, at: ChallengeStage) -> Result<&'static DefenceStage> {
    let levels = defence.stages.get(&at.stage).ok_or(GameError::UnknownDefenceStage)?;
    Ok(levels.get(&at.difficulty).ok_or(GameError::UnknownDefenceLevel)?)
}

/// Completed goals and victories of a round. What the tables do not know, as in a damaged save, is left out.
fn load(
    conn: &Connection,
    uid: i64,
    event: u16,
    round: u8,
    defence: &'static Defence,
) -> Result<Vec<(ChallengeStage, u8)>> {
    let mut rows = conn.prepare(
        "SELECT stage, difficulty, goals FROM defence_clears
         WHERE uid = ?1 AND event_id = ?2 AND round = ?3 ORDER BY stage, difficulty",
    )?;
    let rows = rows.query_map(params![uid, event, round], |r| {
        let at = ChallengeStage { event, round, stage: byte(r, 0)?, difficulty: byte(r, 1)? };
        Ok((at, byte(r, 2)? & ALL_GOALS))
    })?;
    let mut wins = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    wins.retain(|(at, goals)| goals & 1 == 1 && find(defence, *at).is_ok());
    Ok(wins)
}

const ALL_GOALS: u8 = 0b11111;

fn paid_level(conn: &Connection, uid: i64, event: u16, round: u8) -> Result<u8> {
    let sql = "SELECT reward_level FROM defence_rewards WHERE uid = ?1 AND event_id = ?2 AND round = ?3";
    Ok(conn.query_row(sql, params![uid, event, round], |r| byte(r, 0)).optional()?.unwrap_or(0))
}

/// `None` if the player still looks at an older round or event. The answer then makes the client load it anew.
fn open(conn: &Connection, uid: i64, id: u16, round: u8, now: i64) -> Result<Option<(Running, &'static Defence)>> {
    let found = event(id).ok_or(GameError::UnknownEvent)?;
    if !(1..=found.defence_rounds()).contains(&round.into()) {
        return Err(GameError::UnknownDefence.into());
    }
    let running = current_event(conn, uid, now)?.filter(|e| e.id == id && e.is_open(now));
    Ok(running.and_then(|e| e.defence(now).filter(|(n, _)| *n == round).map(|(_, d)| (e, d))))
}

/// What the client shows about the round of this time.
pub(super) fn shown(
    conn: &Connection,
    uid: i64,
    event: &Running,
    now: i64,
) -> Result<(Option<LiveEventDWData>, Vec<LiveEventDWStageEventData>)> {
    let Some((round, defence)) = event.defence(now) else { return Ok(Default::default()) };
    let reward_level = paid_level(conn, uid, event.id, round)?;
    let stages = load(conn, uid, event.id, round, defence)?;
    let stages = stages.into_iter().map(|(at, goals)| stage_data(at, goals)).collect();
    Ok((Some(LiveEventDWData { live_event_table_id: event.id, start_group_idx: round, reward_level }), stages))
}

/// Battles won at any difficulty, in all rounds, and how many there are.
pub(super) fn progress(conn: &Connection, uid: i64, id: u16) -> Result<(usize, usize)> {
    let Some((event, all)) = permanent_event(id).and_then(|e| Some((e, e.defences.first()?))) else {
        return Ok((0, 0));
    };
    let mut won = HashSet::new();
    let rounds = [(1, 0)].into_iter().chain(event.defence_moves.iter().map(|m| (m.round, m.stages)));
    let mut rows =
        conn.prepare("SELECT round, stage FROM defence_clears WHERE uid = ?1 AND event_id = ?2 AND goals & 1")?;
    let rows = rows.query_map(params![uid, id], |r| Ok((byte(r, 0)?, byte(r, 1)?)))?;
    for row in rows {
        let (round, stage) = row?;
        let place = rounds.clone().find(|r| r.0 == round).and_then(|r| stage.checked_add(r.1));
        won.extend(place.filter(|p| all.stages.contains_key(p)));
    }
    Ok((won.len(), all.stages.len()))
}

/// The highest difficulty that was won in each battle, in any round.
pub(super) fn best_wins(conn: &Connection, uid: i64, event: &Event) -> Result<HashMap<i32, i64>> {
    let mut rows =
        conn.prepare("SELECT stage, difficulty FROM defence_clears WHERE uid = ?1 AND event_id = ?2 AND goals & 1")?;
    let rows = rows.query_map(params![uid, event.id], |r| Ok((byte(r, 0)?, r.get::<_, i64>(1)?)))?;
    let mut best = HashMap::new();
    for row in rows {
        let (stage, difficulty) = row?;
        let highest = best.entry(event.defence_place(stage).into()).or_insert(0);
        *highest = difficulty.max(*highest);
    }
    Ok(best)
}

impl NormalizedStore {
    /// `None` if this round is over.
    pub fn start_defence(&self, account_id: &str, at: ChallengeStage, party: &[i64]) -> Result<Option<i64>> {
        self.change(account_id, |tx, uid| {
            let Some((event, defence)) = open(tx, uid, at.event, at.round, now_ms())? else { return Ok(None) };
            find(defence, at)?;
            if defence.gate != 0 && !load_clears(tx, uid, &event)?.contains_key(&defence.gate) {
                return Err(GameError::StageClosed.into());
            }
            let party = check_party(tx, uid, party, 1, &[])?;
            if party.is_empty() {
                return Err(GameError::HeroNotAllowed.into());
            }
            Ok(Some(start_battle(tx, uid, BattleKind::EventDefence, at.event.into(), pack(at), &party)?))
        })
    }

    /// `None` if the round ended during the battle.
    pub fn end_defence(
        &self,
        account_id: &str,
        key: i64,
        goals: &[i32],
    ) -> Result<(ChallengeStage, Option<DefenceEnd>)> {
        self.change(account_id, |tx, uid| {
            let battle = finish_battle(tx, uid, key, BattleKind::EventDefence)?;
            let at = unpack(battle.id, battle.detail);
            let Some((_, defence)) = open(tx, uid, at.event, at.round, now_ms())? else { return Ok((at, None)) };
            let stage = find(defence, at)?;
            let done = stage.completed(goals);
            if done == 0 {
                return Err(GameError::BattleNotWon.into());
            }
            let wins = load(tx, uid, at.event, at.round, defence)?;
            let before = wins.iter().find(|w| w.0 == at).map_or(0, |w| w.1);
            let now_done = tx.query_row(
                "INSERT INTO defence_clears (uid, event_id, round, stage, difficulty, goals)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(uid, event_id, round, stage, difficulty) DO UPDATE SET
                     goals = goals | excluded.goals
                 RETURNING goals",
                params![uid, at.event, at.round, at.stage, at.difficulty, done],
                |r| byte(r, 0),
            )?;
            let reward =
                Gains::roll(stage.new_rewards(before, now_done).iter().copied())?.pay(tx, uid, &battle.heroes)?;
            Ok((at, Some(DefenceEnd { stage: stage_data(at, now_done), reward })))
        })
    }

    /// Pays every level up to the wanted one. `None` if this round is over.
    pub fn claim_defence(&self, account_id: &str, id: u16, round: u8, level: u8) -> Result<Option<Changes>> {
        self.change(account_id, |tx, uid| {
            let Some((_, defence)) = open(tx, uid, id, round, now_ms())? else { return Ok(None) };
            let paid = paid_level(tx, uid, id, round)?;
            let (from, to) = (usize::from(paid), usize::from(level));
            if to > defence.rewards.len() {
                return Err(GameError::DefenceRewardMax.into());
            }
            if to <= from {
                return Err(GameError::DefenceRewardPaid.into());
            }
            let goals: u32 = load(tx, uid, id, round, defence)?.iter().map(|w| w.1.count_ones()).sum();
            if (goals as i32) < defence.rewards[to - 1].0 {
                return Err(GameError::MissingDefenceGoals.into());
            }
            let sql =
                "INSERT OR REPLACE INTO defence_rewards (uid, event_id, round, reward_level) VALUES (?1, ?2, ?3, ?4)";
            tx.execute(sql, params![uid, id, round, level])?;
            Ok(Some(ledger::grant(tx, uid, &goods(defence.rewards[from..to].iter().map(|r| &r.1)))?))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reset_clock::DAY_MS;
    use crate::storage::test_support::*;

    const START: i64 = 1_798_160_400_000; // 2026-12-25 10:00 in Korea

    fn ready(id: u16) -> (Dir, NormalizedStore, i64) {
        CLOCK.set(Some(START));
        let (dir, s) = store();
        s.load_login_bundle(ACC).unwrap();
        s.choose_event(ACC, Some(id), 1, false).unwrap();
        let main = protagonist(&s);
        (dir, s, main)
    }

    fn place(event: u16, round: u8, stage: u8, difficulty: u8) -> ChallengeStage {
        ChallengeStage { event, round, stage, difficulty }
    }

    #[test]
    fn each_number_of_goals_pays_once() {
        let (_dir, s, main) = ready(26);
        let at = place(26, 1, 2, 1);
        let fight = |goals: &[i32]| {
            let key = s.start_defence(ACC, at, &[main]).unwrap().unwrap();
            s.end_defence(ACC, key, goals)
        };
        assert_eq!(refusal(fight(&[39])), GameError::BattleNotWon);
        assert!(s.event_state(ACC).unwrap().defence_stages.is_empty());
        let paid = |goals: &[i32]| {
            let end = fight(goals).unwrap().1.unwrap();
            (end.stage, end.reward.changed_item_datas.unwrap_or_default().len())
        };
        let (stage, items) = paid(&[1, 38]);
        assert_eq!(
            (stage.complete_basic_goal, stage.complete_additional_goal1, stage.complete_additional_goal3),
            (1, 0, 1)
        );
        assert!(items > 0 && stage.reward_cnt == 2);
        assert_eq!(paid(&[1]).1, 0, "nothing new");
        let (stage, items) = paid(&[1, 39]);
        assert_eq!((stage.complete_additional_goal1, stage.complete_additional_goal3, stage.reward_cnt), (1, 1, 3));
        assert!(items > 0);
        let state = s.event_state(ACC).unwrap();
        assert_eq!((state.defence_stages, state.defence.unwrap().reward_level), (vec![stage], 0));
        let key = s.start_defence(ACC, at, &[main]).unwrap().unwrap();
        s.end_defence(ACC, key, &[1]).unwrap();
        assert_eq!(refusal(s.end_defence(ACC, key, &[1])), GameError::UnknownBattle);
    }

    #[test]
    fn completed_goals_open_rewards_and_achievements() {
        let (_dir, s, main) = ready(26);
        let claim = |level| s.claim_defence(ACC, 26, 1, level);
        assert_eq!(refusal(claim(1)), GameError::MissingDefenceGoals);
        for difficulty in [1, 3] {
            let key = s.start_defence(ACC, place(26, 1, 1, difficulty), &[main]).unwrap().unwrap();
            s.end_defence(ACC, key, &[1, 39, 37, 38, 17]).unwrap();
        }
        assert_eq!(refusal(claim(3)), GameError::MissingDefenceGoals);
        assert_eq!(claim(2).unwrap().unwrap().items.len(), 2);
        assert_eq!(refusal(claim(2)), GameError::DefenceRewardPaid);
        assert_eq!(refusal(claim(16)), GameError::DefenceRewardMax);
        let state = s.event_state(ACC).unwrap();
        assert_eq!(state.defence.unwrap().reward_level, 2);
        let count = |id| state.achievements.iter().find(|a| a.event_achievement_table_id == id).unwrap().cur_count;
        assert_eq!([317, 318].map(count), [3, 0], "the highest difficulty counts");
        s.choose_event(ACC, Some(26), 1, true).unwrap();
        let state = s.event_state(ACC).unwrap();
        assert!(state.defence_stages.is_empty() && state.defence.unwrap().reward_level == 0, "it starts over");
    }

    #[test]
    fn a_round_ends_with_the_next_one() {
        let (_dir, s, main) = ready(33);
        s.choose_event(ACC, None, 1, false).unwrap();
        // The original calendar.
        let first = event(33).unwrap().start + 13 * DAY_MS;
        CLOCK.set(Some(first));
        let start = |round| s.start_defence(ACC, place(33, round, 1, 1), &[main]);
        let key = start(1).unwrap().unwrap();
        s.save_round(ACC, key, 0, 1, "{}").unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().stages.playing, (9, key));
        assert!(start(2).unwrap().is_none(), "not yet");
        let key = start(1).unwrap().unwrap();
        CLOCK.set(Some(first + 11 * DAY_MS));
        s.save_round(ACC, key, 0, 1, "{}").unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().stages.playing, (0, 0), "its round is over");
        assert!(s.end_defence(ACC, key, &[3]).unwrap().1.is_none());
        assert!(start(1).unwrap().is_none() && s.claim_defence(ACC, 33, 1, 1).unwrap().is_none());
        assert_eq!(s.event_state(ACC).unwrap().defence.unwrap().start_group_idx, 2);
        let key = start(2).unwrap().unwrap();
        assert_eq!(s.end_defence(ACC, key, &[3]).unwrap().1.unwrap().stage.start_group_idx, 2);
    }

    #[test]
    fn a_permanent_event_has_both_rounds_at_once() {
        let (_dir, s, main) = ready(33);
        set(&s, "INSERT INTO defence_clears SELECT uid, 33, 1, 1, 1, 31 FROM accounts");
        set(&s, "INSERT INTO defence_clears SELECT uid, 33, 2, 1, 4, 31 FROM accounts");
        set(&s, "INSERT INTO defence_clears SELECT uid, 33, 1, 1, 2, 31 FROM accounts");
        set(&s, "INSERT INTO defence_clears SELECT uid, 33, 2, 255, 1, 31 FROM accounts");
        let events = s.event_choice(ACC).unwrap().events;
        let progress = |id| events.iter().find(|e| e.id == id).unwrap().defence_progress;
        assert_eq!([33, 26, 41].map(progress), [(2, 6), (0, 3), (0, 0)], "each battle counts once");
        set(&s, "DELETE FROM defence_clears WHERE stage = 255 OR difficulty = 2");
        set(&s, "INSERT INTO defence_rewards SELECT uid, 33, 2, 1 FROM accounts");
        let shown = s.event_state(ACC).unwrap();
        assert_eq!(shown.defence.unwrap().reward_level, 0);
        let stages: Vec<_> = shown.defence_stages.iter().map(|s| (s.start_group_idx, s.stage_group_key)).collect();
        assert_eq!(stages, [(1, 1), (1, 4)]);
        let key = s.start_defence(ACC, place(33, 1, 6, 1), &[main]).unwrap().unwrap();
        assert_eq!(s.end_defence(ACC, key, &[3]).unwrap().1.unwrap().stage.stage_group_key, 6);
        assert_eq!(refusal(s.start_defence(ACC, place(33, 1, 7, 1), &[main])), GameError::UnknownDefenceStage);
        assert_eq!(refusal(s.claim_defence(ACC, 33, 1, 31)), GameError::DefenceRewardMax);
        assert!(s.start_defence(ACC, place(33, 2, 1, 1), &[main]).unwrap().is_none(), "the client loads it anew");
    }

    #[test]
    fn wrong_places_are_refused() {
        let (_dir, s, main) = ready(23);
        let start = |at, party: &[i64]| refusal(s.start_defence(ACC, at, party));
        assert_eq!(start(place(23, 1, 1, 1), &[main]), GameError::StageClosed, "stage 11 comes first");
        set(&s, "INSERT INTO event_stage_clears SELECT uid, 23, 11, 1, 1 FROM accounts");
        assert!(s.start_defence(ACC, place(23, 1, 1, 1), &[main]).unwrap().is_some());
        assert_eq!(start(place(23, 1, 1, 1), &[]), GameError::HeroNotAllowed);
        assert_eq!(start(place(23, 1, 3, 1), &[main]), GameError::UnknownDefenceStage);
        assert_eq!(start(place(23, 1, 1, 5), &[main]), GameError::UnknownDefenceLevel);
        assert_eq!(start(place(23, 3, 1, 1), &[main]), GameError::UnknownDefence);
        assert_eq!(start(place(41, 1, 1, 1), &[main]), GameError::UnknownDefence);
        assert_eq!(start(place(999, 1, 1, 1), &[main]), GameError::UnknownEvent);
        assert!(s.start_defence(ACC, place(26, 1, 1, 1), &[main]).unwrap().is_none(), "another event runs");
    }
}

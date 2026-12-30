//! Main, sub and daily stages, and everything about battles that the login needs.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::dto::{
    BossChoiceData, ContentsTicketData, CrackFloorData, DailyStageEventData, DeepCrackExploreData, DungeonData,
    EventRewardData, StageEventData, TraitHarvestData,
};
use crate::game_error::GameError;
use crate::game_tables::tables;
use crate::reset_clock::day_number;
use crate::stage_tables::{stage_tables, Stage, DAILY_STAGE};
use crate::storage::battle_state::{check_party, finish_battle, resumable, start_battle, BattleKind};
use crate::storage::goals::{count, Deed};
use crate::storage::reward_ops::Gains;
use crate::storage::ticket_ops::{load_tickets, require_ticket, use_ticket};
use crate::storage::{boss_ops, byte, crack_ops, dungeon_ops, event_ops, harvest_ops, now_ms, word, NormalizedStore};

/// What the login tells about battles.
#[derive(Debug, Clone, Default)]
pub struct StageState {
    pub tickets: Vec<ContentsTicketData>,
    pub boss_tickets_bought: u8,
    pub daily: Vec<DailyStageEventData>,
    pub dungeons: Vec<DungeonData>,
    pub bosses: Vec<BossChoiceData>,
    pub cracks: Vec<CrackFloorData>,
    pub deep_crack: DeepCrackExploreData,
    pub harvests: Vec<TraitHarvestData>,
    /// Kind and key of a battle that can be continued, or zeros.
    pub playing: (i8, i64),
}

pub(super) fn load_stage_state(tx: &Transaction, uid: i64) -> Result<StageState> {
    let now = now_ms();
    let (tickets, boss_tickets_bought) = load_tickets(tx, uid, now)?;
    Ok(StageState {
        tickets,
        boss_tickets_bought,
        daily: daily_list(tx, uid, now)?,
        dungeons: dungeon_ops::load_dungeons(tx, uid)?,
        bosses: boss_ops::beaten_today(tx, uid, now)?,
        cracks: crack_ops::load_progress(tx, uid, now)?,
        deep_crack: crack_ops::deep_crack(now),
        harvests: harvest_ops::load_harvests(tx, uid)?,
        playing: resumable(tx, uid)?,
    })
}

#[derive(Debug)]
pub struct StageEnd {
    pub stage: StageEventData,
    /// Stages that this victory opened.
    pub opened: Vec<i32>,
    pub tickets: Vec<ContentsTicketData>,
    pub reward: EventRewardData,
}

#[derive(Debug)]
pub struct DailyEnd {
    pub place: u8,
    /// The day changed during the battle, so the list of today is another one.
    pub new_day: bool,
    pub tickets: Vec<ContentsTicketData>,
    pub reward: EventRewardData,
}

fn stage_data(stage_event_table_id: i32, goals: u8, count: i64) -> StageEventData {
    let goal = |bit: u8| goals >> bit & 1;
    StageEventData {
        stage_event_table_id,
        reward_cnt: count.clamp(0, i8::MAX.into()) as i8,
        complete_basic_goal: goal(0),
        complete_additional_goal1: goal(1),
        complete_additional_goal2: goal(2),
        complete_additional_goal3: goal(3),
        complete_additional_goal4: goal(4),
        complete_additional_goal5: goal(5),
    }
}

/// Cleared stages and dungeons.
pub(super) fn cleared(conn: &Connection, uid: i64) -> Result<(HashSet<i32>, HashSet<i32>)> {
    let ids = |sql| -> Result<HashSet<i32>> {
        Ok(conn.prepare(sql)?.query_map([uid], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    };
    Ok((
        ids("SELECT stage_id FROM stage_clears WHERE uid = ?1 AND goals & 1")?,
        ids("SELECT dungeon_id FROM dungeon_clears WHERE uid = ?1")?,
    ))
}

/// Open stages that are not cleared yet, as far as the client must be told.
pub(super) fn opened(conn: &Connection, uid: i64) -> Result<Vec<i32>> {
    let (stages, dungeons) = cleared(conn, uid)?;
    let mut open = stage_tables().opened(&stages, &dungeons);
    let by_region = regions_opened(conn, uid)?;
    open.retain(|id| !stage_tables().stages[id].by_region || by_region.contains(id));
    Ok(open)
}

/// Stages a region of the total assault opened: they have a row without a completed goal.
fn regions_opened(conn: &Connection, uid: i64) -> Result<HashSet<i32>> {
    let mut rows = conn.prepare("SELECT stage_id FROM stage_clears WHERE uid = ?1 AND goals & 1 = 0")?;
    let ids = rows.query_map([uid], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Refuses until the stage and the dungeon are cleared; 0 stands for none.
pub(super) fn require_cleared(conn: &Connection, uid: i64, stage: i32, dungeon: i32) -> Result<()> {
    let (stages, dungeons) = cleared(conn, uid)?;
    if (stage != 0 && !stages.contains(&stage)) || (dungeon != 0 && !dungeons.contains(&dungeon)) {
        return Err(GameError::StageClosed.into());
    }
    Ok(())
}

/// A stage that was cleared once stays open.
fn require_open(tx: &Transaction, uid: i64, id: i32, stage: &Stage) -> Result<()> {
    let (stages, dungeons) = cleared(tx, uid)?;
    if stages.contains(&id) || event_ops::is_back_entry(tx, uid, id)? {
        return Ok(());
    }
    let (hero, level) = stage.friend;
    let friend = "SELECT 1 FROM heroes WHERE uid = ?1 AND hero_table_id = ?2 AND friendship_lv >= ?3";
    let friendly = hero == 0 || tx.prepare(friend)?.exists(params![uid, hero, level])?;
    let by_region = !stage.by_region || regions_opened(tx, uid)?.contains(&id);
    if !friendly || !by_region || !stage_tables().is_open(stage, &stages, &dungeons) {
        return Err(GameError::StageClosed.into());
    }
    Ok(())
}

/// The daily stages of today. They are chosen once a day, so a higher faith level does not change them.
fn daily_list(tx: &Transaction, uid: i64, now: i64) -> Result<Vec<DailyStageEventData>> {
    let mut saved =
        tx.prepare("SELECT stage_id, done, place FROM daily_stages WHERE uid = ?1 AND day = ?2 ORDER BY place")?;
    let saved = saved.query_map([uid, day_number(now)], |r| {
        Ok(DailyStageEventData { stage_event_table_id: r.get(0)?, is_complete: byte(r, 1)?, index: byte(r, 2)? as i8 })
    })?;
    let saved = saved.collect::<rusqlite::Result<Vec<_>>>()?;
    if !saved.is_empty() {
        return Ok(saved);
    }
    let faith = tx.query_row("SELECT faith_lv FROM accounts WHERE uid = ?1", [uid], |r| word(r, 0))?;
    let list = tables().daily_stages(faith, uid, now);
    tx.execute("DELETE FROM daily_stages WHERE uid = ?1", [uid])?;
    for stage in &list {
        super::write_one(
            tx,
            "INSERT INTO daily_stages (uid, place, stage_id, day) VALUES (?1, ?2, ?3, ?4)",
            params![uid, stage.index, stage.stage_event_table_id, day_number(now)],
        )?;
    }
    Ok(list)
}

impl NormalizedStore {
    /// Main and sub stages.
    pub fn start_stage(&self, account_id: &str, stage_id: i32, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            let stage = stage_tables().stages.get(&stage_id).ok_or(GameError::UnknownStage)?;
            if stage.kind == DAILY_STAGE {
                return Err(GameError::WrongStageKind.into());
            }
            require_open(tx, uid, stage_id, stage)?;
            require_ticket(tx, uid, stage.ticket, now_ms())?;
            let party = check_party(tx, uid, party, stage.heroes, &stage.banned)?;
            start_battle(tx, uid, BattleKind::Stage, stage_id, 0, &party)
        })
    }

    /// Pays a victory. Goals may be completed over several battles; each reward for them is paid once.
    pub fn end_stage(&self, account_id: &str, key: i64, goals: &[i32]) -> Result<StageEnd> {
        self.change(account_id, |tx, uid| {
            let battle = finish_battle(tx, uid, key, BattleKind::Stage)?;
            let stage = stage_tables().stages.get(&battle.id).ok_or(GameError::UnknownStage)?;
            let done = stage.completed(goals);
            if done == 0 {
                return Err(GameError::BattleNotWon.into());
            }
            let open_before = opened(tx, uid)?;
            let sql = "SELECT goals FROM stage_clears WHERE uid = ?1 AND stage_id = ?2";
            let before = tx.query_row(sql, params![uid, battle.id], |r| byte(r, 0)).optional()?.unwrap_or(0);
            let (now_done, count) = tx.query_row(
                "INSERT INTO stage_clears (uid, stage_id, goals, clear_count) VALUES (?1, ?2, ?3, 1)
                 ON CONFLICT(uid, stage_id) DO UPDATE SET goals = goals | excluded.goals, clear_count = clear_count + 1
                 RETURNING goals, clear_count",
                params![uid, battle.id, done],
                |r| Ok((byte(r, 0)?, r.get(1)?)),
            )?;
            let mut opened = opened(tx, uid)?;
            opened.retain(|id| !open_before.contains(id));
            let rewards = stage.new_goal_rewards(before, now_done).iter().copied();
            let of_event = event_ops::record_back_stage(tx, uid, battle.id, done)?;
            Ok(StageEnd {
                stage: stage_data(battle.id, now_done, count),
                opened,
                tickets: use_ticket(tx, uid, stage.ticket, now_ms())?,
                reward: Gains::roll(rewards.chain([stage.clear_reward]).chain(of_event))?.pay(
                    tx,
                    uid,
                    &battle.heroes,
                )?,
            })
        })
    }

    /// Cleared stages, and the open ones the client cannot know by itself.
    pub fn load_stage_events(&self, account_id: &str) -> Result<Vec<StageEventData>> {
        let uid = self.get_or_create_account(account_id, "Commander")?.uid;
        let conn = self.connect()?;
        let mut rows =
            conn.prepare("SELECT stage_id, goals, clear_count FROM stage_clears WHERE uid = ?1 ORDER BY 1")?;
        let rows = rows.query_map([uid], |r| Ok(stage_data(r.get(0)?, byte(r, 1)?, r.get(2)?)))?;
        let mut events = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        events.retain(|e| e.complete_basic_goal == 1 && stage_tables().stages.contains_key(&e.stage_event_table_id));
        events.extend(opened(&conn, uid)?.into_iter().map(|id| stage_data(id, 0, 0)));
        Ok(events)
    }

    pub fn start_daily_stage(&self, account_id: &str, stage_id: i32, place: u8, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let stage = stage_tables().stages.get(&stage_id).ok_or(GameError::UnknownStage)?;
            let list = daily_list(tx, uid, now)?;
            let entry = list.iter().find(|s| i16::from(s.index) == i16::from(place));
            let entry = entry.filter(|s| s.stage_event_table_id == stage_id).ok_or(GameError::WrongDailyStage)?;
            if entry.is_complete != 0 {
                return Err(GameError::DailyStageDone.into());
            }
            require_ticket(tx, uid, stage.ticket, now)?;
            let party = check_party(tx, uid, party, stage.heroes, &stage.banned)?;
            start_battle(tx, uid, BattleKind::Daily, stage_id, place.into(), &party)
        })
    }

    /// A battle that runs past the daily reset still pays, but does not count for the new day.
    pub fn end_daily_stage(&self, account_id: &str, key: i64, goals: &[i32]) -> Result<DailyEnd> {
        self.change(account_id, |tx, uid| {
            let battle = finish_battle(tx, uid, key, BattleKind::Daily)?;
            let stage = stage_tables().stages.get(&battle.id).ok_or(GameError::UnknownStage)?;
            if stage.completed(goals) == 0 {
                return Err(GameError::BattleNotWon.into());
            }
            let day = day_number(battle.started_at_ms);
            let updated = tx.execute(
                "UPDATE daily_stages SET done = 1 WHERE uid = ?1 AND place = ?2 AND day = ?3",
                params![uid, battle.detail, day],
            )?;
            let now = now_ms();
            anyhow::ensure!(updated == 1 || day != day_number(now), "missing daily battle result");
            count(tx, uid, Deed::WinDailyStage, 1)?;
            Ok(DailyEnd {
                place: battle.detail as u8,
                new_day: day != day_number(now),
                tickets: use_ticket(tx, uid, stage.ticket, now)?,
                reward: Gains::roll([stage.clear_reward])?.pay(tx, uid, &battle.heroes)?,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn clear(s: &NormalizedStore, stages: impl IntoIterator<Item = i32>) {
        s.current_wealth(ACC).unwrap();
        for id in stages {
            set(s, &format!("INSERT OR REPLACE INTO stage_clears SELECT uid, {id}, 7, 1 FROM accounts"));
        }
    }

    fn won(s: &NormalizedStore, stage: i32, goals: &[i32]) -> StageEnd {
        let party = if stage_tables().stages[&stage].heroes == 0 { vec![] } else { vec![protagonist(s)] };
        let key = s.start_stage(ACC, stage, &party).unwrap();
        s.end_stage(ACC, key, goals).unwrap()
    }

    fn free_cash(end: &StageEnd) -> i32 {
        end.reward.result_wealth.as_ref().unwrap().changed_cash_free
    }

    #[test]
    fn goal_rewards_are_paid_once_even_over_several_battles() {
        let (_dir, s) = store();
        clear(&s, [59]);
        let first = won(&s, 1, &[1, 27]);
        let gold = |e: &StageEnd| e.reward.result_wealth.as_ref().unwrap().changed_gold;
        assert_eq!((gold(&first), free_cash(&first)), (10 + 25_000 + 5_000, 0));
        assert_eq!((first.stage.complete_additional_goal1, first.stage.complete_additional_goal2), (1, 0));
        let third = won(&s, 1, &[1, 2]);
        assert_eq!((gold(&third), free_cash(&third)), (10, 5));
        assert_eq!((third.stage.complete_additional_goal1, third.stage.complete_additional_goal2), (1, 1));
        let again = won(&s, 1, &[1, 27, 2]);
        assert_eq!((gold(&again), free_cash(&again), again.stage.reward_cnt), (10, 0, 3));
        assert_eq!(again.reward.changed_user_faith_data.unwrap().add_exp, 0);
    }

    #[test]
    fn a_battle_ends_once_and_only_with_a_victory() {
        let (_dir, s) = store();
        clear(&s, [59]);
        let key = s.start_stage(ACC, 1, &[protagonist(&s)]).unwrap();
        assert_eq!(refusal(s.end_stage(ACC, key, &[27, 2])), GameError::BattleNotWon);
        assert_eq!(refusal(s.end_daily_stage(ACC, key, &[1])), GameError::UnknownBattle);
        s.end_stage(ACC, key, &[1, 1, 999]).unwrap();
        let gold = s.current_wealth(ACC).unwrap().gold;
        assert_eq!(refusal(s.end_stage(ACC, key, &[1])), GameError::UnknownBattle);
        assert_eq!(s.current_wealth(ACC).unwrap().gold, gold);
    }

    #[test]
    fn stages_open_one_after_another_and_the_client_hears_of_it() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        assert_eq!(refusal(s.start_stage(ACC, 1, &[main])), GameError::StageClosed);
        assert_eq!(refusal(s.start_stage(ACC, 10101, &[main])), GameError::UnknownStage);
        assert_eq!(refusal(s.start_stage(ACC, 5001, &[main])), GameError::WrongStageKind);
        assert_eq!(won(&s, 59, &[1]).opened, [1]);
        let events = || s.load_stage_events(ACC).unwrap();
        let state = |id| events().iter().find(|e| e.stage_event_table_id == id).map(|e| e.complete_basic_goal);
        assert_eq!((state(59), state(1), state(3)), (Some(1), Some(0), None));
        won(&s, 1, &[1]);
        let two = won(&s, 2, &[1]);
        assert!(two.opened.contains(&3) && !two.opened.contains(&1));
        assert!(won(&s, 2, &[1]).opened.is_empty(), "nothing is new the second time");
        // Stage 1002 also needs a dungeon.
        clear(&s, 1..=25);
        assert_eq!((state(26), state(1002)), (None, None));
        assert_eq!(refusal(s.start_stage(ACC, 1002, &[main])), GameError::StageClosed);
        set(&s, "INSERT INTO dungeon_clears SELECT uid, 1, 0 FROM accounts");
        assert_eq!((state(26), state(1002)), (Some(0), Some(0)));
        s.start_stage(ACC, 1002, &[main]).unwrap();
        // A stage of a program that knew others is not sent.
        clear(&s, [10101]);
        assert_eq!(state(10101), None);
    }

    #[test]
    fn a_friendship_stage_needs_the_friend() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.start_stage(ACC, 4019, &[])), GameError::StageClosed);
        hero(&s, 72, 1, 3);
        assert_eq!(refusal(s.start_stage(ACC, 4019, &[])), GameError::StageClosed);
        set(&s, "UPDATE heroes SET friendship_lv = 4 WHERE hero_table_id = 72");
        s.start_stage(ACC, 4019, &[]).unwrap();
    }

    #[test]
    fn old_stars_become_goals_that_are_not_paid_again() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        set(
            &s,
            "ALTER TABLE stage_clears ADD COLUMN best_star INTEGER NOT NULL DEFAULT 0;
             INSERT INTO stage_clears (uid, stage_id, goals, best_star, clear_count)
                 SELECT uid, column1, 0, column2, 1 FROM accounts, (VALUES (59, 1), (1, 3), (2, 2));
             ALTER TABLE stage_clears DROP COLUMN goals;
             ALTER TABLE active_battles DROP COLUMN detail;
             ALTER TABLE active_battles DROP COLUMN return_count;
             ALTER TABLE active_battles DROP COLUMN latest_object;
             DROP TABLE battle_heroes; DROP TABLE dungeon_objects; DROP TABLE dungeon_clears;
             PRAGMA user_version = 7;",
        );
        let s = NormalizedStore::open(s.db_path()).unwrap();
        let goals = |id: i32| -> i64 {
            let sql = "SELECT goals FROM stage_clears WHERE stage_id = ?1";
            s.connect().unwrap().query_row(sql, [id], |r| r.get(0)).unwrap()
        };
        assert_eq!([goals(59), goals(1), goals(2)], [1, 7, 3]);
        let stage = &stage_tables().stages[&1];
        assert!(stage.new_goal_rewards(7, 7).is_empty());
        let key = s.start_stage(ACC, 1, &[main]).unwrap();
        s.end_stage(ACC, key, &stage.goal).unwrap();
        assert_eq!(goals(1), 7);
    }

    #[test]
    fn a_daily_stage_pays_once_and_takes_a_ticket_for_a_victory() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        let state = || s.load_account_bundle(ACC).unwrap().stages;
        let today = state().daily;
        let (first, other) = (&today[0], &today[1]);
        let start = |stage, place| s.start_daily_stage(ACC, stage, place, &[main]);
        assert_eq!(refusal(start(first.stage_event_table_id, 1)), GameError::WrongDailyStage);
        assert_eq!(refusal(start(first.stage_event_table_id, 200)), GameError::WrongDailyStage);
        let key = start(first.stage_event_table_id, 0).unwrap();
        assert_eq!(state().tickets[0].count, 3, "a battle that is not won costs nothing");
        let end = s.end_daily_stage(ACC, key, &[1]).unwrap();
        assert_eq!((end.place, end.new_day, end.tickets[0].count), (0, false, 2));
        assert_eq!(refusal(s.end_daily_stage(ACC, key, &[1])), GameError::UnknownBattle);
        assert_eq!(refusal(start(first.stage_event_table_id, 0)), GameError::DailyStageDone);
        // A higher faith level does not exchange the stages of today.
        set(&s, "UPDATE accounts SET faith_lv = 50");
        let now: Vec<_> = state().daily.iter().map(|d| (d.stage_event_table_id, d.is_complete)).collect();
        assert_eq!((now[0], now[1]), ((first.stage_event_table_id, 1), (other.stage_event_table_id, 0)));
        set(&s, "UPDATE tickets SET count = 0");
        assert_eq!(refusal(start(other.stage_event_table_id, 1)), GameError::NotEnoughTickets);
        // The next day brings new stages for the new level.
        set(&s, "UPDATE daily_stages SET day = day - 1; UPDATE tickets SET day = day - 1");
        assert!(state().daily.iter().all(|d| d.is_complete == 0) && state().tickets[0].count == 3);
        assert_ne!(state().daily[0].stage_event_table_id, first.stage_event_table_id);
    }

    #[test]
    fn a_daily_battle_past_the_reset_pays_and_leaves_the_new_day_alone() {
        let (_dir, s) = store();
        let first = s.load_account_bundle(ACC).unwrap().stages.daily[0].stage_event_table_id;
        let key = s.start_daily_stage(ACC, first, 0, &[protagonist(&s)]).unwrap();
        set(&s, "UPDATE active_battles SET started_at_ms = started_at_ms - 86400000");
        let end = s.end_daily_stage(ACC, key, &[1]).unwrap();
        assert!(end.new_day && !end.tickets.is_empty());
        assert_eq!(s.load_account_bundle(ACC).unwrap().stages.daily[0].is_complete, 0);
    }
}

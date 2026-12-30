//! Daily and weekly missions, achievements, beginner goals and growth boards.

use std::collections::{BTreeMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::dto::{
    AchievementRewardData, AttendanceData, ResultWealthData, SeasonPassPointData, ShopLimitedInAppItemData,
};
use crate::game_error::GameError;
use crate::mission_tables::{goods, mission_tables, PointMission};
use crate::reset_clock::{day_number, week_number};
use crate::storage::attendance_ops::{self, WelcomeState};
use crate::storage::goals::{Progress, Span};
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::pass_ops::add_points;
use crate::storage::tribute_ops::{self, TributeState};
use crate::storage::{byte, now_ms, shop_ops, word, NormalizedStore};

/// The whole growth board counts as this line. The client asks for it with this number.
pub const WHOLE_BOARD: u8 = 255;
const CELL: u8 = 0;
const LINE: u8 = 1;

/// Current counts of everything the client shows, as id and count.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub daily: BTreeMap<u16, i32>,
    pub weekly: BTreeMap<u16, i32>,
    pub achievements: BTreeMap<u16, i32>,
    pub beginner: BTreeMap<u16, i32>,
    /// By board and cell.
    pub growth: BTreeMap<(u16, u8), i32>,
    /// By event and mission or achievement.
    pub event_daily: BTreeMap<(u16, u16), i32>,
    pub event_achievements: BTreeMap<(u16, u16), i32>,
}

impl Counts {
    fn read(progress: &Progress, now: i64) -> Self {
        let (t, event) = (mission_tables(), progress.event());
        let missions = |span, weekly| {
            let count = |m: &PointMission| (m.0, progress.of(span, m.goal(), 0));
            t.points(weekly).missions.iter().map(count).collect()
        };
        let ever = |goal, value| progress.of(Span::Ever, goal, value);
        Self {
            daily: missions(Span::Day, false),
            weekly: missions(Span::Week, true),
            achievements: t.achievements.iter().map(|(id, a)| (*id, ever(a.goal, a.value))).collect(),
            beginner: t.beginner.iter().map(|(id, b)| (*id, ever(b.goal, b.value))).collect(),
            growth: t
                .boards(now)
                .flat_map(|b| b.cells.iter().map(|c| ((b.id, c.id), ever(c.goal, c.target))))
                .collect(),
            event_daily: event
                .iter()
                .flat_map(|e| e.daily.missions.iter().map(|m| ((e.id, m.0), progress.of(Span::Day, m.goal(), 0))))
                .collect(),
            event_achievements: event
                .iter()
                .flat_map(|e| e.achievements.iter().map(|(id, a)| ((e.id, *id), progress.of_event(e, a))))
                .collect(),
        }
    }

    /// What is different from `old`.
    pub fn since(&self, old: &Self) -> Self {
        fn changed<K: Ord + Copy>(new: &BTreeMap<K, i32>, old: &BTreeMap<K, i32>) -> BTreeMap<K, i32> {
            new.iter().filter(|(id, n)| old.get(id).unwrap_or(&0) != *n).map(|(id, n)| (*id, *n)).collect()
        }
        Self {
            daily: changed(&self.daily, &old.daily),
            weekly: changed(&self.weekly, &old.weekly),
            achievements: changed(&self.achievements, &old.achievements),
            beginner: changed(&self.beginner, &old.beginner),
            growth: changed(&self.growth, &old.growth),
            event_daily: changed(&self.event_daily, &old.event_daily),
            event_achievements: changed(&self.event_achievements, &old.event_achievements),
        }
    }
}

/// What was collected in the current day or week.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PointState {
    pub points: u16,
    /// Bit n is mission n.
    missions: u32,
    /// Bit n is step n, starting with 0.
    steps: u32,
}

impl PointState {
    pub fn has_mission(&self, id: u16) -> bool {
        self.missions >> id & 1 == 1
    }

    pub fn has_step(&self, step: usize) -> bool {
        self.steps >> step & 1 == 1
    }

    pub(super) fn pay_mission(&mut self, mission: &PointMission) {
        self.missions |= 1 << mission.0;
        self.points += mission.points();
    }

    pub(super) fn pay_step(&mut self, step: usize) {
        self.steps |= 1 << step;
    }
}

#[derive(Debug, Clone, Default)]
pub struct BeginnerState {
    /// The group the player works on; the last one stays after everything is done.
    pub group: u8,
    pub opened_at: i64,
    pub all_done: bool,
}

/// Everything the login shows about missions, attendance and tribute.
#[derive(Debug, Clone, Default)]
pub struct MissionState {
    pub counts: Counts,
    pub daily: PointState,
    pub weekly: PointState,
    /// Highest collected step by id; missing means none.
    pub achievements: BTreeMap<u16, u8>,
    pub beginner_steps: BTreeMap<u16, u8>,
    pub beginner: BeginnerState,
    pub growth_cells: HashSet<(u16, u8)>,
    pub growth_lines: Vec<(u16, u8)>,
    pub attendance: AttendanceData,
    pub welcome: Option<WelcomeState>,
    pub tribute: TributeState,
    pub training_score: i64,
    pub training_level: u8,
    pub review_done: bool,
    pub offers: Vec<ShopLimitedInAppItemData>,
}

/// Points of a mission that was just collected.
#[derive(Debug)]
pub struct MissionPaid {
    pub points: u16,
    pub passes: Vec<SeasonPassPointData>,
}

#[derive(Debug)]
pub struct BeginnerPaid {
    pub changes: Changes,
    /// The next group and its start, if this was the last goal of the old one.
    pub opened: Option<(u8, i64)>,
    pub all_done: bool,
}

/// Which points: the kind (0 daily, 1 weekly, 2 daily of an event) and the period they belong to.
#[derive(Clone, Copy)]
pub(super) struct PointKey(u8, i64);

impl PointKey {
    fn regular(weekly: bool, now: i64) -> Self {
        if weekly {
            Self(1, week_number(now))
        } else {
            Self(0, day_number(now))
        }
    }

    pub fn event(id: u16, now: i64) -> Self {
        Self(2, day_number(now) * 1000 + i64::from(id))
    }
}

pub(super) fn load_points(conn: &Connection, uid: i64, PointKey(kind, period): PointKey) -> Result<PointState> {
    let sql = "SELECT points, missions, steps FROM mission_points WHERE uid = ?1 AND weekly = ?2 AND period = ?3";
    let row = conn.query_row(sql, params![uid, kind, period], |r| {
        Ok(PointState { points: word(r, 0)?, missions: r.get(1)?, steps: r.get(2)? })
    });
    Ok(row.optional()?.unwrap_or_default())
}

pub(super) fn save_points(
    tx: &Transaction,
    uid: i64,
    PointKey(kind, period): PointKey,
    state: PointState,
) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO mission_points (uid, weekly, period, points, missions, steps)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![uid, kind, period, state.points, state.missions, state.steps],
    )?;
    Ok(())
}

pub(super) fn forget_event_points(tx: &Transaction, uid: i64, event: u16) -> Result<()> {
    let sql = "DELETE FROM mission_points WHERE uid = ?1 AND weekly = 2 AND period % 1000 = ?2";
    tx.execute(sql, params![uid, event])?;
    Ok(())
}

/// Kinds of achievements with saved steps.
const STEPS: u8 = 0;
const BEGINNER_STEPS: u8 = 1;
pub(super) const EVENT_STEPS: u8 = 2;

pub(super) fn load_steps(conn: &Connection, uid: i64, kind: u8) -> Result<BTreeMap<u16, u8>> {
    let mut stmt = conn.prepare("SELECT id, step FROM achievement_steps WHERE uid = ?1 AND beginner = ?2")?;
    let rows = stmt.query_map(params![uid, kind], |r| Ok((word(r, 0)?, byte(r, 1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn forget_step(tx: &Transaction, uid: i64, kind: u8, id: u16) -> Result<()> {
    let sql = "DELETE FROM achievement_steps WHERE uid = ?1 AND beginner = ?2 AND id = ?3";
    tx.execute(sql, params![uid, kind, id])?;
    Ok(())
}

pub(super) fn save_step(tx: &Transaction, uid: i64, kind: u8, id: u16, step: u8) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO achievement_steps (uid, beginner, id, step) VALUES (?1, ?2, ?3, ?4)",
        params![uid, kind, id, step],
    )?;
    Ok(())
}

fn load_beginner(conn: &Connection, uid: i64) -> Result<BeginnerState> {
    let sql = "SELECT beginner_done, beginner_open_ms, created_at_ms FROM accounts WHERE uid = ?1";
    let (done, opened_at, created): (u8, i64, i64) =
        conn.query_row(sql, [uid], |r| Ok((byte(r, 0)?, r.get(1)?, r.get(2)?)))?;
    let last = mission_tables().beginner.values().map(|b| b.group).max().unwrap_or(1);
    Ok(BeginnerState {
        group: (done + 1).min(last),
        opened_at: if opened_at > 0 { opened_at } else { created },
        all_done: done >= last,
    })
}

fn load_claims(conn: &Connection, uid: i64, kind: u8) -> Result<HashSet<(u16, u8)>> {
    let mut stmt = conn.prepare("SELECT board, id FROM growth_claims WHERE uid = ?1 AND kind = ?2")?;
    let rows = stmt.query_map(params![uid, kind], |r| Ok((word(r, 0)?, byte(r, 1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn save_claim(tx: &Transaction, uid: i64, kind: u8, board: u16, id: u8) -> Result<()> {
    let sql = "INSERT INTO growth_claims (uid, kind, board, id) VALUES (?1, ?2, ?3, ?4)";
    tx.execute(sql, params![uid, kind, board, id])?;
    Ok(())
}

pub(super) fn load_missions(tx: &Transaction, uid: i64, now: i64) -> Result<MissionState> {
    let (training_level, review_done) =
        tx.query_row("SELECT training_level, review_done FROM accounts WHERE uid = ?1", [uid], |r| {
            Ok((byte(r, 0)?, r.get(1)?))
        })?;
    let mut growth_lines: Vec<_> = load_claims(tx, uid, LINE)?.into_iter().collect();
    growth_lines.retain(|(board, _)| mission_tables().boards(now).any(|b| b.id == *board));
    growth_lines.sort_unstable();
    Ok(MissionState {
        counts: Counts::read(&Progress::load(tx, uid, now)?, now),
        daily: load_points(tx, uid, PointKey::regular(false, now))?,
        weekly: load_points(tx, uid, PointKey::regular(true, now))?,
        achievements: load_steps(tx, uid, STEPS)?,
        beginner_steps: load_steps(tx, uid, BEGINNER_STEPS)?,
        beginner: load_beginner(tx, uid)?,
        growth_cells: load_claims(tx, uid, CELL)?,
        growth_lines,
        attendance: attendance_ops::regular(tx, uid, now)?,
        welcome: attendance_ops::welcome(tx, uid, now)?,
        tribute: tribute_ops::load_tribute(tx, uid, now)?,
        training_score: super::training_ops::total_score(tx, uid)?,
        training_level,
        review_done,
        offers: shop_ops::open_offers(tx, uid, now)?,
    })
}

impl NormalizedStore {
    /// Only the counts, to find out what one request changed.
    pub fn load_counts(&self, account_id: &str) -> Result<Counts> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            Ok(Counts::read(&Progress::load(tx, uid, now)?, now))
        })
    }

    /// Turns a finished mission into points, for its own rewards and for the season passes.
    pub fn claim_mission(&self, account_id: &str, weekly: bool, id: u16) -> Result<MissionPaid> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let unknown = if weekly { GameError::UnknownWeeklyMission } else { GameError::UnknownDailyMission };
            let mission = mission_tables().points(weekly).missions.iter().find(|m| m.0 == id).ok_or(unknown)?;
            let key = PointKey::regular(weekly, now);
            let mut state = load_points(tx, uid, key)?;
            if state.has_mission(id) {
                return Err(if weekly { GameError::WeeklyMissionPaid } else { GameError::DailyMissionPaid }.into());
            }
            let span = if weekly { Span::Week } else { Span::Day };
            if Progress::load(tx, uid, now)?.of(span, mission.goal(), 0) < mission.need() {
                return Err(missing_points(weekly).into());
            }
            state.pay_mission(mission);
            save_points(tx, uid, key, state)?;
            Ok(MissionPaid { points: state.points, passes: add_points(tx, uid, mission.points(), now)? })
        })
    }

    /// `points` names the step. Only that one is paid.
    pub fn claim_points(&self, account_id: &str, weekly: bool, points: u16) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let wrong = if weekly { GameError::WrongWeeklyStep } else { GameError::WrongDailyStep };
            let steps = &mission_tables().points(weekly).steps;
            let step = steps.iter().position(|s| s.0 == points).ok_or(wrong)?;
            let key = PointKey::regular(weekly, now);
            let mut state = load_points(tx, uid, key)?;
            if state.has_step(step) {
                return Err(if weekly { GameError::WeeklyStepPaid } else { GameError::DailyStepPaid }.into());
            }
            if state.points < points {
                return Err(missing_points(weekly).into());
            }
            state.pay_step(step);
            save_points(tx, uid, key, state)?;
            ledger::grant(tx, uid, &goods(&steps[step].1))
        })
    }

    /// Pays every step up to the wanted one. What cannot be paid is left out; if nothing is left, the reason is the
    /// answer.
    pub fn claim_achievements(
        &self,
        account_id: &str,
        wanted: &[AchievementRewardData],
    ) -> Result<(Vec<AchievementRewardData>, ResultWealthData)> {
        self.change(account_id, |tx, uid| {
            let progress = Progress::load(tx, uid, now_ms())?;
            let before = load_steps(tx, uid, STEPS)?;
            let mut paid = before.clone();
            let mut crystals = 0;
            let mut refusal = GameError::UnknownAchievement;
            for want in wanted {
                let Some(row) = mission_tables().achievements.get(&want.achievement_table_id) else { continue };
                let have = paid.entry(want.achievement_table_id).or_default();
                let count = progress.of(Span::Ever, row.goal, row.value);
                match row.unpaid(*have, want.reward_level, count) {
                    Ok(steps) => {
                        crystals += steps.iter().map(|s| s.1).sum::<i32>();
                        *have = want.reward_level;
                    }
                    Err(e) => refusal = e,
                }
            }
            paid.retain(|id, step| before.get(id).unwrap_or(&0) != step);
            if paid.is_empty() {
                return Err(refusal.into());
            }
            for (id, step) in &paid {
                save_step(tx, uid, STEPS, *id, *step)?;
            }
            let wealth = ledger::grant(tx, uid, &[Good::CashFree(crystals)])?.wealth;
            let paid = paid.into_iter();
            Ok((
                paid.map(|(id, level)| AchievementRewardData { achievement_table_id: id, reward_level: level })
                    .collect(),
                wealth,
            ))
        })
    }

    pub fn claim_beginner(&self, account_id: &str, group: u8, id: u16, step: u8) -> Result<BeginnerPaid> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let t = mission_tables();
            let state = load_beginner(tx, uid)?;
            if state.all_done {
                return Err(GameError::BeginnerGoalsDone.into());
            }
            let row = t.beginner.get(&id).ok_or(GameError::UnknownBeginnerGoal)?;
            if group != state.group || row.group != group {
                return Err(GameError::WrongBeginnerGroup.into());
            }
            let mut steps = load_steps(tx, uid, BEGINNER_STEPS)?;
            let have = steps.get(&id).copied().unwrap_or(0);
            let next = row.steps.get(usize::from(have)).filter(|_| step == have + 1);
            let next = next.ok_or(GameError::WrongAchievementStep)?;
            if day_number(now) - day_number(state.opened_at) + 1 < next.day {
                return Err(GameError::BeginnerGoalClosed.into());
            }
            if Progress::load(tx, uid, now)?.of(Span::Ever, row.goal, row.value) < next.need {
                return Err(GameError::AchievementNotReached.into());
            }
            save_step(tx, uid, BEGINNER_STEPS, id, step)?;
            steps.insert(id, step);
            let changes = ledger::grant(tx, uid, &goods(&next.goods))?;

            let is_done = |(id, goal): (&u16, &crate::mission_tables::BeginnerGoal)| {
                steps.get(id).is_some_and(|step| usize::from(*step) >= goal.steps.len())
            };
            let (mut opened, mut all_done) = (None, false);
            if t.beginner.iter().filter(|b| b.1.group == group).all(is_done) {
                let sql = "UPDATE accounts SET beginner_done = ?1, beginner_open_ms = ?2 WHERE uid = ?3";
                tx.execute(sql, params![group, now, uid])?;
                all_done = !t.beginner.values().any(|b| b.group > group);
                opened = (!all_done).then_some((group + 1, now));
            }
            Ok(BeginnerPaid { changes, opened, all_done })
        })
    }

    pub fn claim_growth_cell(&self, account_id: &str, board: u16, cell: u8) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let row = mission_tables().boards(now).find(|b| b.id == board).ok_or(GameError::UnknownGrowthBoard)?;
            let row = row.cells.iter().find(|c| c.id == cell).ok_or(GameError::UnknownGrowthCell)?;
            if load_claims(tx, uid, CELL)?.contains(&(board, cell)) {
                return Err(GameError::GrowthRewardPaid.into());
            }
            if Progress::load(tx, uid, now)?.of(Span::Ever, row.goal, row.target) < row.need {
                return Err(GameError::GrowthNotReached.into());
            }
            save_claim(tx, uid, CELL, board, cell)?;
            ledger::grant(tx, uid, &goods(&row.goods))
        })
    }

    /// A line needs its collected cells, `WHOLE_BOARD` needs all collected lines.
    pub fn claim_growth_line(&self, account_id: &str, board: u16, line: u8) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let row = mission_tables().boards(now_ms()).find(|b| b.id == board);
            let row = row.ok_or(GameError::UnknownGrowthBoard)?;
            let lines = load_claims(tx, uid, LINE)?;
            if lines.contains(&(board, line)) {
                return Err(GameError::GrowthRewardPaid.into());
            }
            let (full, wares) = if line == WHOLE_BOARD {
                (row.lines.iter().all(|l| lines.contains(&(board, l.id))), &row.goods)
            } else {
                let line = row.lines.iter().find(|l| l.id == line).ok_or(GameError::UnknownGrowthLine)?;
                let cells = load_claims(tx, uid, CELL)?;
                (line.cells.iter().all(|c| cells.contains(&(board, *c))), &line.goods)
            };
            if !full {
                return Err(GameError::GrowthLineOpen.into());
            }
            save_claim(tx, uid, LINE, board, line)?;
            ledger::grant(tx, uid, &goods(wares))
        })
    }
}

fn missing_points(weekly: bool) -> GameError {
    if weekly {
        GameError::MissingWeeklyPoints
    } else {
        GameError::MissingDailyPoints
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::goals::{count, Deed};
    use crate::storage::test_support::*;

    const DAY: i64 = crate::reset_clock::DAY_MS;

    fn at(now: i64) {
        CLOCK.set(Some(now));
    }

    fn did(s: &NormalizedStore, deed: Deed, amount: i64) {
        s.change(ACC, |tx, uid| count(tx, uid, deed, amount)).unwrap();
    }

    fn state(s: &NormalizedStore) -> MissionState {
        s.load_account_bundle(ACC).unwrap().missions
    }

    fn wealth(s: &NormalizedStore) -> (i64, i32) {
        let account = s.load_account_bundle(ACC).unwrap().account;
        (account.gold, account.cash + account.cash_free)
    }

    /// Finishes and collects all five missions of the day.
    fn all_daily(s: &NormalizedStore) {
        for deed in [Deed::TakeTribute, Deed::WinDailyStage, Deed::SpendGold, Deed::BeatBoss, Deed::GiveGift] {
            did(s, deed, 5000);
        }
        (1..=5).for_each(|id| drop(s.claim_mission(ACC, false, id).unwrap()));
    }

    #[test]
    fn a_daily_mission_pays_points_once() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.claim_mission(ACC, false, 1)), GameError::MissingDailyPoints);
        did(&s, Deed::TakeTribute, 1);
        assert_eq!(s.claim_mission(ACC, false, 1).unwrap().points, 40);
        assert_eq!(refusal(s.claim_mission(ACC, false, 1)), GameError::DailyMissionPaid);
        assert_eq!(refusal(s.claim_mission(ACC, false, 99)), GameError::UnknownDailyMission);
        assert_eq!(refusal(s.claim_mission(ACC, true, 99)), GameError::UnknownWeeklyMission);
        did(&s, Deed::WinDailyStage, 1);
        assert_eq!(refusal(s.claim_mission(ACC, false, 2)), GameError::MissingDailyPoints, "it needs two");
        let shown = state(&s);
        assert_eq!((shown.daily.points, shown.daily.has_mission(1), shown.daily.has_mission(2)), (40, true, false));
        assert_eq!((shown.counts.daily[&1], shown.counts.daily[&2]), (1, 1));
    }

    #[test]
    fn point_rewards_need_their_points() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.claim_points(ACC, false, 20)), GameError::MissingDailyPoints);
        assert_eq!(refusal(s.claim_points(ACC, false, 21)), GameError::WrongDailyStep);
        assert_eq!(refusal(s.claim_points(ACC, true, 7)), GameError::WrongWeeklyStep);
        all_daily(&s);
        let gold = wealth(&s).0;
        assert_eq!(s.claim_points(ACC, false, 80).unwrap().wealth.gold, gold + 10_000);
        assert_eq!(refusal(s.claim_points(ACC, false, 80)), GameError::DailyStepPaid);
        s.claim_points(ACC, false, 20).unwrap();
        let daily = state(&s).daily;
        assert_eq!((0..5).map(|i| daily.has_step(i)).collect::<Vec<_>>(), [true, false, false, true, false]);
        assert_eq!(daily.points, 200);
    }

    #[test]
    fn a_new_day_starts_the_daily_missions_over() {
        let (_dir, s) = store();
        // The clock knows weeks; look for a day that is not the last one of its week.
        let mut now = mission_tables().season_time().start;
        while week_number(now) != week_number(now + DAY) {
            now += DAY;
        }
        at(now);
        all_daily(&s);
        let weekly = state(&s).counts.weekly;
        at(now + DAY);
        let next = state(&s);
        assert_eq!((next.daily, next.counts.daily.values().sum::<i32>()), (PointState::default(), 0));
        assert_eq!(next.counts.weekly, weekly);
        assert!(weekly.values().any(|n| *n > 0));
        did(&s, Deed::TakeTribute, 1);
        assert_eq!(s.claim_mission(ACC, false, 1).unwrap().points, 40);
        at(now + 7 * DAY);
        assert_eq!(state(&s).counts.weekly.values().sum::<i32>(), 0);
        assert_eq!(state(&s).counts.achievements[&1], 5000, "achievements never start over");
    }

    #[test]
    fn a_clock_set_back_locks_nothing() {
        let (_dir, s) = store();
        let now = mission_tables().season_time().start;
        at(now + 400 * DAY);
        s.visit(ACC).unwrap();
        all_daily(&s);
        at(now);
        s.visit(ACC).unwrap();
        did(&s, Deed::TakeTribute, 1);
        assert_eq!(s.claim_mission(ACC, false, 1).unwrap().points, 40);
        assert_eq!(state(&s).attendance.regular_attendance_day, 1);
        assert!(state(&s).tribute.collected_at <= now);
    }

    fn want(id: u16, level: u8) -> AchievementRewardData {
        AchievementRewardData { achievement_table_id: id, reward_level: level }
    }

    #[test]
    fn achievements_pay_every_reached_step() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.claim_achievements(ACC, &[want(1, 1)])), GameError::AchievementNotReached);
        assert_eq!(refusal(s.claim_achievements(ACC, &[want(9999, 1)])), GameError::UnknownAchievement);
        assert_eq!(refusal(s.claim_achievements(ACC, &[])), GameError::UnknownAchievement);
        // Steps at 2000, 5000, 10000, 20000 and 50000.
        did(&s, Deed::SpendGold, 25_000);
        let crystals = wealth(&s).1;
        let (paid, got) = s.claim_achievements(ACC, &[want(1, 3), want(1, 5), want(9999, 1), want(2, 1)]).unwrap();
        assert_eq!((paid, got.changed_cash_free), (vec![want(1, 3)], 3));
        assert_eq!(refusal(s.claim_achievements(ACC, &[want(1, 3)])), GameError::WrongAchievementStep);
        assert_eq!(refusal(s.claim_achievements(ACC, &[want(1, 200)])), GameError::WrongAchievementStep);
        s.claim_achievements(ACC, &[want(1, 4), want(1, 4)]).unwrap();
        assert_eq!(wealth(&s).1, crystals + 4);
        assert_eq!(state(&s).achievements[&1], 4);
    }

    #[test]
    fn an_old_save_keeps_what_can_be_counted() {
        let (_dir, s) = store();
        hero(&s, 501, 5, 4);
        hero(&s, 2, 30, 4);
        weapon(&s, 211505);
        set(&s, "DELETE FROM goal_counts; DROP TABLE achievement_steps; ALTER TABLE accounts DROP COLUMN boosts; PRAGMA user_version = 9");
        crate::storage::schema::apply(&mut s.connect().unwrap()).unwrap();
        let ever = |goal, value| {
            s.change(ACC, |tx, uid| Ok(Progress::load(tx, uid, now_ms())?.of(Span::Ever, goal, value))).unwrap()
        };
        assert_eq!((ever(19, 0), ever(38, 0), ever(39, 0)), (1, 1, 0));
        assert_eq!((ever(27, 0), ever(18, 0), ever(54, 2), ever(55, 211505)), (30, 1, 1, 1));
        assert_eq!((ever(1, 0), ever(200, 0)), (0, 0), "unknown is 0");
    }

    #[test]
    fn counts_do_not_fall_when_things_are_used_up() {
        let (_dir, s) = store();
        weapon(&s, 211505);
        hero(&s, 501, 5, 4);
        set(&s, "UPDATE inheritances SET lv = 60");
        let read =
            |goal| s.change(ACC, |tx, uid| Ok(Progress::load(tx, uid, now_ms())?.of(Span::Ever, goal, 0))).unwrap();
        assert_eq!((read(38), read(36), read(19)), (1, 1, 1));
        set(&s, "DELETE FROM inheritances; DELETE FROM heroes WHERE mercenary = 1");
        assert_eq!((read(38), read(36), read(19)), (1, 0, 1));
    }

    #[test]
    fn beginner_goals_open_day_by_day() {
        let (_dir, s) = store();
        let start = now_ms();
        at(start);
        let t = mission_tables();
        set(&s, &format!("UPDATE accounts SET created_at_ms = {start}"));
        for deed in [Deed::GetWeapon, Deed::GiveGift] {
            did(&s, deed, 1000);
        }
        assert_eq!(refusal(s.claim_beginner(ACC, 1, 10, 2)), GameError::WrongAchievementStep);
        assert_eq!(refusal(s.claim_beginner(ACC, 1, 12, 1)), GameError::BeginnerGoalClosed);
        assert_eq!(refusal(s.claim_beginner(ACC, 2, 33, 1)), GameError::WrongBeginnerGroup);
        assert_eq!(refusal(s.claim_beginner(ACC, 1, 33, 1)), GameError::WrongBeginnerGroup);
        assert_eq!(refusal(s.claim_beginner(ACC, 1, 999, 1)), GameError::UnknownBeginnerGoal);
        assert_eq!(refusal(s.claim_beginner(ACC, 1, 1, 1)), GameError::AchievementNotReached);
        assert!(s.claim_beginner(ACC, 1, 10, 1).unwrap().opened.is_none());
        assert_eq!(refusal(s.claim_beginner(ACC, 1, 10, 1)), GameError::WrongAchievementStep);
        assert_eq!(refusal(s.claim_beginner(ACC, 1, 10, 2)), GameError::BeginnerGoalClosed);

        // Everything of a group but the last gift step.
        let finish = |group: u8, open: u16| {
            for (id, goal) in t.beginner.iter().filter(|(_, b)| b.group == group) {
                let steps = goal.steps.len() - usize::from(*id == open);
                set(
                    &s,
                    &format!("INSERT OR REPLACE INTO achievement_steps SELECT uid, 1, {id}, {steps} FROM accounts"),
                );
            }
        };
        finish(1, 30);
        at(start + 6 * DAY);
        let done = s.claim_beginner(ACC, 1, 30, 3).unwrap();
        assert_eq!((done.opened, done.all_done), (Some((2, start + 6 * DAY)), false));
        assert_eq!((state(&s).beginner.group, state(&s).beginner.opened_at), (2, start + 6 * DAY));

        did(&s, Deed::Search, 1000);
        assert_eq!(refusal(s.claim_beginner(ACC, 2, 38, 2)), GameError::WrongAchievementStep);
        s.claim_beginner(ACC, 2, 38, 1).unwrap();
        assert_eq!(refusal(s.claim_beginner(ACC, 2, 38, 2)), GameError::BeginnerGoalClosed);
        finish(2, 38);
        at(start + 12 * DAY);
        let done = s.claim_beginner(ACC, 2, 38, 2).unwrap();
        assert_eq!((done.opened, done.all_done), (None, true));
        assert_eq!((state(&s).beginner.group, state(&s).beginner.all_done), (2, true));
        assert_eq!(refusal(s.claim_beginner(ACC, 2, 38, 2)), GameError::BeginnerGoalsDone);
    }

    #[test]
    fn a_growth_board_pays_cells_lines_and_the_whole() {
        let (_dir, s) = store();
        let now = mission_tables().season_time().start;
        at(now);
        let board = mission_tables().boards(now).next().unwrap();
        let id = board.id;
        assert_eq!(refusal(s.claim_growth_cell(ACC, id, 1)), GameError::GrowthNotReached);
        assert_eq!(refusal(s.claim_growth_line(ACC, id, 1)), GameError::GrowthLineOpen);
        assert_eq!(refusal(s.claim_growth_line(ACC, id, WHOLE_BOARD)), GameError::GrowthLineOpen);
        assert_eq!(refusal(s.claim_growth_line(ACC, id, 99)), GameError::UnknownGrowthLine);
        assert_eq!(refusal(s.claim_growth_cell(ACC, id, 99)), GameError::UnknownGrowthCell);
        assert_eq!(refusal(s.claim_growth_cell(ACC, 1, 1)), GameError::UnknownGrowthBoard);

        let targets = |goals: &[u8]| -> std::collections::BTreeSet<i32> {
            board.cells.iter().filter(|c| goals.contains(&c.goal)).map(|c| c.target).collect()
        };
        let heroes: Vec<_> = targets(&[26, 54, 57]).into_iter().map(|id| hero(&s, id, 60, 9)).collect();
        for id in targets(&[55, 56, 58]) {
            weapon(&s, id);
        }
        set(&s, "UPDATE inheritances SET lv = 60, skill_lv = 9");
        for skill in targets(&[59]) {
            set(&s, &format!("INSERT OR REPLACE INTO hero_skills VALUES ({}, {skill}, 9)", heroes[0]));
        }
        let growth = state(&s).counts.growth;
        for cell in &board.cells {
            assert!(growth[&(id, cell.id)] >= cell.need, "goal {} of cell {}", cell.goal, cell.id);
        }
        for line in &board.lines {
            assert_eq!(refusal(s.claim_growth_line(ACC, id, WHOLE_BOARD)), GameError::GrowthLineOpen);
            for cell in &line.cells {
                if !state(&s).growth_cells.contains(&(id, *cell)) {
                    s.claim_growth_cell(ACC, id, *cell).unwrap();
                }
                assert_eq!(refusal(s.claim_growth_cell(ACC, id, *cell)), GameError::GrowthRewardPaid);
            }
            s.claim_growth_line(ACC, id, line.id).unwrap();
        }
        s.claim_growth_line(ACC, id, WHOLE_BOARD).unwrap();
        assert_eq!(refusal(s.claim_growth_line(ACC, id, WHOLE_BOARD)), GameError::GrowthRewardPaid);
        assert_eq!(state(&s).growth_lines.len(), board.lines.len() + 1);
    }

    #[test]
    fn nothing_breaks_when_every_event_is_over() {
        let (_dir, s) = store();
        let old = mission_tables().season_time().start;
        at(old);
        s.visit(ACC).unwrap();
        let (board, season) =
            (mission_tables().boards(old).next().unwrap().id, mission_tables().seasons(old).next().unwrap().id);
        for now in [old + 3650 * DAY, old - 3650 * DAY] {
            at(now);
            s.load_login_bundle(ACC).unwrap();
            let shown = state(&s);
            assert!(shown.counts.growth.is_empty() && shown.growth_lines.is_empty());
            assert_eq!(shown.attendance, AttendanceData::default());
            assert!(s.season_passes(ACC).unwrap().is_empty());
            assert_eq!(refusal(s.claim_growth_cell(ACC, board, 1)), GameError::UnknownGrowthBoard);
            assert_eq!(refusal(s.claim_growth_line(ACC, board, WHOLE_BOARD)), GameError::UnknownGrowthBoard);
            assert_eq!(refusal(s.claim_attendance(ACC, 59, 0, 1)), GameError::AttendanceOver);
            assert_eq!(refusal(s.claim_pass(ACC, season, false)), GameError::SeasonOver);
            assert_eq!(refusal(s.buy_pass_levels(ACC, season, 1)), GameError::SeasonOver);
            did(&s, Deed::TakeTribute, 1);
            assert!(s.claim_mission(ACC, false, 1).unwrap().passes.is_empty());
        }
    }

    #[test]
    fn a_full_bag_keeps_the_reward() {
        let (_dir, s) = store();
        all_daily(&s);
        give(&s, 5025, 1);
        set(&s, "UPDATE items SET count = 2147483647");
        assert!(s.claim_points(ACC, false, 20).is_err());
        assert!(!state(&s).daily.has_step(0));
        set(&s, "UPDATE items SET count = 1");
        s.claim_points(ACC, false, 20).unwrap();
        assert_eq!(count_of(&s, 5025), 2);
    }
}

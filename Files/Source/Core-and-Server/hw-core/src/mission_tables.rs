//! Missions, achievements, attendance, season passes, tribute and special training.
//! `Code-Generator/build_mission_tables.py` writes the file.

use std::collections::{BTreeMap, HashSet};

use crate::table::Table;
#[cfg(test)]
use std::ops::Range;

use serde::Deserialize;

use crate::game_error::GameError;
use crate::reset_clock::DAY_MS;
use crate::shop_tables::Ware;
use crate::storage::ledger::Good;

#[derive(Deserialize)]
pub struct MissionTables {
    pub daily: PointMissions,
    pub weekly: PointMissions,
    growth: Vec<GrowthBoard>,
    pub achievements: BTreeMap<u16, Achievement>,
    pub beginner: BTreeMap<u16, BeginnerGoal>,
    attendance: Vec<Attendance>,
    welcome: Vec<Welcome>,
    seasons: Vec<Season>,
    /// By faith level, starting with 1.
    tribute: Vec<Tribute>,
    /// Last number of earlier boosts today, and the price up to it.
    boost_prices: Vec<(u8, i32)>,
    /// Target score, and the row of the reward table for reaching it the first time.
    pub training: BTreeMap<u8, (i64, i32)>,
    /// Total score and reward, lowest first.
    pub training_rewards: Vec<(i64, Vec<Ware>)>,
    pub hard_stages: HashSet<i32>,
    pub values: MissionValues,
}

#[derive(Deserialize)]
pub struct MissionValues {
    pub pass_level_points: u16,
    pub pass_level_price: i32,
    pub boost_limit: u8,
    pub boost_hours: i64,
    pub review_faith: u16,
    pub review_crystals: i32,
    /// Who stays away this long is a returning player.
    pub comeback_days: i64,
}

/// Missions of a day or a week. Each pays points, and the points open rewards.
#[derive(Deserialize)]
pub struct PointMissions {
    pub missions: Vec<PointMission>,
    /// Points and reward, lowest first.
    pub steps: Vec<(u16, Vec<Ware>)>,
}

#[derive(Deserialize)]
pub struct PointMission(pub u16, u8, i32, u16);

impl PointMission {
    pub fn goal(&self) -> u8 {
        self.1
    }
    pub fn need(&self) -> i32 {
        self.2
    }
    pub fn points(&self) -> u16 {
        self.3
    }
}

/// A board of cells for one hero. Full lines pay again, and so does the full board.
#[derive(Deserialize)]
pub struct GrowthBoard {
    pub id: u16,
    start: i64,
    end: i64,
    pub cells: Vec<GrowthCell>,
    pub lines: Vec<GrowthLine>,
    pub goods: Vec<Ware>,
}

#[derive(Deserialize)]
pub struct GrowthCell {
    pub id: u8,
    pub goal: u8,
    /// Hero, weapon or skill.
    pub target: i32,
    pub need: i32,
    pub goods: Vec<Ware>,
}

#[derive(Deserialize)]
pub struct GrowthLine {
    pub id: u8,
    pub cells: Vec<u8>,
    pub goods: Vec<Ware>,
}

#[derive(Deserialize)]
pub struct Achievement {
    pub goal: u8,
    pub value: i32,
    /// Count and crystals of every step.
    pub steps: Vec<(i32, i32)>,
}

impl Achievement {
    /// The steps after `have` up to `wanted`, if the count is enough for all of them.
    pub fn unpaid(&self, have: u8, wanted: u8, count: i32) -> Result<&[(i32, i32)], GameError> {
        let steps = self.steps.get(usize::from(have)..usize::from(wanted)).filter(|s| !s.is_empty());
        let steps = steps.ok_or(GameError::WrongAchievementStep)?;
        steps.iter().all(|s| s.0 <= count).then_some(steps).ok_or(GameError::AchievementNotReached)
    }

    pub fn reached(&self, count: i32) -> usize {
        self.steps.iter().take_while(|s| s.0 <= count).count()
    }
}

#[derive(Deserialize)]
pub struct BeginnerGoal {
    pub group: u8,
    pub goal: u8,
    pub value: i32,
    pub steps: Vec<BeginnerStep>,
}

#[derive(Deserialize)]
pub struct BeginnerStep {
    /// Opens on this day of the group.
    pub day: i64,
    pub need: i32,
    pub goods: Vec<Ware>,
}

#[derive(Deserialize)]
pub struct Attendance {
    pub id: u16,
    start: i64,
    end: i64,
    pub days: Vec<Vec<Ware>>,
}

/// The attendance of a new (1) or a returning (2) player.
#[derive(Deserialize)]
pub struct Welcome {
    pub kind: u8,
    days_open: i64,
    pub days: Vec<Vec<Ware>>,
}

impl Welcome {
    pub const NEW: u8 = 1;
    pub const RETURNING: u8 = 2;

    pub fn is_open(&self, start: i64, now: i64) -> bool {
        (start..start + self.days_open * DAY_MS).contains(&now)
    }
}

#[derive(Deserialize)]
pub struct Season {
    pub id: i32,
    start: i64,
    end: i64,
    #[serde(flatten)]
    pub pass: PassLevels,
}

/// Rewards of a pass, one for each level.
#[derive(Deserialize)]
pub struct PassLevels {
    free: Vec<Vec<Ware>>,
    paid: Vec<Vec<Ware>>,
}

impl Season {
    pub fn is_open(&self, now: i64) -> bool {
        (self.start..self.end).contains(&now)
    }
}

impl PassLevels {
    pub fn levels(&self, paid: bool) -> &[Vec<Ware>] {
        if paid {
            &self.paid
        } else {
            &self.free
        }
    }
}

/// Minutes for one collection and its amount, of gold and of experience for the protagonist; then the items.
#[derive(Deserialize)]
struct Tribute(i64, i64, i64, i64, Vec<(i32, i64, i64)>);

pub fn mission_tables() -> &'static MissionTables {
    static TABLES: Table<MissionTables> = Table::new("mission", include_str!("../data/mission_tables.json"));
    TABLES.get()
}

/// What some lines of the tables hand out.
pub fn goods<'a>(lines: impl IntoIterator<Item = &'a Ware>) -> Vec<Good> {
    lines.into_iter().map(|w| w.times(1).expect("embedded tables are checked by tests")).collect()
}

impl MissionTables {
    pub fn points(&self, weekly: bool) -> &PointMissions {
        if weekly {
            &self.weekly
        } else {
            &self.daily
        }
    }

    pub fn boards(&self, now: i64) -> impl Iterator<Item = &GrowthBoard> {
        self.growth.iter().filter(move |b| (b.start..b.end).contains(&now))
    }

    pub fn attendance(&self, now: i64) -> Option<&Attendance> {
        self.attendance.iter().rev().find(|a| (a.start..a.end).contains(&now))
    }

    pub fn welcome(&self, kind: u8) -> Option<&Welcome> {
        self.welcome.iter().find(|w| w.kind == kind)
    }

    pub fn seasons(&self, now: i64) -> impl Iterator<Item = &Season> {
        self.seasons.iter().filter(move |s| s.is_open(now))
    }

    /// Also a season that is over.
    pub fn season(&self, id: i32) -> Option<&Season> {
        self.seasons.iter().find(|s| s.id == id)
    }

    /// What the tribute collects in this time, and the experience of the protagonist.
    pub fn tribute(&self, faith_lv: u16, minutes: i64) -> (Vec<Good>, i32) {
        let row = usize::from(faith_lv).clamp(1, self.tribute.len()) - 1;
        let Tribute(gold_time, gold, exp_time, exp, items) = &self.tribute[row];
        let collected = |time: i64, amount: i64| if time > 0 { minutes / time * amount } else { 0 };
        let count = |n: i64| i32::try_from(n).unwrap_or(i32::MAX);
        let mut goods = vec![Good::Gold(collected(*gold_time, *gold))];
        goods.extend(items.iter().map(|&(id, time, n)| Good::Item { id, count: count(collected(time, n)) }));
        goods.retain(|g| !matches!(g, Good::Gold(0) | Good::Item { count: 0, .. }));
        (goods, count(collected(*exp_time, *exp)))
    }

    /// Price of the next boost after `used` ones today, or `None` when there are no more.
    pub fn boost_price(&self, used: u8) -> Option<i32> {
        let price = self.boost_prices.iter().find(|(last, _)| used <= *last)?.1;
        (used < self.values.boost_limit).then_some(price)
    }

    /// The time in which every event of the tables is running; tests must not depend on today's date.
    #[cfg(test)]
    pub fn season_time(&self) -> Range<i64> {
        let spans = self.seasons.iter().map(|s| (s.start, s.end)).chain(self.growth.iter().map(|g| (g.start, g.end)));
        let last = self.attendance.last().unwrap();
        spans.fold(last.start..last.end, |all, (start, end)| all.start.max(start)..all.end.min(end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ledger::validate;

    #[test]
    fn every_reward_exists_in_the_game() {
        let t = mission_tables();
        let points = [&t.daily, &t.weekly].into_iter().flat_map(|p| p.steps.iter().map(|s| &s.1));
        let growth = t
            .growth
            .iter()
            .flat_map(|b| b.cells.iter().map(|c| &c.goods).chain(b.lines.iter().map(|l| &l.goods)).chain([&b.goods]));
        let beginner = t.beginner.values().flat_map(|b| b.steps.iter().map(|s| &s.goods));
        let days = t.attendance.iter().map(|a| &a.days).chain(t.welcome.iter().map(|w| &w.days)).flatten();
        let passes = t.seasons.iter().flat_map(|s| s.pass.free.iter().chain(&s.pass.paid));
        let training = t.training_rewards.iter().map(|r| &r.1);
        let all = points.chain(growth).chain(beginner).chain(days).chain(passes).chain(training);
        let mut lines = 0;
        for wares in all {
            assert!(!wares.is_empty());
            validate(&goods(wares)).unwrap_or_else(|e| panic!("{wares:?}: {e}"));
            lines += 1;
        }
        assert!(lines > 700, "{lines}");
        assert!(t.achievements.values().flat_map(|a| &a.steps).all(|(need, gems)| *need > 0 && *gems > 0));
    }

    #[test]
    fn steps_only_get_harder() {
        let t = mission_tables();
        assert!(t.achievements.values().all(|a| a.steps.is_sorted_by(|a, b| a.0 < b.0)));
        assert!(t.beginner.values().all(|b| b.steps.is_sorted_by(|a, b| a.need < b.need && a.day <= b.day)));
        assert!(t.training_rewards.is_sorted_by(|a, b| a.0 < b.0));
        assert!(t.training.values().all(|(_, reward)| crate::stage_tables::stage_tables().reward(*reward).is_some()));
        for points in [&t.daily, &t.weekly] {
            let sum: u16 = points.missions.iter().map(PointMission::points).sum();
            assert!(points.steps.is_sorted_by(|a, b| a.0 < b.0) && points.steps.last().unwrap().0 <= sum);
            // The client stores the points in one byte.
            assert!(sum <= u8::MAX.into() && points.missions.iter().all(|m| m.0 < 32));
        }
        for board in &t.growth {
            assert!(board.lines.iter().flat_map(|l| &l.cells).all(|id| board.cells.iter().any(|c| c.id == *id)));
        }
        assert!(!t.season_time().is_empty());
    }

    #[test]
    fn tribute_follows_time_and_faith() {
        let t = mission_tables();
        assert_eq!(t.tribute(1, 0), (vec![], 0));
        assert_eq!(t.tribute(1, 19), (vec![Good::Gold(19 * 22)], 10));
        assert_eq!(t.tribute(1, 20).0[1], Good::Item { id: 66, count: 1 });
        assert_eq!(t.tribute(0, 60), t.tribute(1, 60));
        assert_eq!(t.tribute(999, 60), t.tribute(60, 60));
        let prices: Vec<_> = (0..7).map(|used| t.boost_price(used)).collect();
        assert_eq!(prices, [Some(15), Some(30), Some(30), Some(50), Some(50), Some(50), None]);
    }
}

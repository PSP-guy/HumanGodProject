//! What missions and achievements count. Goals about what the player *has* are read from the save, so an old save
//! counts at once. Goals about what the player *did* are counted when it happens.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::event_tables::{Event, Running};
use crate::game_tables::{tables, PROTAGONIST};
use crate::growth_tables::growth_tables;
use crate::item_tables::item_tables;
use crate::mission_tables::{mission_tables, Achievement};
use crate::reset_clock::{day_number, week_number};
use crate::storage::event_ops::{self, EventProgress};
use crate::storage::stage_ops::cleared;
use crate::storage::{byte, now_ms};

/// Things that are counted as they happen, with their `LogGoalType`.
#[derive(Debug, Clone, Copy)]
pub(super) enum Deed {
    SpendGold = 1,
    SpendCrystals = 2,
    TakeTribute = 3,
    TributeMinutes = 4,
    WinDailyStage = 10,
    BeatBoss = 11,
    ExploreCrack = 13,
    Search = 17,
    GetMercenary = 19,
    GiveGift = 24,
    GetWeapon = 38,
    GetStigma = 39,
    RaiseHero = 40,
    RaiseSkill = 41,
    ExploreDeepCrack = 44,
    WinEventStage = 45,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Span {
    Ever,
    Day,
    Week,
    /// As long as the running live event.
    Event,
}

impl Span {
    const ALL: [Self; 4] = [Self::Ever, Self::Day, Self::Week, Self::Event];

    /// Where a count is saved: its row and the period. Counts of another period are over. Each event has its own row,
    /// because the player can come back to it; `None` while none is running.
    fn place(self, now: i64, event: Option<u16>) -> Option<(i64, i64)> {
        match self {
            Self::Ever => Some((self as i64, 0)),
            Self::Day => Some((self as i64, day_number(now))),
            Self::Week => Some((self as i64, week_number(now))),
            Self::Event => event.map(|id| (event_row(id), 0)),
        }
    }
}

/// `goal_counts.span` of an event.
pub(super) fn event_row(event: u16) -> i64 {
    1000 + i64::from(event)
}

pub(super) fn count(conn: &Connection, uid: i64, deed: Deed, amount: i64) -> Result<()> {
    if amount <= 0 {
        return Ok(());
    }
    let now = now_ms();
    let event = event_ops::current_event(conn, uid, now)?.map(|e| e.id);
    let mut stmt = conn.prepare_cached(
        "INSERT INTO goal_counts (uid, span, goal, period, count) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(uid, span, goal) DO UPDATE SET
             count = excluded.count + CASE WHEN period = excluded.period THEN count ELSE 0 END,
             period = excluded.period",
    )?;
    for (row, period) in Span::ALL.into_iter().filter_map(|s| s.place(now, event)) {
        // No player reaches this; it only keeps the sum of a damaged save in range.
        stmt.execute(params![uid, row, deed as i64, period, amount.min(i64::from(u32::MAX))])?;
    }
    Ok(())
}

struct HeroRow {
    id: i32,
    lv: u8,
    rarity: u8,
    class_grade: i64,
    friendship: u8,
    mercenary: bool,
}

struct GearRow {
    id: i32,
    lv: u8,
    skill_lv: u8,
    is_weapon: bool,
}

/// Everything the goals look at, read once.
pub(super) struct Progress {
    counts: HashMap<(i64, u8), i64>,
    heroes: Vec<HeroRow>,
    gear: Vec<GearRow>,
    skills: HashMap<i32, u8>,
    /// Main stages are 1; the numbers of the cleared ones are separate.
    main_stages: i64,
    hard_stages: i64,
    three_stars: i64,
    stages: HashSet<i32>,
    dungeons: HashSet<i32>,
    faith: i64,
    likes: i64,
    event: EventProgress,
}

const EVENT_ACHIEVEMENTS: u8 = 50;
const MAIN_STAGE: u8 = 1;
const THREE_STARS: i64 = 0b111;

impl Progress {
    pub fn load(conn: &Connection, uid: i64, now: i64) -> Result<Self> {
        let event = event_ops::current_event(conn, uid, now)?;
        let places = Span::ALL.map(|s| (s, s.place(now, event.map(|e| e.id))));
        let mut stmt = conn.prepare_cached("SELECT span, goal, period, count FROM goal_counts WHERE uid = ?1")?;
        let rows = stmt.query_map([uid], |r| Ok((r.get(0)?, byte(r, 1)?, r.get(2)?, r.get(3)?)))?;
        let mut counts = HashMap::new();
        for row in rows {
            let (row, goal, period, count): (i64, u8, i64, i64) = row?;
            if let Some((span, _)) = places.iter().find(|(_, place)| *place == Some((row, period))) {
                counts.insert((*span as i64, goal), count);
            }
        }
        let mut stmt = conn.prepare_cached(
            "SELECT hero_table_id, lv, rarity_level, class_grade, friendship_lv, mercenary FROM heroes WHERE uid = ?1",
        )?;
        let heroes = stmt.query_map([uid], |r| {
            Ok(HeroRow {
                id: r.get(0)?,
                lv: byte(r, 1)?,
                rarity: byte(r, 2)?,
                class_grade: r.get(3)?,
                friendship: byte(r, 4)?,
                mercenary: r.get(5)?,
            })
        })?;
        let mut stmt = conn.prepare_cached("SELECT table_id, lv, skill_lv FROM inheritances WHERE uid = ?1")?;
        let gear = stmt.query_map([uid], |r| {
            let id = r.get(0)?;
            let is_weapon = !item_tables().is_stigma(id);
            Ok(GearRow { id, lv: byte(r, 1)?, skill_lv: byte(r, 2)?, is_weapon })
        })?;
        let mut stmt = conn.prepare_cached(
            "SELECT s.skill_id, MAX(s.lv) FROM hero_skills s JOIN heroes h USING (hero_idx) WHERE h.uid = ?1 GROUP BY 1",
        )?;
        let skills = stmt.query_map([uid], |r| Ok((r.get(0)?, byte(r, 1)?)))?;
        let (stages, dungeons) = cleared(conn, uid)?;
        let number = |sql: &str| conn.query_row(sql, [uid], |r| r.get::<_, i64>(0));
        let kind = |id: &i32| crate::stage_tables::stage_tables().stages.get(id).map(|s| s.kind);
        Ok(Self {
            counts,
            heroes: heroes.collect::<rusqlite::Result<_>>()?,
            gear: gear.collect::<rusqlite::Result<_>>()?,
            skills: skills.collect::<rusqlite::Result<_>>()?,
            main_stages: stages.iter().filter(|id| kind(id) == Some(MAIN_STAGE)).count() as i64,
            hard_stages: stages.intersection(&mission_tables().hard_stages).count() as i64,
            three_stars: conn.query_row(
                "SELECT COUNT(*) FROM stage_clears WHERE uid = ?1 AND goals & ?2 = ?2",
                [uid, THREE_STARS],
                |r| r.get(0),
            )?,
            stages,
            dungeons,
            event: event_ops::load_progress(conn, uid, event)?,
            faith: number("SELECT faith_lv FROM accounts WHERE uid = ?1")?,
            likes: number("SELECT COUNT(*) FROM app_boards WHERE uid = ?1 AND is_favorite = 1")?,
        })
    }

    /// `value` says which stage, hero or level the goal is about. An unknown goal stays at 0.
    pub fn of(&self, span: Span, goal: u8, value: i32) -> i32 {
        let guards = || self.heroes.iter().filter(|h| h.id != PROTAGONIST);
        let heroes = |test: &dyn Fn(&HeroRow) -> bool| guards().filter(|h| test(h)).count() as i64;
        let gear = |weapon: bool, lv: i32| {
            self.gear.iter().filter(|g| g.is_weapon == weapon && i32::from(g.lv) >= lv).count() as i64
        };
        let count = match goal {
            5 => self.main_stages,
            7 => self.hard_stages,
            8 => self.stages.contains(&value).into(),
            9 => self.three_stars,
            18 => heroes(&|h| !h.mercenary),
            20 => self.heroes.iter().filter(|h| h.id == value).map(|h| h.friendship.into()).max().unwrap_or(0),
            21 => heroes(&|h| i32::from(h.friendship) >= value),
            23 => self.likes,
            27 => guards().map(|h| h.lv.into()).max().unwrap_or(0),
            28 => heroes(&|h| h.lv >= growth_tables().values.max_hero_level),
            29 => self.faith,
            31 => heroes(&|h| h.class_grade >= 3),
            33 => heroes(&|h| i32::from(h.rarity) >= value),
            34 => gear(true, value),
            35 => gear(false, value),
            36 => gear(true, MAX_WEAPON_LEVEL),
            37 => gear(false, MAX_STIGMA_LEVEL),
            42 => self.dungeons.contains(&value).into(),
            46 => self.event.stages.contains(&value).into(),
            47 => self.event.challenge_stages,
            48 => (self.event.challenge_points >= value).into(),
            52 => self.event.defences.get(&value).copied().unwrap_or(0),
            51 => heroes(&|h| i32::from(h.lv) >= value),
            26 | 54..=59 => self.gained(goal, value),
            _ => self.counts.get(&(span as i64, goal)).copied().unwrap_or(0),
        };
        count.clamp(0, i32::MAX.into()) as i32
    }

    pub fn event(&self) -> Option<Running> {
        self.event.running
    }

    /// One achievement of an event counts how many steps of all the others are reached.
    pub fn of_event(&self, event: &Event, achievement: &Achievement) -> i32 {
        let count = |a: &Achievement| self.of(Span::Event, a.goal, a.value);
        if achievement.goal != EVENT_ACHIEVEMENTS {
            return count(achievement);
        }
        let others = event.achievements.values().filter(|a| a.goal != EVENT_ACHIEVEMENTS);
        others.map(|a| a.reached(count(a))).sum::<usize>() as i32
    }

    /// Owning something, the level of a weapon, or the levels gained since the start. The best copy counts.
    /// The texts of the missions tell which of them the numbers mean.
    fn gained(&self, goal: u8, target: i32) -> i64 {
        let hero = self.heroes.iter().find(|h| h.id == target);
        let gear = || self.gear.iter().filter(|g| g.id == target);
        let since = |now: Option<u8>, first: u8| now.map_or(0, |now| i64::from(now) - i64::from(first));
        match goal {
            26 => since(hero.map(|h| h.lv), 1),
            54 => hero.is_some().into(),
            55 => gear().next().is_some().into(),
            56 => since(gear().map(|g| g.lv).max(), 0),
            57 => since(hero.map(|h| h.rarity), tables().hero(target).map_or(1, |h| h.rarity)),
            58 => since(gear().map(|g| g.skill_lv).max(), 1),
            59 => since(self.skills.get(&target).copied(), 1),
            _ => 0,
        }
    }
}

/// The texts of the achievements name these levels.
const MAX_WEAPON_LEVEL: i32 = 60;
const MAX_STIGMA_LEVEL: i32 = 25;

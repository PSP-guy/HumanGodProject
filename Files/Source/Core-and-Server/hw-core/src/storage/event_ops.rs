//! Live events: stages, shops, missions, attendance and the challenge. The player chooses which one runs, otherwise the
//! dates of the tables decide. Every event keeps its own progress, so the player can come back to it.
//! The defence battles are in `defence_ops`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Serialize;

use crate::dto::{
    ContentsTicketData, EventRewardData, EventSeasonPassPointData, LiveEventAchievementData,
    LiveEventAchievementRewardData, LiveEventAttendanceRewardData, LiveEventDWData, LiveEventDWStageEventData,
    LiveEventDailyMissionData, LiveEventSBData, LiveEventSBStageEventData, LiveEventSeasonPassData, LiveEventShopData,
    LiveEventStageEventData, StageEventHeroData,
};
use crate::event_tables::{self, event, events, Challenge, Choice, Event, EventStage, Running};
use crate::game_error::GameError;
use crate::mission_tables::goods;
use crate::shop_tables::signed_count;
use crate::storage::attendance_ops::{self, claim_days};
use crate::storage::battle_state::{check_party, finish_battle, start_battle, BattleKind};
use crate::storage::defence_ops;
use crate::storage::goals::{count, event_row, Deed, Progress, Span};
use crate::storage::ledger::{self, Changes};
use crate::storage::mission_ops::{
    forget_event_points, forget_step, load_points, load_steps, save_points, save_step, PointKey, PointState,
    EVENT_STEPS,
};
use crate::storage::pass_ops::{add_event_points, event_key, event_pass};
use crate::storage::reward_ops::Gains;
use crate::storage::shop_ops::{counts, deliver, Counter};
use crate::storage::ticket_ops::{require_ticket, use_ticket};
use crate::storage::{byte, now_ms, word, NormalizedStore};

/// Name of the purchase counts.
const SHOP: &str = "event";

/// Everything the client shows about the running event.
#[derive(Debug, Clone, Default)]
pub struct EventState {
    /// 0 while no event is running; then everything else is empty.
    pub id: u16,
    pub stages: Vec<LiveEventStageEventData>,
    pub shops: Vec<LiveEventShopData>,
    pub daily: Vec<LiveEventDailyMissionData>,
    pub points: PointState,
    pub achievements: Vec<LiveEventAchievementData>,
    pub attendance: LiveEventAttendanceRewardData,
    pub pass: Option<LiveEventSeasonPassData>,
    pub challenge: Option<LiveEventSBData>,
    pub challenge_stages: Vec<LiveEventSBStageEventData>,
    pub defence: Option<LiveEventDWData>,
    pub defence_stages: Vec<LiveEventDWStageEventData>,
}

#[derive(Debug)]
pub struct EventStageEnd {
    pub stage: LiveEventStageEventData,
    /// Stages that this victory opened.
    pub opened: Vec<i8>,
    pub tickets: Vec<ContentsTicketData>,
    pub reward: EventRewardData,
}

/// A place in the challenge or the defence battles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChallengeStage {
    pub event: u16,
    /// Counted from 1.
    pub round: u8,
    pub stage: u8,
    pub difficulty: u8,
}

/// Hero and position.
type ChallengeParty = Vec<(i64, u8)>;

/// The best points of a challenge and those of the current victories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChallengePoints {
    pub max: i16,
    pub now: i16,
}

#[derive(Debug)]
pub struct ChallengeEnd {
    pub points: ChallengePoints,
    /// What counts for this stage now; without heroes if it was never won.
    pub record: LiveEventSBStageEventData,
}

fn load_choice(conn: &Connection, uid: i64) -> Result<Option<Choice>> {
    let sql = "SELECT event_id, since_ms, round FROM chosen_events WHERE uid = ?1";
    let row = conn.query_row(sql, [uid], |r| Ok(Choice { event: word(r, 0)?, since: r.get(1)?, round: byte(r, 2)? }));
    // Beyond any calendar, as in a damaged save, there would be no date to show.
    Ok(row.optional()?.filter(|c| (0..=MAX_TIME).contains(&c.since)))
}

/// The end of the year 9999.
const MAX_TIME: i64 = 253_370_764_800_000;

pub(super) fn current_event(conn: &Connection, uid: i64, now: i64) -> Result<Option<Running>> {
    Ok(event_tables::current_event(load_choice(conn, uid)?, now))
}

/// The event if it is open now. Its shops may be open longer.
pub(super) fn running(conn: &Connection, uid: i64, id: u16, now: i64) -> Result<Running> {
    event(id).ok_or(GameError::UnknownEvent)?;
    let current = current_event(conn, uid, now)?.filter(|e| e.id == id && e.is_open(now));
    Ok(current.ok_or(GameError::EventOver)?)
}

/// What the player can choose, for the launcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventView {
    pub id: u16,
    pub name: &'static str,
    /// Tells it apart from others of the same name; mostly empty.
    pub part: &'static str,
    pub banner: &'static str,
    /// On which days it ran in the original game.
    pub ran: &'static (String, Option<String>),
    /// When it closes, if it keeps its original dates.
    pub end_ms: i64,
    pub is_activity: bool,
    /// Only this one keeps its original dates.
    pub is_latest: bool,
    /// The name of its challenges, if it has any, and which one it is of all channels.
    pub channel: Option<(&'static str, usize)>,
    pub story: &'static str,
    /// Won normal stages among those that can be reached, and how many there are.
    pub story_progress: (usize, usize),
    /// The same for the hard ones.
    pub hard_progress: (usize, usize),
    /// Different challenges.
    pub challenges: usize,
    /// Won stages of all these challenges, and how many there are.
    pub challenge_progress: (usize, usize),
    /// Whether the player chooses one of them, because the original dates do not decide it any more.
    pub can_choose_round: bool,
    /// The same for the defence battles.
    pub defence_progress: (usize, usize),
    /// Whether this save has taken part in it.
    pub is_known: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventChoice {
    /// `None` follows the original calendar.
    pub chosen: Option<u16>,
    /// The event that runs now.
    pub running: Option<u16>,
    /// Whether it stays open for good.
    pub is_permanent: bool,
    /// The open challenge of a permanent event that has several, counted from 1.
    pub round: Option<u8>,
    /// The latest first.
    pub events: Vec<EventView>,
}

fn is_known(conn: &Connection, uid: i64, event: u16) -> Result<bool> {
    let sql = "SELECT 1 FROM attendances WHERE uid = ?1 AND kind = ?2 AND id = ?3";
    Ok(conn.prepare_cached(sql)?.exists(params![uid, attendance_ops::EVENT, event])?)
}

fn stage_progress(event: &Event, clears: &BTreeMap<i8, (u8, i64)>, is_hard: bool) -> (usize, usize) {
    let all = event.stages.iter().filter(|(_, s)| s.is_hard == is_hard && event.can_reach(s));
    (all.clone().filter(|(id, _)| clears.contains_key(id)).count(), all.count())
}

fn challenge_progress(conn: &Connection, uid: i64, event: &Event) -> Result<(usize, usize)> {
    let mut progress = (0, 0);
    for (round, challenge) in (1..).zip(event.different_challenges()) {
        let records = load_records(conn, uid, event.id, round)?;
        progress.0 += records.keys().filter(|stage| challenge.stages.contains_key(stage)).count();
        progress.1 += challenge.stages.len();
    }
    Ok(progress)
}

/// Forgets everything the player did in an event. What was collected stays in the bag.
fn forget(tx: &Transaction, uid: i64, event: &Event) -> Result<()> {
    let id = i64::from(event.id);
    for table in ["event_stage_clears", "challenge_records", "challenge_points", "defence_clears", "defence_rewards"] {
        tx.execute(&format!("DELETE FROM {table} WHERE uid = ?1 AND event_id = ?2"), [uid, id])?;
    }
    tx.execute(
        "DELETE FROM attendances WHERE uid = ?1 AND kind = ?2 AND id = ?3",
        params![uid, attendance_ops::EVENT, id],
    )?;
    tx.execute("DELETE FROM goal_counts WHERE uid = ?1 AND span = ?2", params![uid, event_row(event.id)])?;
    tx.execute("DELETE FROM season_progress WHERE uid = ?1 AND season_id = ?2", params![uid, event_key(event.id)])?;
    for shop in &event.shops {
        let first = offer_key(event, shop.id, 0);
        let sql = "DELETE FROM shop_purchases WHERE uid = ?1 AND kind = ?2 AND goods_id BETWEEN ?3 AND ?3 + 999";
        tx.execute(sql, params![uid, SHOP, first])?;
    }
    for achievement in event.achievements.keys() {
        forget_step(tx, uid, EVENT_STEPS, *achievement)?;
    }
    forget_event_points(tx, uid, event.id)?;
    for kind in [BattleKind::EventStage, BattleKind::EventChallenge, BattleKind::EventDefence] {
        let sql = "DELETE FROM active_battles WHERE uid = ?1 AND stage_id = ?2 AND battle_kind = ?3";
        tx.execute(sql, params![uid, id, kind.name()])?;
    }
    Ok(())
}

/// A permanent event has all defence battles in one round, so what was done in the later ones moves there. Rewards that a later round
/// has paid by its own points are not known any more and can be collected again.
fn join_rounds(tx: &Transaction, uid: i64, event: &Event) -> Result<()> {
    for m in &event.defence_moves {
        let place = params![uid, event.id, m.round, m.stages];
        tx.execute(
            "UPDATE OR REPLACE defence_clears SET round = 1, stage = stage + ?4
             WHERE uid = ?1 AND event_id = ?2 AND round = ?3",
            place,
        )?;
        tx.execute("DELETE FROM defence_rewards WHERE uid = ?1 AND event_id = ?2 AND round = ?3", &place[..3])?;
    }
    Ok(())
}

/// Completed goals and victories by stage.
pub(super) fn load_clears(conn: &Connection, uid: i64, event: &Event) -> Result<BTreeMap<i8, (u8, i64)>> {
    let mut rows =
        conn.prepare("SELECT stage_id, goals, clear_count FROM event_stage_clears WHERE uid = ?1 AND event_id = ?2")?;
    let rows = rows.query_map(params![uid, event.id], |r| Ok((r.get(0)?, (byte(r, 1)?, r.get(2)?))))?;
    let mut clears = rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    clears.retain(|id, (goals, _)| event.stages.contains_key(id) && *goals & 1 == 1);
    Ok(clears)
}

fn has_needs(stage: &EventStage, clears: &BTreeMap<i8, (u8, i64)>) -> bool {
    stage.stage.needs.iter().all(|need| clears.keys().any(|id| i32::from(*id) == *need))
}

/// Open stages without a victory, as far as the client must be told. It looks at the day by itself.
fn opened(event: &Event, clears: &BTreeMap<i8, (u8, i64)>) -> BTreeSet<i8> {
    let is_news = |s: &EventStage| !s.stage.always_open && !s.stage.needs.is_empty() && has_needs(s, clears);
    event.stages.iter().filter(|(id, s)| !clears.contains_key(id) && is_news(s)).map(|(id, _)| *id).collect()
}

fn stage_data(event: &Event, id: i8, goals: u8, count: i64) -> LiveEventStageEventData {
    let goal = |bit: u8| goals >> bit & 1;
    LiveEventStageEventData {
        live_event_table_id: event.id,
        stage_event_table_id: id,
        reward_cnt: count.clamp(0, i8::MAX.into()) as i8,
        complete_basic_goal: goal(0),
        complete_additional_goal1: goal(1),
        complete_additional_goal2: goal(2),
        complete_additional_goal3: goal(3),
        complete_additional_goal4: goal(4),
        complete_additional_goal5: goal(5),
    }
}

fn offer_key(event: &Event, shop: u8, slot: usize) -> i32 {
    i32::from(event.id) * 100_000 + i32::from(shop) * 1000 + slot as i32
}

/// Counts a victory in a stage. Returns all its goals so far, the number of victories and the rewards.
fn record_win(tx: &Transaction, uid: i64, event: &Event, id: i8, done: u8) -> Result<(u8, i64, Vec<i32>)> {
    let stage = &event.stages.get(&id).ok_or(GameError::UnknownEventStage)?.stage;
    let before = load_clears(tx, uid, event)?.get(&id).map_or(0, |c| c.0);
    let (now_done, times) = tx.query_row(
        "INSERT INTO event_stage_clears (uid, event_id, stage_id, goals, clear_count) VALUES (?1, ?2, ?3, ?4, 1)
         ON CONFLICT(uid, event_id, stage_id) DO UPDATE SET
             goals = goals | excluded.goals, clear_count = clear_count + 1
         RETURNING goals, clear_count",
        params![uid, event.id, id, done],
        |r| Ok((byte(r, 0)?, r.get(1)?)),
    )?;
    count(tx, uid, Deed::WinEventStage, 1)?;
    let rewards = stage.new_goal_rewards(before, now_done).iter().copied().chain([stage.clear_reward]).collect();
    Ok((now_done, times, rewards))
}

/// Whether this stage of a back story is the one with which the running event starts.
pub(super) fn is_back_entry(tx: &Transaction, uid: i64, stage: i32) -> Result<bool> {
    let now = now_ms();
    Ok(current_event(tx, uid, now)?.is_some_and(|e| e.is_open(now) && e.back_entry() == Some(stage)))
}

/// The map of some past events is a back story now. While such an event runs, a victory there also counts for it.
/// Returns the rewards of the event.
pub(super) fn record_back_stage(tx: &Transaction, uid: i64, back_stage: i32, done: u8) -> Result<Vec<i32>> {
    let now = now_ms();
    let Some(event) = current_event(tx, uid, now)?.filter(|e| e.is_open(now)) else { return Ok(Vec::new()) };
    match event.stages.iter().find(|(_, s)| s.back_stage == back_stage && back_stage != 0) {
        Some((id, _)) => Ok(record_win(tx, uid, &event, *id, done)?.2),
        None => Ok(Vec::new()),
    }
}

fn load_shops(conn: &Connection, uid: i64, event: &Event, now: i64) -> Result<Vec<LiveEventShopData>> {
    let bought = counts(conn, uid, SHOP, now)?;
    let count = |shop, slot| signed_count(bought.get(&offer_key(event, shop, slot)).copied().unwrap_or(0));
    let shop = |s: &crate::event_tables::EventShop| LiveEventShopData {
        live_event_table_id: event.id,
        shop_table_id: s.id,
        reset_cnt: 0,
        buy_cnts: Some((0..s.offers.len()).map(|slot| count(s.id, slot)).collect()),
    };
    Ok(event.shops.iter().map(shop).collect())
}

/// Difficulty, protected place and party of a won stage.
struct Record {
    difficulty: u8,
    protect: u8,
    party: ChallengeParty,
}

/// The victories that count now, by stage.
fn load_records(conn: &Connection, uid: i64, event: u16, round: u8) -> Result<BTreeMap<u8, Record>> {
    let mut rows = conn.prepare(
        "SELECT stage, difficulty, protect, party_json FROM challenge_records
         WHERE uid = ?1 AND event_id = ?2 AND round = ?3 AND difficulty > 0",
    )?;
    let rows = rows.query_map(params![uid, event, round], |r| {
        // An unreadable party is an empty one; the victory still counts.
        let party = serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
        Ok((byte(r, 0)?, Record { difficulty: byte(r, 1)?, protect: byte(r, 2)?, party }))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Heroes who retired since then are left out.
fn record_data(conn: &Connection, uid: i64, at: ChallengeStage, record: &Record) -> Result<LiveEventSBStageEventData> {
    let mut is_here = conn.prepare_cached("SELECT 1 FROM heroes WHERE uid = ?1 AND hero_idx = ?2")?;
    let mut heroes = Vec::new();
    for &(hero_idx, position_idx) in &record.party {
        if is_here.exists([uid, hero_idx])? {
            heroes.push(Some(Box::new(StageEventHeroData { hero_idx, position_idx })));
        }
    }
    Ok(LiveEventSBStageEventData {
        live_event_table_id: at.event,
        start_group_idx: at.round,
        stage_table_id: at.stage,
        stage_difficulty: record.difficulty,
        protect_target_slot_idx: record.protect,
        hero_datas: Some(heroes),
    })
}

/// Best points and collected level.
fn load_best(conn: &Connection, uid: i64, event: u16, round: u8) -> Result<(i16, u8)> {
    let sql = "SELECT max_point, reward_level FROM challenge_points WHERE uid = ?1 AND event_id = ?2 AND round = ?3";
    let row = conn.query_row(sql, params![uid, event, round], |r| Ok((r.get(0)?, byte(r, 1)?)));
    Ok(row.optional()?.unwrap_or_default())
}

/// A stage is worth its difficulty: seven stages of difficulty 4 make the 28 points of the last reward.
fn load_challenge_points(conn: &Connection, uid: i64, event: u16, round: u8) -> Result<ChallengePoints> {
    let now = load_records(conn, uid, event, round)?.values().map(|r| i16::from(r.difficulty)).sum();
    Ok(ChallengePoints { max: load_best(conn, uid, event, round)?.0.max(now), now })
}

/// `None` if the player still looks at an older challenge or event. The answer then makes the client load it anew.
fn open_challenge(conn: &Connection, uid: i64, id: u16, round: u8, now: i64) -> Result<Option<&'static Challenge>> {
    let found = event(id).ok_or(GameError::UnknownEvent)?;
    if !(1..=found.rounds()).contains(&round.into()) {
        return Err(GameError::UnknownChallenge.into());
    }
    let Some(event) = current_event(conn, uid, now)?.filter(|e| e.id == id && e.is_open(now)) else { return Ok(None) };
    Ok(event.challenge(now).filter(|(n, _)| *n == round).map(|(_, c)| c))
}

/// Battle numbers have no place for more, so such a battle packs its place into one of them.
pub(super) fn pack(at: ChallengeStage) -> i32 {
    i32::from_be_bytes([0, at.round, at.stage, at.difficulty])
}

pub(super) fn unpack(event: i32, detail: i32) -> ChallengeStage {
    let [_, round, stage, difficulty] = detail.to_be_bytes();
    ChallengeStage { event: event as u16, round, stage, difficulty }
}

/// Whether a battle of an event can go on, because its event and its round are still open.
pub(super) fn can_resume(conn: &Connection, uid: i64, kind: BattleKind, event: i32, detail: i32) -> Result<bool> {
    let now = now_ms();
    let Some(running) = current_event(conn, uid, now)?.filter(|e| i32::from(e.id) == event) else { return Ok(false) };
    let round = unpack(event, detail).round;
    Ok(match kind {
        BattleKind::EventChallenge => running.challenge(now).is_some_and(|(open, _)| open == round),
        BattleKind::EventDefence => running.defence(now).is_some_and(|(open, _)| open == round),
        _ => true,
    })
}

fn event_points(event: &Event, now: i64) -> PointKey {
    PointKey::event(event.id, now)
}

impl NormalizedStore {
    pub fn event_choice(&self, account_id: &str) -> Result<EventChoice> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let running = current_event(tx, uid, now)?;
            let view = |e: &'static Event| {
                let clears = load_clears(tx, uid, e)?;
                Ok(EventView {
                    id: e.id,
                    name: &e.name,
                    part: &e.part,
                    banner: &e.banner,
                    ran: &e.ran,
                    end_ms: e.start + e.length,
                    is_activity: e.is_activity(),
                    is_latest: event_tables::is_latest(e),
                    channel: e.channel.as_deref().zip(e.channel_number()),
                    story: &e.story,
                    story_progress: stage_progress(e, &clears, false),
                    hard_progress: stage_progress(e, &clears, true),
                    challenges: e.own_rounds(),
                    challenge_progress: challenge_progress(tx, uid, e)?,
                    can_choose_round: e.own_rounds() > 1 && !e.keeps_dates(now),
                    defence_progress: defence_ops::progress(tx, uid, e.id)?,
                    is_known: is_known(tx, uid, e.id)?,
                })
            };
            let mut events = events().iter().map(view).collect::<Result<Vec<_>>>()?;
            events.sort_by_key(|e| std::cmp::Reverse((&e.ran.0, e.id)));
            Ok(EventChoice {
                chosen: load_choice(tx, uid)?.map(|c| c.event).filter(|id| running.is_some_and(|e| e.id == *id)),
                running: running.map(|e| e.id),
                is_permanent: running.is_some_and(|e| e.is_permanent()),
                round: running.and_then(|e| e.chosen_round()),
                events,
            })
        })
    }

    /// Opens an event with one of its challenges, counted from 1, until another one is chosen; `None` goes back to the
    /// original calendar. `restart` forgets what the player did in it before. The game must not run, because it reads the dates only once.
    pub fn choose_event(&self, account_id: &str, id: Option<u16>, round: u8, restart: bool) -> Result<()> {
        self.change(account_id, |tx, uid| {
            let Some(id) = id else {
                tx.execute("DELETE FROM chosen_events WHERE uid = ?1", [uid])?;
                return Ok(());
            };
            let event = event(id).ok_or(GameError::UnknownEvent)?;
            if !(1..=event.own_rounds().max(1)).contains(&round.into()) {
                return Err(GameError::UnknownChallenge.into());
            }
            let before = load_choice(tx, uid)?.filter(|c| c.event == id && !restart);
            if restart {
                forget(tx, uid, event)?;
            }
            let since = before.map_or(now_ms(), |c| c.since);
            let sql = "INSERT OR REPLACE INTO chosen_events (uid, event_id, since_ms, round) VALUES (?1, ?2, ?3, ?4)";
            tx.execute(sql, params![uid, id, since, round])?;
            Ok(())
        })
    }

    /// See `event_tables::client_dates`.
    pub fn event_dates(&self, account_id: &str) -> Result<String> {
        self.change(account_id, |tx, uid| Ok(event_tables::client_dates(load_choice(tx, uid)?, now_ms())))
    }

    pub fn event_state(&self, account_id: &str) -> Result<EventState> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let Some(event) = current_event(tx, uid, now)? else { return Ok(EventState::default()) };
            let event = &event;
            if event.is_permanent() {
                join_rounds(tx, uid, event)?;
            }
            let progress = Progress::load(tx, uid, now)?;
            let clears = load_clears(tx, uid, event)?;
            let mut stages: Vec<_> = clears.iter().map(|(id, (goals, n))| stage_data(event, *id, *goals, *n)).collect();
            stages.extend(opened(event, &clears).into_iter().map(|id| stage_data(event, id, 0, 0)));
            let points = load_points(tx, uid, event_points(event, now))?;
            let daily = event.daily.missions.iter().map(|m| LiveEventDailyMissionData {
                live_event_table_id: event.id,
                daily_mission_table_id: m.0,
                cur_count: progress.of(Span::Day, m.goal(), 0),
                is_completed: points.has_mission(m.0).into(),
            });
            let steps = load_steps(tx, uid, EVENT_STEPS)?;
            let achievements = event.achievements.iter().map(|(id, a)| LiveEventAchievementData {
                live_event_table_id: event.id,
                event_achievement_table_id: *id,
                reward_level: steps.get(id).copied().unwrap_or(0),
                cur_count: progress.of_event(event, a),
            });
            let (day, paid) = attendance_ops::load(tx, uid, attendance_ops::EVENT, event.id)?;
            let mut state = EventState {
                id: event.id,
                stages,
                shops: load_shops(tx, uid, event, now)?,
                daily: daily.collect(),
                points,
                achievements: achievements.collect(),
                attendance: LiveEventAttendanceRewardData {
                    live_event_table_id: event.id,
                    attendance_day: day.min(event.days.len() as u8),
                    get_reward_cnt: paid,
                },
                pass: event_pass(tx, uid, event)?,
                ..Default::default()
            };
            if let Some((round, _)) = event.challenge(now) {
                let points = load_challenge_points(tx, uid, event.id, round)?;
                state.challenge = Some(LiveEventSBData {
                    live_event_table_id: event.id,
                    start_group_idx: round,
                    max_point: points.max,
                    now_point: points.now,
                    reward_level: load_best(tx, uid, event.id, round)?.1,
                });
                for (stage, record) in load_records(tx, uid, event.id, round)? {
                    let at = ChallengeStage { event: event.id, round, stage, difficulty: record.difficulty };
                    state.challenge_stages.push(record_data(tx, uid, at, &record)?);
                }
            }
            (state.defence, state.defence_stages) = defence_ops::shown(tx, uid, event, now)?;
            Ok(state)
        })
    }

    pub fn start_event_stage(&self, account_id: &str, id: u16, stage_id: i8, party: &[i64]) -> Result<i64> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let event = &running(tx, uid, id, now)?;
            let stage = event.stages.get(&stage_id).ok_or(GameError::UnknownEventStage)?;
            let clears = load_clears(tx, uid, event)?;
            if !clears.contains_key(&stage_id) {
                if !event.has_day_of(stage, now) {
                    return Err(GameError::EventStageNotToday.into());
                }
                if !stage.stage.always_open && !has_needs(stage, &clears) {
                    return Err(GameError::StageClosed.into());
                }
            }
            require_ticket(tx, uid, stage.stage.ticket, now)?;
            let party = check_party(tx, uid, party, stage.stage.heroes, &stage.stage.banned)?;
            start_battle(tx, uid, BattleKind::EventStage, id.into(), stage_id.into(), &party)
        })
    }

    /// A battle that outlasts the event still pays.
    pub fn end_event_stage(&self, account_id: &str, key: i64, goals: &[i32]) -> Result<EventStageEnd> {
        self.change(account_id, |tx, uid| {
            let battle = finish_battle(tx, uid, key, BattleKind::EventStage)?;
            let event = event(battle.id as u16).ok_or(GameError::UnknownEvent)?;
            let stage_id = battle.detail as i8;
            let stage = &event.stages.get(&stage_id).ok_or(GameError::UnknownEventStage)?.stage;
            let done = stage.completed(goals);
            if done == 0 {
                return Err(GameError::BattleNotWon.into());
            }
            let clears = load_clears(tx, uid, event)?;
            let (now_done, times, rewards) = record_win(tx, uid, event, stage_id, done)?;
            let now_open = opened(event, &load_clears(tx, uid, event)?);
            Ok(EventStageEnd {
                stage: stage_data(event, stage_id, now_done, times),
                opened: now_open.difference(&opened(event, &clears)).copied().collect(),
                tickets: use_ticket(tx, uid, stage.ticket, now_ms())?,
                reward: Gains::roll(rewards)?.pay(tx, uid, &battle.heroes)?,
            })
        })
    }

    /// Pays a stage that was won before without a battle.
    pub fn sweep_event_stage(
        &self,
        account_id: &str,
        id: u16,
        stage_id: i8,
        party: &[i64],
    ) -> Result<(EventRewardData, Vec<ContentsTicketData>)> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let event = &running(tx, uid, id, now)?;
            let stage = event.stages.get(&stage_id).ok_or(GameError::UnknownEventStage)?;
            if !stage.can_sweep {
                return Err(GameError::EventSweepOff.into());
            }
            if !load_clears(tx, uid, event)?.contains_key(&stage_id) {
                return Err(GameError::EventStageNotCleared.into());
            }
            let party = check_party(tx, uid, party, stage.stage.heroes, &stage.stage.banned)?;
            tx.execute(
                "UPDATE event_stage_clears SET clear_count = clear_count + 1
                 WHERE uid = ?1 AND event_id = ?2 AND stage_id = ?3",
                params![uid, id, stage_id],
            )?;
            count(tx, uid, Deed::WinEventStage, 1)?;
            let tickets = use_ticket(tx, uid, stage.stage.ticket, now)?;
            Ok((Gains::roll([stage.stage.clear_reward])?.pay(tx, uid, &party)?, tickets))
        })
    }

    /// Returns also how often this offer is bought now.
    pub fn buy_event_offer(&self, account_id: &str, id: u16, shop: u8, slot: u8, times: i32) -> Result<(Changes, i32)> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let known = event(id).ok_or(GameError::UnknownEvent)?;
            let event = &current_event(tx, uid, now)?.filter(|e| e.id == known.id).ok_or(GameError::EventOver)?;
            let shop = event.shops.iter().find(|s| s.id == shop).filter(|s| event.is_shop_open(s, now));
            let shop = shop.ok_or(GameError::EventShopClosed)?;
            let slot = usize::from(slot);
            let offer = shop.offers.get(slot).and_then(Option::as_ref).ok_or(GameError::UnknownEventOffer)?;
            let key = offer_key(event, shop.id, slot);
            let counter = Counter { kind: SHOP, id: key, limit: offer.limit, full: GameError::ShopLimitReached };
            let bought = counter.add(tx, uid, times, now)?;
            Ok((deliver(tx, uid, offer.good, &shop.price(offer), times)?, bought))
        })
    }

    /// Returns the points of today, and those of the pass if the event has one.
    pub fn claim_event_mission(
        &self,
        account_id: &str,
        id: u16,
        mission: u16,
    ) -> Result<(u16, Option<EventSeasonPassPointData>)> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let event = &running(tx, uid, id, now)?;
            let mission = event.daily.missions.iter().find(|m| m.0 == mission).ok_or(GameError::UnknownDailyMission)?;
            let mut state = load_points(tx, uid, event_points(event, now))?;
            if state.has_mission(mission.0) {
                return Err(GameError::EventMissionPaid.into());
            }
            if Progress::load(tx, uid, now)?.of(Span::Day, mission.goal(), 0) < mission.need() {
                return Err(GameError::MissingEventCount.into());
            }
            state.pay_mission(mission);
            save_points(tx, uid, event_points(event, now), state)?;
            Ok((state.points, add_event_points(tx, uid, event, mission.points())?))
        })
    }

    /// `points` names the step. Only that one is paid.
    pub fn claim_event_points(&self, account_id: &str, id: u16, points: u16) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let event = &running(tx, uid, id, now)?;
            let step = event.daily.steps.iter().position(|s| s.0 == points).ok_or(GameError::WrongEventPoints)?;
            let mut state = load_points(tx, uid, event_points(event, now))?;
            if state.has_step(step) {
                return Err(GameError::EventPointsPaid.into());
            }
            if state.points < points {
                return Err(GameError::MissingEventPoints.into());
            }
            state.pay_step(step);
            save_points(tx, uid, event_points(event, now), state)?;
            ledger::grant(tx, uid, &goods(&event.daily.steps[step].1))
        })
    }

    /// Pays every step up to the wanted one. What cannot be paid is left out; if nothing is left, the reason is the
    /// answer.
    pub fn claim_event_achievements(
        &self,
        account_id: &str,
        id: u16,
        wanted: &[LiveEventAchievementRewardData],
    ) -> Result<(Vec<LiveEventAchievementRewardData>, Changes)> {
        self.change(account_id, |tx, uid| {
            let now = now_ms();
            let event = &running(tx, uid, id, now)?;
            let progress = Progress::load(tx, uid, now)?;
            let before = load_steps(tx, uid, EVENT_STEPS)?;
            let mut paid = BTreeMap::new();
            let mut money = 0;
            let mut refusal = GameError::UnknownEventAchievement;
            for want in wanted {
                let key = want.event_achievement_table_id;
                let Some(row) = event.achievements.get(&key) else { continue };
                let have = paid.get(&key).or(before.get(&key)).copied().unwrap_or(0);
                match row.unpaid(have, want.reward_level, progress.of_event(event, row)) {
                    Ok(steps) => {
                        money += steps.iter().map(|s| s.1).sum::<i32>();
                        paid.insert(key, want.reward_level);
                    }
                    Err(GameError::AchievementNotReached) => refusal = GameError::MissingEventCount,
                    Err(_) => refusal = GameError::WrongEventStep,
                }
            }
            if paid.is_empty() {
                return Err(refusal.into());
            }
            for (key, step) in &paid {
                save_step(tx, uid, EVENT_STEPS, *key, *step)?;
            }
            let changes = ledger::grant(tx, uid, &goods([&event.money(money)]))?;
            let row =
                |(id, level)| LiveEventAchievementRewardData { event_achievement_table_id: id, reward_level: level };
            Ok((paid.into_iter().map(row).collect(), changes))
        })
    }

    pub fn claim_event_attendance(&self, account_id: &str, id: u16, day: u8) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let event = running(tx, uid, id, now_ms())?;
            claim_days(tx, uid, attendance_ops::EVENT, id, &event.days, day)
        })
    }

    /// `None` if this challenge is over.
    pub fn start_challenge(
        &self,
        account_id: &str,
        at: ChallengeStage,
        protect: u8,
        party: &[(i64, u8)],
    ) -> Result<Option<i64>> {
        self.change(account_id, |tx, uid| {
            let Some(challenge) = open_challenge(tx, uid, at.event, at.round, now_ms())? else { return Ok(None) };
            let costs = challenge.stages.get(&at.stage).ok_or(GameError::UnknownChallengeStage)?;
            let cost = *costs.get(&at.difficulty).ok_or(GameError::UnknownChallengeLevel)?;
            let heroes: Vec<i64> = party.iter().map(|h| h.0).collect();
            // The protagonist takes no part in the challenge.
            let heroes = check_party(tx, uid, &heroes, 3, &[])?;
            if heroes.is_empty() {
                return Err(GameError::HeroNotAllowed.into());
            }
            // A new victory replaces the old one of this stage, so its battery is free again.
            let mut records = load_records(tx, uid, at.event, at.round)?;
            records.remove(&at.stage);
            for hero in &heroes {
                let fights = records.iter().filter(|(_, r)| r.party.iter().any(|(idx, _)| idx == hero));
                let used: u32 = fights.filter_map(|(s, r)| challenge.stages.get(s)?.get(&r.difficulty)).sum();
                if used + cost > challenge.battery {
                    return Err(GameError::ChallengeBattery.into());
                }
            }
            let key = start_battle(tx, uid, BattleKind::EventChallenge, at.event.into(), pack(at), &heroes)?;
            let party: ChallengeParty = party.iter().copied().filter(|(idx, _)| heroes.contains(idx)).collect();
            let sql = "INSERT INTO challenge_parties (stage_key, protect, party_json) VALUES (?1, ?2, ?3)";
            tx.execute(sql, params![key, protect, serde_json::to_string(&party)?])?;
            Ok(Some(key))
        })
    }

    /// A victory replaces the party and the difficulty of the stage, a defeat changes nothing. `None` if the challenge
    /// ended during the battle.
    pub fn end_challenge(
        &self,
        account_id: &str,
        key: i64,
        won: bool,
    ) -> Result<(ChallengeStage, Option<ChallengeEnd>)> {
        self.change(account_id, |tx, uid| {
            let sql = "SELECT protect, party_json FROM challenge_parties WHERE stage_key = ?1";
            let party = tx.query_row(sql, [key], |r| Ok((byte(r, 0)?, r.get::<_, String>(1)?))).optional()?;
            let battle = finish_battle(tx, uid, key, BattleKind::EventChallenge)?;
            let (protect, party) = party.ok_or(GameError::UnknownBattle)?;
            let at = unpack(battle.id, battle.detail);
            if open_challenge(tx, uid, at.event, at.round, now_ms())?.is_none() {
                return Ok((at, None));
            }
            if won {
                tx.execute(
                    "INSERT OR REPLACE INTO challenge_records (uid, event_id, round, stage, difficulty, protect, party_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![uid, at.event, at.round, at.stage, at.difficulty, protect, party],
                )?;
                tx.execute(
                    "INSERT INTO challenge_points (uid, event_id, round, max_point) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(uid, event_id, round) DO UPDATE SET max_point = MAX(max_point, excluded.max_point)",
                    params![uid, at.event, at.round, load_challenge_points(tx, uid, at.event, at.round)?.now],
                )?;
            }
            let record = load_records(tx, uid, at.event, at.round)?.remove(&at.stage);
            let record = record.unwrap_or(Record { difficulty: at.difficulty, protect, party: Vec::new() });
            let points = load_challenge_points(tx, uid, at.event, at.round)?;
            Ok((at, Some(ChallengeEnd { points, record: record_data(tx, uid, at, &record)? })))
        })
    }

    /// Gives the battery of a won stage back and loses its points; the best points stay. `None` if it is over.
    pub fn reset_challenge(&self, account_id: &str, id: u16, round: u8, stage: u8) -> Result<Option<ChallengePoints>> {
        self.change(account_id, |tx, uid| {
            if open_challenge(tx, uid, id, round, now_ms())?.is_none() {
                return Ok(None);
            }
            // The row stays: some achievements ask which stages were ever won.
            let found = tx.execute(
                "UPDATE challenge_records SET difficulty = 0, party_json = '[]'
                 WHERE uid = ?1 AND event_id = ?2 AND round = ?3 AND stage = ?4 AND difficulty > 0",
                params![uid, id, round, stage],
            )?;
            if found == 0 {
                return Err(GameError::ChallengeNotWon.into());
            }
            Ok(Some(load_challenge_points(tx, uid, id, round)?))
        })
    }

    /// Pays every level up to the wanted one. `None` if this challenge is over.
    pub fn claim_challenge(&self, account_id: &str, id: u16, round: u8, level: u8) -> Result<Option<Changes>> {
        self.change(account_id, |tx, uid| {
            let Some(challenge) = open_challenge(tx, uid, id, round, now_ms())? else { return Ok(None) };
            let (max, paid) = load_best(tx, uid, id, round)?;
            let (from, to) = (usize::from(paid), usize::from(level));
            if to > challenge.rewards.len() {
                return Err(GameError::ChallengeRewardMax.into());
            }
            if to <= from {
                return Err(GameError::ChallengeRewardPaid.into());
            }
            if i32::from(max) < challenge.rewards[to - 1].0 {
                return Err(GameError::MissingChallengePoints.into());
            }
            let sql = "UPDATE challenge_points SET reward_level = ?1 WHERE uid = ?2 AND event_id = ?3 AND round = ?4";
            tx.execute(sql, params![level, uid, id, round])?;
            Ok(Some(ledger::grant(tx, uid, &goods(challenge.rewards[from..to].iter().map(|r| &r.1)))?))
        })
    }
}

/// What the goals ask about the running event.
#[derive(Default)]
pub(super) struct EventProgress {
    pub running: Option<Running>,
    pub stages: HashSet<i32>,
    /// Stages of the challenge that were ever won, whatever the difficulty.
    pub challenge_stages: i64,
    pub challenge_points: i32,
    /// The highest difficulty that was won in each defence battle, in any round.
    pub defences: HashMap<i32, i64>,
}

pub(super) fn load_progress(conn: &Connection, uid: i64, running: Option<Running>) -> Result<EventProgress> {
    let Some(event) = running else { return Ok(EventProgress::default()) };
    let number = |sql: &str| conn.query_row(sql, params![uid, event.id], |r| r.get::<_, i64>(0));
    Ok(EventProgress {
        running,
        stages: load_clears(conn, uid, &event)?.into_keys().map(i32::from).collect(),
        challenge_stages: number("SELECT COUNT(*) FROM challenge_records WHERE uid = ?1 AND event_id = ?2")?,
        challenge_points: number(
            "SELECT COALESCE(MAX(max_point), 0) FROM challenge_points WHERE uid = ?1 AND event_id = ?2",
        )? as i32,
        defences: defence_ops::best_wins(conn, uid, &event)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reset_clock::DAY_MS;
    use crate::storage::test_support::*;

    const ID: u16 = 41;
    const MONEY: i32 = 6019;
    const TICKETS: &str = "INSERT OR REPLACE INTO tickets (uid, kind, count, day) SELECT uid, 3, 99, 0 FROM accounts";

    /// A save on this day of the event, counted from 0.
    fn at(day: i64) {
        CLOCK.set(Some(event(ID).unwrap().start + day * DAY_MS + 3_600_000));
    }

    fn ready(day: i64) -> (Dir, NormalizedStore, i64) {
        at(day);
        let (dir, s) = store();
        s.load_login_bundle(ACC).unwrap();
        let maid = protagonist(&s);
        set(&s, TICKETS);
        (dir, s, maid)
    }

    fn state(s: &NormalizedStore) -> EventState {
        s.event_state(ACC).unwrap()
    }

    fn win(s: &NormalizedStore, stage: i8, goals: &[i32]) -> EventStageEnd {
        let key = s.start_event_stage(ACC, ID, stage, &[protagonist(s)]).unwrap();
        s.end_event_stage(ACC, key, goals).unwrap()
    }

    fn cleared(s: &NormalizedStore, stages: impl IntoIterator<Item = i8>) {
        for stage in stages {
            let sql = "INSERT OR REPLACE INTO event_stage_clears SELECT uid";
            set(s, &format!("{sql}, {ID}, {stage}, 1, 1 FROM accounts"));
        }
    }

    fn place(stage: u8, difficulty: u8) -> ChallengeStage {
        ChallengeStage { event: ID, round: 1, stage, difficulty }
    }

    fn challenge(s: &NormalizedStore, stage: u8, difficulty: u8, heroes: &[i64], won: bool) -> ChallengeEnd {
        let party: Vec<_> = heroes.iter().copied().zip(1..).collect();
        let key = s.start_challenge(ACC, place(stage, difficulty), 2, &party).unwrap().unwrap();
        s.end_challenge(ACC, key, won).unwrap().1.unwrap()
    }

    #[test]
    fn stages_open_one_after_the_other_and_pay_once() {
        let (_dir, s, main) = ready(0);
        assert!(state(&s).stages.is_empty(), "the client opens the first stage itself");
        let start = |stage| s.start_event_stage(ACC, ID, stage, &[main]);
        assert_eq!(refusal(start(2)), GameError::StageClosed);
        assert_eq!(refusal(start(99)), GameError::UnknownEventStage);
        let key = start(1).unwrap();
        assert_eq!(refusal(s.end_event_stage(ACC, key, &[2])), GameError::BattleNotWon);
        let end = win(&s, 1, &[1]);
        assert_eq!((end.opened, end.tickets[0].count, end.stage.reward_cnt), (vec![2], 98, 1));
        assert_eq!(count_of(&s, MONEY), 110);
        let end = win(&s, 1, &[1, 2, 27]);
        assert!(end.opened.is_empty());
        assert_eq!((end.stage.complete_additional_goal2, count_of(&s, MONEY)), (1, 120));
        let shown: Vec<_> = state(&s).stages.iter().map(|d| (d.stage_event_table_id, d.complete_basic_goal)).collect();
        assert_eq!(shown, [(1, 1), (2, 0)]);
        let key = start(1).unwrap();
        s.end_event_stage(ACC, key, &[1]).unwrap();
        assert_eq!(refusal(s.end_event_stage(ACC, key, &[1])), GameError::UnknownBattle);
    }

    #[test]
    fn a_victory_in_the_back_story_counts_for_its_running_event() {
        let (_dir, s, main) = ready(0);
        let money = 6005;
        let fight = |stage: i32| {
            let key = s.start_stage(ACC, stage, &[main]).unwrap();
            s.end_stage(ACC, key, &[1]).unwrap()
        };
        assert_eq!(refusal(s.start_stage(ACC, 7001, &[main])), GameError::StageClosed, "the main story comes first");
        s.choose_event(ACC, Some(9), 1, false).unwrap();
        assert_eq!(refusal(s.start_stage(ACC, 7002, &[main])), GameError::StageClosed);
        fight(7001);
        let first = count_of(&s, money);
        assert!(first > 0);
        fight(7001);
        assert!((first + 1..2 * first).contains(&count_of(&s, money)), "its goals pay once");
        assert_eq!(state(&s).stages.iter().map(|x| x.stage_event_table_id).max(), Some(2), "the next one opens");
        let before = count_of(&s, money);
        s.choose_event(ACC, None, 1, false).unwrap();
        fight(7001);
        assert_eq!(count_of(&s, money), before, "another event runs");
    }

    #[test]
    fn later_stages_wait_for_their_day() {
        let (_dir, s, main) = ready(6);
        cleared(&s, 1..=8);
        assert_eq!(refusal(s.start_event_stage(ACC, ID, 9, &[main])), GameError::EventStageNotToday);
        assert_eq!(state(&s).stages.len(), 9, "the client gets the stage and looks at the day itself");
        at(7);
        s.start_event_stage(ACC, ID, 9, &[main]).unwrap();
        assert_eq!(refusal(s.start_event_stage(ACC, ID, 13, &[main])), GameError::StageClosed);
        cleared(&s, [9, 10, 11]);
        assert_eq!(win(&s, 12, &[1]).opened, [13], "it needs the stages 8 and 12");
    }

    #[test]
    fn a_won_stage_can_be_swept() {
        let (_dir, s, main) = ready(0);
        let sweep = || s.sweep_event_stage(ACC, ID, 1, &[main]);
        assert_eq!(refusal(sweep()), GameError::EventStageNotCleared);
        win(&s, 1, &[1]);
        let (reward, tickets) = sweep().unwrap();
        assert_eq!((reward.changed_item_datas.unwrap().len(), tickets[0].count, count_of(&s, MONEY)), (1, 97, 120));
        assert_eq!(state(&s).daily[0].cur_count, 2, "it counts for the missions");
        let now = now_ms();
        set(&s, &format!("UPDATE tickets SET count = 0, day = {}", crate::reset_clock::day_number(now)));
        assert_eq!(refusal(sweep()), GameError::NotEnoughTickets);
        assert_eq!(refusal(s.start_event_stage(ACC, ID, 1, &[main])), GameError::NotEnoughTickets);
    }

    #[test]
    fn a_battle_may_outlast_its_event() {
        let (_dir, s, main) = ready(27);
        let key = s.start_event_stage(ACC, ID, 1, &[main]).unwrap();
        s.save_round(ACC, key, 0, 1, "{}").unwrap();
        let playing = || s.load_account_bundle(ACC).unwrap().stages.playing;
        assert_eq!(playing(), (6, key));
        at(28);
        assert_eq!(playing(), (0, 0), "it cannot be continued after a restart");
        assert_eq!(s.end_event_stage(ACC, key, &[1]).unwrap().stage.complete_basic_goal, 1);
        assert_eq!(state(&s).id, 0);
        assert!(state(&s).stages.is_empty() && state(&s).challenge.is_none());
        assert_eq!(refusal(s.start_event_stage(ACC, ID, 1, &[main])), GameError::EventOver);
        assert_eq!(refusal(s.sweep_event_stage(ACC, ID, 1, &[main])), GameError::EventOver);
        assert_eq!(refusal(s.buy_event_offer(ACC, ID, 1, 0, 1)), GameError::EventOver);
        assert_eq!(refusal(s.claim_event_mission(ACC, ID, 1)), GameError::EventOver);
        assert_eq!(refusal(s.claim_event_points(ACC, ID, 20)), GameError::EventOver);
        assert_eq!(refusal(s.claim_event_achievements(ACC, ID, &[])), GameError::EventOver);
        assert_eq!(refusal(s.claim_event_attendance(ACC, ID, 1)), GameError::EventOver);
        assert_eq!(refusal(s.claim_event_attendance(ACC, 999, 1)), GameError::UnknownEvent);
        assert!(s.start_challenge(ACC, place(1, 1), 0, &[(main, 1)]).unwrap().is_none());
        assert!(s.claim_challenge(ACC, ID, 1, 1).unwrap().is_none());
    }

    #[test]
    fn shops_sell_until_their_limit() {
        let (_dir, s, _) = ready(6);
        let buy = |shop, slot, times| s.buy_event_offer(ACC, ID, shop, slot, times);
        assert_eq!(refusal(buy(1, 13, 1)), GameError::NotEnoughItems);
        give(&s, MONEY, 2000);
        assert_eq!(refusal(buy(1, 13, 16)), GameError::ShopLimitReached);
        assert_eq!(refusal(buy(1, 13, 0)), GameError::InvalidBuyCount);
        assert_eq!(refusal(buy(1, 15, 1)), GameError::UnknownEventOffer);
        assert_eq!(refusal(buy(2, 0, 1)), GameError::EventShopClosed);
        assert_eq!(refusal(buy(9, 0, 1)), GameError::EventShopClosed);
        let (sold, bought) = buy(1, 13, 15).unwrap();
        assert_eq!((bought, sold.items.len(), count_of(&s, MONEY), count_of(&s, 5026)), (15, 2, 1700, 15));
        assert_eq!(refusal(buy(1, 13, 1)), GameError::ShopLimitReached);
        at(7);
        assert_eq!(buy(2, 0, 1).unwrap().0.accessories.len(), 1);
        let shops = state(&s).shops;
        assert_eq!((shops[0].buy_cnts.as_ref().unwrap()[13], shops[1].buy_cnts.as_ref().unwrap()[0]), (15, 1));
        set(&s, &format!("UPDATE items SET count = 2147483647 WHERE item_table_id = {MONEY}"));
        give(&s, 5029, 1);
        set(&s, "UPDATE items SET count = 2147483647 WHERE item_table_id = 5029");
        assert!(buy(2, 11, 1).is_err(), "a full bag");
        assert_eq!(count_of(&s, MONEY), i32::MAX);
        assert_eq!(state(&s).shops[1].buy_cnts.as_ref().unwrap()[11], 0);
    }

    #[test]
    fn daily_missions_start_over_every_day() {
        let (_dir, s, _) = ready(0);
        assert_eq!(refusal(s.claim_event_mission(ACC, ID, 1)), GameError::MissingEventCount);
        assert_eq!(refusal(s.claim_event_mission(ACC, ID, 99)), GameError::UnknownDailyMission);
        assert_eq!(refusal(s.claim_event_points(ACC, ID, 20)), GameError::MissingEventPoints);
        assert_eq!(refusal(s.claim_event_points(ACC, ID, 21)), GameError::WrongEventPoints);
        (0..3).for_each(|_| drop(win(&s, 1, &[1])));
        assert_eq!(s.claim_event_mission(ACC, ID, 1).unwrap().0, 30);
        assert_eq!(refusal(s.claim_event_mission(ACC, ID, 1)), GameError::EventMissionPaid);
        let money = count_of(&s, MONEY);
        s.claim_event_points(ACC, ID, 20).unwrap();
        assert_eq!(count_of(&s, MONEY), money + 5);
        assert_eq!(refusal(s.claim_event_points(ACC, ID, 20)), GameError::EventPointsPaid);
        let shown = state(&s);
        assert_eq!((shown.points.points, shown.points.has_step(0), shown.daily[0].is_completed), (30, true, 1));
        assert_eq!(s.load_account_bundle(ACC).unwrap().missions.daily.points, 0, "not those of the normal missions");
        at(1);
        let shown = state(&s);
        assert_eq!((shown.points, shown.daily[0].cur_count), (PointState::default(), 0));
    }

    #[test]
    fn achievements_only_count_during_the_event() {
        let (_dir, s, _) = ready(-1);
        let did = |deed, n| s.change(ACC, |tx, uid| count(tx, uid, deed, n)).unwrap();
        did(Deed::BeatBoss, 100);
        at(0);
        let shown = |id| state(&s).achievements.into_iter().find(|a| a.event_achievement_table_id == id).unwrap();
        assert_eq!(shown(515).cur_count, 0);
        did(Deed::BeatBoss, 6);
        let want = |id, level| LiveEventAchievementRewardData { event_achievement_table_id: id, reward_level: level };
        let claim = |wanted: &[LiveEventAchievementRewardData]| s.claim_event_achievements(ACC, ID, wanted);
        assert_eq!(refusal(claim(&[want(515, 3)])), GameError::MissingEventCount);
        assert_eq!(refusal(claim(&[want(515, 0)])), GameError::WrongEventStep);
        assert_eq!(refusal(claim(&[want(1, 1)])), GameError::UnknownEventAchievement);
        let (paid, _) = claim(&[want(515, 1), want(515, 2), want(512, 1)]).unwrap();
        assert_eq!((paid, count_of(&s, MONEY)), (vec![want(515, 2)], 40));
        assert_eq!(refusal(claim(&[want(515, 2)])), GameError::WrongEventStep);
        assert_eq!((shown(515).cur_count, shown(515).reward_level, shown(524).cur_count), (6, 2, 2));
        cleared(&s, [2]);
        assert_eq!((shown(525).cur_count, shown(526).cur_count, shown(524).cur_count), (1, 0, 3));
        challenge(&s, 1, 3, &[hero(&s, 7, 1, 4)], true);
        assert_eq!((shown(517).cur_count, shown(518).cur_count, shown(524).cur_count), (1, 0, 5));
        claim(&[want(524, 1)]).unwrap();
    }

    #[test]
    fn attendance_counts_days_of_the_event() {
        let (_dir, s, _) = ready(3);
        assert_eq!((state(&s).attendance.attendance_day, state(&s).attendance.get_reward_cnt), (1, 0));
        assert_eq!(refusal(s.claim_event_attendance(ACC, ID, 2)), GameError::AttendanceTooEarly);
        assert_eq!(refusal(s.claim_event_attendance(ACC, ID, 29)), GameError::AttendanceDayMax);
        at(5);
        s.visit(ACC).unwrap();
        s.claim_event_attendance(ACC, ID, 2).unwrap();
        assert_eq!(refusal(s.claim_event_attendance(ACC, ID, 2)), GameError::AttendancePaid);
        assert_eq!((state(&s).attendance.attendance_day, state(&s).attendance.get_reward_cnt), (2, 2));
    }

    #[test]
    fn a_hero_has_battery_for_three_challenge_stages() {
        let (_dir, s, _) = ready(0);
        let maid = hero(&s, 7, 1, 4);
        for stage in 1..=3 {
            challenge(&s, stage, 4, &[maid], true);
        }
        let start = |at, party: &[(i64, u8)]| s.start_challenge(ACC, at, 0, party);
        assert_eq!(refusal(start(place(4, 1), &[(maid, 1)])), GameError::ChallengeBattery);
        assert_eq!(refusal(start(place(8, 1), &[(maid, 1)])), GameError::UnknownChallengeStage);
        assert_eq!(refusal(start(place(4, 5), &[(maid, 1)])), GameError::UnknownChallengeLevel);
        assert_eq!(refusal(start(ChallengeStage { round: 3, ..place(4, 1) }, &[])), GameError::UnknownChallenge);
        assert_eq!(refusal(start(place(4, 1), &[(maid, 1), (maid, 2)])), GameError::RepeatedBattleHero);
        // The stage that is played again gives its battery back first, and the weaker victory counts now.
        let end = challenge(&s, 3, 1, &[maid], true);
        assert_eq!(end.points, ChallengePoints { max: 12, now: 9 });
        let points = s.reset_challenge(ACC, ID, 1, 1).unwrap().unwrap();
        assert_eq!(points, ChallengePoints { max: 12, now: 5 });
        assert_eq!(refusal(s.reset_challenge(ACC, ID, 1, 1)), GameError::ChallengeNotWon);
        assert_eq!(challenge(&s, 4, 4, &[maid], true).points, ChallengePoints { max: 12, now: 9 });
        let shown = state(&s);
        assert_eq!((shown.challenge.unwrap().now_point, shown.challenge_stages.len()), (9, 3));
        let progress = s.change(ACC, |tx, uid| load_progress(tx, uid, current_event(tx, uid, now_ms())?)).unwrap();
        assert_eq!((progress.challenge_stages, progress.challenge_points), (4, 12), "a reset stage was still won");
    }

    #[test]
    fn the_protagonist_takes_no_part_in_the_challenge() {
        let (_dir, s, main) = ready(0);
        let start = |party: &[(i64, u8)]| s.start_challenge(ACC, place(1, 1), 0, party);
        assert_eq!(refusal(start(&[(main, 1)])), GameError::HeroNotAllowed);
        assert_eq!(refusal(start(&[])), GameError::HeroNotAllowed);
        let guard = hero(&s, 7, 1, 4);
        let end = challenge(&s, 1, 1, &[main, guard], true);
        assert_eq!(end.record.hero_datas.unwrap().len(), 1);
    }

    #[test]
    fn a_defeat_in_the_challenge_changes_nothing() {
        let (_dir, s, _) = ready(0);
        let maid = hero(&s, 7, 1, 4);
        let end = challenge(&s, 1, 2, &[maid], false);
        assert_eq!((end.points, end.record.hero_datas), (ChallengePoints { max: 0, now: 0 }, Some(vec![])));
        let won = challenge(&s, 1, 2, &[maid], true);
        let place = |r: &LiveEventSBStageEventData| (r.stage_difficulty, r.protect_target_slot_idx);
        assert_eq!((won.points.now, place(&won.record)), (2, (2, 2)));
        let guard = hero(&s, 2, 1, 4);
        let end = challenge(&s, 1, 4, &[guard], false);
        assert_eq!((end.points.now, &end.record), (2, &won.record));
        challenge(&s, 1, 4, &[guard, maid], true);
        set(&s, &format!("DELETE FROM heroes WHERE hero_idx = {guard}"));
        let shown = state(&s);
        assert_eq!(shown.challenge_stages[0].hero_datas.as_ref().unwrap().len(), 1, "the guard is gone");
        assert_eq!(shown.challenge.unwrap().now_point, 4);
    }

    #[test]
    fn challenge_rewards_follow_the_best_points() {
        let (_dir, s, _) = ready(0);
        let maid = hero(&s, 7, 1, 4);
        let claim = |level| s.claim_challenge(ACC, ID, 1, level);
        assert_eq!(refusal(claim(1)), GameError::MissingChallengePoints);
        challenge(&s, 1, 4, &[maid], true);
        s.reset_challenge(ACC, ID, 1, 1).unwrap();
        assert_eq!(refusal(claim(5)), GameError::MissingChallengePoints);
        claim(4).unwrap().unwrap();
        assert_eq!(refusal(claim(4)), GameError::ChallengeRewardPaid);
        assert_eq!(refusal(claim(29)), GameError::ChallengeRewardMax);
        assert_eq!(state(&s).challenge.unwrap().reward_level, 4);
        challenge(&s, 1, 1, &[maid], true);
        assert_eq!(state(&s).challenge.unwrap().reward_level, 4);
    }

    #[test]
    fn the_second_challenge_starts_from_zero() {
        let (_dir, s, _) = ready(13);
        let maid = hero(&s, 7, 1, 4);
        for stage in 1..=3 {
            challenge(&s, stage, 4, &[maid], true);
        }
        let key = s.start_challenge(ACC, place(1, 1), 0, &[(maid, 1)]).unwrap().unwrap();
        at(14);
        assert!(s.end_challenge(ACC, key, true).unwrap().1.is_none(), "the round ended during the battle");
        assert!(s.start_challenge(ACC, place(1, 1), 0, &[(maid, 1)]).unwrap().is_none());
        assert!(s.reset_challenge(ACC, ID, 1, 1).unwrap().is_none());
        let shown = state(&s);
        let second = shown.challenge.unwrap();
        assert_eq!((second.start_group_idx, second.max_point, second.now_point, second.reward_level), (2, 0, 0, 0));
        assert!(shown.challenge_stages.is_empty());
        let at = ChallengeStage { round: 2, ..place(4, 1) };
        assert!(s.start_challenge(ACC, at, 0, &[(maid, 1)]).unwrap().is_some(), "with full battery");
    }

    #[test]
    fn every_event_of_the_past_can_run() {
        let (_dir, s, main) = ready(0);
        let guard = hero(&s, 7, 1, 4);
        for id in 1..=41 {
            let Some(event) = super::event(id) else { continue };
            CLOCK.set(Some(event.start + 1000));
            let event = event_tables::current_event(None, now_ms()).unwrap();
            set(&s, TICKETS);
            // Two of them share their dates with a later one, which wins.
            if state(&s).id != id {
                assert!([17, 20, 37, 39].contains(&id), "event {id}");
                continue;
            }
            s.visit(ACC).unwrap();
            assert_eq!(state(&s).attendance.attendance_day, 1, "event {id}");
            s.claim_event_attendance(ACC, id, 1).unwrap();
            let first = event.stages.iter().find(|(_, x)| x.stage.needs.is_empty() && event.has_day_of(x, now_ms()));
            if let Some((stage, row)) = first {
                let key = s.start_event_stage(ACC, id, *stage, &[main]).unwrap();
                s.end_event_stage(ACC, key, &row.stage.goal).unwrap();
            }
            if let Some((round, _)) = event.challenge(now_ms()) {
                let at = ChallengeStage { event: id, round, stage: 1, difficulty: 1 };
                let key = s.start_challenge(ACC, at, 0, &[(guard, 1)]).unwrap().unwrap();
                assert_eq!(s.end_challenge(ACC, key, true).unwrap().1.unwrap().points.now, 1);
            }
        }
    }

    #[test]
    fn the_player_chooses_an_event_and_comes_back_to_it() {
        let (_dir, s, main) = ready(0);
        let choose = |id, restart| s.choose_event(ACC, id, 1, restart).unwrap();
        win(&s, 1, &[1]);
        give(&s, MONEY, 100);
        s.buy_event_offer(ACC, ID, 1, 13, 1).unwrap();
        let before = state(&s);
        let choice = s.event_choice(ACC).unwrap();
        assert_eq!((choice.chosen, choice.running, choice.events[0].id), (None, Some(ID), ID));
        assert!(choice.events.len() == 37 && choice.events[0].is_known && !choice.events[1].is_known);
        assert_eq!(refusal(s.choose_event(ACC, Some(2), 1, false)), GameError::UnknownEvent);
        assert_eq!(refusal(s.choose_event(ACC, Some(999), 1, false)), GameError::UnknownEvent);
        assert_eq!(s.event_dates(ACC).unwrap(), "");

        choose(Some(20), false);
        assert_eq!(state(&s).id, 20);
        assert!(s.event_dates(ACC).unwrap().starts_with("event\t20\t2026-09-08"));
        assert_eq!(refusal(s.start_event_stage(ACC, ID, 1, &[main])), GameError::EventOver);
        assert_eq!(s.event_choice(ACC).unwrap().chosen, Some(20));
        s.visit(ACC).unwrap();
        assert_eq!(state(&s).attendance.attendance_day, 1);
        at(400);
        assert_eq!(state(&s).id, 20, "until another one is chosen");

        at(0);
        choose(Some(ID), false);
        let same = |a: &EventState, b: &EventState| {
            a.stages == b.stages
                && a.shops == b.shops
                && a.achievements == b.achievements
                && a.attendance == b.attendance
        };
        assert!(same(&state(&s), &before), "everything is still there");
        let progress = || {
            let choice = s.event_choice(ACC).unwrap();
            choice
                .events
                .iter()
                .find(|e| e.id == ID)
                .map(|e| [e.story_progress, e.hard_progress, e.challenge_progress])
                .unwrap()
        };
        let shown = progress();
        let won = before.stages.iter().filter(|x| x.complete_basic_goal == 1).count();
        assert!(shown[0].0 > 0 && shown[0].0 + shown[1].0 == won, "{shown:?}");
        assert!([shown[0].1, shown[1].1, shown[2].1] == [16, 16, 14], "{shown:?}");
        choose(Some(ID), true);
        assert_eq!(progress(), shown.map(|p| (0, p.1)));
        let fresh = state(&s);
        assert!(fresh.stages.is_empty() && fresh.shops[0].buy_cnts.as_ref().unwrap().iter().all(|n| *n == 0));
        assert_eq!((fresh.attendance.attendance_day, count_of(&s, MONEY) > 0), (0, true));
        assert!(fresh.achievements.iter().all(|a| a.reward_level == 0));
        choose(None, false);
        assert_eq!(s.event_choice(ACC).unwrap().chosen, None);
        at(28);
        assert_eq!(state(&s).id, 0);
    }

    #[test]
    fn a_choice_keeps_its_first_day_and_survives_damage() {
        let (_dir, s, main) = ready(0);
        s.choose_event(ACC, Some(ID), 1, false).unwrap();
        cleared(&s, 1..=8);
        at(7);
        s.choose_event(ACC, Some(ID), 1, false).unwrap();
        s.start_event_stage(ACC, ID, 9, &[main]).expect("choosing it again changes nothing");
        for (event, since) in [("999", "0"), ("-5", "0"), ("20", "9223372036854775807"), ("20", "-1")] {
            set(&s, &format!("UPDATE chosen_events SET event_id = {event}, since_ms = {since}"));
            assert_eq!(state(&s).id, ID, "{event} {since}: the original calendar");
            assert_eq!(s.event_dates(ACC).unwrap(), "");
        }
    }

    #[test]
    fn a_permanent_event_opens_one_of_its_challenges() {
        let (_dir, s, _) = ready(0);
        let maid = hero(&s, 7, 1, 4);
        let choose = |round| s.choose_event(ACC, Some(ID), round, false);
        choose(1).unwrap();
        let choice = s.event_choice(ACC).unwrap();
        assert!(!choice.is_permanent && choice.round.is_none() && !choice.events[0].can_choose_round);
        challenge(&s, 1, 4, &[maid], true);
        s.claim_challenge(ACC, ID, 1, 3).unwrap().unwrap();
        at(14);
        let at_second = |stage| ChallengeStage { round: 2, ..place(stage, 3) };
        let win = |at| {
            let key = s.start_challenge(ACC, at, 0, &[(maid, 1)]).unwrap().unwrap();
            s.end_challenge(ACC, key, true).unwrap().1.unwrap().points.now
        };
        assert_eq!(win(at_second(2)), 3);
        s.claim_challenge(ACC, ID, 2, 2).unwrap().unwrap();
        // Now it becomes permanent, and everything is still where it was.
        at(60);
        let shown = || {
            let shown = state(&s);
            let points = shown.challenge.unwrap();
            let stages: Vec<_> = shown.challenge_stages.iter().map(|s| s.stage_table_id).collect();
            (points.start_group_idx, points.max_point, points.reward_level, stages)
        };
        assert_eq!(shown(), (1, 4, 3, vec![1]));
        assert!(s.start_challenge(ACC, at_second(3), 0, &[(maid, 1)]).unwrap().is_none(), "the first one is open");
        choose(2).unwrap();
        assert_eq!(shown(), (2, 3, 2, vec![2]));
        assert_eq!(win(at_second(3)), 6);
        let choice = s.event_choice(ACC).unwrap();
        assert!(choice.is_permanent && choice.round == Some(2) && choice.events[0].can_choose_round);
        assert!(s.event_dates(ACC).unwrap().contains("challenge\t41\t2\t"));
        for wrong in [0, 3, 255] {
            assert_eq!(refusal(choose(wrong)), GameError::UnknownChallenge);
        }
        // The first two events had the same one twice.
        assert_eq!(refusal(s.choose_event(ACC, Some(5), 2, false)), GameError::UnknownChallenge);
        choose(1).unwrap();
        assert_eq!(shown(), (1, 4, 3, vec![1]));
        set(&s, "UPDATE chosen_events SET round = 77");
        assert_eq!(shown().0, 1, "a damaged save");
    }

    #[test]
    fn joined_challenges_of_an_older_save_are_taken_apart() {
        let (_dir, s, _) = ready(0);
        set(&s, "ALTER TABLE chosen_events DROP COLUMN round");
        for (stage, difficulty) in [(1, 4), (8, 3), (14, 2)] {
            let sql = "INSERT INTO challenge_records SELECT uid, 7, 1, {stage}, {difficulty}, 0, '[]' FROM accounts";
            set(&s, &sql.replace("{stage}", &stage.to_string()).replace("{difficulty}", &difficulty.to_string()));
        }
        set(&s, "INSERT INTO challenge_points SELECT uid, 7, 1, 40, 30 FROM accounts");
        set(&s, "INSERT INTO chosen_events SELECT uid, 7, 1 FROM accounts; PRAGMA user_version = 14");
        let s = NormalizedStore::open(s.db_path()).unwrap();
        for (round, points, stages) in [(1, (28, 28), vec![1]), (2, (12, 2), vec![1, 7])] {
            s.choose_event(ACC, Some(7), round, false).unwrap();
            let shown = state(&s);
            let best = shown.challenge.unwrap();
            assert_eq!((best.start_group_idx, (best.max_point, best.reward_level)), (round, points));
            assert_eq!(shown.challenge_stages.iter().map(|s| s.stage_table_id).collect::<Vec<_>>(), stages);
        }
    }

    #[test]
    fn every_event_can_be_chosen() {
        let (_dir, s, _) = ready(200);
        let guard = hero(&s, 7, 1, 4);
        for event in events() {
            s.choose_event(ACC, Some(event.id), 1, false).unwrap();
            s.visit(ACC).unwrap();
            let shown = state(&s);
            assert_eq!(
                (shown.id, shown.attendance.attendance_day, shown.challenge.is_some()),
                (event.id, 1, event.rounds() > 0)
            );
            assert!(shown.pass.is_some() == event.pass.is_some());
            s.claim_event_attendance(ACC, event.id, 1).unwrap();
            if event.rounds() == 0 {
                continue;
            }
            let at = ChallengeStage { event: event.id, round: 1, stage: 1, difficulty: 4 };
            let key = s.start_challenge(ACC, at, 0, &[(guard, 1)]).unwrap().unwrap();
            assert_eq!(s.end_challenge(ACC, key, true).unwrap().1.unwrap().points.now, 4);
            s.claim_challenge(ACC, event.id, 1, 1).unwrap().unwrap();
        }
    }
}

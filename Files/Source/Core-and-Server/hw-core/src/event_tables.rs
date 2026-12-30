//! Every live event the game ever had. `Code-Generator/build_event_tables.py` writes the file.
//! Times inside an event count from its start.

use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::mission_tables::{Achievement, PassLevels, PointMissions};
use crate::reset_clock::{korean_time, DAY_MS};
use crate::shop_tables::Ware;
use crate::stage_tables::Stage;

#[derive(Deserialize)]
pub struct Event {
    pub id: u16,
    pub name: String,
    /// The name of its challenges.
    pub channel: Option<String>,
    /// Whether the game still has the map that leads to its stages.
    has_map: bool,
    /// The back story that has its stages now; 0 if there is none.
    back_story: u16,
    /// The page of another event that stands in, because the game no longer has the files of its own.
    borrowed_page: Option<String>,
    /// The number of its own picture, which then covers that of the other event; 0 if there is none.
    background: u16,
    /// The same for its logo.
    logo: u16,
    /// Tells it apart from others of the same name, like "第一期"; mostly empty.
    pub part: String,
    /// The file of its picture.
    pub banner: String,
    /// The Korean days on which it really began and ended, like "2026-10-22". The end of one is unknown.
    pub ran: (String, Option<String>),
    /// A few sentences that make curious about it, written for the launcher. Channels have none.
    pub story: String,
    /// The dates of the tables. They are only right for the latest event, because the game changes those of old ones; no
    /// one else should see them.
    pub start: i64,
    pub length: i64,
    /// The shops may stay open longer than the rest.
    shop_length: i64,
    money: i32,
    pub stages: BTreeMap<i8, EventStage>,
    pub shops: Vec<EventShop>,
    pub daily: PointMissions,
    /// Each step pays event money.
    pub achievements: BTreeMap<u16, Achievement>,
    /// Attendance.
    pub days: Vec<Vec<Ware>>,
    /// One after the other; the next one replaces the last.
    challenges: Vec<Challenge>,
    /// The same for the defence battles.
    pub defences: Vec<Defence>,
    #[serde(skip)]
    pub defence_moves: Vec<Move>,
    pub pass: Option<PassLevels>,
}

/// The wish of a player: this event stays open until another one is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub event: u16,
    pub since: i64,
    /// Which of its challenges is open, counted from 1. A permanent event would otherwise have several at once.
    pub round: u8,
}

/// An event with the time at which it runs for a player.
#[derive(Clone, Copy)]
pub struct Running {
    event: &'static Event,
    start: i64,
    is_permanent: bool,
    /// The challenge the player chose, for a permanent event.
    round: u8,
}

/// A round that was joined to the first one, and how far its numbers moved for that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    /// Counted from 1.
    pub round: u8,
    pub stages: u8,
    rewards: usize,
    points: i32,
    /// The numbers in the tables of the game, before and after.
    id: [i32; 2],
    reward_id: [i32; 2],
}

/// Makes one round of all.
fn join(rounds: Vec<Defence>) -> (Vec<Defence>, Vec<Move>) {
    let mut rounds = rounds.into_iter().zip(1..);
    let Some((mut all, _)) = rounds.next() else { return Default::default() };
    let mut moves = Vec::new();
    for (next, round) in rounds {
        let stages = all.stages.keys().last().copied().unwrap_or(0);
        let points = all.rewards.last().map_or(0, |r| r.0);
        let (id, reward_id) = ([next.id, all.id], [next.reward_id, all.reward_id]);
        moves.push(Move { round, stages, rewards: all.rewards.len(), points, id, reward_id });
        all.stages.extend(next.stages.into_iter().map(|(stage, levels)| (stage + stages, levels)));
        all.rewards.extend(next.rewards.into_iter().map(|(needed, ware)| (needed + points, ware)));
    }
    (vec![all], moves)
}

#[derive(Deserialize)]
pub struct EventStage {
    #[serde(flatten)]
    pub stage: Stage,
    /// Counted from 1; 0 is open from the start.
    open_day: i64,
    pub is_hard: bool,
    pub can_sweep: bool,
    /// The stage of a back story with the same battle, if the event has no map any more; 0 otherwise.
    pub back_stage: i32,
}

#[derive(Deserialize)]
pub struct EventShop {
    pub id: u8,
    opens: i64,
    money: i32,
    /// `None` keeps the place of an offer that no longer exists.
    pub offers: Vec<Option<EventOffer>>,
}

#[derive(Deserialize)]
pub struct EventOffer {
    pub good: Ware,
    /// 0 is unlimited.
    pub limit: i32,
    price: i32,
}

/// Battles without reward of their own. Each hero has battery for a few of them, and the points of all together open
/// rewards.
#[derive(Deserialize)]
pub struct Challenge {
    /// The number of its stages in the tables of the game.
    id: i32,
    opens: i64,
    pub battery: u32,
    /// Battery cost by stage and difficulty.
    pub stages: BTreeMap<u8, BTreeMap<u8, u32>>,
    /// Points and reward.
    pub rewards: Vec<(i32, Ware)>,
}

/// Battles that protect something. Every goal pays by itself, and the number of all completed ones opens rewards.
#[derive(Deserialize)]
pub struct Defence {
    id: i32,
    reward_id: i32,
    opens: i64,
    /// The stage of the event that must be cleared first; 0 if there is none.
    pub gate: i8,
    /// By stage and difficulty.
    pub stages: BTreeMap<u8, BTreeMap<u8, DefenceStage>>,
    /// Number of goals and reward.
    pub rewards: Vec<(i32, Ware)>,
}

#[derive(Deserialize)]
pub struct DefenceStage {
    /// All of them together win the battle.
    goal: Vec<i32>,
    extra_goals: [i32; 4],
    /// For one completed goal, for two and so on, whichever they are.
    goal_rewards: [i32; 5],
}

impl DefenceStage {
    /// Bit 0 is the victory, the next ones are the additional goals. 0 = not won.
    pub fn completed(&self, goals: &[i32]) -> u8 {
        if !self.goal.iter().all(|g| goals.contains(g)) {
            return 0;
        }
        let extra = self.extra_goals.iter().enumerate().filter(|(_, g)| goals.contains(g));
        extra.fold(1, |mask, (i, _)| mask | 2 << i)
    }

    /// The rewards for the goals in `after`, without those already paid for the ones in `before`.
    pub fn new_rewards(&self, before: u8, after: u8) -> &[i32] {
        let count = |goals: u8| (goals.count_ones() as usize).min(self.goal_rewards.len());
        self.goal_rewards.get(count(before)..count(after)).unwrap_or_default()
    }
}

impl EventShop {
    pub fn price(&self, offer: &EventOffer) -> Vec<Ware> {
        if offer.price > 0 {
            vec![Ware::item(self.money, offer.price)]
        } else {
            Vec::new()
        }
    }
}

impl Event {
    pub fn money(&self, amount: i32) -> Ware {
        Ware::item(self.money, amount)
    }

    /// How many challenges there are.
    pub fn rounds(&self) -> usize {
        self.challenges.len()
    }

    /// How many of them are different. The first two events had the same one twice.
    pub fn own_rounds(&self) -> usize {
        let is_new = |i: &usize| self.challenges[..*i].iter().all(|c| c.id != self.challenges[*i].id);
        (0..self.challenges.len()).take_while(is_new).count()
    }

    pub fn different_challenges(&self) -> &[Challenge] {
        &self.challenges[..self.own_rounds()]
    }

    /// How many rounds of defence battles there are.
    pub fn defence_rounds(&self) -> usize {
        self.defences.len()
    }

    /// All defence battles at once, and each challenge once.
    fn into_permanent(mut self) -> Self {
        self.challenges.truncate(self.own_rounds());
        (self.defences, self.defence_moves) = join(self.defences);
        self
    }

    /// The number that a defence battle has in its own round.
    pub fn defence_place(&self, stage: u8) -> u8 {
        let before = self.defence_moves.iter().rev().map(|m| m.stages).find(|before| stage > *before);
        stage - before.unwrap_or(0)
    }

    /// Whether it is more than a channel with challenges.
    pub fn is_activity(&self) -> bool {
        self.channel.as_ref() != Some(&self.name)
    }

    /// Which one it is of all channels with challenges, counted from 1.
    pub fn channel_number(&self) -> Option<usize> {
        events().iter().filter(|e| e.channel.is_some()).position(|e| e.id == self.id).map(|before| before + 1)
    }

    /// Whether a player can reach it, on the map of the event or in its back story.
    pub fn can_reach(&self, stage: &EventStage) -> bool {
        self.has_map || stage.back_stage > 0
    }

    /// The first stage in its back story. There it waits for the main story, but the event itself never did.
    pub fn back_entry(&self) -> Option<i32> {
        self.stages.values().map(|s| s.back_stage).filter(|id| *id > 0).min()
    }

    /// By its original dates, as long as a shop is open.
    fn is_running(&self, now: i64) -> bool {
        (self.start..self.start + self.length.max(self.shop_length)).contains(&now)
    }

    /// Only the latest one does, as long as it runs.
    pub fn keeps_dates(&self, now: i64) -> bool {
        is_latest(self) && self.is_running(now)
    }

    /// The last time until then at the hour at which the event once began.
    fn hour_before(&self, time: i64) -> i64 {
        time - (time - self.start).rem_euclid(DAY_MS)
    }
}

impl Deref for Running {
    type Target = Event;

    fn deref(&self) -> &Event {
        self.event
    }
}

impl Running {
    fn as_planned(event: &'static Event) -> Self {
        Self { event, start: event.start, is_permanent: false, round: 0 }
    }

    /// Only the latest event keeps its original dates while it runs. Every other one is permanent and complete. `None`
    /// if there is no such event, as in a damaged save.
    fn chosen(choice: Choice, now: i64) -> Option<Self> {
        let event = event(choice.event)?;
        if event.keeps_dates(now) {
            return Some(Self::as_planned(event));
        }
        // A clock that was set back must not close it.
        let start = event.hour_before(choice.since.min(now)) - DAYS_BEFORE * DAY_MS;
        let event = permanent_event(choice.event)?;
        let round = if usize::from(choice.round) <= event.rounds() { choice.round.max(1) } else { 1 };
        Some(Self { event, start, is_permanent: true, round })
    }

    pub fn is_permanent(&self) -> bool {
        self.is_permanent
    }

    /// The challenge that the player chose, if there are several to choose from.
    pub fn chosen_round(&self) -> Option<u8> {
        (self.is_permanent && self.rounds() > 1).then_some(self.round)
    }

    /// The shops may stay open longer.
    pub fn is_open(&self, now: i64) -> bool {
        self.is_permanent || (self.start..self.start + self.length).contains(&now)
    }

    fn opening(&self, opens: i64) -> i64 {
        self.start + if self.is_permanent { 0 } else { opens }
    }

    pub fn is_shop_open(&self, shop: &EventShop, now: i64) -> bool {
        now >= self.opening(shop.opens) && (self.is_permanent || now < self.start + self.shop_length)
    }

    /// The client counts days from the start and not from the daily reset.
    pub fn has_day_of(&self, stage: &EventStage, now: i64) -> bool {
        self.is_permanent || (now - self.start).div_euclid(DAY_MS) + 1 >= stage.open_day
    }

    /// The challenge of this time with its number, counted from 1.
    pub fn challenge(&self, now: i64) -> Option<(u8, &'static Challenge)> {
        let begun = if self.is_permanent {
            usize::from(self.round) - 1
        } else {
            self.challenges.iter().rposition(|c| now >= self.opening(c.opens))?
        };
        Some((begun as u8 + 1, self.event.challenges.get(begun)?))
    }

    /// The defence battles of this time with their number, counted from 1.
    pub fn defence(&self, now: i64) -> Option<(u8, &'static Defence)> {
        let begun = self.defences.iter().rposition(|d| now >= self.opening(d.opens))?;
        Some((begun as u8 + 1, &self.event.defences[begun]))
    }
}

fn read_events() -> Vec<Event> {
    serde_json::from_str(include_str!("../data/event_tables.json")).expect("embedded tables are checked by tests")
}

/// As they were in the original game.
pub fn events() -> &'static [Event] {
    static EVENTS: LazyLock<Vec<Event>> = LazyLock::new(read_events);
    &EVENTS
}

pub fn permanent_event(id: u16) -> Option<&'static Event> {
    static EVENTS: LazyLock<Vec<Event>> =
        LazyLock::new(|| read_events().into_iter().map(Event::into_permanent).collect());
    EVENTS.iter().find(|e| e.id == id)
}

/// With a newer event in the tables, the one that was the latest becomes permanent by itself.
pub fn is_latest(event: &Event) -> bool {
    events().iter().all(|e| (e.start, e.id) <= (event.start, event.id))
}

pub fn event(id: u16) -> Option<&'static Event> {
    events().iter().find(|e| e.id == id)
}

/// The event of this time: the chosen one, or that of the original calendar.
pub fn current_event(choice: Option<Choice>, now: i64) -> Option<Running> {
    choice
        .and_then(|c| Running::chosen(c, now))
        .or_else(|| events().iter().rev().find(|e| e.is_running(now)).map(Running::as_planned))
}

/// How long a permanent event lasts for the client. The end moves on with every start of the game.
const SHOWN_DAYS: i64 = 28;
/// A permanent event seems to have begun this long ago, so that every day of it has come.
const DAYS_BEFORE: i64 = 100;
/// Dates of an event that must not open.
const LONG_AGO: [&str; 3] = ["2000-01-01 10:00:00", "2000-01-02 10:00:00", "2000-01-02 10:00:00"];

/// The client opens events by the dates in its own tables. These are the ones that hw-patch has to change there, one
/// per line and separated by tabs: `event`, id, start, end and end of the shops; `shop`, event, id and start;
/// `challenge` and `defence`, event, number and start, where the client loses the rounds that are not named;
/// `rows` for the stages of a joined round of defence battles, number of the round in the tables, that of the first round
/// and how far the stages move; `prizes` for its rewards, their number in the tables, that of the first round, how far
/// they move and how many points more they need; `page`, event, the page that it borrows, its
/// background, its logo and its name; `story`, event and its back story; `entry`, the first stage there; `attendance`, event and number of its days. Nothing for the original
/// calendar.
pub fn client_dates(choice: Option<Choice>, now: i64) -> String {
    let running = choice.and_then(|c| Running::chosen(c, now)).filter(Running::is_permanent);
    let Some(running) = running else { return String::new() };
    let id = running.id;
    let end = korean_time(running.hour_before(now) + SHOWN_DAYS * DAY_MS);
    let mut lines = vec![format!("event\t{id}\t{}\t{end}\t{end}", korean_time(running.start))];
    if let Some(page) = &running.borrowed_page {
        lines.push(format!("page\t{id}\t{page}\t{}\t{}\t{}", running.background, running.logo, running.name));
        if !running.has_map {
            lines.push(format!("story\t{id}\t{}", running.back_story));
            lines.extend(running.back_entry().map(|stage| format!("entry\t{stage}")));
        }
    }
    lines.push(format!("attendance\t{id}\t{}", running.days.len()));
    for shop in &running.shops {
        lines.push(format!("shop\t{id}\t{}\t{}", shop.id, korean_time(running.opening(shop.opens))));
    }
    // The latest one that has begun is open, so those after the chosen one must be missing.
    let challenge = running.challenge(now).map_or(0, |(round, _)| i64::from(round));
    for round in 1..=challenge {
        lines.push(format!("challenge\t{id}\t{round}\t{}", korean_time(running.start + (round - 1) * DAY_MS)));
    }
    if !running.defences.is_empty() {
        lines.push(format!("defence\t{id}\t1\t{}", korean_time(running.start)));
    }
    for Move { stages, rewards, points, id: [old, new], reward_id: [old_reward, new_reward], .. } in
        &running.defence_moves
    {
        lines.push(format!("rows\t{old}\t{new}\t{stages}"));
        lines.push(format!("prizes\t{old_reward}\t{new_reward}\t{rewards}\t{points}"));
    }
    // Only one event can be open.
    for other in events().iter().filter(|e| e.id != id && e.start + e.length.max(e.shop_length) > now) {
        lines.push(format!("event\t{}\t{}", other.id, LONG_AGO.join("\t")));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mission_tables::{goods, PointMission};
    use crate::stage_tables::stage_tables;
    use crate::storage::ledger::validate;
    use std::collections::HashSet;

    #[test]
    fn every_reference_of_the_tables_exists() {
        let mut achievements = HashSet::new();
        for e in events() {
            assert!(e.length > 0 && e.shop_length >= e.length, "event {}", e.id);
            for (id, s) in &e.stages {
                let rewards = [&[s.stage.clear_reward], s.stage.new_goal_rewards(0, 7)].concat();
                assert!(rewards.iter().all(|r| *r == 0 || stage_tables().reward(*r).is_some()), "{} {id}", e.id);
                assert!(s.stage.needs.iter().all(|n| e.stages.contains_key(&(*n as i8))), "{} {id}", e.id);
                assert!(!s.stage.goal.is_empty(), "{} {id}", e.id);
            }
            let offers = e.shops.iter().flat_map(|s| s.offers.iter().flatten().map(move |o| (s, o)));
            let offers = offers.flat_map(|(s, o)| [s.price(o), vec![o.good]]);
            let steps = e.achievements.values().flat_map(|a| a.steps.iter().map(|s| vec![e.money(s.1)]));
            let levels = e.challenges.iter().flat_map(|c| c.rewards.iter().map(|r| vec![r.1]));
            let defences = e.defences.iter().flat_map(|d| d.rewards.iter().map(|r| vec![r.1]));
            let points = e.daily.steps.iter().map(|s| s.1.clone());
            for wares in offers.chain(steps).chain(levels).chain(defences).chain(points).chain(e.days.iter().cloned()) {
                validate(&goods(&wares)).unwrap_or_else(|x| panic!("event {}: {wares:?}: {x}", e.id));
            }
            // The step of an achievement is saved without its event.
            assert!(e.achievements.keys().all(|id| achievements.insert(*id)), "event {}", e.id);
            assert!(e.achievements.values().all(|a| a.steps.is_sorted_by(|a, b| a.0 < b.0)), "event {}", e.id);
            assert!(e.challenges.iter().all(|c| c.rewards.is_sorted_by(|a, b| a.0 < b.0)), "event {}", e.id);
            for d in &e.defences {
                let stages: Vec<_> = d.stages.values().flat_map(|s| s.values()).collect();
                assert!(d.rewards.is_sorted_by(|a, b| a.0 < b.0), "event {}", e.id);
                assert_eq!(d.rewards.last().unwrap().0 as usize, stages.len() * 5, "every goal is worth a point");
                assert!(d.gate == 0 || e.stages.contains_key(&d.gate), "event {}", e.id);
                assert!(stages.iter().all(|s| !s.goal.is_empty() && !s.extra_goals.contains(&0)), "event {}", e.id);
                let mut rewards = stages.iter().flat_map(|s| s.goal_rewards);
                assert!(rewards.all(|r| stage_tables().reward(r).is_some()), "event {}", e.id);
            }
            let sum: u16 = e.daily.missions.iter().map(PointMission::points).sum();
            assert!(e.daily.steps.last().is_none_or(|s| s.0 <= sum) && sum <= u8::MAX.into(), "event {}", e.id);
            for wares in e.pass.iter().flat_map(|p| [p.levels(false), p.levels(true)].concat()) {
                validate(&goods(&wares)).unwrap_or_else(|x| panic!("event {}: {wares:?}: {x}", e.id));
            }
            assert!(e.daily.missions.iter().all(|m| m.0 < 32) && e.daily.steps.len() <= 6, "event {}", e.id);
        }
    }

    #[test]
    fn an_event_runs_between_its_dates() {
        let current_event = |now| super::current_event(None, now);
        let e = current_event(event(41).unwrap().start).unwrap();
        let end = e.start + e.length;
        assert!(current_event(e.start - 1).is_none() && current_event(end).is_none());
        assert_eq!((current_event(e.start).unwrap().id, current_event(end - 1).unwrap().id), (41, 41));
        assert_eq!((e.challenge(e.start).unwrap().0, e.challenge(e.start + 14 * DAY_MS).unwrap().0), (1, 2));
        let open = |stage: i8, day: i64| e.has_day_of(&e.stages[&stage], e.start + day * DAY_MS);
        assert_eq!([open(1, 0), open(9, 6), open(9, 7)], [true, false, true]);
        assert!(
            !e.is_shop_open(&e.shops[1], e.start + 6 * DAY_MS) && e.is_shop_open(&e.shops[1], e.start + 7 * DAY_MS)
        );
        assert!(event(2).is_none());
    }

    #[test]
    fn channels_are_counted_from_the_first_one() {
        let number = |id| event(id).unwrap().channel_number();
        assert_eq!([5, 6, 23, 26, 33].map(number), [Some(1), Some(2), None, None, None]);
        assert_eq!(number(41), Some(events().iter().filter(|e| e.rounds() > 0).count()));
        for e in events() {
            assert_eq!(e.channel.is_some(), e.rounds() > 0, "event {}", e.id);
            assert!(e.is_activity() || e.channel.is_some(), "event {}", e.id);
            assert!(!e.name.contains(['\t', '\n', '<']) && !e.name.is_empty(), "event {}", e.id);
        }
    }

    #[test]
    fn events_really_ran_one_after_the_other() {
        let is_day = |day: &str| {
            let parts: Vec<_> = day.split('-').map(|n| (n.len(), n.parse::<u16>().unwrap())).collect();
            matches!(parts[..], [(4, 2024..), (2, 1..=12), (2, 1..=31)])
        };
        for e in events() {
            assert!(is_day(&e.ran.0) && e.ran.1.iter().all(|end| is_day(end) && *end > e.ran.0), "event {}", e.id);
        }
        for pair in events().windows(2) {
            assert!(pair[0].ran.1.as_ref().unwrap_or(&pair[0].ran.0) <= &pair[1].ran.0, "event {}", pair[1].id);
        }
        for e in events() {
            assert_eq!(e.story.is_empty(), !e.is_activity(), "event {}", e.id);
            assert!(!e.story.contains(['<', '\n']) && e.story.chars().count() < 90, "event {}", e.id);
        }
        let latest = events().last().unwrap();
        let days = [latest.start, latest.start + latest.length].map(|time| korean_time(time)[..10].to_owned());
        assert_eq!((&days[0], Some(&days[1])), (&latest.ran.0, latest.ran.1.as_ref()));
    }

    const NOW: i64 = 1_798_160_400_000; // 2026-12-25 10:00 in Korea

    fn chosen(id: u16, day: i64) -> Running {
        current_event(Some(Choice { event: id, since: NOW, round: 1 }), NOW + day * DAY_MS).unwrap()
    }

    #[test]
    fn past_events_are_permanent_and_complete() {
        for e in events().iter().filter(|e| !is_latest(e)) {
            let run = chosen(e.id, 0);
            assert!(run.is_permanent() && run.id == e.id);
            for time in [NOW - 90 * DAY_MS, NOW, NOW + 5000 * DAY_MS] {
                let run = current_event(Some(Choice { event: e.id, since: NOW, round: 1 }), time).unwrap();
                assert!(run.is_open(time) && run.shops.iter().all(|s| run.is_shop_open(s, time)), "event {}", e.id);
                assert!(run.stages.values().all(|s| run.has_day_of(s, time)), "event {}", e.id);
                assert_eq!(run.challenge(time).map(|c| c.0), e.challenges.first().map(|_| 1), "event {}", e.id);
                assert_eq!(run.defence(time).map(|d| d.0), e.defences.first().map(|_| 1), "event {}", e.id);
            }
        }
        for unknown in [0, 1, 2, 999] {
            let run = current_event(Some(Choice { event: unknown, since: NOW, round: 1 }), NOW).unwrap();
            assert_eq!((run.start, run.is_permanent()), (event(41).unwrap().start, false));
        }
    }

    #[test]
    fn the_latest_event_keeps_its_dates_until_it_is_over() {
        let latest = events().iter().filter(|e| is_latest(e)).map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(latest, [41]);
        let run = chosen(41, 0);
        assert!(!run.is_permanent() && run.start == event(41).unwrap().start && run.defence_moves.is_empty());
        assert_eq!((run.chosen_round(), chosen(41, 60).chosen_round()), (None, Some(1)));
        assert!(chosen(41, 60).is_permanent() && chosen(41, -60).is_permanent());
    }

    #[test]
    fn a_permanent_event_has_each_challenge_once_and_all_defence_battles() {
        for e in events() {
            let all = permanent_event(e.id).unwrap();
            let ids: HashSet<_> = e.challenges.iter().map(|c| c.id).collect();
            assert!(all.rounds() == ids.len() && e.own_rounds() == ids.len(), "event {}", e.id);
            for (round, c) in (1..).zip(&all.challenges) {
                let points = c.rewards.last().unwrap().0;
                assert!(points as usize == c.rewards.len() && (points == 28 || ids.len() == 1), "event {}", e.id);
                assert!(c.stages.keys().copied().eq(1..=7), "event {}", e.id);
                let run = current_event(Some(Choice { event: e.id, since: NOW, round }), NOW + 100 * DAY_MS).unwrap();
                assert_eq!(run.challenge(NOW).map(|(n, c)| (n, c.id)), Some((round, c.id)), "event {}", e.id);
                assert_eq!(run.chosen_round(), (ids.len() > 1).then_some(round), "event {}", e.id);
            }
            for wrong in [0, 9, 255] {
                let run = current_event(Some(Choice { event: e.id, since: NOW, round: wrong }), NOW + 100 * DAY_MS);
                assert_eq!(run.unwrap().challenge(NOW).map(|c| c.0), ids.iter().next().map(|_| 1), "event {}", e.id);
            }
            for d in &all.defences {
                assert_eq!(d.stages.len(), e.defences.iter().map(|d| d.stages.len()).sum::<usize>());
                assert_eq!(d.rewards.last().unwrap().0 as usize, d.stages.len() * 4 * 5, "event {}", e.id);
                assert!(d.rewards.is_sorted_by(|a, b| a.0 < b.0), "event {}", e.id);
            }
        }
        let e = permanent_event(33).unwrap();
        assert_eq!([1, 3, 4, 6].map(|stage| e.defence_place(stage)), [1, 3, 1, 3]);
        assert_eq!(permanent_event(26).unwrap().defence_place(3), 3);
    }

    #[test]
    fn the_client_gets_the_dates_of_a_permanent_event() {
        let dates = |event, day| client_dates(Some(Choice { event, since: NOW, round: 1 }), NOW + day * DAY_MS);
        let first = [
            "event\t32\t2026-09-16 10:00:00\t2027-01-22 10:00:00\t2027-01-22 10:00:00",
            "attendance\t32\t28",
            "shop\t32\t1\t2026-09-16 10:00:00",
        ];
        assert!(dates(32, 0).starts_with(&first.join("\n")), "{}", dates(32, 0));
        assert!(dates(32, 0).contains("\nchallenge\t32\t1\t2026-09-16 10:00:00\nevent"), "{}", dates(32, 0));
        let second = client_dates(Some(Choice { event: 7, since: NOW, round: 2 }), NOW);
        let both = "\nchallenge\t7\t1\t2026-09-16 10:00:00\nchallenge\t7\t2\t2026-09-17 10:00:00\nevent";
        assert!(second.contains(both), "{second}");
        let closed = "event\t41\t2000-01-01 10:00:00\t2000-01-02 10:00:00\t2000-01-02 10:00:00";
        assert!(dates(32, 0).ends_with(closed));
        assert!(dates(32, 100).starts_with("event\t32\t2026-09-16 10:00:00\t2027-05-02 10:00:00"));
        assert!(!dates(32, 100).contains("event\t41"), "it is over");
        assert!(dates(41, 0).is_empty() && dates(41, 60).starts_with("event\t41"));
        assert!(dates(38, 0).contains("page\t38\tPrefab_LiveEvent41\t38\t38\t虚假之夜：Trick or Twin\n"));
        assert!(dates(27, 0).contains("page\t27\tPrefab_LiveEvent20\t26\t26\t变化的城塞\n"));
        assert!(dates(27, 0).contains("story\t27\t0\n") && dates(17, 0).contains("story\t17\t5\nentry\t7116\n"));
        assert!(!dates(27, 0).contains("entry") && !dates(27, 0).contains("rows"));
        assert!(dates(33, 0).contains("rows\t6\t5\t3\nprizes\t6\t5\t15\t60"), "{}", dates(33, 0));
        assert!(!dates(38, 0).contains("story"), "it has its own map");
        assert!(!dates(32, 0).contains("page"), "it has a page of its own");
        assert_eq!((client_dates(None, NOW), dates(999, 0)), (String::new(), String::new()));
    }
}

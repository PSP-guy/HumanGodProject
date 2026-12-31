//! Stages, dungeons, bosses, cracks and trait harvests with their conditions and rewards.
//! `Code-Generator/build_stage_tables.py` writes the file.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use crate::reset_clock::week_of_year;
use crate::table::Table;

/// Stage kinds of the game.
pub const MAIN_STAGE: u8 = 1;
pub const SUB_STAGE: u8 = 2;
pub const DAILY_STAGE: u8 = 3;

/// Ticket kinds of the game.
pub const WISH_TICKET: u8 = 1;
pub const BOSS_TICKET: u8 = 2;

#[derive(Deserialize)]
pub struct StageTables {
    pub stages: HashMap<i32, Stage>,
    pub dungeons: HashMap<u16, Dungeon>,
    pub dungeon_objects: HashMap<u16, DungeonObject>,
    rewards: HashMap<i32, Reward>,
    bosses: Vec<Boss>,
    crack_floors: HashMap<u16, Vec<CrackFloor>>,
    deep_cracks: Vec<u16>,
    /// Region and buff of the weeks of a year.
    crack_weeks: Vec<(u16, u16)>,
    pub harvests: HashMap<u16, Harvest>,
    /// Ticket kind and the number every day starts with.
    pub tickets: HashMap<u8, u8>,
    pub boss_ticket_prices: Vec<i32>,
    /// Experience from faith level 1, 2, ... to the next one.
    faith_exp: Vec<i32>,
    /// The stage that opens the trait harvest.
    pub harvest_stage: i32,
    /// Heroes that join during the tutorial.
    pub tutorial_heroes: Vec<i32>,
    pub values: StageValues,
}

#[derive(Deserialize)]
pub struct StageValues {
    pub party_cost: i32,
    pub free_returns: i32,
    pub return_price: i32,
    pub return_price_step: i32,
}

#[derive(Deserialize)]
pub struct Stage {
    /// 1 main, 2 sub, 3 daily.
    pub kind: u8,
    pub always_open: bool,
    /// Stages that must be cleared first.
    pub needs: Vec<i32>,
    /// Also needs a victory in a region of the total assault.
    #[serde(default)]
    pub by_region: bool,
    /// Dungeon that must be cleared first, 0 = none.
    #[serde(default)]
    pub dungeon: i32,
    /// Hero and friendship level, 0 = none.
    #[serde(default)]
    pub friend: (i32, u8),
    /// Own heroes who fight: 0 nobody, 1 everybody, 2 the protagonist only, 3 everybody else.
    pub heroes: u8,
    pub banned: Vec<i32>,
    /// All of them together win the battle.
    pub goal: Vec<i32>,
    /// 0 = none.
    extra_goals: Vec<i32>,
    /// Paid for every victory.
    pub clear_reward: i32,
    /// Paid once for the first, second and third completed goal.
    goal_rewards: [i32; 3],
    /// Kind and number.
    pub ticket: (u8, u8),
}

impl Stage {
    /// Bit 0 is the goal that wins the battle, the next ones are the additional goals. 0 = not won.
    pub fn completed(&self, goals: &[i32]) -> u8 {
        if !self.goal.iter().all(|g| goals.contains(g)) {
            return 0;
        }
        let extra = self.extra_goals.iter().take(5).enumerate();
        extra.filter(|(_, g)| **g != 0 && goals.contains(g)).fold(1, |mask, (i, _)| mask | 2 << i)
    }

    /// The bits of all goals, as `completed` gives them.
    pub fn all_goals(&self) -> u8 {
        self.extra_goals.iter().take(5).enumerate().filter(|(_, g)| **g != 0).fold(1, |mask, (i, _)| mask | 2 << i)
    }

    /// Rewards that become due when the completed goals grow from `before` to `after`.
    pub fn new_goal_rewards(&self, before: u8, after: u8) -> &[i32] {
        let count = |mask: u8| (mask.count_ones() as usize).min(self.goal_rewards.len());
        &self.goal_rewards[count(before)..count(after | before)]
    }
}

#[derive(Deserialize)]
pub struct Dungeon {
    /// Stage that must be cleared first.
    pub stage: i32,
    goal_rooms: Vec<u16>,
    side_rooms: Vec<u16>,
    /// Paid for the first clear.
    pub reward: i32,
    rooms: HashMap<u16, DungeonRoom>,
}

#[derive(Deserialize)]
struct DungeonRoom {
    /// Objects that clear the room together. Treasure chests are among them and never fill up again.
    goals: Vec<u16>,
    /// Objects that start over with every visit.
    resets: Vec<u16>,
}

impl Dungeon {
    /// Everything in the rooms, and every door, switch and sign of the game: some of those stand in this dungeon while
    /// the tables name them for another one or for none. An object can come more than once.
    pub fn objects(&self) -> impl Iterator<Item = u16> + '_ {
        let rooms = self.rooms.values().flat_map(|r| r.goals.iter().chain(&r.resets));
        let plain = stage_tables().dungeon_objects.iter().filter(|(_, o)| o.is_plain()).map(|(id, _)| id);
        rooms.chain(plain).copied()
    }

    /// Whether an object starts over with every visit. Only the chests do not.
    pub fn resets(&self, object: u16) -> bool {
        self.rooms.values().any(|r| r.resets.contains(&object))
            || !self.rooms.values().any(|r| r.goals.contains(&object))
    }

    fn cleared(&self, mut rooms: impl Iterator<Item = u16>, status: impl Fn(u16) -> u8) -> bool {
        let done = |id: &u16| stage_tables().dungeon_objects.get(id).is_some_and(|o| o.is_done(status(*id)));
        rooms.all(|room| self.rooms.get(&room).is_none_or(|r| r.goals.iter().all(done)))
    }

    pub fn is_clear(&self, status: impl Fn(u16) -> u8) -> bool {
        self.cleared(self.goal_rooms.iter().copied(), status)
    }

    /// Side rooms too, so nothing is left to find.
    pub fn is_all_clear(&self, status: impl Fn(u16) -> u8) -> bool {
        self.cleared(self.goal_rooms.iter().chain(&self.side_rooms).copied(), status)
    }
}

#[derive(Deserialize)]
pub struct DungeonObject {
    /// How often it can be used, 0 = without limit.
    pub uses: u8,
    /// Positions of a switch, 0 = not a switch.
    pub steps: u8,
    /// Kind and value for the first, second and third use.
    pub events: Vec<(u8, i32)>,
}

impl DungeonObject {
    pub const BATTLE: u8 = 4;
    pub const REWARD: u8 = 5;
    pub const HEAL: u8 = 7;

    /// `status` counts the uses, or is the position of a switch.
    pub fn is_done(&self, status: u8) -> bool {
        status > 0 && status >= if self.steps > 0 { self.steps - 1 } else { self.uses }
    }

    /// Neither fights, pays nor heals.
    fn is_plain(&self) -> bool {
        self.events.iter().all(|e| ![Self::BATTLE, Self::REWARD, Self::HEAL].contains(&e.0))
    }

    pub fn is_battle(&self) -> bool {
        self.events.first().is_some_and(|e| e.0 == Self::BATTLE)
    }
}

/// Id, number and chance out of 10000.
type Drop = (i32, i32, u32);

#[derive(Deserialize)]
pub struct Reward {
    pub gold: i64,
    /// Free crystals.
    pub gem: i32,
    pub exp: i32,
    pub faith: i32,
    pub player_exp: i32,
    pub heroes: Vec<i32>,
    pub chats: Vec<u16>,
    pub boards: Vec<u16>,
    pub items: Vec<Drop>,
    pub weapons: Vec<Drop>,
    /// The hero whose friendship rises and the level it reaches, 0 = the same.
    #[serde(default)]
    pub friend: Option<(i32, u8)>,
}

#[derive(Deserialize)]
pub struct Boss {
    id: i32,
    difficulty: i32,
    pub faith: u16,
    /// Stage and dungeon that must be cleared first, 0 = none.
    pub stage: i32,
    pub dungeon: i32,
    pub ticket: (u8, u8),
    pub reward: i32,
}

#[derive(Deserialize)]
pub struct CrackFloor {
    group: u8,
    faith: u16,
    pub gold: i64,
    pub items: Vec<(i32, i32)>,
    /// Extra reward for a fast victory.
    pub limit_gold: i64,
    pub limit_items: Vec<(i32, i32)>,
}

#[derive(Deserialize)]
pub struct Harvest {
    pub monsters: i32,
    pub emergency_monsters: Vec<i32>,
    pub emergency_percent: u64,
    pub duration_s: i64,
    /// Weights of the trait rarities 1, 2, ...
    pub guard_odds: Vec<u32>,
    pub battle_odds: Vec<u32>,
    pub battle_traits: u32,
    pub demigod_traits: u32,
    pub hero_traits: u32,
    /// For each rarity step above the smallest one that may guard.
    pub rarity_traits: u32,
}

pub fn stage_tables() -> &'static StageTables {
    static TABLES: Table<StageTables> = Table::new("stage", include_str!("../data/stage_tables.json"));
    TABLES.get()
}

impl StageTables {
    pub fn reward(&self, id: i32) -> Option<&Reward> {
        self.rewards.get(&id)
    }

    pub fn boss(&self, id: i32, difficulty: i32) -> Option<&Boss> {
        self.bosses.iter().find(|b| b.id == id && b.difficulty == difficulty)
    }

    /// The floors of a region, starting with floor 1.
    pub fn crack(&self, region: u16) -> Option<&[CrackFloor]> {
        self.crack_floors.get(&region).map(Vec::as_slice)
    }

    pub fn is_deep(&self, region: u16) -> bool {
        self.deep_cracks.contains(&region)
    }

    /// Region and buff of the deep crack in this week.
    pub fn deep_crack(&self, now_ms: i64) -> (u16, u16) {
        self.crack_weeks[(week_of_year(now_ms) - 1).min(self.crack_weeks.len() - 1)]
    }

    /// Floors open in groups; the first floor of a group decides. `None` when there is no such floor.
    pub fn crack_faith(&self, region: u16, floor: u16) -> Option<u16> {
        let floors = self.crack(region)?;
        let group = floors.get(usize::from(floor).checked_sub(1)?)?.group;
        floors.iter().find(|f| f.group == group).map(|f| f.faith)
    }

    /// The highest faith level.
    pub fn max_faith(&self) -> usize {
        self.faith_exp.len()
    }

    /// Adds faith; the experience counts from the start of the level. The last level keeps what it has.
    pub fn raise_faith(&self, mut lv: u16, exp: i32, add: i32) -> (u16, i32) {
        let mut exp = i64::from(exp.max(0)) + i64::from(add);
        while usize::from(lv) < self.faith_exp.len() {
            let step = i64::from(self.faith_exp[usize::from(lv.max(1)) - 1]);
            if exp < step {
                break;
            }
            exp -= step;
            lv = lv.max(1) + 1;
        }
        let last = i64::from(*self.faith_exp.last().unwrap_or(&1)) - 1;
        (lv, exp.min(last) as i32)
    }

    /// Whether every stage and dungeon before this one is cleared.
    pub fn is_open(&self, stage: &Stage, cleared: &HashSet<i32>, dungeons: &HashSet<i32>) -> bool {
        stage.needs.iter().all(|s| cleared.contains(s)) && (stage.dungeon == 0 || dungeons.contains(&stage.dungeon))
    }

    /// Stages the client must be told about: it opens the others by itself.
    pub fn opened(&self, cleared: &HashSet<i32>, dungeons: &HashSet<i32>) -> Vec<i32> {
        let wanted = |s: &Stage| s.kind != DAILY_STAGE && !s.always_open && !s.needs.is_empty();
        let mut open: Vec<i32> = self
            .stages
            .iter()
            .filter(|(id, s)| wanted(s) && !cleared.contains(id) && self.is_open(s, cleared, dungeons))
            .map(|(id, _)| *id)
            .collect();
        open.sort_unstable();
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_tables::tables;
    use crate::growth_tables::growth_tables;
    use crate::item_tables::item_tables;

    #[test]
    fn every_reference_of_the_tables_exists() {
        let t = stage_tables();
        for (id, s) in &t.stages {
            assert!((1..=3).contains(&s.kind) && !s.goal.is_empty() && s.extra_goals.len() <= 5, "stage {id}");
            assert!(s.needs.iter().all(|n| t.stages.contains_key(n)), "stage {id}");
            let rewards = s.goal_rewards.iter().chain([&s.clear_reward]);
            assert!(rewards.filter(|r| **r != 0).all(|r| t.reward(*r).is_some()), "stage {id}");
            assert!(s.ticket.0 == 0 || t.tickets.contains_key(&s.ticket.0));
        }
        for (id, r) in &t.rewards {
            assert!(r.items.iter().all(|i| tables().item_name(i.0).is_some() && i.1 > 0 && i.2 <= 10_000), "{id}");
            assert!(r.weapons.iter().all(|w| item_tables().is_equipment(w.0) && w.1 > 0 && w.2 <= 10_000), "{id}");
            assert!(r.heroes.iter().all(|h| growth_tables().hero(*h).is_some()), "{id}");
            assert!(r.gold >= 0 && r.gem >= 0 && r.exp >= 0 && r.faith >= 0 && r.player_exp >= 0, "{id}");
        }
        for b in &t.bosses {
            assert!(t.reward(b.reward).is_some() && t.tickets.contains_key(&b.ticket.0) && b.ticket.1 > 0);
            assert!(b.stage == 0 || t.stages.contains_key(&b.stage));
        }
        for floor in t.crack_floors.values().flatten() {
            assert!(floor.items.iter().chain(&floor.limit_items).all(|i| tables().item_name(i.0).is_some()));
        }
        assert!(t.crack_weeks.iter().all(|(region, _)| t.is_deep(*region) && t.crack(*region).is_some()));
        for h in t.harvests.values() {
            for odds in [&h.guard_odds, &h.battle_odds] {
                assert_eq!(odds.iter().sum::<u32>(), 10_000);
                let drawn = odds.iter().zip(1..).filter(|(weight, _)| **weight > 0);
                assert!(drawn.into_iter().all(|(_, rarity)| !growth_tables().trait_pool(rarity).is_empty()));
            }
            assert!(!h.emergency_monsters.is_empty() && h.duration_s > 0);
        }
        assert!(t.stages.contains_key(&t.harvest_stage));
    }

    #[test]
    fn every_stage_can_be_reached() {
        let t = stage_tables();
        let dungeons = t.stages.values().map(|s| s.dungeon).collect();
        let mut cleared = HashSet::new();
        loop {
            let open = t.stages.iter().filter(|(id, s)| !cleared.contains(*id) && t.is_open(s, &cleared, &dungeons));
            let open: Vec<_> = open.map(|(id, _)| *id).collect();
            if open.is_empty() {
                break;
            }
            cleared.extend(open);
        }
        assert_eq!(cleared.len(), t.stages.len());
    }

    #[test]
    fn goals_pay_by_their_number_and_only_once() {
        let stage = &stage_tables().stages[&1];
        assert_eq!([stage.completed(&[27]), stage.completed(&[1]), stage.completed(&[1, 999])], [0, 1, 1]);
        let all = stage.completed(&[1, 27, 2]);
        assert_eq!((all, all.count_ones()), (7, 3));
        assert_eq!(stage.new_goal_rewards(0, 7), [10, 3, 9]);
        assert_eq!(stage.new_goal_rewards(1, 5), [3]);
        assert_eq!(stage.new_goal_rewards(5, 3), [9], "different goals add up over several battles");
        assert!(stage.new_goal_rewards(7, 7).is_empty() && stage.new_goal_rewards(7, 1).is_empty());
    }

    #[test]
    fn faith_rises_through_several_levels_and_stops_at_the_end() {
        let t = stage_tables();
        assert_eq!(t.raise_faith(1, 0, 99), (1, 99));
        assert_eq!(t.raise_faith(1, 0, 350), (3, 50));
        assert_eq!(t.raise_faith(60, 0, 500), (60, 500));
        assert_eq!(t.raise_faith(59, 0, i32::MAX).0, 60);
        assert_eq!(t.raise_faith(60, i32::MAX, i32::MAX), (60, 99_999_998));
    }

    #[test]
    fn cracks_open_in_groups_and_the_deep_one_changes_every_week() {
        let t = stage_tables();
        assert_eq!(
            (t.crack_faith(1, 1), t.crack_faith(1, 0), t.crack_faith(1, 46), t.crack_faith(9, 1)),
            (Some(1), None, None, None)
        );
        let thursday = 1_798_678_800_000; // 2026-12-31 01:00 UTC, week 53
        assert_eq!(t.deep_crack(thursday), (101, 2));
        assert_eq!(t.deep_crack(thursday + 7 * crate::reset_clock::DAY_MS), (101, 1));
    }
}

//! Tables of the special operations (BackStory), the mini games and the total assault (WarGame).
//! Built by `Code-Generator/build_mode_tables.py`.

use std::collections::HashMap;

use serde::Deserialize;

use crate::reset_clock::Reset;
use crate::shop_tables::Ware;
use crate::table::Table;

/// The longest time that collects rewards of a special operation, built into the client.
const STACK_LIMIT_MS: i64 = 7 * 86_400_000;

#[derive(Deserialize)]
pub struct ModeTables {
    pub values: ModeValues,
    /// Last boost of the day at this price, and the price.
    boost_prices: Vec<(u8, i32)>,
    pub story_battles: HashMap<u16, StoryBattle>,
    pub story_shops: HashMap<u16, StoryShop>,
    pub mini_games: Vec<MiniGame>,
    pub mini_game_shops: HashMap<u8, Vec<MiniGameOffer>>,
    pub wars: Vec<War>,
    /// What a lasting effect adds: divine points at the start, divine points each turn, highest health.
    war_effects: HashMap<u16, [i32; 3]>,
    /// Price and cooldown of the powers of the player, and whether the party goes home.
    pub war_divinities: HashMap<u16, (i32, u8, bool)>,
    /// Experience for level 1, 2, ... and the reward.
    pub war_rewards: Vec<(i32, Ware)>,
}

#[derive(Deserialize)]
pub struct ModeValues {
    boost_limit: u8,
    pub boost_hours: i64,
    /// Coin, shop and weekly coins of a mini game after its event.
    regular_item: i32,
    pub regular_shop: u8,
    regular_weekly: i32,
}

#[derive(Deserialize)]
pub struct StoryBattle {
    pub story: u16,
    pub faith: u16,
    pub item: i32,
    /// Seconds and amount for a victory in round 1, 2, ...
    rounds: Vec<(i64, i32)>,
}

impl StoryBattle {
    /// What a victory in this round has collected after some time.
    pub fn collected(&self, clear_round: u8, elapsed_ms: i64) -> i32 {
        let round = usize::from(clear_round).checked_sub(1).and_then(|i| self.rounds.get(i));
        round.map_or(0, |(seconds, amount)| (elapsed_ms.clamp(0, STACK_LIMIT_MS) / (seconds * 1000)) as i32 * amount)
    }
}

#[derive(Deserialize)]
pub struct StoryShop {
    pub limited: Vec<StoryOffer>,
    pub normal: Vec<StoryOffer>,
}

#[derive(Deserialize)]
pub struct StoryOffer {
    pub id: u16,
    pub good: Ware,
    /// 0 is unlimited.
    pub limit: i32,
    /// All of them are paid.
    pub price: Vec<Ware>,
}

#[derive(Deserialize)]
pub struct MiniGame {
    pub id: u8,
    start: i64,
    end: i64,
    shop_end: i64,
    item: i32,
    weekly: i32,
    shop: u8,
    /// Highest score of a rank and its coins.
    ranks: Vec<(i32, i32)>,
    pub clears: Vec<MiniGameClear>,
    pub all_clear: Option<Ware>,
}

#[derive(Deserialize)]
pub struct MiniGameClear {
    /// Hero, chapters and a third value that no game uses yet.
    goal: [i32; 3],
    pub good: Ware,
}

impl MiniGameClear {
    pub fn is_reached(&self, log: [i32; 3]) -> bool {
        log[0] == self.goal[0] && log[1] >= self.goal[1] && log[2] >= self.goal[2]
    }
}

impl MiniGame {
    pub fn has_started(&self, now: i64) -> bool {
        now >= self.start
    }

    /// While its event runs a game pays its own coin. After that it stays open and pays the regular one.
    pub fn is_event(&self, now: i64) -> bool {
        (self.start..self.end).contains(&now)
    }

    /// Coin and how many of it a week brings at most.
    pub fn coin(&self, now: i64) -> (i32, i32) {
        let values = &mode_tables().values;
        if self.is_event(now) {
            (self.item, self.weekly)
        } else {
            (values.regular_item, values.regular_weekly)
        }
    }

    pub fn coins_for(&self, score: i32) -> i32 {
        self.ranks.iter().find(|r| score <= r.0).or(self.ranks.last()).map_or(0, |r| r.1)
    }
}

#[derive(Deserialize)]
pub struct MiniGameOffer {
    pub slot: u8,
    pub good: Ware,
    pub limit: i32,
    pub price: Ware,
    pub reset: Reset,
}

#[derive(Deserialize)]
pub struct War {
    pub id: u8,
    pub difficulty: u8,
    pub hp: i32,
    pub points: i32,
    pub regen: i32,
    pub reward: i32,
    /// Clearing them all ends the war.
    pub goals: Vec<u8>,
    pub regions: Vec<Region>,
}

#[derive(Deserialize)]
pub struct Region {
    pub id: u8,
    /// One of them must be cleared first. Empty for the first region.
    pub after: Vec<u8>,
    /// Main stages that must be cleared first.
    pub stages: Vec<i32>,
    /// Main stages that count as cleared together with the region.
    pub opens: Vec<i32>,
    /// Effects in every later region.
    pub buffs: Vec<u16>,
    pub boss_hp: i32,
    pub reward: i32,
    pub exp: i32,
}

impl War {
    pub fn region(&self, id: u8) -> Option<&Region> {
        self.regions.iter().find(|r| r.id == id)
    }
}

/// Sums of `war_effects`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WarBonus {
    pub start_points: i32,
    pub points: i32,
    pub hp: i32,
}

pub fn mode_tables() -> &'static ModeTables {
    static TABLES: Table<ModeTables> = Table::new("mode", include_str!("../data/mode_tables.json"));
    TABLES.get()
}

impl ModeTables {
    /// Price of the next boost after `used` ones today, or `None` when there are no more.
    pub fn boost_price(&self, used: u8) -> Option<i32> {
        let price = self.boost_prices.iter().find(|(last, _)| used <= *last)?.1;
        (used < self.values.boost_limit).then_some(price)
    }

    pub fn mini_game(&self, id: u8) -> Option<&MiniGame> {
        self.mini_games.iter().find(|g| g.id == id)
    }

    /// The game whose event is running.
    pub fn event_game(&self, now: i64) -> Option<&MiniGame> {
        self.mini_games.iter().find(|g| g.is_event(now))
    }

    /// The regular shop is always open, the others until some days after their event.
    pub fn open_game_shop(&self, id: u8, now: i64) -> Option<&[MiniGameOffer]> {
        let event = self.mini_games.iter().any(|g| g.shop == id && (g.start..g.shop_end).contains(&now));
        let open = id == self.values.regular_shop || event;
        self.mini_game_shops.get(&id).filter(|_| open).map(Vec::as_slice)
    }

    pub fn war(&self, id: u8, difficulty: u8) -> Option<&War> {
        self.wars.iter().find(|w| (w.id, w.difficulty) == (id, difficulty))
    }

    pub fn war_bonus(&self, effects: impl IntoIterator<Item = u16>) -> WarBonus {
        effects.into_iter().filter_map(|id| self.war_effects.get(&id)).fold(WarBonus::default(), |sum, e| WarBonus {
            start_points: sum.start_points + e[0],
            points: sum.points + e[1],
            hp: sum.hp + e[2],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage_tables::stage_tables;
    use crate::storage::ledger::{validate, Good};

    #[test]
    fn everything_exists_in_the_game() {
        let t = mode_tables();
        assert_eq!((t.story_battles.len(), t.story_shops.len()), (84, 7));
        let mut wares = Vec::new();
        for offer in t.story_shops.values().flat_map(|s| s.limited.iter().chain(&s.normal)) {
            assert!(!offer.price.is_empty(), "nothing in these shops is free");
            wares.push(offer.good);
            wares.extend(&offer.price);
        }
        for shop in t.story_shops.values() {
            for offers in [&shop.limited, &shop.normal] {
                assert_eq!(offers.iter().map(|o| o.id).collect::<std::collections::HashSet<_>>().len(), offers.len());
            }
            assert!(shop.limited.iter().all(|o| (1..=100).contains(&o.limit)) && shop.limited.len() <= 100);
        }
        wares.extend(t.mini_game_shops.values().flatten().flat_map(|o| [o.good, o.price]));
        wares.extend(t.mini_games.iter().flat_map(|g| g.clears.iter().map(|c| c.good).chain(g.all_clear)));
        wares.extend(t.war_rewards.iter().map(|r| r.1));
        let mut goods: Vec<_> = wares.iter().map(|w| w.times(1).unwrap()).collect();
        goods.extend(t.story_battles.values().map(|b| Good::Item { id: b.item, count: 1 }));
        goods.extend(t.mini_games.iter().map(|g| Good::Item { id: g.item, count: 1 }));
        goods.push(Good::Item { id: t.values.regular_item, count: 1 });
        for good in goods {
            validate(&[good]).unwrap_or_else(|e| panic!("{good:?}: {e}"));
        }
        for war in &t.wars {
            assert!(stage_tables().reward(war.reward).is_some() && war.goals.iter().all(|g| war.region(*g).is_some()));
            for r in &war.regions {
                assert!(r.boss_hp > 0 && r.exp > 0 && stage_tables().reward(r.reward).is_some());
                assert!(r.stages.iter().chain(&r.opens).all(|s| stage_tables().stages.contains_key(s)));
            }
        }
        assert!(t.war_rewards.is_sorted_by(|a, b| a.0 < b.0));
        assert!(t.mini_games.iter().all(|g| t.mini_game_shops.contains_key(&g.shop) && g.clears.len() <= 10));
    }

    #[test]
    fn rewards_stack_for_a_week() {
        let battle = &mode_tables().story_battles[&1];
        let collected = |round, seconds: i64| battle.collected(round, seconds * 1000);
        assert_eq!([collected(1, 119), collected(1, 120), collected(1, 3600)], [0, 3, 90]);
        assert_eq!([collected(2, 129), collected(2, 130)], [0, 3]);
        assert_eq!([collected(0, 9999), collected(16, 9999), collected(255, 9999)], [0; 3]);
        assert_eq!(collected(1, i64::MAX / 1000), 7 * 86_400 / 120 * 3);
        assert_eq!(collected(1, -5), 0);
    }

    #[test]
    fn scores_and_dates_of_mini_games() {
        let t = mode_tables();
        let (fruit, survivor) = (t.mini_game(1).unwrap(), t.mini_game(2).unwrap());
        assert_eq!([0, 1000, 1001, 99_999_999, i32::MAX].map(|s| fruit.coins_for(s)), [100, 100, 200, 500, 500]);
        let running = survivor.start;
        assert_eq!((survivor.coin(running), fruit.coin(running)), ((6503, 500), (6501, 500)));
        assert_eq!(survivor.coin(survivor.end), (6501, 500));
        assert!(!survivor.has_started(running - 1) && t.event_game(running).is_some_and(|g| g.id == 2));
        assert!(t.open_game_shop(3, running).is_some() && t.open_game_shop(2, running).is_none());
        assert!(t.open_game_shop(1, 0).is_some() && t.open_game_shop(9, running).is_none());
        // Its shop stays open for ten days after the event.
        assert!(!fruit.is_event(fruit.end) && t.open_game_shop(2, fruit.end).is_some());
    }

    #[test]
    fn boosts_get_dearer_and_end() {
        let prices: Vec<_> = (0..7).map(|used| mode_tables().boost_price(used)).collect();
        assert_eq!(prices, [Some(15), Some(30), Some(30), Some(50), Some(50), Some(50), None]);
    }
}

//! Banners, odds and pools of the gacha. `Code-Generator/build_gacha_tables.py` writes the file.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::game_tables::tables;
use crate::random::{below, weighted};
use crate::table::{Table, HERO_IDS};

/// Results of one search.
pub const RESULTS: usize = 5;
/// `GachaType` of the free start dash. It has no row among the banners.
pub const DASH: i8 = 18;
/// Chances are parts of this number.
const WHOLE: u32 = 10_000;
/// A mercenary with a trait of this grade counts as rarity 5.
const EX_GRADE: usize = 7;
const EX_RARITY: u8 = 5;

#[derive(Deserialize)]
pub struct GachaTables {
    pub banners: HashMap<i8, Banner>,
    heroes: Vec<PoolRow>,
    mercenary_pool: Vec<PoolRow>,
    weapons: HashMap<u8, Vec<PoolRow>>,
    weapon_grades: HashMap<i32, u8>,
    mercenaries: HashMap<i32, Mercenary>,
    personal_traits: Vec<u16>,
    /// By grade, starting with 1.
    common_traits: Vec<Vec<u16>>,
    /// Weights of 0, 1, 2, ... common traits.
    trait_counts: Vec<u32>,
    /// Weights of grade 1, 2, ...
    trait_grades: Vec<u32>,
    guard_traits: HashMap<i32, Vec<u16>>,
    /// Gold and crystals for each rarity.
    hero_prices: HashMap<u8, Price>,
    weapon_prices: HashMap<u8, Price>,
    /// Item and the rarity it pays for.
    pub contract_tickets: HashMap<i32, u8>,
    pub prologue_heroes: Vec<i32>,
    pub dash: Dash,
    pub values: Values,
}

pub type Price = (i32, i32);

#[derive(Deserialize)]
pub struct Banner {
    /// All pickup banners share one guarantee, the normal search has its own.
    pub pickup: bool,
    odds: Vec<(Kind, u8, u32)>,
    /// What every result of rarity 5 is on a pickup banner; one of the two is 0.
    hero: i32,
    weapon: i32,
    pub start: i64,
    pub end: i64,
    gold: i32,
    crystals: i32,
    pub tickets: Vec<i32>,
}

impl Banner {
    pub fn price(&self) -> Price {
        (self.gold, self.crystals)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Target,
    Hero,
    Weapon,
    Mercenary,
}

/// Id, found only by players who own it from the story, first moment in milliseconds.
type PoolRow = (i32, bool, i64);

#[derive(Deserialize)]
struct Mercenary {
    names: Vec<u16>,
    expert: Vec<u16>,
}

#[derive(Deserialize)]
pub struct Dash {
    pub start: i64,
    pub end: i64,
    /// Weights of rarity 1, 2, ...
    odds: Vec<u32>,
    heroes: Vec<i32>,
}

#[derive(Deserialize)]
pub struct Values {
    /// At the latest this result has rarity 4 or 5.
    pity4: u32,
    pity5: u32,
    /// The chance rises during this many results before.
    pity4_start: u32,
    pity5_start: u32,
    pub dash_refreshes: i8,
    pub hero_space: i64,
    pub hero_space_step: i64,
}

/// What is different for every mercenary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recruit {
    pub name: u16,
    pub personal: u16,
    pub expert: u16,
    pub common: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: i32,
    pub weapon: bool,
    pub recruit: Option<Recruit>,
}

/// Results since the last one of rarity 5 and 4.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pity {
    pub five: u32,
    pub four: u32,
}

pub fn gacha_tables() -> &'static GachaTables {
    static TABLES: Table<GachaTables> = Table::new("gacha", include_str!("../data/gacha_tables.json"));
    TABLES.get()
}

fn pick<T: Copy>(pool: &[T]) -> Option<T> {
    pool.get(below(pool.len() as u64) as usize).copied()
}

/// Chance of a rarity after `since` results without it. The start of the rise is a value of the original tables; its
/// shape is only known to the original server. Players report that the guarantee itself is hardly ever reached and that
/// the ninth search usually brings it, which an even rise to certainty reproduces.
fn risen(base: u32, since: u32, limit: u32, start: u32) -> u32 {
    let left = limit.saturating_sub(since).max(1);
    let steps = (start + 1).saturating_sub(left);
    base + (WHOLE - base) * steps / start.max(1)
}

impl GachaTables {
    /// One result. `owned` holds the ids of the heroes and weapons of the player.
    fn draw(&self, banner: &Banner, pity: &mut Pity, owned: &HashSet<i32>, now: i64, boost: u32) -> Option<Found> {
        let chance = |tier: fn(u8) -> bool| banner.odds.iter().filter(|o| tier(o.1)).map(|o| o.2).sum::<u32>();
        let v = &self.values;
        let base = chance(|star| star == 5).saturating_mul(boost.max(1)).min(WHOLE);
        let five = risen(base, pity.five, v.pity5, v.pity5_start);
        let four = risen(chance(|star| star == 4), pity.four, v.pity4, v.pity4_start).min(WHOLE - five);
        let tiers: [fn(u8) -> bool; 3] = [|star| star == 5, |star| star == 4, |star| star < 4];
        let tier = weighted([five, four, WHOLE - five - four].into_iter())?;
        // Rarity 5 of a mercenary comes from its traits and is no part of this.
        pity.five = if tier == 0 { 0 } else { pity.five + 1 };
        pity.four = if tier == 1 { 0 } else { pity.four + 1 };

        let rows: Vec<_> = banner.odds.iter().filter(|o| tiers[tier](o.1)).collect();
        let (kind, star, _) = *rows[weighted(rows.iter().map(|o| o.2))?];
        let open = |pool: &[PoolRow]| -> Vec<i32> {
            pool.iter()
                .filter(|(id, story, from)| (!story || owned.contains(id)) && now >= *from)
                .map(|p| p.0)
                .collect()
        };
        let (id, weapon) = match kind {
            Kind::Target if banner.weapon > 0 => (banner.weapon, true),
            Kind::Target => (banner.hero, false),
            Kind::Weapon => (pick(&open(self.weapons.get(&star)?))?, true),
            Kind::Mercenary => (pick(&open(&self.mercenary_pool))?, false),
            Kind::Hero => {
                let mut guards = open(&self.heroes);
                guards.retain(|id| tables().hero(*id).is_some_and(|h| h.rarity == star));
                (pick(&guards)?, false)
            }
        };
        Some(Found { id, weapon, recruit: if weapon { None } else { self.recruit(id, true) } })
    }

    /// `boost` multiplies the chance of rarity 5; the original game has 1.
    pub fn search(
        &self,
        banner: &Banner,
        pity: &mut Pity,
        owned: &HashSet<i32>,
        now: i64,
        boost: u32,
    ) -> Option<Vec<Found>> {
        (0..RESULTS).map(|_| self.draw(banner, pity, owned, now, boost)).collect()
    }

    /// The start dash has no guarantee, no weapons and no mercenaries of rarity 5.
    pub fn search_dash(&self) -> Option<Vec<Found>> {
        let one = |_| {
            let star = weighted(self.dash.odds.iter().copied())? + 1;
            let mut heroes = self.dash.heroes.clone();
            heroes.retain(|id| tables().hero(*id).is_some_and(|h| usize::from(h.rarity) == star));
            let id = pick(&heroes)?;
            Some(Found { id, weapon: false, recruit: self.recruit(id, false) })
        };
        (0..RESULTS).map(one).collect()
    }

    /// Name and traits of a new mercenary, nothing for guards. Without `ex` the chance of the highest grade goes to
    /// the lowest.
    pub fn recruit(&self, hero_id: i32, ex: bool) -> Option<Recruit> {
        let mercenary = self.mercenaries.get(&hero_id)?;
        let mut grades = self.trait_grades.clone();
        if !ex {
            let highest = std::mem::take(&mut grades[EX_GRADE - 1]);
            grades[0] += highest;
        }
        let mut common = Vec::new();
        for _ in 0..weighted(self.trait_counts.iter().copied())? {
            let grade = weighted(grades.iter().copied())?;
            let mut pool = self.common_traits[grade].clone();
            pool.retain(|id| !common.contains(id));
            common.extend(pick(&pool));
        }
        Some(Recruit {
            name: pick(&mercenary.names)?,
            personal: pick(&self.personal_traits)?,
            expert: pick(&mercenary.expert)?,
            common,
        })
    }

    /// Every guard that can be found by now, with or without having met them in the story, and those of mods.
    pub fn released_guards(&self, now: i64) -> Vec<i32> {
        let pool = self.heroes.iter().filter(|h| h.2 <= now).map(|h| h.0);
        let pickups = self.banners.values().filter(|b| b.hero > 0 && b.start <= now).map(|b| b.hero);
        let of_mods = self.guard_traits.keys().copied().filter(|id| HERO_IDS.contains(id));
        pool.chain(pickups).chain(of_mods).collect::<BTreeSet<_>>().into_iter().collect()
    }

    pub fn is_mercenary(&self, hero_id: i32) -> bool {
        self.mercenaries.contains_key(&hero_id)
    }

    /// Common traits a guard brings along.
    pub fn guard_traits(&self, hero_id: i32) -> &[u16] {
        self.guard_traits.get(&hero_id).map_or(&[], Vec::as_slice)
    }

    /// Rarity of a new hero, which also decides the price of the contract.
    pub fn hero_rarity(&self, hero_id: i32, recruit: Option<&Recruit>) -> u8 {
        let ex = |r: &Recruit| r.common.iter().any(|id| self.common_traits[EX_GRADE - 1].contains(id));
        if recruit.is_some_and(ex) {
            return EX_RARITY;
        }
        tables().hero(hero_id).map_or(1, |h| h.rarity)
    }

    pub fn rarity(&self, found: &Found) -> u8 {
        if found.weapon {
            return self.weapon_grades.get(&found.id).copied().unwrap_or(1);
        }
        self.hero_rarity(found.id, found.recruit.as_ref())
    }

    pub fn contract_price(&self, found: &Found) -> Option<Price> {
        let prices = if found.weapon { &self.weapon_prices } else { &self.hero_prices };
        prices.get(&self.rarity(found)).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::growth_tables::growth_tables;
    use crate::item_tables::item_tables;

    /// 2026-12-24 12:00 UTC.
    const NOW: i64 = 1_798_113_600_000;

    fn searches(banner: i8, n: usize) -> Vec<Found> {
        let (t, mut pity) = (gacha_tables(), Pity::default());
        let owned = HashSet::new();
        (0..n).flat_map(|_| t.search(&t.banners[&banner], &mut pity, &owned, NOW, 1).unwrap()).collect()
    }

    fn near(count: usize, all: usize, expected: f64, tolerance: f64) -> bool {
        (count as f64 / all as f64 - expected).abs() < tolerance
    }

    #[test]
    fn every_pool_holds_things_that_exist() {
        let t = gacha_tables();
        for b in t.banners.values() {
            assert_eq!(b.odds.iter().map(|o| o.2).sum::<u32>(), WHOLE);
            assert!(b.start < b.end && b.gold > 0 && b.crystals > 0 && !b.tickets.is_empty());
            assert_eq!(b.pickup, (b.hero > 0) != (b.weapon > 0));
        }
        let heroes = t.heroes.iter().chain(&t.mercenary_pool).map(|p| p.0).chain(t.dash.heroes.iter().copied());
        assert!(heroes.chain(t.prologue_heroes.iter().copied()).all(|id| tables().hero(id).is_some()));
        assert!(t.weapons.values().flatten().all(|w| item_tables().is_equipment(w.0)));
        for (id, m) in &t.mercenaries {
            assert!(growth_tables().hero(*id).unwrap().mercenary && !m.names.is_empty() && !m.expert.is_empty());
        }
        assert!(t.guard_traits.values().flatten().all(|id| growth_tables().trait_rarity(*id).is_some()));
        assert!(t.guard_traits.values().all(|known| known.len() <= 6));
        // A new player owns nothing from the story and still finds something of every rarity.
        assert_eq!(searches(1, 2000).len(), 2000 * RESULTS);
    }

    #[test]
    fn the_chance_rises_before_the_guarantee() {
        assert_eq!([0, 39, 40, 44, 49, 60].map(|n| risen(100, n, 50, 10)), [100, 100, 1090, 5050, 10_000, 10_000]);
        assert_eq!([0, 14, 15, 19].map(|n| risen(400, n, 20, 5)), [400, 400, 2320, 10_000]);
    }

    #[test]
    fn a_long_search_follows_the_odds_and_the_guarantees() {
        let t = gacha_tables();
        let (mut pity, owned) = (Pity::default(), HashSet::new());
        let (mut five, mut four, mut one, mut ninth, mut tenth) = (0, 0, 0, 0, 0);
        let all = 200_000;
        for _ in 0..all {
            let before = pity;
            let found = t.draw(&t.banners[&1], &mut pity, &owned, NOW, 1).unwrap();
            assert!(before.five < 50 && before.four <= 20);
            match (found.recruit.is_some(), t.rarity(&found)) {
                // The best mercenaries do not touch the guarantee.
                (true, _) => {
                    one += 1;
                    assert_eq!(pity, Pity { five: before.five + 1, four: before.four + 1 });
                }
                (_, 5) => {
                    five += 1;
                    ninth += usize::from((40..45).contains(&before.five));
                    tenth += usize::from(before.five >= 45);
                    assert_eq!(pity.five, 0);
                }
                (_, 4) => {
                    four += 1;
                    assert_eq!(pity.four, 0);
                }
                _ => {}
            }
        }
        assert!(near(five, all, 0.028, 0.004) && near(four, all, 0.08, 0.008), "{five} {four}");
        assert!(near(one, all, 0.42, 0.03), "{one}");
        assert!(ninth > tenth * 4, "{ninth} {tenth}");
    }

    #[test]
    fn a_pickup_banner_only_has_its_own_target() {
        let t = gacha_tables();
        for (id, target) in [(2, 73), (3, 211_505), (15, 63)] {
            let best: Vec<_> =
                searches(id, 400).into_iter().filter(|f| f.recruit.is_none() && t.rarity(f) == 5).collect();
            assert!(best.len() >= 40 && best.iter().all(|f| f.id == target), "{id}");
        }
    }

    #[test]
    fn story_and_new_heroes_appear_in_time() {
        let t = gacha_tables();
        let drawn = |owned: &HashSet<i32>, now| {
            let mut pity = Pity::default();
            let all = (0..6000).flat_map(|_| t.search(&t.banners[&1], &mut pity, owned, now, 1).unwrap());
            all.map(|f| f.id).collect::<HashSet<_>>()
        };
        let before = drawn(&HashSet::new(), NOW);
        assert!([1, 4, 7, 10, 12, 17, 73, 74, 517].iter().all(|id| !before.contains(id)));
        let later = drawn(&HashSet::from([4, 10]), 1_799_888_400_000);
        assert!([4, 10, 73, 74].iter().all(|id| later.contains(id)) && !later.contains(&12));
    }

    #[test]
    fn mercenaries_get_their_traits_by_the_official_odds() {
        let t = gacha_tables();
        let all: Vec<_> = (0..20_000).map(|_| t.recruit(501, true).unwrap()).collect();
        for (n, share) in [(1, 0.35), (2, 0.35), (3, 0.2), (4, 0.09), (5, 0.01)] {
            assert!(near(all.iter().filter(|r| r.common.len() == n).count(), all.len(), share, 0.02), "{n}");
        }
        assert!(all.iter().all(|r| r.common.iter().collect::<HashSet<_>>().len() == r.common.len()));
        let ex = all.iter().filter(|r| t.hero_rarity(501, Some(r)) == 5).count();
        assert!(near(ex, all.len(), 0.1, 0.02), "{ex}");
        assert!((0..5000).all(|_| t.hero_rarity(501, t.recruit(501, false).as_ref()) == 1));
        assert_eq!(t.recruit(2, true), None);
    }

    #[test]
    fn the_start_dash_has_heroes_only() {
        let t = gacha_tables();
        let all: Vec<_> = (0..2000).flat_map(|_| t.search_dash().unwrap()).collect();
        assert!(all.iter().all(|f| !f.weapon && t.dash.heroes.contains(&f.id)));
        assert!(near(all.iter().filter(|f| t.rarity(f) == 5).count(), all.len(), 0.08, 0.02));
    }

    #[test]
    fn a_boost_brings_more_ex_results_and_keeps_the_pools() {
        let t = gacha_tables();
        let ex = |boost| {
            let (mut pity, owned) = (Pity::default(), HashSet::new());
            let all = (0..4000).flat_map(|_| t.search(&t.banners[&1], &mut pity, &owned, NOW, boost).unwrap());
            all.filter(|f| f.recruit.is_none() && t.rarity(f) == 5).count()
        };
        let (plain, triple) = (ex(1), ex(3));
        assert!(triple > plain * 5 / 4, "{plain} {triple}");
        assert_eq!(ex(u32::MAX), 20_000, "never more than certain");
    }
}

//! Levels, costs and limits of heroes and their gear. `Code-Generator/build_growth_tables.py` writes the file.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Deserialize;

use crate::random;
use crate::table::{Table, COSTUME_IDS};

pub type Ingredients = Vec<(i32, i32)>;

#[derive(Deserialize)]
pub struct GrowthTables {
    hero_exp: Vec<i32>,
    weapon_exp: Vec<[i64; 6]>,
    stigma_exp: Vec<[i64; 6]>,
    heroes: HashMap<i32, HeroGrowth>,
    pub classes: HashMap<u16, ClassRow>,
    /// Gold and items for each level up, starting with the one from level 1.
    skills: HashMap<i32, Vec<(i32, Ingredients)>>,
    pub skill_books: HashMap<i32, i32>,
    /// What the protagonist starts with.
    pub start_skills: Vec<i32>,
    /// Skills for the slots of a party: the tree of a passive one, and whether it is a normal attack.
    pub party_skills: HashMap<i32, (Option<u8>, bool)>,
    pub hero_exp_items: HashMap<i32, i32>,
    /// Experience and the weapon levels it works for.
    pub weapon_exp_items: HashMap<i32, (i64, u8, u8)>,
    pub stigma_exp_items: HashMap<i32, i64>,
    /// Weapon grade and the level it jumps to.
    pub weapon_tickets: HashMap<i32, (usize, u8)>,
    pub trait_point_items: HashMap<i32, i32>,
    /// Class of the hero whose shard it is.
    pub shard_classes: HashMap<i32, u16>,
    /// Item and amount that raise the protagonist, starting with rarity 1.
    pub protagonist_raises: Vec<(i32, i32)>,
    pub trait_delete_items: HashSet<i32>,
    pub trait_transfer_items: HashSet<i32>,
    /// Rarity and weight; weight 0 cannot be made.
    traits: HashMap<u16, (u8, u32)>,
    gear: HashMap<i32, GearRow>,
    skins: HashMap<u16, SkinRow>,
    /// Group and the items that work.
    demigods: HashMap<i32, (u8, Vec<i32>)>,
    /// Skill and level; level 0 is drawn from `dominion_levels`.
    dominions: HashMap<i32, Vec<(i32, u8)>>,
    dominion_levels: Vec<(u8, u32)>,
    /// Item and its amount for each level.
    god_roads: HashMap<u8, (i32, Vec<i32>)>,
    accessories: HashMap<u16, AccessoryRow>,
    /// Friendship that opens the massage room, the bathroom and the bedroom.
    secret_rooms: HashMap<i32, [Option<u8>; 3]>,
    /// Score that ends each level, from level 0 on. Heroes without friendship are not in it.
    friendship: HashMap<i32, Vec<u16>>,
    /// Rarity of the presents.
    gifts: HashMap<i32, usize>,
    /// Presents a hero likes and loves.
    gift_tastes: HashMap<i32, [HashSet<i32>; 2]>,
    /// The weapon made for a hero.
    own_weapons: HashMap<i32, i32>,
    pub values: Values,
}

#[derive(Deserialize)]
pub struct HeroGrowth {
    /// Multiplies experience and skill costs. 0 for the protagonist and some helpers of the story.
    cost: i32,
    pub mercenary: bool,
    /// Item that a second copy of this hero turns into, 0 = none.
    pub shard: i32,
    pub accessories: bool,
    /// Fate, tribe, class and friendship; 0 = none.
    pub traits: Vec<u16>,
    /// Number of classes the hero starts with.
    pub start: usize,
    pub steps: Vec<ClassStep>,
}

impl HeroGrowth {
    /// What the hero costs in a party; the protagonist is free.
    pub fn cost(&self) -> i32 {
        self.cost
    }

    /// The protagonist pays the plain price and needs the plain experience although the table says 0.
    pub fn skill_factor(&self) -> i32 {
        self.cost.max(1)
    }
}

#[derive(Deserialize)]
pub struct ClassStep {
    /// Usually one; the player chooses when there are more.
    pub classes: Vec<u16>,
    pub lv: u8,
    pub rarity: u8,
    pub gold: i64,
    /// Skills and the level each must have.
    pub skills: Vec<(i32, u8)>,
}

#[derive(Deserialize)]
pub struct ClassRow {
    pub skills: Vec<i32>,
    /// `GearRow::sub` of the weapons this class carries.
    pub weapon: u8,
}

#[derive(Deserialize)]
pub struct GearRow {
    /// 1 to 4 = place of a stigma, 10 and above = kind of weapon.
    pub sub: u8,
    pub grade: usize,
    pub max_lv: u8,
    pub skill: bool,
    pub parts: Ingredients,
}

impl GearRow {
    pub fn is_weapon(&self) -> bool {
        self.sub >= 10
    }
}

/// Hero, item that unlocks it (0 = free), whether the body size can change, friendship for the present.
#[derive(Deserialize)]
pub struct SkinRow(pub i32, pub i32, pub bool, pub u16);

#[derive(Deserialize)]
pub struct AccessoryRow {
    pub cost: i32,
    pub bones: Vec<u8>,
    /// Smallest and largest x, y, z.
    pub position: [[i32; 3]; 2],
    pub scale: [[i32; 3]; 2],
}

#[derive(Deserialize)]
pub struct Values {
    pub max_hero_level: u8,
    pub max_weapon_skill: u8,
    pub reroll_item: i32,
    pub weapon_exp_gold: i64,
    pub stigma_exp_gold: i64,
    pub max_disassemble: usize,
    pub max_retire: usize,
    /// Pays for a weapon skin slot instead of crystals.
    pub skin_slot_ticket: i32,
    pub skin_slot_price: i32,
    pub oil_item: i32,
    pub trait_point_max: i32,
    /// Different items the client lets in the bag, and how many each expansion adds.
    pub item_space: usize,
    pub item_space_step: usize,
    pub gear_expand_price: i32,
    pub gear_expand_max: u8,
    pub hero_expand_price: i32,
    pub hero_expand_max: u8,
    /// To reach rarity 2, 3, ...
    pub rarity_points: Vec<i32>,
    /// Shard of the same hero, of the same class, of anyone else.
    pub shard_points: [i32; 3],
    /// Shards for a mercenary of rarity 1, 2, ...
    pub retire_shards: Vec<i32>,
    /// Points for a trait of rarity 1, 2, ...
    pub trait_give: Vec<i32>,
    pub trait_cost: Vec<i32>,
    /// For a present of rarity 1, 2, ...
    gift_points: Vec<i64>,
    /// On top for a liked and for a loved present.
    gift_extra: [i64; 2],
    weapon_recovery_exp: [i64; 6],
    weapon_recovery_item: [i32; 6],
    stigma_recovery_item: [i32; 3],
}

pub fn growth_tables() -> &'static GrowthTables {
    static TABLES: Table<GrowthTables> = Table::new("growth", include_str!("../data/growth_tables.json"));
    TABLES.get()
}

impl GrowthTables {
    pub fn hero(&self, hero_table_id: i32) -> Option<&HeroGrowth> {
        self.heroes.get(&hero_table_id)
    }

    /// Any weapon of a kind.
    #[cfg(test)]
    pub fn weapon_for(&self, sub: u8) -> i32 {
        *self.gear.iter().filter(|(_, g)| g.sub == sub && g.max_lv == 60).map(|(id, _)| id).min().unwrap()
    }

    pub fn gear(&self, table_id: i32) -> Option<&GearRow> {
        self.gear.get(&table_id)
    }

    pub fn skin(&self, skin_table_id: u16) -> Option<&SkinRow> {
        self.skins.get(&skin_table_id)
    }

    /// Whether a mod brings a costume.
    pub fn has_mod_skins(&self) -> bool {
        self.skins.keys().any(|id| COSTUME_IDS.contains(&(*id).into()))
    }

    /// The costumes of mods that need no item, and the heroes they belong to.
    pub fn free_mod_skins(&self) -> Vec<(u16, i32)> {
        let of_mod = |id: &u16| COSTUME_IDS.contains(&(*id).into());
        let mut found: Vec<_> =
            self.skins.iter().filter(|(id, s)| of_mod(id) && s.1 == 0).map(|(id, s)| (*id, s.0)).collect();
        found.sort_unstable();
        found
    }

    /// The skins an item unlocks.
    pub fn skins_of(&self, item_id: i32) -> Vec<(u16, &SkinRow)> {
        let mut found: Vec<_> =
            self.skins.iter().filter(|(_, s)| s.1 == item_id && item_id > 0).map(|(id, s)| (*id, s)).collect();
        found.sort_by_key(|(id, _)| *id);
        found
    }

    pub fn accessory(&self, table_id: u16) -> Option<&AccessoryRow> {
        self.accessories.get(&table_id)
    }

    /// Which of massage room, bathroom and bedroom the hero opens at this friendship.
    pub fn secret_rooms(&self, hero_table_id: i32, friendship: u8) -> [bool; 3] {
        let levels = self.secret_rooms.get(&hero_table_id).copied().unwrap_or_default();
        levels.map(|level| level.is_some_and(|level| friendship >= level))
    }

    /// Highest friendship of the hero, 0 without any.
    pub fn max_friendship(&self, hero_table_id: i32) -> u8 {
        self.friendship.get(&hero_table_id).map_or(0, |ends| ends.len() as u8 - 1)
    }

    /// Overall maximum friendship score across all levels (0 for heroes without friendship).
    /// Matches `GameHero._maxFriendshipPoint` in the 1.61.1 client (`FriendshipLevelTable[max_lv - 1].MaxPoint`).
    pub fn max_friendship_score(&self, hero_table_id: i32) -> u16 {
        self.friendship.get(&hero_table_id).and_then(|ends| ends.last()).copied().unwrap_or(0)
    }

    /// Smallest and largest score at a level of friendship.
    pub fn friendship_scores(&self, hero_table_id: i32, lv: u8) -> (u16, u16) {
        let ends = self.friendship.get(&hero_table_id).map_or(&[][..], Vec::as_slice);
        let end = |lv: usize| ends.get(lv).or(ends.last()).copied().unwrap_or(0);
        (usize::from(lv).checked_sub(1).map_or(0, end), end(lv.into()))
    }

    /// For a present of rarity 1, 2, ..., and on top for a liked and for a loved one.
    pub fn gift_points(&self) -> (&[i64], [i64; 2]) {
        (&self.values.gift_points, self.values.gift_extra)
    }

    /// What a present is worth to the hero, by the same formula as the preview of the client. `None` if it is none.
    pub fn gift_value(&self, hero_table_id: i32, item_id: i32) -> Option<i64> {
        let value = *self.values.gift_points.get(self.gifts.get(&item_id)?.checked_sub(1)?)?;
        let Some([liked, loved]) = self.gift_tastes.get(&hero_table_id) else { return Some(value) };
        let [like, love] = self.values.gift_extra;
        let extra = if loved.contains(&item_id) { love } else { like * i64::from(liked.contains(&item_id)) };
        Some(value + extra)
    }

    pub fn own_weapon(&self, hero_table_id: i32) -> Option<i32> {
        self.own_weapons.get(&hero_table_id).copied()
    }

    /// The skills a demigod can have, with their highest level. Empty for heroes who cannot become one.
    pub fn dominions(&self, hero_table_id: i32) -> BTreeMap<i32, u8> {
        let drawn = self.dominion_levels.iter().filter(|l| l.1 > 0).map(|l| l.0).max().unwrap_or(0);
        let items = self.demigod(hero_table_id).map_or(&[][..], |d| &d.1);
        let mut found = BTreeMap::new();
        for &(skill, lv) in items.iter().filter_map(|id| self.dominions.get(id)).flatten() {
            let best = found.entry(skill).or_insert(0);
            *best = (*best).max(if lv > 0 { lv } else { drawn });
        }
        found
    }

    /// Whether any item gives this skill to a demigod.
    pub fn is_dominion(&self, skill: i32) -> bool {
        self.dominions.values().flatten().any(|d| d.0 == skill)
    }

    /// Traits that can be made, so also the ones that can be chosen.
    pub fn is_common_trait(&self, trait_id: u16) -> bool {
        self.traits.get(&trait_id).is_some_and(|t| t.1 > 0)
    }

    pub fn demigod(&self, hero_table_id: i32) -> Option<&(u8, Vec<i32>)> {
        self.demigods.get(&hero_table_id)
    }

    pub fn god_road(&self, kind: u8) -> Option<&(i32, Vec<i32>)> {
        self.god_roads.get(&kind)
    }

    /// Total experience a hero needs for a level.
    pub fn exp_for(&self, hero: &HeroGrowth, lv: u8) -> i32 {
        let index = usize::from(lv.max(1) - 1).min(self.hero_exp.len() - 1);
        self.hero_exp[index].saturating_mul(hero.skill_factor())
    }

    /// Highest level that `exp` pays for.
    pub fn level_at(&self, hero: &HeroGrowth, exp: i32) -> u8 {
        (1..=self.values.max_hero_level).rev().find(|lv| self.exp_for(hero, *lv) <= exp).unwrap_or(1)
    }

    /// 1 for what has no skill that can be raised.
    pub fn max_skill_of_weapon(&self, id: i32) -> u8 {
        self.gear(id).filter(|g| g.skill).map_or(1, |_| self.values.max_weapon_skill)
    }

    /// The highest level of a skill.
    pub fn max_skill_level(&self, skill_id: i32) -> u8 {
        self.skills.get(&skill_id).map_or(1, |costs| costs.len() as u8 + 1)
    }

    /// Gold and items for the step from `lv` to the next level.
    pub fn skill_cost(&self, skill_id: i32, lv: u8) -> Option<&(i32, Ingredients)> {
        self.skills.get(&skill_id)?.get(usize::from(lv.checked_sub(1)?))
    }

    /// Experience from `lv` to the next level of this weapon or stigma, 0 at the end.
    fn gear_step(&self, gear: &GearRow, lv: u8) -> i64 {
        let table = if gear.is_weapon() { &self.weapon_exp } else { &self.stigma_exp };
        let row = usize::from(lv).checked_sub(1).and_then(|i| table.get(i));
        row.and_then(|r| r.get(gear.grade.checked_sub(1)?)).copied().unwrap_or(0)
    }

    /// Experience that is missing from this point to the start of level `max`.
    pub fn gear_need(&self, gear: &GearRow, lv: u8, exp: u16, max: u8) -> i64 {
        ((lv..max).map(|l| self.gear_step(gear, l)).sum::<i64>() - i64::from(exp)).max(0)
    }

    /// Adds experience, but not beyond the start of level `max`. Returns the new level and the rest.
    pub fn raise_gear(&self, gear: &GearRow, mut lv: u8, exp: i64, max: u8) -> (u8, u16) {
        let mut rest = exp;
        while lv < max {
            let step = self.gear_step(gear, lv);
            if step <= 0 || rest < step {
                return (lv, u16::try_from(rest).unwrap_or(u16::MAX));
            }
            rest -= step;
            lv += 1;
        }
        (lv, 0)
    }

    /// What is left when a weapon or stigma is taken apart, by the same formula as the preview of the client.
    pub fn disassemble(&self, gear: &GearRow, lv: u8, exp: u16) -> Ingredients {
        let values = &self.values;
        let mut parts = gear.parts.clone();
        let steps = (1..lv).map(|l| (l, self.gear_step(gear, l)));
        if gear.is_weapon() {
            for (l, spent) in steps.chain([(lv, i64::from(exp))]) {
                let tier = usize::from(l / 10).min(5);
                parts.push((values.weapon_recovery_item[tier], (spent / values.weapon_recovery_exp[tier]) as i32));
            }
        } else {
            let spent = steps.map(|(_, spent)| spent).sum::<i64>() + i64::from(exp);
            let mut rest = (spent as f32 * 0.7) as i32;
            for (item, size) in values.stigma_recovery_item.into_iter().zip([1000, 500, 100]) {
                parts.push((item, rest / size));
                rest %= size;
            }
        }
        parts.retain(|(_, count)| *count > 0);
        parts
    }

    /// Rarity of a common trait. Only these can be moved, deleted and stored.
    pub fn trait_rarity(&self, trait_id: u16) -> Option<u8> {
        self.traits.get(&trait_id).map(|t| t.0)
    }

    /// Traits of a rarity that can be made, and their weights.
    pub fn trait_pool(&self, rarity: u8) -> Vec<(u16, u32)> {
        let mut pool: Vec<_> =
            self.traits.iter().filter(|(_, t)| t.0 == rarity && t.1 > 0).map(|(id, t)| (*id, t.1)).collect();
        pool.sort();
        pool
    }

    /// Skill and level that an item gives to a demigod.
    pub fn roll_dominion(&self, item_id: i32) -> Option<(i32, u8)> {
        let choices = self.dominions.get(&item_id)?;
        let (skill, lv) = *choices.get(random::below(choices.len() as u64) as usize)?;
        if lv > 0 {
            return Some((skill, lv));
        }
        let drawn = random::weighted(self.dominion_levels.iter().map(|l| l.1))?;
        Some((skill, self.dominion_levels[drawn].0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_tables::{tables, PROTAGONIST};
    use crate::item_tables::item_tables;

    #[test]
    fn every_reference_of_the_tables_exists() {
        let t = growth_tables();
        let item = |id: i32| assert!(tables().item_name(id).is_some(), "item {id}");
        for (id, h) in &t.heroes {
            assert!(tables().hero(*id).is_some() && (1..=3).contains(&h.start) && h.start <= h.steps.len(), "{id}");
            assert_eq!(h.traits.len(), 4);
            assert!(h.shard == 0 || t.shard_classes.contains_key(&h.shard), "shard of {id}");
            assert!(h.steps.iter().flat_map(|s| &s.classes).all(|c| t.classes.contains_key(c)), "{id}");
        }
        for (id, costs) in &t.skills {
            costs.iter().flat_map(|(_, items)| items).for_each(|(id, _)| item(*id));
            assert!(costs.iter().all(|(gold, items)| *gold > 0 && !items.is_empty()), "a level of {id} is free");
        }
        assert!(t.skill_books.values().all(|s| t.skills.contains_key(s)));
        for g in t.gear.values() {
            g.parts.iter().for_each(|(id, _)| item(*id));
            assert!((1..=6).contains(&g.grade) && g.max_lv >= 1);
        }
        for (_, items) in t.demigods.values() {
            assert!(items.iter().all(|i| t.roll_dominion(*i).is_some_and(|(_, lv)| (1..=5).contains(&lv))));
        }
        assert!((1..=7).all(|rarity| !t.trait_pool(rarity).is_empty()));
        assert!(t.gear.keys().all(|id| item_tables().is_equipment(*id)));
    }

    #[test]
    fn hero_levels_grow_with_the_cost_of_the_hero() {
        let t = growth_tables();
        let (two, main) = (t.hero(2).unwrap(), t.hero(PROTAGONIST).unwrap());
        assert_eq!((t.exp_for(two, 1), t.exp_for(two, 2)), (0, 200 * 6));
        assert_eq!((t.level_at(two, 1199), t.level_at(two, 1200), t.level_at(two, i32::MAX)), (1, 2, 60));
        assert_eq!((main.skill_factor(), t.exp_for(main, 30)), (1, 158_000));
    }

    #[test]
    fn secret_rooms_open_at_the_friendship_of_each_hero() {
        let levels = |hero| [0, 1, 2].map(|room| (0..=5).find(|lv| growth_tables().secret_rooms(hero, *lv)[room]));
        assert_eq!(levels(10), [Some(2), Some(4), Some(5)]);
        assert_eq!(levels(30), [Some(3), Some(4), Some(5)]);
        assert_eq!(levels(7), [Some(1), Some(3), Some(4)]);
        assert_eq!(levels(21), [Some(4), Some(3), Some(5)]);
        assert_eq!(levels(70), [Some(2), Some(3), Some(5)]);
        assert_eq!((levels(2), levels(9999)), ([None; 3], [None; 3]));
    }

    #[test]
    fn gear_stops_at_its_limit_and_keeps_the_rest_below_it() {
        let t = growth_tables();
        // Grade 1 weapon steps: 300, 500, ...
        let sword = t.gear.values().find(|g| g.is_weapon() && g.grade == 1 && g.max_lv == 60).unwrap();
        assert_eq!(t.raise_gear(sword, 1, 299, 10), (1, 299));
        assert_eq!(t.raise_gear(sword, 1, 850, 10), (3, 50));
        assert_eq!(t.raise_gear(sword, 1, 1_000_000, 10), (10, 0));
        assert_eq!(t.raise_gear(sword, 60, 5, 60), (60, 0));
        for g in t.gear.values() {
            assert!(
                (1..g.max_lv).all(|lv| (1..=65_535).contains(&t.gear_step(g, lv))),
                "rest must fit into the answer"
            );
        }
    }

    #[test]
    fn taking_gear_apart_returns_part_of_the_experience() {
        let t = growth_tables();
        let grade = |weapon, grade, max| {
            t.gear.values().find(|g| g.is_weapon() == weapon && g.grade == grade && g.max_lv == max).unwrap()
        };
        assert_eq!(t.disassemble(grade(true, 1, 60), 1, 0), [(240, 1)]);
        // Steps of 300 and 500 are below 714 each, the rest of 1500 gives two.
        assert_eq!(t.disassemble(grade(true, 1, 60), 3, 1500), [(240, 1), (240, 2)]);
        // 10 + 15 + ... for 19 levels, then 70 percent.
        let stigma = grade(false, 5, 25);
        let spent: i64 = (1..20).map(|lv| t.gear_step(stigma, lv)).sum::<i64>() + 400;
        let back = (spent as f32 * 0.7) as i32;
        let expected = [(244, 2), (246, back / 1000), (244, back % 1000 / 500), (241, back % 500 / 100)];
        let expected: Vec<_> = expected.into_iter().filter(|(_, n)| *n > 0).collect();
        assert_eq!(t.disassemble(stigma, 20, 400), expected);
    }
}

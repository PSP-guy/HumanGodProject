//! Growth of heroes: experience, rarity, classes, skills, demigods, the god road and the size of the bags.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};

use crate::dto::{ChangedItemData, HeroData, HeroSkillData, ResultWealthData};
use crate::game_error::GameError;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::{growth_tables, ClassStep};
use crate::storage::goals::{count, Deed};
use crate::storage::hero_ops::load_hero;
use crate::storage::item_ops::item_id;
use crate::storage::ledger::{self, Changes, Good};
use crate::storage::{byte, NormalizedStore};

/// A hero must have this rarity to become a demigod.
pub const DEMIGOD_RARITY: u8 = 5;
/// The god road that opens the others. It is never reset and has its own item.
const FIRST_GOD_ROAD: u8 = 3;
pub(super) const GOD_ROADS: std::ops::RangeInclusive<u8> = 1..=5;

/// Item indices and amounts from the client, as item ids. Repeated lines are added up.
pub(super) fn offered(tx: &Transaction, uid: i64, items: &[(i64, i32)]) -> Result<BTreeMap<i32, i32>> {
    let mut found = BTreeMap::new();
    for &(idx, count) in items {
        let slot: &mut i32 = found.entry(item_id(tx, uid, idx)?).or_default();
        *slot = slot.checked_add(count).filter(|_| count > 0).ok_or(GameError::InvalidValues)?;
    }
    if found.is_empty() {
        return Err(GameError::InvalidValues.into());
    }
    Ok(found)
}

/// How many of an item worth `value` are needed to fill `need`, at most `count`.
pub(super) fn enough(need: i64, value: i64, count: i32) -> i32 {
    if value <= 0 {
        return 0;
    }
    ((need.max(0) + value - 1) / value).min(count.into()) as i32
}

fn is_protagonist(hero: &HeroData) -> bool {
    hero.hero_table_id == PROTAGONIST
}

fn skill_level(hero: &HeroData, skill_id: i32) -> Option<u8> {
    let mut skills = hero.hero_skill_datas.iter().flatten().flatten();
    skills.find(|s| s.skill_table_id == skill_id).map(|s| s.skill_lv)
}

pub(super) fn save_skill(tx: &Transaction, hero_idx: i64, skill_id: i32, lv: u8) -> Result<()> {
    tx.execute(
        "INSERT INTO hero_skills (hero_idx, skill_id, lv) VALUES (?1, ?2, ?3)
         ON CONFLICT(hero_idx, skill_id) DO UPDATE SET lv = excluded.lv",
        params![hero_idx, skill_id, lv],
    )?;
    Ok(())
}

pub(super) fn save_rarity(tx: &Transaction, hero_idx: i64, rarity: u8) -> Result<()> {
    tx.execute("UPDATE heroes SET rarity_level = ?1 WHERE hero_idx = ?2", params![rarity, hero_idx])?;
    Ok(())
}

/// Why the hero cannot have the class of this step.
pub(super) fn class_refusal(hero: &HeroData, step: &ClassStep) -> Option<GameError> {
    if hero.lv < step.lv {
        return Some(GameError::HeroLevelTooLow);
    }
    if hero.rarity_level < step.rarity {
        return Some(GameError::HeroRarityTooLow);
    }
    let lacks = step.skills.iter().any(|(id, lv)| skill_level(hero, *id).unwrap_or(0) < *lv);
    lacks.then_some(GameError::ClassNeedsSkill)
}

/// Puts the hero into the class it reaches with this step.
pub(super) fn save_class(tx: &Transaction, hero_idx: i64, step: usize, class: u16) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO hero_classes (hero_idx, step, class_id) VALUES (?1, ?2, ?3)",
        params![hero_idx, step as i64, class],
    )?;
    tx.execute("UPDATE heroes SET class_grade = ?1 WHERE hero_idx = ?2", params![step as i64 + 1, hero_idx])?;
    Ok(())
}

/// A rolled demigod skill that waits for the decision of the player: hero, skill and level.
/// It is void when the hero is gone.
fn pending_demigod_skill(tx: &Transaction, uid: i64) -> Result<Option<(i64, i32, u8)>> {
    let found = tx.query_row(
        "SELECT new_demigod_hero, new_demigod_skill, new_demigod_skill_lv,
                EXISTS (SELECT 1 FROM heroes h WHERE h.uid = a.uid AND h.hero_idx = new_demigod_hero)
         FROM accounts a WHERE uid = ?1",
        [uid],
        |r| Ok(r.get::<_, bool>(3)?.then_some((r.get(0)?, r.get(1)?, byte(r, 2)?))),
    )?;
    Ok(found)
}

pub(super) fn save_demigod(tx: &Transaction, hero_idx: i64, group: u8, skill: i32, lv: u8) -> Result<()> {
    tx.execute(
        "UPDATE heroes SET demigod_group = ?1, demigod_skill = ?2, demigod_skill_lv = ?3 WHERE hero_idx = ?4",
        params![group, skill, lv, hero_idx],
    )?;
    Ok(())
}

/// Pays one demigod item of the hero and draws its skill.
fn roll_demigod(tx: &Transaction, uid: i64, hero: &HeroData, item_idx: i64) -> Result<(ChangedItemData, i32, u8)> {
    let (_, items) = growth_tables().demigod(hero.hero_table_id).ok_or(GameError::WrongDemiGod)?;
    let id = item_id(tx, uid, item_idx)?;
    let (skill, lv) = Some(id)
        .filter(|id| items.contains(id))
        .and_then(|id| growth_tables().roll_dominion(id))
        .ok_or(GameError::WrongDemiGodItem)?;
    let paid = ledger::consume(tx, uid, &[Good::Item { id, count: 1 }])?.items.remove(0);
    Ok((paid, skill, lv))
}

pub(super) fn god_road_levels(conn: &Connection, uid: i64) -> Result<[u8; 5]> {
    let sql = "SELECT god_road1, god_road2, god_road3, god_road4, god_road5 FROM accounts WHERE uid = ?1";
    let mut levels = [0; 5];
    conn.query_row(sql, [uid], |r| {
        for (i, level) in levels.iter_mut().enumerate() {
            *level = byte(r, i)?;
        }
        Ok(())
    })?;
    Ok(levels)
}

pub(super) fn save_god_road(tx: &Transaction, uid: i64, kind: u8, level: u8) -> Result<()> {
    tx.execute(&format!("UPDATE accounts SET god_road{kind} = ?1 WHERE uid = ?2"), params![level, uid])?;
    Ok(())
}

impl NormalizedStore {
    /// Turns items into experience, up to the level of the protagonist. Items beyond that stay in the bag.
    pub fn use_exp_items(&self, account_id: &str, hero_idx: i64, items: &[(i64, i32)]) -> Result<(HeroData, Changes)> {
        self.change(account_id, |tx, uid| {
            let tables = growth_tables();
            let hero = load_hero(tx, uid, hero_idx)?;
            if is_protagonist(&hero) {
                return Err(GameError::ProtagonistExp.into());
            }
            let growth = tables.hero(hero.hero_table_id).ok_or(GameError::UnknownHeroId)?;
            let leader: u8 = tx.query_row(
                "SELECT lv FROM heroes WHERE uid = ?1 AND hero_table_id = ?2",
                params![uid, PROTAGONIST],
                |r| byte(r, 0),
            )?;
            let goal = tables.exp_for(growth, leader.min(tables.values.max_hero_level));
            let mut exp = i64::from(hero.exp);
            let mut used = Vec::new();
            for (id, count) in offered(tx, uid, items)? {
                let value = i64::from(*tables.hero_exp_items.get(&id).ok_or(GameError::WrongItemKind)?);
                let count = enough(i64::from(goal) - exp, value, count);
                if count > 0 {
                    exp += value * i64::from(count);
                    used.push(Good::Item { id, count });
                }
            }
            if used.is_empty() {
                return Err(GameError::FullExp.into());
            }
            let exp = exp.min(goal.into()) as i32;
            let changes = ledger::consume(tx, uid, &used)?;
            let lv = tables.level_at(growth, exp).max(hero.lv);
            tx.execute("UPDATE heroes SET lv = ?1, exp = ?2 WHERE hero_idx = ?3", params![lv, exp, hero_idx])?;
            count(tx, uid, Deed::RaiseHero, (lv - hero.lv).into())?;
            Ok((load_hero(tx, uid, hero_idx)?, changes))
        })
    }

    /// The player picks the shards, so a set with a superfluous one is refused.
    /// The protagonist needs one fixed item instead.
    pub fn raise_rarity(&self, account_id: &str, hero_idx: i64, items: &[(i64, i32)]) -> Result<(HeroData, Changes)> {
        self.change(account_id, |tx, uid| {
            let tables = growth_tables();
            let hero = load_hero(tx, uid, hero_idx)?;
            if is_protagonist(&hero) {
                let step = usize::from(hero.rarity_level).saturating_sub(1);
                let &(id, count) = tables.protagonist_raises.get(step).ok_or(GameError::MaxRarity)?;
                if offered(tx, uid, items)? != BTreeMap::from([(id, count)]) {
                    return Err(GameError::WrongShard.into());
                }
                let changes = ledger::consume(tx, uid, &[Good::Item { id, count }])?;
                save_rarity(tx, hero_idx, hero.rarity_level + 1)?;
                return Ok((load_hero(tx, uid, hero_idx)?, changes));
            }
            let growth = tables.hero(hero.hero_table_id).ok_or(GameError::UnknownHeroId)?;
            let step = usize::from(hero.rarity_level).saturating_sub(1);
            let need = i64::from(*tables.values.rarity_points.get(step).ok_or(GameError::MaxRarity)?);
            let class = growth.steps[0].classes[0];
            let [same_hero, same_class, other] = tables.values.shard_points;
            let (mut sum, mut smallest, mut used) = (0, i64::MAX, Vec::new());
            for (id, count) in offered(tx, uid, items)? {
                let shard_class = *tables.shard_classes.get(&id).ok_or(GameError::WrongShard)?;
                let points = i64::from(match shard_class {
                    _ if id == growth.shard => same_hero,
                    c if c == class => same_class,
                    _ => other,
                });
                sum += points * i64::from(count);
                smallest = smallest.min(points);
                used.push(Good::Item { id, count });
            }
            if sum < need {
                return Err(GameError::NotEnoughShards.into());
            }
            if sum - smallest >= need {
                return Err(GameError::TooManyShards.into());
            }
            let changes = ledger::consume(tx, uid, &used)?;
            save_rarity(tx, hero_idx, hero.rarity_level + 1)?;
            Ok((load_hero(tx, uid, hero_idx)?, changes))
        })
    }

    /// `class` is the choice of the player; 0 is enough when there is only one.
    pub fn advance_class(&self, account_id: &str, hero_idx: i64, class: u16) -> Result<(HeroData, Changes)> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            if is_protagonist(&hero) {
                return Err(GameError::ProtagonistClass.into());
            }
            let growth = growth_tables().hero(hero.hero_table_id).ok_or(GameError::UnknownHeroId)?;
            let step_idx = usize::try_from(hero.class_grade)?;
            let step = growth.steps.get(step_idx).ok_or(GameError::LastClass)?;
            let class = match (class, step.classes.as_slice()) {
                (0, [only]) => *only,
                (class, choices) if choices.contains(&class) => class,
                _ => return Err(GameError::WrongClass.into()),
            };
            if let Some(refusal) = class_refusal(&hero, step) {
                return Err(refusal.into());
            }
            let changes = ledger::consume(tx, uid, &[Good::Gold(step.gold)])?;
            save_class(tx, hero_idx, step_idx, class)?;
            Ok((load_hero(tx, uid, hero_idx)?, changes))
        })
    }

    /// Raises a skill to `lv`, which must be the next level. The price comes from the table, not from the client.
    pub fn level_up_skill(&self, account_id: &str, hero_idx: i64, skill_id: i32, lv: u8) -> Result<Changes> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            let factor = growth_tables().hero(hero.hero_table_id).ok_or(GameError::UnknownHeroId)?.skill_factor();
            let now = skill_level(&hero, skill_id).ok_or(GameError::SkillUnknown)?;
            let cost = growth_tables().skill_cost(skill_id, now).filter(|_| lv == now + 1);
            let (gold, items) = cost.ok_or(GameError::WrongSkillLevel)?;
            let mut price = vec![Good::Gold(i64::from(*gold) * i64::from(factor))];
            price.extend(items.iter().map(|&(id, count)| Good::Item { id, count: count * factor }));
            let changes = ledger::consume(tx, uid, &price)?;
            save_skill(tx, hero_idx, skill_id, lv)?;
            count(tx, uid, Deed::RaiseSkill, 1)?;
            Ok(changes)
        })
    }

    /// Skill books teach the protagonist only.
    pub fn use_skill_book(
        &self,
        account_id: &str,
        hero_idx: i64,
        item_idx: i64,
    ) -> Result<(ChangedItemData, HeroSkillData)> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            let id = item_id(tx, uid, item_idx)?;
            let skill_table_id = *growth_tables().skill_books.get(&id).ok_or(GameError::WrongItemKind)?;
            if !is_protagonist(&hero) {
                return Err(GameError::CannotLearnSkill.into());
            }
            if skill_level(&hero, skill_table_id).is_some() {
                return Err(GameError::SkillKnown.into());
            }
            let paid = ledger::consume(tx, uid, &[Good::Item { id, count: 1 }])?.items.remove(0);
            save_skill(tx, hero_idx, skill_table_id, 1)?;
            Ok((paid, HeroSkillData { skill_table_id, skill_lv: 1 }))
        })
    }

    /// Makes the hero a demigod and returns the skill that came with it.
    pub fn become_demigod(
        &self,
        account_id: &str,
        hero_idx: i64,
        group: u8,
        item_idx: i64,
    ) -> Result<(ChangedItemData, i32, u8)> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            if growth_tables().demigod(hero.hero_table_id).is_none_or(|(g, _)| *g != group) {
                return Err(GameError::WrongDemiGod.into());
            }
            if hero.hero_demi_god_data.iter().flatten().flatten().any(|d| d.demi_god_group_id == group) {
                return Err(GameError::SameDemiGod.into());
            }
            if hero.rarity_level < DEMIGOD_RARITY {
                return Err(GameError::HeroRarityTooLow.into());
            }
            let rolled = roll_demigod(tx, uid, &hero, item_idx)?;
            save_demigod(tx, hero_idx, group, rolled.1, rolled.2)?;
            Ok(rolled)
        })
    }

    /// Draws another demigod skill. The hero keeps the old one until the player decides.
    pub fn reroll_demigod(&self, account_id: &str, hero_idx: i64, item_idx: i64) -> Result<(ChangedItemData, i32, u8)> {
        self.change(account_id, |tx, uid| {
            let hero = load_hero(tx, uid, hero_idx)?;
            if hero.hero_demi_god_data.iter().flatten().next().is_none() {
                return Err(GameError::NoDemiGod.into());
            }
            if pending_demigod_skill(tx, uid)?.is_some() {
                return Err(GameError::DemiGodSkillPending.into());
            }
            let rolled = roll_demigod(tx, uid, &hero, item_idx)?;
            tx.execute(
                "UPDATE accounts SET new_demigod_hero = ?1, new_demigod_skill = ?2, new_demigod_skill_lv = ?3 WHERE uid = ?4",
                params![hero_idx, rolled.1, rolled.2, uid],
            )?;
            Ok(rolled)
        })
    }

    /// Takes or drops the drawn skill and returns the one the hero has afterwards.
    pub fn decide_demigod(&self, account_id: &str, hero_idx: i64, offer: (i32, u8), take: bool) -> Result<(i32, u8)> {
        self.change(account_id, |tx, uid| {
            let (hero, skill, lv) = pending_demigod_skill(tx, uid)?.ok_or(GameError::NoDemiGodSkill)?;
            // Someone who drops it may name the old skill instead.
            if hero != hero_idx || (take && offer != (skill, lv)) {
                return Err(GameError::OtherDemiGodSkill.into());
            }
            if take {
                tx.execute(
                    "UPDATE heroes SET demigod_skill = ?1, demigod_skill_lv = ?2 WHERE hero_idx = ?3",
                    params![skill, lv, hero_idx],
                )?;
            }
            tx.execute(
                "UPDATE accounts SET new_demigod_hero = 0, new_demigod_skill = 0, new_demigod_skill_lv = 0 WHERE uid = ?1",
                [uid],
            )?;
            let sql = "SELECT demigod_skill, demigod_skill_lv FROM heroes WHERE hero_idx = ?1";
            Ok(tx.query_row(sql, [hero_idx], |r| Ok((r.get(0)?, byte(r, 1)?)))?)
        })
    }

    /// Raises one god road to `level`, which must be the next one.
    pub fn raise_god_road(&self, account_id: &str, kind: u8, level: u8, item_idx: i64) -> Result<ChangedItemData> {
        self.change(account_id, |tx, uid| {
            let (item, costs) = growth_tables().god_road(kind).ok_or(GameError::UnknownGodRoad)?;
            let levels = god_road_levels(tx, uid)?;
            let now = levels.get(usize::from(kind) - 1).ok_or(GameError::UnknownGodRoad)?;
            let cost = costs.get(usize::from(*now)).filter(|_| level == now + 1);
            let count = *cost.ok_or(GameError::WrongGodRoadLevel)?;
            if level > 1 && levels.contains(&0) {
                return Err(GameError::GodRoadClosed.into());
            }
            save_god_road(tx, uid, kind, level)?;
            if count > 0 {
                if item_id(tx, uid, item_idx)? != *item {
                    return Err(GameError::WrongGodRoadItem.into());
                }
                return Ok(ledger::consume(tx, uid, &[Good::Item { id: *item, count }])?.items.remove(0));
            }
            // The client reads the item even when the level is free.
            tx.execute("INSERT OR IGNORE INTO items (uid, item_table_id) VALUES (?1, ?2)", params![uid, item])?;
            let sql = "SELECT item_idx, count FROM items WHERE uid = ?1 AND item_table_id = ?2";
            Ok(tx.query_row(sql, params![uid, item], |r| {
                Ok(ChangedItemData { item_idx: r.get(0)?, item_table_id: *item, count: r.get(1)?, changed_count: 0 })
            })?)
        })
    }

    /// Puts every god road but the first one back to level 1 and returns all that was spent on them.
    pub fn reset_god_roads(&self, account_id: &str) -> Result<ChangedItemData> {
        self.change(account_id, |tx, uid| {
            let mut refund = Vec::new();
            for (kind, level) in GOD_ROADS.zip(god_road_levels(tx, uid)?) {
                if kind == FIRST_GOD_ROAD || level <= 1 {
                    continue;
                }
                let (item, costs) = growth_tables().god_road(kind).ok_or(GameError::UnknownGodRoad)?;
                let count = costs.iter().take(level.into()).sum();
                refund.push(Good::Item { id: *item, count });
                save_god_road(tx, uid, kind, 1)?;
            }
            Ok(ledger::grant(tx, uid, &refund)?.items.pop().ok_or(GameError::GodRoadEmpty)?)
        })
    }

    /// Buys places in a bag and returns the new number of purchases.
    pub fn expand_bag(&self, account_id: &str, bag: i8, count: u8) -> Result<(ResultWealthData, u8)> {
        let values = &growth_tables().values;
        let (column, price, max) = match bag {
            2 => ("gear_expand", values.gear_expand_price, values.gear_expand_max),
            3 => ("hero_expand", values.hero_expand_price, values.hero_expand_max),
            _ => return Err(GameError::WrongBag.into()),
        };
        self.change(account_id, |tx, uid| {
            let now = tx.query_row(&format!("SELECT {column} FROM accounts WHERE uid = ?1"), [uid], |r| byte(r, 0))?;
            if count == 0 {
                return Err(GameError::InvalidValues.into());
            }
            let total = now.checked_add(count).filter(|n| *n <= max).ok_or(GameError::BagFull)?;
            let changes = ledger::consume_crystals(tx, uid, price * i32::from(count))?;
            tx.execute(&format!("UPDATE accounts SET {column} = ?1 WHERE uid = ?2"), params![total, uid])?;
            Ok((changes.wealth, total))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::*;

    fn exp_of(s: &NormalizedStore, idx: i64) -> (u8, i32) {
        let h = saved_hero(s, idx);
        (h.lv, h.exp)
    }

    #[test]
    fn heroes_follow_the_protagonist_and_waste_nothing() {
        let (_dir, s) = store();
        let h = hero(&s, 2, 1, 3);
        let (small, big) = (give(&s, 66, 100), give(&s, 69, 10));
        assert_eq!(refusal(s.use_exp_items(ACC, h, &[(small, 1)])), GameError::FullExp, "the protagonist has level 1");
        assert_eq!(refusal(s.use_exp_items(ACC, protagonist(&s), &[(small, 1)])), GameError::ProtagonistExp);
        set(&s, "UPDATE heroes SET lv = 5 WHERE hero_table_id = 1");
        let need = growth_tables().exp_for(growth_tables().hero(2).unwrap(), 5);
        for (items, code) in [
            (&[][..], GameError::InvalidValues),
            (&[(small, 0)][..], GameError::InvalidValues),
            (&[(give(&s, 67, 1), 2)][..], GameError::NotEnoughItems),
            (&[(give(&s, 911, 1), 1)][..], GameError::WrongItemKind),
        ] {
            assert_eq!(refusal(s.use_exp_items(ACC, h, items)), code, "{items:?}");
        }
        let (after, _) = s.use_exp_items(ACC, h, &[(small, 2), (small, 4)]).unwrap();
        assert_eq!((after.lv, after.exp, count_of(&s, 66)), (2, 1200, 94));
        let (after, changes) = s.use_exp_items(ACC, h, &[(big, 10)]).unwrap();
        assert_eq!((after.lv, after.exp), (5, need));
        assert_eq!(-changes.items[0].changed_count, (need - 1200 + 49_999) / 50_000);
        assert_eq!(refusal(s.use_exp_items(ACC, h, &[(small, 1)])), GameError::FullExp);
        assert_eq!(exp_of(&s, h), (5, need), "it survives a restart");
    }

    #[test]
    fn a_level_without_experience_does_not_fall() {
        let (_dir, s) = store();
        let h = hero(&s, 2, 10, 3);
        set(&s, "UPDATE heroes SET lv = 12 WHERE hero_table_id = 1");
        s.use_exp_items(ACC, h, &[(give(&s, 66, 1), 1)]).unwrap();
        assert_eq!(exp_of(&s, h), (10, growth_tables().exp_for(growth_tables().hero(2).unwrap(), 10) + 200));
    }

    #[test]
    fn rarity_takes_exactly_the_shards_it_needs() {
        let (_dir, s) = store();
        let h = hero(&s, 2, 1, 3);
        let own = give(&s, 1002, 500);
        // From 3 to 4 stars: 162 points, 9 for each shard of the same hero.
        assert_eq!(refusal(s.raise_rarity(ACC, h, &[(own, 17)])), GameError::NotEnoughShards);
        assert_eq!(refusal(s.raise_rarity(ACC, h, &[(own, 19)])), GameError::TooManyShards);
        assert_eq!(refusal(s.raise_rarity(ACC, h, &[(give(&s, 66, 1), 1)])), GameError::WrongShard);
        assert_eq!(s.raise_rarity(ACC, h, &[(own, 18)]).unwrap().0.rarity_level, 4);
        assert_eq!((saved_hero(&s, h).rarity_level, count_of(&s, 1002)), (4, 482));
        set(&s, "UPDATE heroes SET rarity_level = 11");
        assert_eq!(refusal(s.raise_rarity(ACC, h, &[(own, 81)])), GameError::MaxRarity);
    }

    #[test]
    fn the_protagonist_rises_with_god_fragments() {
        let (_dir, s) = store();
        let (main, other) = (protagonist(&s), hero(&s, 2, 1, 3));
        let (fragment, shard) = (give(&s, 904, 9), give(&s, 1002, 500));
        assert_eq!(saved_hero(&s, main).rarity_level, 1);
        for wrong in [&[(shard, 18)][..], &[(fragment, 2)][..], &[(fragment, 1), (shard, 1)][..]] {
            assert_eq!(refusal(s.raise_rarity(ACC, main, wrong)), GameError::WrongShard);
        }
        assert_eq!(refusal(s.raise_rarity(ACC, main, &[])), GameError::InvalidValues);
        assert_eq!(refusal(s.raise_rarity(ACC, other, &[(fragment, 1)])), GameError::WrongShard);
        for rarity in 2..=5 {
            assert_eq!(s.raise_rarity(ACC, main, &[(fragment, 1)]).unwrap().0.rarity_level, rarity);
        }
        // The next step takes another fragment, and there is none after it.
        assert_eq!(refusal(s.raise_rarity(ACC, main, &[(fragment, 1)])), GameError::WrongShard);
        set(&s, "UPDATE heroes SET rarity_level = 6");
        assert_eq!(refusal(s.raise_rarity(ACC, main, &[(fragment, 1)])), GameError::MaxRarity);
        assert_eq!((count_of(&s, 904), count_of(&s, 1002)), (5, 500));
    }

    #[test]
    fn classes_need_a_trained_skill_and_gold() {
        let (_dir, s) = store();
        let h = hero(&s, 2, 1, 3);
        let gem = give(&s, 911, 9999);
        assert!(gem > 0);
        let start = saved_hero(&s, h).class_grade;
        set(&s, "UPDATE accounts SET gold = 100000000");
        let growth = growth_tables().hero(2).unwrap();
        for step in &growth.steps[start as usize..] {
            assert_eq!(refusal(s.advance_class(ACC, h, 0)), GameError::ClassNeedsSkill);
            for (skill, lv) in &step.skills {
                set(&s, &format!("INSERT OR REPLACE INTO hero_skills VALUES ({h}, {skill}, {lv})"));
            }
            assert_eq!(refusal(s.advance_class(ACC, h, 999)), GameError::WrongClass);
            let (after, changes) = s.advance_class(ACC, h, step.classes[0]).unwrap();
            assert_eq!(changes.wealth.changed_gold, -step.gold);
            assert_eq!(after, saved_hero(&s, h));
        }
        assert_eq!(saved_hero(&s, h).selected_class_types, Some(vec![17, 18, 19]));
        assert_eq!(refusal(s.advance_class(ACC, h, 0)), GameError::LastClass);
        assert_eq!(refusal(s.advance_class(ACC, protagonist(&s), 0)), GameError::ProtagonistClass);
    }

    #[test]
    fn skills_rise_one_level_at_a_time() {
        let (_dir, s) = store();
        let h = hero(&s, 2, 1, 3);
        let skill = saved_hero(&s, h).hero_skill_datas.unwrap()[1].as_ref().unwrap().skill_table_id;
        assert_eq!(refusal(s.level_up_skill(ACC, h, 1, 2)), GameError::SkillUnknown);
        for lv in [0, 1, 3, 255] {
            assert_eq!(refusal(s.level_up_skill(ACC, h, skill, lv)), GameError::WrongSkillLevel);
        }
        assert_eq!(refusal(s.level_up_skill(ACC, h, skill, 2)), GameError::NotEnoughItems);
        set(&s, "UPDATE accounts SET gold = 100000000");
        for lv in 1..growth_tables().max_skill_level(skill) {
            let (gold, items) = growth_tables().skill_cost(skill, lv).unwrap();
            for (id, count) in items {
                give(&s, *id, count * 6);
            }
            let paid = s.level_up_skill(ACC, h, skill, lv + 1).unwrap();
            assert_eq!(paid.wealth.changed_gold, -6 * i64::from(*gold));
            assert!(paid.items.iter().all(|i| i.count == 0));
        }
        let top = growth_tables().max_skill_level(skill);
        assert_eq!(skill_level(&saved_hero(&s, h), skill), Some(top));
        assert_eq!(refusal(s.level_up_skill(ACC, h, skill, top + 1)), GameError::WrongSkillLevel);
    }

    #[test]
    fn books_teach_the_protagonist_once() {
        let (_dir, s) = store();
        let main = protagonist(&s);
        let known =
            growth_tables().skill_books.iter().find(|(_, skill)| skill_level(&saved_hero(&s, main), **skill).is_none());
        let (&book, &skill) = known.unwrap();
        let idx = give(&s, book, 3);
        assert_eq!(refusal(s.use_skill_book(ACC, hero(&s, 2, 1, 3), idx)), GameError::CannotLearnSkill);
        assert_eq!(refusal(s.use_skill_book(ACC, main, give(&s, 66, 1))), GameError::WrongItemKind);
        assert_eq!(s.use_skill_book(ACC, main, idx).unwrap().1.skill_table_id, skill);
        assert_eq!(refusal(s.use_skill_book(ACC, main, idx)), GameError::SkillKnown);
        assert_eq!((skill_level(&saved_hero(&s, main), skill), count_of(&s, book)), (Some(1), 2));
    }

    #[test]
    fn a_demigod_keeps_the_old_skill_until_the_player_decides() {
        let (_dir, s) = store();
        let h = hero(&s, 7, 1, 4);
        let item = give(&s, 11000, 9);
        assert_eq!(refusal(s.become_demigod(ACC, h, 1, item)), GameError::HeroRarityTooLow);
        set(&s, "UPDATE heroes SET rarity_level = 5");
        assert_eq!(refusal(s.reroll_demigod(ACC, h, item)), GameError::NoDemiGod);
        assert_eq!(refusal(s.become_demigod(ACC, h, 2, item)), GameError::WrongDemiGod);
        assert_eq!(refusal(s.become_demigod(ACC, hero(&s, 2, 1, 5), 1, item)), GameError::WrongDemiGod);
        assert_eq!(refusal(s.become_demigod(ACC, h, 1, give(&s, 66, 1))), GameError::WrongDemiGodItem);
        let (paid, skill, lv) = s.become_demigod(ACC, h, 1, item).unwrap();
        assert_eq!(paid.count, 8);
        assert_eq!(refusal(s.become_demigod(ACC, h, 1, item)), GameError::SameDemiGod);

        assert_eq!(refusal(s.decide_demigod(ACC, h, (skill, lv), true)), GameError::NoDemiGodSkill);
        let (_, new, new_lv) = s.reroll_demigod(ACC, h, item).unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.new_demigod_skill, (h, new, new_lv));
        assert_eq!(refusal(s.reroll_demigod(ACC, h, item)), GameError::DemiGodSkillPending);
        assert_eq!(refusal(s.decide_demigod(ACC, h, (1, 1), true)), GameError::OtherDemiGodSkill);
        assert_eq!(s.decide_demigod(ACC, h, (skill, lv), false).unwrap(), (skill, lv));
        let (_, new, new_lv) = s.reroll_demigod(ACC, h, item).unwrap();
        assert_eq!(s.decide_demigod(ACC, h, (new, new_lv), true).unwrap(), (new, new_lv));
        let saved = saved_hero(&s, h).hero_demi_god_data.unwrap();
        assert_eq!(saved[0].as_ref().map(|d| (d.demi_god_group_id, d.demi_god_dominion_skill_id)), Some((1, new)));
    }

    #[test]
    fn god_roads_open_together_and_give_everything_back() {
        let (_dir, s) = store();
        let (first, rest) = (give(&s, 110, 9999), give(&s, 111, 9999));
        assert_eq!(refusal(s.reset_god_roads(ACC)), GameError::GodRoadEmpty);
        for kind in [0, 6] {
            assert_eq!(refusal(s.raise_god_road(ACC, kind, 1, rest)), GameError::UnknownGodRoad);
        }
        assert_eq!(s.raise_god_road(ACC, 1, 1, 0).unwrap().changed_count, 0, "the first level is free");
        assert_eq!(refusal(s.raise_god_road(ACC, 1, 2, rest)), GameError::GodRoadClosed);
        for kind in 2..=5 {
            s.raise_god_road(ACC, kind, 1, 0).unwrap();
        }
        for level in [1, 3, 255] {
            assert_eq!(refusal(s.raise_god_road(ACC, 1, level, rest)), GameError::WrongGodRoadLevel);
        }
        assert_eq!(refusal(s.raise_god_road(ACC, 1, 2, first)), GameError::WrongGodRoadItem);
        s.raise_god_road(ACC, 1, 2, rest).unwrap();
        s.raise_god_road(ACC, 1, 3, rest).unwrap();
        s.raise_god_road(ACC, 5, 2, rest).unwrap();
        s.raise_god_road(ACC, 3, 2, first).unwrap();
        assert!(count_of(&s, 111) < 9999 && count_of(&s, 110) < 9999);
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.god_roads, [3, 1, 2, 1, 2]);
        assert_eq!(s.reset_god_roads(ACC).unwrap().count, 9999);
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.god_roads, [1, 1, 2, 1, 1]);
    }

    #[test]
    fn the_last_god_road_level_is_the_end() {
        let (_dir, s) = store();
        let rest = give(&s, 111, i32::MAX);
        set(&s, "UPDATE accounts SET god_road1 = 50, god_road2 = 1, god_road3 = 6, god_road4 = 1, god_road5 = 1");
        assert_eq!(refusal(s.raise_god_road(ACC, 1, 51, rest)), GameError::WrongGodRoadLevel);
        assert_eq!(refusal(s.raise_god_road(ACC, 3, 7, rest)), GameError::WrongGodRoadLevel);
    }

    #[test]
    fn bags_grow_for_crystals_up_to_a_limit() {
        let (_dir, s) = store();
        assert_eq!(refusal(s.expand_bag(ACC, 1, 1)), GameError::WrongBag);
        assert_eq!(refusal(s.expand_bag(ACC, 2, 0)), GameError::InvalidValues);
        assert_eq!(refusal(s.expand_bag(ACC, 2, 21)), GameError::BagFull);
        assert_eq!(refusal(s.expand_bag(ACC, 3, 8)), GameError::BagFull);
        let (wealth, total) = s.expand_bag(ACC, 2, 11).unwrap();
        assert_eq!((wealth.changed_cash_free, wealth.changed_cash, total), (-3000, -300, 11));
        assert_eq!(s.expand_bag(ACC, 3, 7).unwrap().1, 7);
        assert_eq!(refusal(s.expand_bag(ACC, 3, 1)), GameError::BagFull);
        assert_eq!(refusal(s.expand_bag(ACC, 2, 3)), GameError::NotEnoughCash);
        set(&s, "UPDATE accounts SET gear_expand = 20");
        assert_eq!(refusal(s.expand_bag(ACC, 2, 1)), GameError::BagFull);
        assert_eq!(refusal(s.expand_bag(ACC, 2, 255)), GameError::BagFull);
    }
}

//! Heroes and equipment in the save editor: what a save has, what is possible with it, and the changes. The limits
//! come from the same tables as the game's own rules.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, Transaction};
use serde::{Deserialize, Serialize};

use crate::catalog::{catalog, is_wide_skin};
use crate::dto::HeroData;
use crate::gacha_tables::gacha_tables;
use crate::game_tables::{tables, PROTAGONIST};
use crate::growth_tables::{growth_tables, ClassStep, GearRow};
use crate::item_tables::{item_tables, Options};
use crate::storage::battle_state::BattleKind;
use crate::storage::gear_ops::{discard, load_gear, owned_gear, take_off_unfit, WEAPON_SKIN};
use crate::storage::growth_ops::{
    class_refusal, god_road_levels, save_class, save_demigod, save_god_road, save_rarity, save_skill, DEMIGOD_RARITY,
    GOD_ROADS,
};
use crate::storage::hero_ops::{load_hero, load_heroes};
use crate::storage::look_ops::wear_skin;
use crate::storage::trait_ops::PLACES;
use crate::storage::{byte, now_ms, NormalizedStore, OwnedWeapon};
use crate::table::{COSTUME_IDS, HERO_IDS};

/// Everything but the index can be left out and stays as it is then.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HeroEdit {
    pub hero_idx: i64,
    pub lv: Option<u8>,
    pub rarity: Option<u8>,
    /// Classes to take back, the latest first. Happens before `classes`.
    pub class_back: usize,
    /// The next classes in their order. Skills they need are raised as far as necessary.
    pub classes: Vec<u16>,
    /// Skill and level.
    pub skills: Vec<(i32, u8)>,
    /// God road and level, only for the protagonist. The first change opens all roads.
    pub god_roads: Vec<(u8, u8)>,
    /// Skill and level. Makes the hero a demigod if it is none.
    pub demigod: Option<(i32, u8)>,
    /// Place and trait, 0 = empty.
    pub traits: Vec<(u8, u16)>,
    pub friendship: Option<u8>,
    /// Takes all costumes back that are not free. Happens before `skins`.
    pub lock_skins: Vec<u16>,
    /// Costumes to unlock.
    pub skins: Vec<u16>,
    /// The costume to wear.
    pub skin: Option<u16>,
    pub weapon_skin_slot: bool,
    /// Skill level of the weapon made for the hero. It is added when there is none.
    pub own_weapon: Option<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GearEdit {
    pub idx: i64,
    pub lv: Option<u8>,
    pub skill_lv: Option<u8>,
    pub lock: Option<bool>,
    /// Stat and value of every option of a stigma.
    pub options: Option<Vec<(u16, u16)>>,
}

#[derive(Debug, Serialize)]
pub struct SkillView {
    pub id: i32,
    pub name: String,
    /// 0 when the hero does not have it yet.
    pub lv: u8,
    /// What the classes of the hero need.
    pub min: u8,
    pub max: u8,
    /// The tree of a passive skill of the protagonist.
    pub tree: Option<u8>,
    pub normal_attack: bool,
}

#[derive(Debug, Serialize)]
pub struct ClassView {
    pub id: u16,
    pub name: String,
    /// What the class teaches, at level 1.
    pub skills: Vec<SkillView>,
}

#[derive(Debug, Serialize)]
pub struct StepView {
    /// The class the hero has here already.
    pub chosen: Option<u16>,
    pub choices: Vec<ClassView>,
    pub lv: u8,
    pub rarity: u8,
    /// Skills and the level they must have.
    pub skills: Vec<(i32, String, u8)>,
}

#[derive(Debug, Serialize)]
pub struct OwnWeaponView {
    pub id: i32,
    pub name: String,
    pub icon: String,
    /// Skill level of the best one, 0 without any.
    pub skill_lv: u8,
}

#[derive(Debug, Serialize)]
pub struct SkinView {
    pub id: u16,
    pub name: &'static str,
    pub art: &'static str,
    /// The picture needs two places in a list.
    pub wide: bool,
    /// Every hero has it.
    pub free: bool,
    pub owned: bool,
    /// The bag holds the gift item that unlocks this costume (shown without lock in-game).
    pub in_bag: bool,
}

#[derive(Debug, Serialize)]
pub struct HeroView {
    pub idx: i64,
    pub id: i32,
    pub name: String,
    pub art: &'static str,
    pub mercenary: bool,
    pub locked: bool,
    pub lv: u8,
    pub rarity: u8,
    pub min_rarity: u8,
    pub max_rarity: u8,
    pub classes: Vec<String>,
    /// The classes after those everyone starts with.
    pub steps: Vec<StepView>,
    pub skills: Vec<SkillView>,
    /// Skills from books.
    pub learnable: Vec<SkillView>,
    pub traits: Vec<(u8, u16)>,
    pub friendship: u8,
    pub max_friendship: u8,
    pub skins: Vec<SkinView>,
    /// The costume it wears, 0 when there is none to choose.
    pub skin: u16,
    /// Whether it is open. The protagonist has none, because he has no weapon.
    pub weapon_skin_slot: Option<bool>,
    pub demigod: Option<(i32, u8)>,
    pub demigod_skills: Vec<SkillView>,
    pub own_weapon: Option<OwnWeaponView>,
}

#[derive(Debug, Serialize)]
pub struct GearView {
    pub idx: i64,
    pub id: i32,
    pub name: String,
    pub icon: String,
    pub grade: usize,
    pub kind: String,
    pub stigma: bool,
    pub lv: u8,
    pub max_lv: u8,
    /// 0 without a skill.
    pub skill_lv: u8,
    pub lock: bool,
    /// Who wears it, or empty.
    pub hero: String,
    pub options: Vec<(u16, u16)>,
}

/// Number of options and what they can be: stat, name, percent, smallest and largest value.
pub type OptionChoices = (usize, Vec<(u16, String, bool, u16, u16)>);

#[derive(Debug, Serialize)]
pub struct Roster {
    pub tutorial_over: bool,
    pub max_level: u8,
    pub max_weapon_skill: u8,
    pub demigod_rarity: u8,
    /// Kind, level and highest level.
    pub god_roads: Vec<(u8, u8, u8)>,
    pub heroes: Vec<HeroView>,
    /// Heroes who can still join: id, name and picture.
    pub missing: Vec<(i32, String, &'static str)>,
    pub gear: Vec<GearView>,
}

pub fn grade_name(rarity: u8) -> String {
    match rarity {
        0 | 1 => "B".into(),
        2 => "A".into(),
        3 => "S".into(),
        4 => "SS".into(),
        5 => "EX".into(),
        more => format!("EX+{}", more - 5),
    }
}

fn max_rarity(hero_table_id: i32) -> u8 {
    let tables = growth_tables();
    let raises =
        if hero_table_id == PROTAGONIST { tables.protagonist_raises.len() } else { tables.values.rarity_points.len() };
    raises as u8 + 1
}

fn min_rarity(hero_table_id: i32) -> u8 {
    tables().hero(hero_table_id).map_or(1, |row| row.rarity.max(1))
}

/// Classes the hero can still reach. Those of the protagonist come with the story.
fn next_steps(hero: &HeroData) -> &'static [ClassStep] {
    let steps = growth_tables().hero(hero.hero_table_id).filter(|_| hero.hero_table_id != PROTAGONIST);
    let done = usize::try_from(hero.class_grade).unwrap_or(0);
    steps.and_then(|g| g.steps.get(done..)).unwrap_or_default()
}

/// The classes that can be taken and taken back, and how many of them the hero has.
fn later_steps(hero: &HeroData) -> (&'static [ClassStep], usize) {
    let growth = growth_tables().hero(hero.hero_table_id).filter(|_| hero.hero_table_id != PROTAGONIST);
    let Some(growth) = growth else { return (&[], 0) };
    let done = usize::try_from(hero.class_grade).unwrap_or(0);
    let start = growth.start.min(done).min(growth.steps.len());
    (&growth.steps[start..], done - start)
}

fn skills_of(hero: &HeroData) -> BTreeMap<i32, u8> {
    hero.hero_skill_datas.iter().flatten().flatten().map(|s| (s.skill_table_id, s.skill_lv)).collect()
}

/// Skills from books and those of the start that the hero does not know.
fn learnable(hero: &HeroData) -> Vec<i32> {
    if hero.hero_table_id != PROTAGONIST {
        return Vec::new();
    }
    let known = skills_of(hero);
    let all = growth_tables().skill_books.values().chain(&growth_tables().start_skills).copied();
    let mut books: Vec<_> = all.filter(|s| !known.contains_key(s)).collect();
    books.sort_unstable();
    books.dedup();
    books
}

fn common_traits(hero: &HeroData) -> Vec<(u8, u16)> {
    let traits = hero.hero_capability_data.iter().flat_map(|c| &c.common_trait_datas).flatten().flatten();
    traits.map(|t| (t.pos_idx, t.trait_id)).collect()
}

fn demigod_of(hero: &HeroData) -> Option<(i32, u8)> {
    let mut data = hero.hero_demi_god_data.iter().flatten().flatten();
    data.next().map(|d| (d.demi_god_dominion_skill_id, d.demi_god_dominion_skill_level))
}

fn has_skin_slot(hero: &HeroData) -> bool {
    let worn = hero.hero_capability_data.iter().flat_map(|c| &c.equip_inheritance_datas).flatten().flatten();
    worn.into_iter().any(|e| e.equip_slot == WEAPON_SKIN)
}

/// Costumes that are free or have a real source, the free ones first, and whatever else is owned or held in bag.
fn costumes(hero: &HeroData, owned: &OwnedSkins, bag: &HashSet<i32>) -> Vec<SkinView> {
    let of_hero = |(id, name, art)| {
        let item_id = growth_tables().skin(id).filter(|s| s.0 == hero.hero_table_id)?.1;
        let free = item_id == 0;
        let owned = free || owned.contains_key(&(hero.hero_idx, id));
        let in_bag = !owned && item_id > 0 && bag.contains(&item_id);
        (owned || in_bag || !catalog().is_unused_skin(id)).then_some(SkinView {
            id,
            name,
            art,
            wide: is_wide_skin(art),
            free,
            owned,
            in_bag,
        })
    };
    let mut found: Vec<_> = catalog().skins().filter_map(of_hero).collect();
    found.sort_unstable_by_key(|s| (!s.free, s.id));
    found
}

/// Hero and costume, and whether it is worn.
type OwnedSkins = HashMap<(i64, u16), bool>;

fn owned_skins(conn: &Connection, uid: i64) -> Result<OwnedSkins> {
    let mut sql = conn.prepare("SELECT hero_idx, skin_table_id, is_equip FROM hero_skins WHERE uid = ?1")?;
    let rows = sql.query_map([uid], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn bag_items(conn: &Connection, uid: i64) -> Result<HashSet<i32>> {
    let mut sql = conn.prepare("SELECT item_table_id FROM items WHERE uid = ?1 AND count > 0")?;
    let rows = sql.query_map([uid], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The best of the weapons with this id.
fn best_weapon(gear: &[OwnedWeapon], id: i32) -> Option<&OwnedWeapon> {
    let same = gear.iter().filter(|g| g.data.inheritance_table_id == id);
    same.max_by_key(|g| (g.data.skill_lv, g.hero_idx != 0, g.data.lv, -g.data.inheritance_idx))
}

fn options_of(gear: &OwnedWeapon) -> [(u16, u16); 3] {
    let d = &gear.data;
    [
        (d.random_option_id1, d.random_option_value1),
        (d.random_option_id2, d.random_option_value2),
        (d.random_option_id3, d.random_option_value3),
    ]
}

fn skill_view(id: i32, lv: u8) -> SkillView {
    let (tree, normal_attack) = growth_tables().party_skills.get(&id).copied().unwrap_or_default();
    let (name, max) = (catalog().skill_name(id), growth_tables().max_skill_level(id));
    SkillView { id, name, lv, min: 1, max, tree, normal_attack }
}

fn step_view(step: &ClassStep, chosen: Option<u16>) -> StepView {
    let class = |id: &u16| {
        let skills = growth_tables().classes.get(id).map_or(&[][..], |c| &c.skills);
        ClassView {
            id: *id,
            name: catalog().class_name(*id),
            skills: skills.iter().map(|s| skill_view(*s, 1)).collect(),
        }
    };
    StepView {
        chosen,
        choices: step.classes.iter().map(class).collect(),
        lv: step.lv,
        rarity: step.rarity,
        skills: step.skills.iter().map(|&(id, lv)| (id, catalog().skill_name(id), lv)).collect(),
    }
}

fn hero_view(hero: &HeroData, gear: &[OwnedWeapon], skins: &OwnedSkins, bag: &HashSet<i32>) -> HeroView {
    let growth = growth_tables();
    let id = hero.hero_table_id;
    let demigod = demigod_of(hero);
    let worn = skins.iter().find(|(k, worn)| k.0 == hero.hero_idx && **worn).map(|(k, _)| k.1);
    let own_weapon = growth.own_weapon(id).and_then(|w| catalog().gear(w)).map(|entry| OwnWeaponView {
        id: entry.0,
        name: entry.1.clone(),
        icon: entry.2.clone(),
        skill_lv: best_weapon(gear, entry.0).map_or(0, |g| g.data.skill_lv.max(1)),
    });
    let skins = costumes(hero, skins, bag);
    let worn = skins.iter().find(|s| Some(s.id) == worn).or_else(|| skins.iter().find(|s| s.free));
    let (steps, taken) = later_steps(hero);
    let first = usize::try_from(hero.class_grade).unwrap_or(0) - taken;
    let class_at = |i: usize| {
        let class = hero.selected_class_types.iter().flatten().nth(first + i).copied().filter(|c| *c > 0);
        (i < taken).then(|| class.or(steps[i].classes.first().copied())).flatten()
    };
    let known = |(id, lv): (i32, u8)| {
        let needs = steps[..taken.min(steps.len())].iter().flat_map(|s| &s.skills).filter(|s| s.0 == id).map(|s| s.1);
        SkillView { min: needs.max().unwrap_or(1).min(lv), ..skill_view(id, lv) }
    };
    HeroView {
        idx: hero.hero_idx,
        id,
        name: catalog().hero_name(id),
        art: catalog().hero_art(id),
        mercenary: growth.hero(id).is_some_and(|g| g.mercenary),
        locked: hero.is_lock != 0,
        lv: hero.lv,
        rarity: hero.rarity_level,
        min_rarity: min_rarity(id),
        max_rarity: max_rarity(id),
        classes: hero
            .selected_class_types
            .iter()
            .flatten()
            .filter(|c| **c > 0)
            .map(|c| catalog().class_name(*c))
            .collect(),
        steps: steps.iter().enumerate().map(|(i, step)| step_view(step, class_at(i))).collect(),
        skills: skills_of(hero).into_iter().map(known).collect(),
        learnable: learnable(hero).into_iter().map(|id| skill_view(id, 0)).collect(),
        traits: common_traits(hero),
        friendship: hero.friendship_lv,
        max_friendship: growth.max_friendship(id),
        skin: worn.map_or(0, |s| s.id),
        skins,
        weapon_skin_slot: (id != PROTAGONIST).then(|| has_skin_slot(hero)),
        demigod,
        demigod_skills: growth
            .dominions(id)
            .into_iter()
            .map(|(id, max)| SkillView { max, ..skill_view(id, 0) })
            .collect(),
        own_weapon,
    }
}

fn gear_view(gear: &OwnedWeapon, row: &GearRow, wearers: &BTreeMap<i64, i32>) -> GearView {
    let d = &gear.data;
    let entry = catalog().gear(d.inheritance_table_id);
    GearView {
        idx: d.inheritance_idx,
        id: d.inheritance_table_id,
        name: gear_name(d.inheritance_table_id),
        icon: entry.map(|e| e.2.clone()).unwrap_or_default(),
        grade: row.grade,
        kind: catalog().kind_name(row.sub),
        stigma: !row.is_weapon(),
        lv: d.lv.max(1),
        max_lv: row.max_lv,
        skill_lv: if row.skill { d.skill_lv.max(1) } else { 0 },
        lock: d.is_lock != 0,
        hero: wearers.get(&gear.hero_idx).map(|id| catalog().hero_name(*id)).unwrap_or_default(),
        options: options_of(gear).into_iter().filter(|o| o.0 > 0).collect(),
    }
}

fn gear_name(id: i32) -> String {
    catalog().gear(id).map_or_else(|| format!("装备 {id}"), |g| g.1.clone())
}

/// What every stigma can have, by its id.
pub fn all_option_choices() -> BTreeMap<i32, OptionChoices> {
    item_tables().stigmata().map(|id| (id, option_choices(id))).collect()
}

fn option_choices(id: i32) -> OptionChoices {
    let (count, stats) = item_tables().option_choices(id);
    let named = stats.into_iter().map(|(stat, min, max)| {
        let (name, percent) = catalog().stat(stat);
        (stat, name, percent, min, max)
    });
    (count, named.collect())
}

impl NormalizedStore {
    /// Everything the editor shows about heroes and equipment.
    pub fn roster(&self, account_id: &str) -> Result<Roster> {
        let account = self.get_or_create_account(account_id, "Commander")?;
        let conn = self.connect()?;
        let heroes = load_heroes(&conn, account.uid, None)?;
        let gear = load_gear(&conn, account.uid, None)?;
        let skins = owned_skins(&conn, account.uid)?;
        let bag = bag_items(&conn, account.uid)?;
        let wearers = heroes.iter().map(|h| (h.hero_idx, h.hero_table_id)).collect();
        let known = gear.iter().filter_map(|g| Some((g, growth_tables().gear(g.data.inheritance_table_id)?)));
        let released = gacha_tables().released_guards(now_ms());
        let views: Vec<_> = known.map(|(g, row)| gear_view(g, row, &wearers)).collect();
        Ok(Roster {
            tutorial_over: account.tutorial_step >= super::tutorial_ops::FINISHED,
            max_level: growth_tables().values.max_hero_level,
            max_weapon_skill: growth_tables().values.max_weapon_skill,
            demigod_rarity: DEMIGOD_RARITY,
            god_roads: GOD_ROADS
                .zip(god_road_levels(&conn, account.uid)?)
                .map(|(kind, lv)| (kind, lv, road_end(kind)))
                .collect(),
            missing: released
                .into_iter()
                .filter(|id| !heroes.iter().any(|h| h.hero_table_id == *id))
                .map(|id| (id, catalog().hero_name(id), catalog().hero_art(id)))
                .collect(),
            heroes: heroes.iter().map(|h| hero_view(h, &gear, &skins, &bag)).collect(),
            gear: views,
        })
    }
}

/// The requirements of a class in words.
fn class_needs(step: &ClassStep) -> String {
    let mut needs = vec![format!("等级 {}", step.lv.max(1)), format!("品级 {}", grade_name(step.rarity))];
    needs.extend(step.skills.iter().map(|(id, lv)| format!("技能「{}」{lv} 级", catalog().skill_name(*id))));
    needs.join("、")
}

/// Classes that the hero has although it does not meet their needs, as indices of the steps.
fn unmet_classes(hero: &HeroData) -> Vec<usize> {
    let growth = growth_tables().hero(hero.hero_table_id).filter(|_| hero.hero_table_id != PROTAGONIST);
    let Some(growth) = growth else { return Vec::new() };
    let taken = growth.steps.iter().enumerate().take(usize::try_from(hero.class_grade).unwrap_or(0)).skip(growth.start);
    taken.filter(|(_, step)| class_refusal(hero, step).is_some()).map(|(i, _)| i).collect()
}

fn set_level(tx: &Transaction, uid: i64, hero: &HeroData, lv: u8) -> Result<()> {
    let tables = growth_tables();
    let (max, name) = (tables.values.max_hero_level, catalog().hero_name(PROTAGONIST));
    ensure!((1..=max).contains(&lv), "等级必须在 1 到 {max} 之间");
    let other = |sql: &str| tx.query_row(sql, params![uid, PROTAGONIST], |r| byte(r, 0));
    if hero.hero_table_id == PROTAGONIST {
        let highest = other("SELECT IFNULL(MAX(lv), 0) FROM heroes WHERE uid = ?1 AND hero_table_id <> ?2")?;
        ensure!(lv >= hero.lv || lv >= highest, "{name}不能低于其他角色，现在最高的是 {highest} 级");
    } else {
        let leader = other("SELECT IFNULL(MAX(lv), 1) FROM heroes WHERE uid = ?1 AND hero_table_id = ?2")?;
        ensure!(lv <= hero.lv || lv <= leader, "等级不能超过{name}，{name}现在是 {leader} 级");
    }
    let exp = tables.hero(hero.hero_table_id).map_or(0, |growth| tables.exp_for(growth, lv));
    tx.execute("UPDATE heroes SET lv = ?1, exp = ?2 WHERE hero_idx = ?3", params![lv, exp, hero.hero_idx])?;
    Ok(())
}

fn advance(tx: &Transaction, uid: i64, hero: &HeroData, classes: &[u16]) -> Result<Vec<String>> {
    let steps = next_steps(hero);
    ensure!(classes.len() <= steps.len(), "没有更高的职业了");
    let first = usize::try_from(hero.class_grade).unwrap_or(0);
    let mut lines = Vec::new();
    for (i, (class, step)) in classes.iter().zip(steps).enumerate() {
        ensure!(step.classes.contains(class), "不能转为职业「{}」", catalog().class_name(*class));
        // An earlier class of the same edit may have brought a skill that this one needs.
        let now = skills_of(&load_hero(tx, uid, hero.hero_idx)?);
        for (id, lv) in step.skills.iter().filter(|(id, lv)| now.get(id).is_some_and(|now| now < lv)) {
            save_skill(tx, hero.hero_idx, *id, *lv)?;
            lines.push(format!("技能「{}」{} → {lv} 级", catalog().skill_name(*id), now[id]));
        }
        save_class(tx, hero.hero_idx, first + i, *class)?;
        lines.push(format!("进阶为「{}」", catalog().class_name(*class)));
    }
    if !classes.is_empty() {
        take_off_unfit(tx, uid, hero.hero_idx)?;
    }
    Ok(lines)
}

/// Takes the latest classes away, with what only they teach. Other skills keep their level.
fn step_back(tx: &Transaction, uid: i64, hero: &HeroData, count: usize) -> Result<Vec<String>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let (_, taken) = later_steps(hero);
    ensure!(count <= taken, "最初的职业不能退回");
    let grade = usize::try_from(hero.class_grade)? - count;
    let chosen = hero.selected_class_types.as_deref().unwrap_or_default();
    let (kept, gone) = chosen.split_at(grade.min(chosen.len()));
    let taught = |classes: &[u16]| -> HashSet<i32> {
        classes.iter().filter_map(|c| growth_tables().classes.get(c)).flat_map(|c| c.skills.iter().copied()).collect()
    };
    let still = taught(kept);
    for id in taught(gone).difference(&still) {
        tx.execute("DELETE FROM hero_skills WHERE hero_idx = ?1 AND skill_id = ?2", params![hero.hero_idx, id])?;
    }
    tx.execute("DELETE FROM hero_classes WHERE hero_idx = ?1 AND step >= ?2", params![hero.hero_idx, grade as i64])?;
    tx.execute("UPDATE heroes SET class_grade = ?1 WHERE hero_idx = ?2", params![grade as i64, hero.hero_idx])?;
    take_off_unfit(tx, uid, hero.hero_idx)?;
    let name = kept.last().map(|c| catalog().class_name(*c)).unwrap_or_default();
    Ok(vec![format!("退回职业「{name}」")])
}

fn set_skills(tx: &Transaction, hero: &HeroData, wanted: &[(i32, u8)]) -> Result<Vec<String>> {
    let (known, books) = (skills_of(hero), learnable(hero));
    let mut lines = Vec::new();
    for &(id, lv) in wanted {
        let name = catalog().skill_name(id);
        let old = known.get(&id).copied();
        ensure!(old.is_some() || books.contains(&id), "没有学会技能「{name}」");
        let max = growth_tables().max_skill_level(id);
        ensure!((1..=max).contains(&lv), "技能「{name}」的等级必须在 1 到 {max} 之间");
        if old != Some(lv) {
            save_skill(tx, hero.hero_idx, id, lv)?;
            lines.push(match old {
                Some(old) => format!("技能「{name}」{old} → {lv} 级"),
                None => format!("学会技能「{name}」{lv} 级"),
            });
        }
    }
    Ok(lines)
}

/// The client keeps finished tutorials as bits. This one shows how to open the roads and cannot be done once they are open.
const GOD_ROAD_TUTORIAL: i64 = 1 << 39;

fn road_end(kind: u8) -> u8 {
    growth_tables().god_road(kind).map_or(0, |(_, costs)| costs.len() as u8)
}

fn set_god_roads(tx: &Transaction, uid: i64, hero: &HeroData, wanted: &[(u8, u8)]) -> Result<Vec<String>> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(hero.hero_table_id == PROTAGONIST, "只有{}有神王之路", catalog().hero_name(PROTAGONIST));
    let old = god_road_levels(tx, uid)?;
    // The game knows only all roads closed or all open.
    let mut new = old.map(|lv| lv.max(1));
    for &(kind, lv) in wanted {
        let name = catalog().road_name(kind);
        let max = road_end(kind);
        ensure!(max > 0, "没有编号 {kind} 的神王之路");
        ensure!((1..=max).contains(&lv), "{name}的等级必须在 1 到 {max} 之间");
        new[usize::from(kind) - 1] = lv;
    }
    let mut lines = Vec::new();
    for (kind, (old, new)) in GOD_ROADS.zip(old.into_iter().zip(new)).filter(|(_, (old, new))| old != new) {
        save_god_road(tx, uid, kind, new)?;
        lines.push(format!("{} {old} → {new} 级", catalog().road_name(kind)));
    }
    let sql = "UPDATE accounts SET tutorial_step_bit = tutorial_step_bit | ?1 WHERE uid = ?2";
    tx.execute(sql, params![GOD_ROAD_TUTORIAL, uid])?;
    Ok(lines)
}

fn set_demigod(tx: &Transaction, uid: i64, hero: &HeroData, (skill, lv): (i32, u8)) -> Result<Option<String>> {
    let old = demigod_of(hero);
    if old == Some((skill, lv)) {
        return Ok(None);
    }
    let (group, _) = growth_tables().demigod(hero.hero_table_id).context("这名角色不能成为半神")?;
    ensure!(hero.rarity_level >= DEMIGOD_RARITY, "成为半神需要品级 {}", grade_name(DEMIGOD_RARITY));
    let max = *growth_tables().dominions(hero.hero_table_id).get(&skill).context("这名角色没有这种神威")?;
    ensure!((1..=max).contains(&lv), "神威的等级必须在 1 到 {max} 之间");
    save_demigod(tx, hero.hero_idx, *group, skill, lv)?;
    // A drawn skill that still waits was meant to replace the old one.
    tx.execute(
        "UPDATE accounts SET new_demigod_hero = 0, new_demigod_skill = 0, new_demigod_skill_lv = 0
         WHERE uid = ?1 AND new_demigod_hero = ?2",
        params![uid, hero.hero_idx],
    )?;
    let name = |(id, lv): (i32, u8)| format!("「{}」{lv} 级", catalog().skill_name(id));
    Ok(Some(match old {
        Some(old) => format!("神威{} → {}", name(old), name((skill, lv))),
        None => format!("成为半神，神威{}", name((skill, lv))),
    }))
}

/// All places are emptied first, so traits can change places.
fn set_traits(tx: &Transaction, hero: &HeroData, wanted: &[(u8, u16)]) -> Result<Vec<String>> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(hero.hero_table_id != PROTAGONIST, "{}没有特性栏", catalog().hero_name(PROTAGONIST));
    let old: BTreeMap<u8, u16> = common_traits(hero).into_iter().collect();
    let mut new = old.clone();
    for &(place, id) in wanted {
        ensure!(PLACES.contains(&place), "特性栏只有 {} 个", PLACES.end());
        if id == 0 {
            new.remove(&place);
        } else {
            // One that is there already may stay, wherever it came from.
            ensure!(
                growth_tables().is_common_trait(id) || old.get(&place) == Some(&id),
                "编号 {id} 不是可以装上的特性"
            );
            new.insert(place, id);
        }
    }
    let mut seen = HashSet::new();
    let twice = new.values().find(|id| !seen.insert(**id));
    if let Some(id) = twice.filter(|_| new != old) {
        anyhow::bail!("特性「{}」不能装两个", catalog().trait_name(*id));
    }
    let name = |id: Option<&u16>| id.map_or("空".into(), |id| format!("「{}」", catalog().trait_name(*id)));
    let mut lines = Vec::new();
    let changed: Vec<u8> = PLACES.filter(|p| old.get(p) != new.get(p)).collect();
    for place in &changed {
        tx.execute("DELETE FROM hero_traits WHERE hero_idx = ?1 AND pos = ?2", params![hero.hero_idx, place])?;
        lines.push(format!("特性 {place}：{} → {}", name(old.get(place)), name(new.get(place))));
    }
    for place in changed {
        if let Some(id) = new.get(&place) {
            let sql = "INSERT INTO hero_traits (hero_idx, pos, trait_id) VALUES (?1, ?2, ?3)";
            tx.execute(sql, params![hero.hero_idx, place, id])?;
        }
    }
    Ok(lines)
}

fn set_friendship(tx: &Transaction, hero: &HeroData, lv: u8) -> Result<()> {
    let max = growth_tables().max_friendship(hero.hero_table_id);
    ensure!(max > 0, "这名角色没有好感度");
    ensure!(lv <= max, "好感度最高 {max} 级");
    let (score, _) = growth_tables().friendship_scores(hero.hero_table_id, lv);
    let sql = "UPDATE heroes SET friendship_lv = ?1, friendship_score = ?2 WHERE hero_idx = ?3";
    tx.execute(sql, params![lv, score, hero.hero_idx])?;
    Ok(())
}

/// What the hero wears then is the free one.
fn lock_costumes(tx: &Transaction, uid: i64, hero: &HeroData, unwanted: &[u16]) -> Result<Option<String>> {
    let owned = costumes(hero, &owned_skins(tx, uid)?, &HashSet::new());
    let mut names = Vec::new();
    for skin in owned.iter().filter(|s| s.owned && !s.free && unwanted.contains(&s.id)) {
        tx.execute(
            "DELETE FROM hero_skins WHERE hero_idx = ?1 AND skin_table_id = ?2",
            params![hero.hero_idx, skin.id],
        )?;
        names.push(format!("「{}」", skin.name));
    }
    Ok((!names.is_empty()).then(|| format!("锁定服装{}", names.join("、"))))
}

fn unlock_costumes(tx: &Transaction, uid: i64, hero: &HeroData, wanted: &[u16]) -> Result<Option<String>> {
    let costumes = costumes(hero, &owned_skins(tx, uid)?, &bag_items(tx, uid)?);
    let mut names = Vec::new();
    for id in wanted {
        let name = costumes.iter().find(|s| s.id == *id && !s.free).context("这名角色没有这件服装")?.name;
        let sql = "INSERT OR IGNORE INTO hero_skins (uid, hero_idx, skin_table_id) VALUES (?1, ?2, ?3)";
        if tx.execute(sql, params![uid, hero.hero_idx, id])? > 0 {
            names.push(format!("「{name}」"));
        }
    }
    Ok((!names.is_empty()).then(|| format!("解锁服装{}", names.join("、"))))
}

/// Only what the hero has; a costume can be unlocked by the same edit.
fn put_on(tx: &Transaction, uid: i64, hero: &HeroData, id: u16) -> Result<Option<String>> {
    let owned = owned_skins(tx, uid)?;
    let costumes = costumes(hero, &owned, &HashSet::new());
    let new = costumes.iter().find(|s| s.id == id).context("这名角色没有这件服装")?;
    ensure!(new.owned, "服装「{}」还没解锁", new.name);
    if hero_view(hero, &[], &owned, &HashSet::new()).skin == id {
        return Ok(None);
    }
    wear_skin(tx, uid, hero, id)?;
    Ok(Some(format!("穿上服装「{}」", new.name)))
}

fn set_own_weapon(tx: &Transaction, uid: i64, hero: &HeroData, lv: u8) -> Result<Option<String>> {
    let id = growth_tables().own_weapon(hero.hero_table_id).context("这名角色没有专属武器")?;
    let max = growth_tables().values.max_weapon_skill;
    ensure!((1..=max).contains(&lv), "专属武器的突破必须在 1 到 {max} 之间");
    let owned = load_gear(tx, uid, None)?;
    let best =
        best_weapon(&owned, id).with_context(|| format!("还没有专属武器「{}」，可以用邮件发送", gear_name(id)))?;
    let old = best.data.skill_lv.max(1);
    if old == lv {
        return Ok(None);
    }
    let sql = "UPDATE inheritances SET skill_lv = ?1 WHERE inheritance_idx = ?2";
    tx.execute(sql, params![lv, best.data.inheritance_idx])?;
    Ok(Some(format!("专属武器「{}」+{old} → +{lv}", gear_name(id))))
}

/// Level, rarity and classes first: they decide which skills there are and whether it can be a demigod.
fn edit_hero(tx: &Transaction, uid: i64, edit: &HeroEdit) -> Result<Vec<String>> {
    let before = load_hero(tx, uid, edit.hero_idx).context("存档里没有这名角色")?;
    let (id, idx) = (before.hero_table_id, before.hero_idx);
    let mut lines = Vec::new();
    if let Some(lv) = edit.lv.filter(|lv| *lv != before.lv) {
        set_level(tx, uid, &before, lv)?;
        lines.push(format!("等级 {} → {lv}", before.lv));
    }
    if let Some(rarity) = edit.rarity.filter(|r| *r != before.rarity_level) {
        let (min, max) = (min_rarity(id), max_rarity(id));
        // The protagonist has badges in place of the letters.
        let name = |r: u8| if id == PROTAGONIST { format!("{r} 阶") } else { grade_name(r) };
        ensure!((min..=max).contains(&rarity), "品级必须在 {} 到 {} 之间", name(min), name(max));
        save_rarity(tx, idx, rarity)?;
        lines.push(format!("品级 {} → {}", name(before.rarity_level), name(rarity)));
    }
    lines.extend(step_back(tx, uid, &before, edit.class_back)?);
    lines.extend(advance(tx, uid, &load_hero(tx, uid, idx)?, &edit.classes)?);

    let hero = load_hero(tx, uid, idx)?;
    lines.extend(set_skills(tx, &hero, &edit.skills)?);
    lines.extend(set_god_roads(tx, uid, &hero, &edit.god_roads)?);
    if let Some(demigod) = edit.demigod {
        lines.extend(set_demigod(tx, uid, &hero, demigod)?);
    }
    ensure!(
        hero.rarity_level >= DEMIGOD_RARITY.min(before.rarity_level) || demigod_of(&hero).is_none(),
        "半神的品级不能低于 {}",
        grade_name(DEMIGOD_RARITY)
    );
    let hero = load_hero(tx, uid, idx)?;
    // What was wrong in an old save already is no reason to refuse.
    let old = unmet_classes(&before);
    if let Some(step) = unmet_classes(&hero).into_iter().find(|step| !old.contains(step)) {
        let step = &growth_tables().hero(id).context("数据表里没有这名角色")?.steps[step];
        let class = step.classes.iter().map(|c| catalog().class_name(*c)).collect::<Vec<_>>().join("/");
        anyhow::bail!("职业「{class}」需要{}", class_needs(step));
    }

    lines.extend(set_traits(tx, &hero, &edit.traits)?);
    if let Some(lv) = edit.friendship.filter(|lv| *lv != hero.friendship_lv) {
        set_friendship(tx, &hero, lv)?;
        lines.push(format!("好感度 {} → {lv} 级", hero.friendship_lv));
    }
    lines.extend(lock_costumes(tx, uid, &hero, &edit.lock_skins)?);
    lines.extend(unlock_costumes(tx, uid, &hero, &edit.skins)?);
    if let Some(skin) = edit.skin {
        lines.extend(put_on(tx, uid, &hero, skin)?);
    }
    if edit.weapon_skin_slot && !has_skin_slot(&hero) {
        ensure!(hero.hero_table_id != PROTAGONIST, "{}没有武器外观槽", catalog().hero_name(PROTAGONIST));
        tx.execute("UPDATE heroes SET weapon_skin_slot = 1 WHERE hero_idx = ?1", [idx])?;
        lines.push("解锁武器外观槽".into());
    }
    if let Some(lv) = edit.own_weapon {
        lines.extend(set_own_weapon(tx, uid, &hero, lv)?);
    }
    Ok(lines)
}

/// Nobody can pass the protagonist, so it goes up before the others and down after them.
pub(super) fn edit_heroes(tx: &Transaction, uid: i64, edits: &[HeroEdit]) -> Result<Vec<String>> {
    let sql = "SELECT hero_idx, lv FROM heroes WHERE uid = ?1 AND hero_table_id = ?2";
    let (leader, now): (i64, u8) = tx.query_row(sql, params![uid, PROTAGONIST], |r| Ok((r.get(0)?, byte(r, 1)?)))?;
    let mut order: Vec<&HeroEdit> = edits.iter().collect();
    order.sort_by_key(|e| match e.lv {
        _ if e.hero_idx != leader => 1,
        Some(lv) if lv < now => 2,
        _ => 0,
    });
    let mut lines = Vec::new();
    for edit in order {
        let name = load_hero(tx, uid, edit.hero_idx).map(|h| catalog().hero_name(h.hero_table_id));
        let name = name.context("存档里没有这名角色")?;
        let done = edit_hero(tx, uid, edit).with_context(|| name.clone())?;
        lines.extend(done.into_iter().map(|line| format!("{name}：{line}")));
    }
    Ok(lines)
}

/// Default dominion skill for quick-unlock: 10961 = 西风的神威 (Might of the West Wind) Lv. 5
/// (verified against 1.62.0 `growth_tables.json` dominions["11005"]).
pub(super) const DEFAULT_DEMIGOD_SKILL: i32 = 10961;
pub(super) const DEFAULT_DEMIGOD_LEVEL: u8 = 5;

/// What `complete_heroes` brings to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Completion {
    /// Learned skills of owned heroes (and skill-book skills for the protagonist), without touching level or classes.
    Skills,
    Skins,
}

/// The change that completes the requested aspect of a hero.
fn completion(h: &HeroView, what: Completion) -> HeroEdit {
    match what {
        Completion::Skins => {
            let missing = h.skins.iter().filter(|s| !s.free && !s.owned && !COSTUME_IDS.contains(&s.id.into()));
            let skins = missing.map(|s| s.id).collect();
            HeroEdit { hero_idx: h.idx, skins, ..Default::default() }
        }
        Completion::Skills => {
            let skills = h.skills.iter().chain(&h.learnable).map(|s| (s.id, s.max)).collect();
            HeroEdit { hero_idx: h.idx, skills, ..Default::default() }
        }
    }
}

/// Returns how many heroes changed. Those of mods, and costumes of mods, stay as they are.
pub(super) fn complete_heroes(tx: &Transaction, uid: i64, what: Completion) -> Result<usize> {
    let skins = owned_skins(tx, uid)?;
    let empty_bag = HashSet::new();
    let mut changed = 0;
    for hero in load_heroes(tx, uid, None)?.iter().filter(|h| !HERO_IDS.contains(&h.hero_table_id)) {
        let lines = edit_heroes(tx, uid, &[completion(&hero_view(hero, &[], &skins, &empty_bag), what)])?;
        changed += usize::from(!lines.is_empty());
    }
    Ok(changed)
}

/// Unlocks demigod awakening for owned non-mod heroes that support it and are not awakened yet.
/// Raises rarity to EX (`DEMIGOD_RARITY`) first when needed, and defaults to West Wind Lv. 5 (`10961`).
/// Heroes that already have a dominion skill stay untouched. Returns `(unlocked, raised_to_ex)`.
pub(super) fn unlock_demigods(tx: &Transaction, uid: i64) -> Result<(usize, usize)> {
    let skins = owned_skins(tx, uid)?;
    let empty_bag = HashSet::new();
    let (mut unlocked, mut raised_rarity) = (0usize, 0usize);
    for hero in load_heroes(tx, uid, None)?.iter().filter(|h| !HERO_IDS.contains(&h.hero_table_id)) {
        let view = hero_view(hero, &[], &skins, &empty_bag);
        if view.demigod.is_some() || view.demigod_skills.is_empty() {
            continue;
        }
        let chosen = view
            .demigod_skills
            .iter()
            .find(|s| s.id == DEFAULT_DEMIGOD_SKILL)
            .map(|s| (s.id, DEFAULT_DEMIGOD_LEVEL.min(s.max)))
            .or_else(|| view.demigod_skills.first().map(|s| (s.id, s.max)));
        let Some(demigod) = chosen else { continue };
        let needs_ex = view.rarity < DEMIGOD_RARITY;
        let edit = HeroEdit {
            hero_idx: view.idx,
            rarity: needs_ex.then_some(DEMIGOD_RARITY),
            demigod: Some(demigod),
            ..Default::default()
        };
        let lines = edit_heroes(tx, uid, &[edit])?;
        if !lines.is_empty() {
            unlocked += 1;
            raised_rarity += usize::from(needs_ex);
        }
    }
    Ok((unlocked, raised_rarity))
}

fn option_text(options: &[(u16, u16)]) -> String {
    let one = |&(stat, value): &(u16, u16)| {
        let (name, percent) = catalog().stat(stat);
        format!("{name} +{value}{}", if percent { "%" } else { "" })
    };
    options.iter().map(one).collect::<Vec<_>>().join("、")
}

/// The options of a stigma as the save keeps them, or why it cannot have them. The same stat may come more than once.
pub fn checked_options(id: i32, wanted: &[(u16, u16)]) -> Result<Options> {
    let (count, choices) = item_tables().option_choices(id);
    ensure!(wanted.len() == count, "应该有 {count} 条属性");
    for &(stat, value) in wanted {
        let name = catalog().stat(stat).0;
        let &(_, min, max) = choices.iter().find(|c| c.0 == stat).with_context(|| format!("没有属性「{name}」"))?;
        ensure!((min..=max).contains(&value), "「{name}」必须在 {min} 到 {max} 之间");
    }
    Ok(std::array::from_fn(|i| wanted.get(i).copied().unwrap_or_default()))
}

fn set_options(tx: &Transaction, uid: i64, gear: &OwnedWeapon, wanted: &[(u16, u16)]) -> Result<Option<String>> {
    let old = options_of(gear).into_iter().filter(|o| o.0 > 0).collect::<Vec<_>>();
    if old == wanted {
        return Ok(None);
    }
    for (i, (stat, value)) in checked_options(gear.data.inheritance_table_id, wanted)?.into_iter().enumerate() {
        let slot = i + 1;
        let sql =
            format!("UPDATE inheritances SET option{slot}_id = ?1, option{slot}_value = ?2 WHERE inheritance_idx = ?3");
        tx.execute(&sql, params![stat, value, gear.data.inheritance_idx])?;
    }
    // A rolled option that still waits belongs to those before.
    tx.execute(
        "UPDATE accounts SET new_option_gear = 0, new_option_id = 0, new_option_value = 0
         WHERE uid = ?1 AND new_option_gear = ?2",
        params![uid, gear.data.inheritance_idx],
    )?;
    Ok(Some(format!("属性 {} → {}", if old.is_empty() { "无".into() } else { option_text(&old) }, option_text(wanted))))
}

fn edit_one_gear(tx: &Transaction, uid: i64, edit: &GearEdit) -> Result<Vec<String>> {
    let (gear, row) = owned_gear(tx, uid, edit.idx).context("存档里没有这件装备")?;
    let (d, mut lines) = (&gear.data, Vec::new());
    let set = |sql: &str, value: u8| tx.execute(sql, params![value, edit.idx]);
    if let Some(lv) = edit.lv.filter(|lv| *lv != d.lv) {
        ensure!((1..=row.max_lv).contains(&lv), "等级必须在 1 到 {} 之间", row.max_lv);
        set("UPDATE inheritances SET lv = ?1, exp = 0 WHERE inheritance_idx = ?2", lv)?;
        lines.push(format!("等级 {} → {lv}", d.lv));
    }
    if let Some(lv) = edit.skill_lv.filter(|lv| *lv != d.skill_lv) {
        let max = growth_tables().values.max_weapon_skill;
        ensure!(row.skill, "这件装备没有技能等级");
        ensure!((1..=max).contains(&lv), "技能等级必须在 1 到 {max} 之间");
        set("UPDATE inheritances SET skill_lv = ?1 WHERE inheritance_idx = ?2", lv)?;
        lines.push(format!("技能等级 +{} → +{lv}", d.skill_lv));
    }
    if let Some(lock) = edit.lock.filter(|lock| *lock != (d.is_lock != 0)) {
        set("UPDATE inheritances SET is_lock = ?1 WHERE inheritance_idx = ?2", lock.into())?;
        lines.push(if lock { "锁定" } else { "解除锁定" }.into());
    }
    if let Some(options) = &edit.options {
        lines.extend(set_options(tx, uid, &gear, options)?);
    }
    Ok(lines)
}

pub(super) fn edit_gear(tx: &Transaction, uid: i64, edits: &[GearEdit]) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for edit in edits {
        let gear = owned_gear(tx, uid, edit.idx).context("存档里没有这件装备")?.0;
        let name = gear_name(gear.data.inheritance_table_id);
        let done = edit_one_gear(tx, uid, edit).with_context(|| name.clone())?;
        lines.extend(done.into_iter().map(|line| format!("{name}：{line}")));
    }
    Ok(lines)
}

/// Removes owned heroes (vanilla or mod guards and mercenaries) from the save.
/// Worn equipment and accessories return to the bag; lobby, party protect and pending demigod refs are reset.
pub(super) fn delete_heroes(tx: &Transaction, uid: i64, unwanted: &[i64]) -> Result<Option<String>> {
    if unwanted.is_empty() {
        return Ok(None);
    }
    let mut names = BTreeMap::new();
    for &idx in unwanted {
        let hero = load_hero(tx, uid, idx).context("存档里没有这名角色")?;
        ensure!(hero.hero_table_id != PROTAGONIST, "不能移除{}", catalog().hero_name(PROTAGONIST));
        let name = catalog().hero_name(hero.hero_table_id);
        ensure!(hero.is_lock == 0, "「{name}」已锁定，请先在游戏中解锁");
        let away = "SELECT 1 FROM battle_heroes h JOIN active_battles b USING(stage_key)
                    WHERE h.hero_idx = ?1 AND b.battle_kind = ?2";
        ensure!(
            !tx.prepare(away)?.exists(params![idx, BattleKind::Dungeon.name()])?,
            "「{name}」正在进行中的迷宫队伍里，请先结束或撤退该迷宫再移除"
        );
        for slot in hero.hero_accessory_slot_datas.iter().flatten().flatten() {
            tx.execute(
                "INSERT INTO accessories (uid, table_id, count) VALUES (?1, ?2, 1)
                 ON CONFLICT(uid, table_id) DO UPDATE SET count = count + 1",
                params![uid, slot.accessory_table_id],
            )?;
        }
        tx.execute(
            "UPDATE inheritances SET equip_hero_idx = 0, equip_slot = 0 WHERE uid = ?1 AND equip_hero_idx = ?2",
            params![uid, idx],
        )?;
        tx.execute("UPDATE parties SET protect_hero = 0 WHERE uid = ?1 AND protect_hero = ?2", params![uid, idx])?;
        tx.execute(
            "UPDATE accounts SET lobby_hero_idx = COALESCE(
                 (SELECT hero_idx FROM heroes WHERE uid = ?1 AND hero_table_id = ?3), 0
             ) WHERE uid = ?1 AND lobby_hero_idx = ?2",
            params![uid, idx, PROTAGONIST],
        )?;
        tx.execute(
            "UPDATE accounts SET new_demigod_hero = 0, new_demigod_skill = 0, new_demigod_skill_lv = 0
             WHERE uid = ?1 AND new_demigod_hero = ?2",
            params![uid, idx],
        )?;
        super::mod_ops::forget_removed_hero(tx, uid, idx)?;
        tx.execute("DELETE FROM heroes WHERE uid = ?1 AND hero_idx = ?2", params![uid, idx])?;
        *names.entry(name).or_insert(0usize) += 1;
    }
    let list = names
        .iter()
        .map(|(name, &n)| if n > 1 { format!("「{name}」× {n}") } else { format!("「{name}」") })
        .collect::<Vec<_>>()
        .join("、");
    Ok(Some(format!("移除 {} 名角色：{list}", unwanted.len())))
}

/// Throws equipment away without getting anything for it. What is locked or worn stays.
pub(super) fn delete_gear(tx: &Transaction, uid: i64, unwanted: &[i64]) -> Result<Option<String>> {
    let mut names = BTreeMap::new();
    for idx in unwanted {
        let id = owned_gear(tx, uid, *idx).context("存档里没有这件装备")?.0.data.inheritance_table_id;
        discard(tx, uid, *idx).with_context(|| gear_name(id))?;
        *names.entry(gear_name(id)).or_insert(0) += 1;
    }
    let list = names.iter().map(|(name, n)| format!("「{name}」× {n}")).collect::<Vec<_>>().join("、");
    Ok((!unwanted.is_empty()).then(|| format!("删除 {} 件装备：{list}", unwanted.len())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::edit_ops::SaveEdit;
    use crate::storage::quick_edit::Quick;
    use crate::storage::test_support::*;

    fn ready() -> (Dir, NormalizedStore) {
        let (dir, s) = store();
        protagonist(&s);
        set(&s, "UPDATE accounts SET tutorial_step = 100");
        (dir, s)
    }

    fn heroes(s: &NormalizedStore, heroes: Vec<HeroEdit>) -> Result<Vec<String>> {
        Ok(s.edit(ACC, &SaveEdit { heroes, ..Default::default() })?.0)
    }

    fn gear(s: &NormalizedStore, edit: GearEdit) -> Result<Vec<String>> {
        Ok(s.edit(ACC, &SaveEdit { gear: vec![edit], ..Default::default() })?.0)
    }

    fn why<T: std::fmt::Debug>(r: Result<T>) -> String {
        format!("{:#}", r.unwrap_err())
    }

    fn view(s: &NormalizedStore, idx: i64) -> HeroView {
        s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.idx == idx).unwrap()
    }

    #[test]
    fn a_hero_is_raised_as_far_as_the_protagonist() {
        let (_dir, s) = ready();
        let (main, two) = (protagonist(&s), hero(&s, 2, 5, 1));
        let lv = |hero_idx, lv| HeroEdit { hero_idx, lv: Some(lv), ..Default::default() };
        assert!(why(heroes(&s, vec![lv(two, 6)])).contains("人神现在是 5 级"));
        assert!(why(heroes(&s, vec![lv(main, 61)])).contains("1 到 60"));
        assert_eq!(heroes(&s, vec![lv(two, 40), lv(main, 40)]).unwrap().len(), 2, "the order does not matter");
        let h = saved_hero(&s, two);
        let tables = growth_tables();
        assert_eq!((h.lv, h.exp), (40, tables.exp_for(tables.hero(2).unwrap(), 40)));
        set(&s, "UPDATE heroes SET exp = 0");
        assert_eq!(saved_hero(&s, two).exp, h.exp, "an old save without experience is corrected");
        assert!(why(heroes(&s, vec![lv(main, 10)])).contains("40 级"));
        assert_eq!(heroes(&s, vec![lv(main, 10), lv(two, 9)]).unwrap().len(), 2);
        assert!(why(heroes(&s, vec![lv(999, 1)])).contains("没有这名角色"));
    }

    #[test]
    fn classes_need_what_the_game_asks_for() {
        let (_dir, s) = ready();
        let two = hero(&s, 2, 60, 1);
        let next = view(&s, two).steps;
        assert_eq!((next.len(), next[0].chosen), (1, None));
        let (class, need) = (next[0].choices[0].id, next[0].skills[0].clone());
        let edit = HeroEdit { hero_idx: two, classes: vec![class], ..Default::default() };
        let new_skill = next[0].choices[0].skills.iter().find(|k| k.max > 1).unwrap();
        let skills = vec![(new_skill.id, new_skill.max)];
        heroes(&s, vec![HeroEdit { skills: skills.clone(), ..edit.clone() }]).unwrap();
        let after = view(&s, two);
        assert_eq!((after.steps[0].chosen, after.classes.len()), (Some(class), 3));
        let level = |h: &HeroView, id| h.skills.iter().find(|k| k.id == id).map(|k| (k.min, k.lv));
        assert_eq!(level(&after, need.0), Some((need.2, need.2)), "the skill it needs was raised");
        assert_eq!(level(&after, new_skill.id), Some((1, new_skill.max)));
        assert!(why(heroes(&s, vec![edit])).contains("没有更高的职业"));
        let lower = HeroEdit { hero_idx: two, skills: vec![(need.0, need.2 - 1)], ..Default::default() };
        assert!(why(heroes(&s, vec![lower.clone()])).contains("需要"), "the class would lose its base");
        let back = |class_back| HeroEdit { hero_idx: two, class_back, ..Default::default() };
        assert!(why(heroes(&s, vec![back(2)])).contains("最初的职业"));
        heroes(&s, vec![back(1)]).unwrap();
        let before = view(&s, two);
        assert_eq!((before.steps[0].chosen, before.classes.len()), (None, 2));
        assert_eq!((level(&before, need.0), level(&before, new_skill.id)), (Some((1, need.2)), None));
        heroes(&s, vec![HeroEdit { classes: vec![class], ..back(0) }]).unwrap();
        assert_eq!(level(&view(&s, two), new_skill.id), Some((1, 1)), "nothing is left of the first time");
        // An old save where it is wrong already can still be changed.
        set(&s, "UPDATE hero_skills SET lv = 1");
        heroes(&s, vec![HeroEdit { skills: vec![], rarity: Some(11), ..lower }]).unwrap();
        assert!(why(heroes(&s, vec![HeroEdit { hero_idx: two, skills: vec![(1, 1)], ..Default::default() }]))
            .contains("没有学会"));
    }

    #[test]
    fn god_roads_are_set_freely_and_open_together() {
        let (_dir, s) = ready();
        let (main, two) = (protagonist(&s), hero(&s, 2, 5, 1));
        set(&s, "UPDATE accounts SET tutorial_step_bit = 6");
        let roads = |hero_idx, god_roads: &[(u8, u8)]| {
            heroes(&s, vec![HeroEdit { hero_idx, god_roads: god_roads.to_vec(), ..Default::default() }])
        };
        let levels = || s.roster(ACC).unwrap().god_roads.into_iter().map(|r| r.1).collect::<Vec<_>>();
        assert_eq!(s.roster(ACC).unwrap().god_roads[2], (3, 0, 6));
        assert_eq!(roads(main, &[(2, 5)]).unwrap().len(), 5);
        assert_eq!(levels(), [1, 5, 1, 1, 1]);
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.tutorial_step_bit, 6 | 1 << 39);
        assert_eq!(roads(main, &[(2, 4)]).unwrap(), ["人神：狩猎之路 5 → 4 级"]);
        roads(main, &[(1, 50), (3, 6)]).unwrap();
        assert_eq!(levels(), [50, 4, 6, 1, 1]);
        for (wrong, text) in [((1, 51), "1 到 50"), ((3, 0), "1 到 6"), ((0, 1), "没有编号"), ((6, 1), "没有编号")]
        {
            assert!(why(roads(main, &[wrong])).contains(text));
        }
        assert!(why(roads(two, &[(1, 2)])).contains("只有人神"));
    }

    #[test]
    fn every_skill_of_the_protagonist_has_its_place() {
        let (_dir, s) = ready();
        let h = view(&s, protagonist(&s));
        let all: Vec<_> = h.skills.iter().chain(&h.learnable).collect();
        let count = |f: &dyn Fn(&SkillView) -> bool| all.iter().filter(|k| f(k)).count();
        assert_eq!(all.len(), 41);
        assert_eq!((count(&|k| k.normal_attack), count(&|k| k.tree.is_some())), (3, 24));
        assert!((1..=4).all(|tree| count(&|k| k.tree == Some(tree)) == 6));
        assert!(all.iter().all(|k| k.max == 10 && !k.name.is_empty()));
    }

    #[test]
    fn the_protagonist_has_no_weapon_skin_slot() {
        let (_dir, s) = ready();
        let main = s.roster(ACC).unwrap().heroes.into_iter().find(|h| h.id == PROTAGONIST).unwrap();
        assert_eq!((main.weapon_skin_slot, main.own_weapon.is_none()), (None, true));
        let edit = |e: HeroEdit| heroes(&s, vec![HeroEdit { hero_idx: main.idx, ..e }]);
        assert!(why(edit(HeroEdit { weapon_skin_slot: true, ..Default::default() })).contains("没有武器外观槽"));
        assert!(why(edit(HeroEdit { rarity: Some(7), ..Default::default() })).contains("1 阶 到 6 阶"));
    }

    #[test]
    fn every_hero_can_get_everything_the_view_offers() {
        let (_dir, s) = ready();
        s.edit(ACC, &SaveEdit { quick: vec![Quick::AllGuards], ..Default::default() }).unwrap();
        let max_lv = growth_tables().values.max_hero_level;
        set(&s, &format!("UPDATE heroes SET lv = {max_lv}"));
        let roster = s.roster(ACC).unwrap().heroes;
        let full = |h: &HeroView| {
            assert!(h.rarity >= h.min_rarity && h.rarity <= h.max_rarity, "{}", h.name);
            let chosen: Vec<&ClassView> = h.steps.iter().map(|n| n.choices.last().unwrap()).collect();
            let all = h.skills.iter().chain(&h.learnable).chain(chosen.iter().flat_map(|c| &c.skills));
            HeroEdit {
                hero_idx: h.idx,
                lv: None,
                class_back: 0,
                rarity: Some(h.max_rarity),
                classes: chosen.iter().map(|c| c.id).collect(),
                skills: all.map(|k| (k.id, k.max)).collect(),
                god_roads: if h.id == PROTAGONIST { GOD_ROADS.map(|k| (k, road_end(k))).collect() } else { vec![] },
                demigod: h.demigod_skills.last().map(|d| (d.id, d.max)),
                traits: if h.id == PROTAGONIST {
                    vec![]
                } else {
                    vec![(1, 126), (2, 0), (3, 0), (4, 0), (5, 0), (6, 127)]
                },
                lock_skins: Vec::new(),
                friendship: (h.max_friendship > 0).then_some(h.max_friendship),
                skins: h.skins.iter().filter(|k| !k.free).map(|k| k.id).collect(),
                skin: h.skins.last().map(|k| k.id),
                weapon_skin_slot: h.weapon_skin_slot.is_some(),
                own_weapon: h.own_weapon.is_some().then_some(5),
            }
        };
        let edits: Vec<_> = roster.iter().map(full).collect();
        assert!(edits.iter().map(|e| e.classes.len()).sum::<usize>() > 10);
        for id in roster.iter().filter_map(|h| growth_tables().own_weapon(h.id)) {
            weapon(&s, id);
        }
        heroes(&s, edits.clone()).unwrap();
        let rest: Vec<_> = edits.iter().map(|e| HeroEdit { classes: vec![], ..e.clone() }).collect();
        assert!(why(heroes(&s, rest)).contains("没有需要修改"), "a second time changes nothing");
        for (after, edit) in s.roster(ACC).unwrap().heroes.into_iter().zip(edits) {
            assert!(after.steps.iter().all(|k| k.chosen.is_some()) && after.learnable.is_empty(), "{}", after.name);
            assert!(after.skills.iter().all(|k| k.lv == k.max), "{}", after.name);
            assert_eq!((after.rarity, after.friendship), (after.max_rarity, after.max_friendship));
            assert_eq!(after.demigod, edit.demigod);
            assert!(after.skins.iter().all(|k| k.owned) && after.weapon_skin_slot != Some(false));
            assert_eq!(after.skin, after.skins.last().map_or(0, |k| k.id));
            assert!(after.own_weapon.is_none_or(|w| w.skill_lv == 5));
        }
    }

    #[test]
    fn every_class_can_be_taken_back_and_taken_again() {
        let (_dir, s) = ready();
        s.edit(ACC, &SaveEdit { quick: vec![Quick::AllGuards], ..Default::default() }).unwrap();
        hero(&s, 501, 1, 5);
        let look = || -> Vec<HeroView> { s.roster(ACC).unwrap().heroes.into_iter().filter(|h| h.id != 1).collect() };
        let step =
            |h: &HeroView, class_back, classes| HeroEdit { hero_idx: h.idx, class_back, classes, ..Default::default() };
        let start = look();
        let can: Vec<&HeroView> = start.iter().filter(|h| !h.steps.is_empty()).collect();
        assert!(can.len() > 10 && can.iter().any(|h| h.steps.iter().any(|k| k.choices.len() > 1)));
        let all = |h: &HeroView| h.steps.iter().map(|k| k.choices[0].id).collect::<Vec<_>>();
        heroes(&s, can.iter().map(|h| step(h, 0, all(h))).collect()).unwrap();
        for h in look() {
            assert!(h.steps.iter().all(|k| k.chosen == Some(k.choices[0].id)), "{}", h.name);
        }
        heroes(&s, can.iter().map(|h| step(h, h.steps.len(), vec![])).collect()).unwrap();
        for (old, new) in start.iter().zip(look()) {
            let ids = |h: &HeroView| h.skills.iter().map(|k| k.id).collect::<Vec<_>>();
            assert_eq!((ids(old), &old.classes), (ids(&new), &new.classes), "{}", old.name);
        }
        // Only one of the two second classes teaches what both third ones need.
        let elf = start.iter().find(|h| h.id == 501).unwrap();
        assert!(why(heroes(&s, vec![step(elf, 0, vec![45, 47])])).contains("强袭"));
        heroes(&s, vec![step(elf, 0, vec![45])]).unwrap();
        heroes(&s, vec![step(elf, 1, vec![44, 47])]).unwrap();
        let elf = look().into_iter().find(|h| h.id == 501).unwrap();
        assert_eq!(elf.steps.iter().map(|k| k.chosen).collect::<Vec<_>>(), [Some(44), Some(47)]);
        assert!(!elf.skills.iter().any(|k| k.id == 10252), "the skill of the other class is gone");
    }

    #[test]
    fn a_weapon_of_the_former_class_goes_back_into_the_bag() {
        let (_dir, s) = ready();
        let two = hero(&s, 2, 1, 1);
        weapon(&s, growth_tables().own_weapon(2).unwrap());
        heroes(&s, vec![HeroEdit { hero_idx: two, own_weapon: Some(3), ..Default::default() }]).unwrap();
        assert_eq!(view(&s, two).own_weapon.unwrap().skill_lv, 3);
        heroes(&s, vec![HeroEdit { hero_idx: two, own_weapon: Some(1), ..Default::default() }]).unwrap();
        assert_eq!(view(&s, two).own_weapon.unwrap().skill_lv, 1, "it can go down as well");
        assert!(why(heroes(&s, vec![HeroEdit { hero_idx: two, own_weapon: Some(6), ..Default::default() }]))
            .contains("1 到 5"));
        set(&s, &format!("UPDATE inheritances SET equip_hero_idx = {two}, equip_slot = 1"));
        let class = view(&s, two).steps[0].choices[0].id;
        let worn = || s.roster(ACC).unwrap().gear.iter().filter(|g| !g.hero.is_empty()).count();
        heroes(&s, vec![HeroEdit { hero_idx: two, classes: vec![class], ..Default::default() }]).unwrap();
        assert_eq!(worn(), 1, "the same kind of weapon stays");
        let fits = growth_tables().classes[&class].weapon;
        let wrong =
            catalog().gear.iter().find(|g| growth_tables().gear(g.0).is_some_and(|g| g.is_weapon() && g.sub != fits));
        set(&s, &format!("UPDATE inheritances SET table_id = {}", wrong.unwrap().0));
        heroes(&s, vec![HeroEdit { hero_idx: two, class_back: 1, ..Default::default() }]).unwrap();
        assert_eq!(worn(), 0);
    }

    #[test]
    fn a_demigod_needs_its_rarity_and_forgets_the_drawn_skill() {
        let (_dir, s) = ready();
        let (two, seven) = (hero(&s, 2, 1, 5), hero(&s, 7, 1, 4));
        let edit = HeroEdit { hero_idx: seven, demigod: Some((10961, 5)), ..Default::default() };
        assert!(why(heroes(&s, vec![HeroEdit { hero_idx: two, ..edit.clone() }])).contains("不能成为半神"));
        assert!(why(heroes(&s, vec![edit.clone()])).contains("EX"));
        heroes(&s, vec![HeroEdit { rarity: Some(5), ..edit.clone() }]).unwrap();
        assert!(why(heroes(&s, vec![HeroEdit { demigod: Some((10961, 6)), ..edit.clone() }])).contains("1 到 5"));
        assert!(why(heroes(&s, vec![HeroEdit { demigod: Some((1, 1)), ..edit.clone() }])).contains("没有这种神威"));
        let lower = HeroEdit { hero_idx: seven, rarity: Some(4), ..Default::default() };
        assert!(why(heroes(&s, vec![lower])).contains("半神的品级"));
        set(
            &s,
            &format!(
                "UPDATE accounts SET new_demigod_hero = {seven}, new_demigod_skill = 10962, new_demigod_skill_lv = 1"
            ),
        );
        heroes(&s, vec![HeroEdit { demigod: Some((10963, 2)), ..edit }]).unwrap();
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.new_demigod_skill.0, 0);
    }

    #[test]
    fn traits_can_change_places_but_not_repeat() {
        let (_dir, s) = ready();
        let two = hero(&s, 2, 1, 1);
        let edit = |traits| HeroEdit { hero_idx: two, traits, ..Default::default() };
        heroes(&s, vec![edit(vec![(1, 126), (2, 127), (3, 0), (4, 0), (5, 0), (6, 0)])]).unwrap();
        heroes(&s, vec![edit(vec![(1, 127), (2, 126)])]).unwrap();
        assert_eq!(view(&s, two).traits, [(1, 127), (2, 126)]);
        assert!(why(heroes(&s, vec![edit(vec![(3, 126)])])).contains("不能装两个"));
        assert!(why(heroes(&s, vec![edit(vec![(7, 128)])])).contains("6 个"));
        assert!(why(heroes(&s, vec![edit(vec![(3, 28)])])).contains("不是可以装上的特性"));
        heroes(&s, vec![edit(vec![(1, 0)])]).unwrap();
        assert_eq!(view(&s, two).traits, [(2, 126)]);
    }

    #[test]
    fn the_protagonist_has_no_places_for_traits() {
        let (_dir, s) = ready();
        let main = s.roster(ACC).unwrap().heroes.iter().find(|h| h.id == PROTAGONIST).unwrap().idx;
        let edit = HeroEdit { hero_idx: main, traits: vec![(1, 126)], ..Default::default() };
        assert!(why(heroes(&s, vec![edit])).contains("人神没有特性栏"));
        set(&s, &format!("INSERT INTO hero_traits (hero_idx, pos, trait_id) VALUES ({main}, 1, 126)"));
        assert!(view(&s, main).traits.is_empty(), "what an old launcher put there is not used");
    }

    #[test]
    fn the_best_own_weapon_is_raised() {
        let (_dir, s) = ready();
        let (two, six) = (hero(&s, 2, 1, 1), hero(&s, 6, 1, 1));
        let edit = |hero_idx| HeroEdit { hero_idx, own_weapon: Some(5), ..Default::default() };
        let own = || s.load_account_bundle(ACC).unwrap().weapons;
        let id = growth_tables().own_weapon(2).unwrap();
        assert!(why(heroes(&s, vec![edit(two)])).contains("可以用邮件发送"));
        weapon(&s, id);
        heroes(&s, vec![edit(two)]).unwrap();
        assert_eq!(own().iter().map(|w| (w.data.inheritance_table_id, w.data.skill_lv)).collect::<Vec<_>>(), [(id, 5)]);
        assert!(heroes(&s, vec![edit(two)]).is_err(), "nothing to do");
        set(&s, "UPDATE inheritances SET skill_lv = 2");
        weapon(&s, id);
        heroes(&s, vec![edit(two)]).unwrap();
        assert_eq!(own().iter().map(|w| w.data.skill_lv).collect::<Vec<_>>(), [5, 1]);
        assert!(view(&s, six).own_weapon.is_none());
        assert!(why(heroes(&s, vec![edit(six)])).contains("没有专属武器"));
    }

    #[test]
    fn gear_keeps_to_its_table() {
        let (_dir, s) = ready();
        let sword = weapon(&s, growth_tables().own_weapon(2).unwrap());
        let stigma_id = catalog().gear.iter().find(|g| g.4 && item_tables().option_choices(g.0).0 == 3).unwrap().0;
        let stigma = weapon(&s, stigma_id);
        let one = |idx| s.roster(ACC).unwrap().gear.into_iter().find(|g| g.idx == idx).unwrap();
        let max = one(sword).max_lv;
        let edit = GearEdit { idx: sword, lv: Some(max), skill_lv: Some(5), lock: Some(true), options: None };
        assert_eq!(gear(&s, edit.clone()).unwrap().len(), 3);
        assert_eq!((one(sword).lv, one(sword).skill_lv, one(sword).lock), (max, 5, true));
        assert!(gear(&s, GearEdit { lv: Some(max + 1), ..edit.clone() }).is_err());
        assert!(gear(&s, GearEdit { skill_lv: Some(6), ..edit.clone() }).is_err());
        assert!(why(gear(&s, GearEdit { idx: stigma, skill_lv: Some(3), ..Default::default() })).contains("没有技能"));

        let options = |options| GearEdit { idx: stigma, options: Some(options), ..Default::default() };
        set(&s, &format!("UPDATE accounts SET new_option_gear = {stigma}, new_option_id = 52, new_option_value = 9"));
        gear(&s, options(vec![(52, 10); 3])).unwrap();
        assert_eq!(one(stigma).options, [(52, 10); 3], "the same one three times");
        gear(&s, options(vec![(52, 10), (77, 5), (82, 2)])).unwrap();
        assert_eq!(one(stigma).options, [(52, 10), (77, 5), (82, 2)]);
        assert_eq!(s.load_account_bundle(ACC).unwrap().account.new_option.0, 0);
        for (wrong, text) in [
            (vec![(52, 10), (77, 5)], "3 条"),
            (vec![(52, 11), (77, 5), (82, 2)], "6 到 10"),
            (vec![(53, 10), (77, 5), (82, 2)], "没有属性"),
        ] {
            assert!(why(gear(&s, options(wrong))).contains(text));
        }
        assert!(gear(&s, GearEdit { idx: 999, lv: Some(2), ..Default::default() }).is_err());
    }

    #[test]
    fn gear_in_use_is_not_deleted() {
        let (_dir, s) = ready();
        let id = growth_tables().own_weapon(2).unwrap();
        let (worn, locked, spare) = (weapon(&s, id), weapon(&s, id), weapon(&s, id));
        let two = hero(&s, 2, 1, 1);
        set(&s, &format!("UPDATE inheritances SET equip_hero_idx = {two} WHERE inheritance_idx = {worn}"));
        set(&s, &format!("UPDATE inheritances SET is_lock = 1 WHERE inheritance_idx = {locked}"));
        let delete = |list: &[i64], gear| {
            s.edit(ACC, &SaveEdit { delete_gear: list.to_vec(), gear, ..Default::default() }).map(|done| done.0)
        };
        let left = || s.roster(ACC).unwrap().gear.iter().map(|g| g.idx).collect::<Vec<_>>();
        for wrong in [vec![spare, worn], vec![spare, locked], vec![spare, spare], vec![spare, 999]] {
            assert!(delete(&wrong, vec![]).is_err(), "{wrong:?}");
            assert_eq!(left().len(), 3, "all or nothing");
        }
        let unlock = GearEdit { idx: locked, lock: Some(false), ..Default::default() };
        assert!(delete(&[spare, locked], vec![unlock]).unwrap().iter().any(|line| line.contains("× 2")));
        assert_eq!(left(), [worn]);
    }

    #[test]
    fn a_costume_is_worn_only_once_unlocked() {
        let (_dir, s) = ready();
        let two = hero(&s, 2, 1, 1);
        let skin = view(&s, two).skins.iter().find(|k| !k.free).unwrap().id;
        let edit = HeroEdit { hero_idx: two, skin: Some(skin), ..Default::default() };
        assert!(why(heroes(&s, vec![edit.clone()])).contains("还没解锁"));
        assert!(why(heroes(&s, vec![HeroEdit { skin: Some(65_000), ..edit.clone() }])).contains("没有这件服装"));
        heroes(&s, vec![HeroEdit { skins: vec![skin], ..edit }]).unwrap();
        assert_eq!(view(&s, two).skin, skin);
        let lock = HeroEdit { hero_idx: two, lock_skins: vec![skin], ..Default::default() };
        let other = HeroEdit { lock_skins: vec![skin + 1], ..lock.clone() };
        assert!(why(heroes(&s, vec![other])).contains("没有需要修改"), "only what was named");
        assert!(heroes(&s, vec![lock.clone()]).unwrap()[0].contains("锁定服装"));
        let after = view(&s, two);
        assert!(
            after.skins.iter().all(|k| k.owned == k.free) && after.skins.iter().any(|k| k.free && k.id == after.skin)
        );
        assert!(why(heroes(&s, vec![lock])).contains("没有需要修改"), "a second time there is nothing to take");
    }

    #[test]
    fn only_released_guards_join_one_by_one() {
        let (_dir, s) = ready();
        let join = |list: &[i32]| s.edit(ACC, &SaveEdit { new_heroes: list.to_vec(), ..Default::default() });
        let missing = s.roster(ACC).unwrap().missing;
        let id = missing[0].0;
        join(&[id]).unwrap();
        let after = s.roster(ACC).unwrap();
        assert_eq!(after.missing.len(), missing.len() - 1);
        assert!(after.missing.iter().all(|m| m.0 != id));
        for wrong in [id, 24, 99_999] {
            assert!(join(&[wrong]).is_err(), "{wrong}");
        }
    }

    #[test]
    fn friendship_starts_at_the_score_of_its_level() {
        let (_dir, s) = ready();
        let (two, six) = (hero(&s, 2, 1, 1), hero(&s, 6, 1, 1));
        let edit = |hero_idx, lv| HeroEdit { hero_idx, friendship: Some(lv), ..Default::default() };
        heroes(&s, vec![edit(two, 3)]).unwrap();
        assert_eq!((saved_hero(&s, two).friendship_lv, saved_hero(&s, two).friendship_score), (3, 600));
        assert!(why(heroes(&s, vec![edit(two, 6)])).contains("最高 5 级"));
        assert!(why(heroes(&s, vec![edit(six, 1)])).contains("没有好感度"));
    }

    #[test]
    fn a_costume_gift_in_the_bag_is_marked_distinct_from_locked() {
        let (_dir, s) = ready();
        let three = hero(&s, 3, 1, 3);
        let skin = |s: &NormalizedStore| view(s, three).skins.into_iter().find(|k| k.id == 66).unwrap();
        // Costume 66 for hero 3 is unlocked by gift item 2019.
        assert!(!skin(&s).owned && !skin(&s).in_bag);
        give(&s, 2019, 1);
        assert!(!skin(&s).owned && skin(&s).in_bag, "bag holds gift item 2019 -> giftable in game");
        // Unlocking the costume clears `in_bag` because it is now owned.
        heroes(&s, vec![HeroEdit { hero_idx: three, skins: vec![66], ..Default::default() }]).unwrap();
        assert!(skin(&s).owned && !skin(&s).in_bag);
        // Locking it again while the gift item is still in the bag restores `in_bag`.
        heroes(&s, vec![HeroEdit { hero_idx: three, lock_skins: vec![66], ..Default::default() }]).unwrap();
        assert!(!skin(&s).owned && skin(&s).in_bag);
        // Consuming the item to 0 clears `in_bag`.
        set(&s, "UPDATE items SET count = 0 WHERE item_table_id = 2019");
        assert!(!skin(&s).owned && !skin(&s).in_bag);
    }

    #[test]
    fn removal_cleans_only_the_removed_hero_stash() {
        let (_dir, s) = ready();
        let idx = hero(&s, 2, 1, 3);
        let other = protagonist(&s);
        let conn = s.connect().unwrap();
        for (source, key) in [("hero_skins", idx), ("dominions", idx), ("hero_skins", other), ("items", idx)] {
            conn.execute(
                "INSERT INTO put_away(uid, source, content) SELECT uid, ?1, ?2 FROM accounts",
                params![source, serde_json::json!({"hero_idx": key}).to_string()],
            )
            .unwrap();
        }
        let count = || conn.query_row("SELECT count(*) FROM put_away", [], |r| r.get::<_, i64>(0)).unwrap();
        let edit = SaveEdit { delete_heroes: vec![idx], ..Default::default() };
        s.preview_edit(ACC, &edit).unwrap();
        assert_eq!(count(), 4);
        s.edit(ACC, &edit).unwrap();
        assert_eq!(count(), 2);
        let remaining: String = conn
            .query_row("SELECT content FROM put_away WHERE source = 'hero_skins'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, serde_json::json!({"hero_idx": other}).to_string());
    }

    #[test]
    fn unlock_hidden_costume_with_gift() {
        let (_dir, s) = ready();
        let (skin, owner, gift) = catalog()
            .skins()
            .filter_map(|(id, _, _)| {
                let row = growth_tables().skin(id)?;
                (catalog().is_unused_skin(id) && row.1 > 0 && row.0 > 1 && growth_tables().hero(row.0).is_some())
                    .then_some((id, row.0, row.1))
            })
            .min()
            .unwrap();
        let idx = hero(&s, owner, 1, 3);
        let unlock = || heroes(&s, vec![HeroEdit { hero_idx: idx, skins: vec![skin], ..Default::default() }]);
        assert!(unlock().is_err());
        give(&s, gift, 1);
        assert!(view(&s, idx).skins.iter().any(|k| k.id == skin && k.in_bag));
        unlock().unwrap();
        assert!(view(&s, idx).skins.iter().any(|k| k.id == skin && k.owned));
    }

    #[test]
    fn heroes_can_be_removed_cleanly_except_protagonist_and_dungeon() {
        let (_dir, s) = ready();
        let main = protagonist(&s);
        let guard = hero(&s, 2, 10, 4);
        let merc = hero(&s, 501, 5, 3);
        let sword = weapon(&s, growth_tables().own_weapon(2).unwrap());
        set(&s, &format!("UPDATE inheritances SET equip_hero_idx = {guard}, equip_slot = 1 WHERE inheritance_idx = {sword}"));
        grant(&s, crate::storage::ledger::Good::Accessory { id: 1000, count: 1 });
        s.wear_accessory(
            ACC,
            guard,
            crate::dto::HeroAccessorySlotData {
                slot_idx: 0,
                accessory_table_id: 1000,
                born_type: 1,
                size_x: 1000,
                ..Default::default()
            },
        )
        .unwrap();
        let skin = view(&s, guard).skins.iter().find(|k| !k.free).unwrap().id;
        heroes(&s, vec![HeroEdit { hero_idx: guard, skins: vec![skin], skin: Some(skin), ..Default::default() }]).unwrap();
        set(
            &s,
            &format!(
                "INSERT INTO party_heroes SELECT uid, 1, 1, {guard}, 2 FROM accounts;
                 UPDATE parties SET protect_hero = {guard};
                 UPDATE accounts SET lobby_hero_idx = {guard}, new_demigod_hero = {guard}, new_demigod_skill = 10961, new_demigod_skill_lv = 2;
                 UPDATE heroes SET is_lock = 1 WHERE hero_idx = {merc};"
            ),
        );

        let remove = |list: &[i64]| s.edit(ACC, &SaveEdit { delete_heroes: list.to_vec(), ..Default::default() });
        // Refusals leave state intact.
        assert!(why(remove(&[main])).contains("人神"));
        assert!(why(remove(&[999])).contains("没有这名角色"));
        assert!(why(remove(&[guard, guard])).contains("没有这名角色"));
        assert!(why(s.edit(
            ACC,
            &SaveEdit {
                heroes: vec![HeroEdit { hero_idx: guard, lv: Some(5), ..Default::default() }],
                delete_heroes: vec![guard],
                ..Default::default()
            }
        ))
        .contains("同时"));

        assert!(view(&s, merc).locked);
        assert!(why(remove(&[guard, merc])).contains("锁定"));
        assert!(s.roster(ACC).unwrap().heroes.iter().any(|h| h.idx == guard));
        s.set_hero_lock(ACC, merc, false).unwrap();
        assert!(!view(&s, merc).locked);

        // Hero in an active dungeon cannot be removed.
        set(
            &s,
            &format!(
                "INSERT INTO active_battles (stage_key, uid, battle_kind, stage_id, started_at_ms)
                 SELECT 42, uid, 'dungeon', 1, 1000 FROM accounts;
                 INSERT INTO battle_heroes (stage_key, hero_idx, hp, max_hp) VALUES (42, {merc}, 100, 100);"
            ),
        );
        assert!(why(remove(&[merc])).contains("迷宫"));
        set(&s, "DELETE FROM active_battles WHERE stage_key = 42");

        // Preview reports removal without changing the save.
        let preview = s.preview_edit(ACC, &SaveEdit { delete_heroes: vec![guard], ..Default::default() }).unwrap();
        assert_eq!(preview.len(), 1);
        assert!(preview[0].contains("移除 1 名角色") && preview[0].contains(&catalog().hero_name(2)));
        assert!(s.roster(ACC).unwrap().heroes.iter().any(|h| h.idx == guard));

        // Removing guard and unlocked mercenary cleans all references and returns gear & accessories.
        let (done, _) = remove(&[guard, merc]).unwrap();
        assert_eq!(done.len(), 1);
        assert!(done[0].contains("移除 2 名角色"));
        let bundle = s.load_account_bundle(ACC).unwrap();
        assert_eq!(bundle.heroes.iter().map(|h| h.hero_idx).collect::<Vec<_>>(), [main]);
        assert_eq!(bundle.account.lobby_hero_idx, main);
        assert_eq!(bundle.account.new_demigod_skill, (0, 0, 0));
        assert!(bundle.skins.iter().all(|k| k.hero_idx != guard));
        assert_eq!((bundle.weapons[0].hero_idx, bundle.weapons[0].data.equip_slot), (0, 0));
        let acc_cnt = s.accessories(ACC).unwrap().into_iter().find(|a| a.accessory_table_id == 1000).map_or(0, |a| a.count);
        assert_eq!(acc_cnt, 1, "worn accessory returns to bag");
        let (_, fixes) = crate::sanitizer::build_sanitized_all_user_data(bundle);
        assert!(fixes.is_empty(), "sanitized login data has no dangling refs: {fixes:?}");

        // Removed guard reappears in missing and can be re-added.
        assert!(s.roster(ACC).unwrap().missing.iter().any(|m| m.0 == 2));
        s.edit(ACC, &SaveEdit { new_heroes: vec![2], ..Default::default() }).unwrap();
        assert!(s.roster(ACC).unwrap().heroes.iter().any(|h| h.id == 2));
    }
}

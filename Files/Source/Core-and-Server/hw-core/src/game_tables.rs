//! Original game tables embedded at build time. `Code-Generator/build_login_tables.py` writes the file.

use std::collections::HashMap;

use serde::Deserialize;

use crate::dto::{DailyStageEventData, HeroData, HeroSkillData, HeroTraitData};
use crate::growth_tables::growth_tables;
use crate::reset_clock::day_number;
use crate::table::Table;

pub const PROTAGONIST: i32 = 1;

#[derive(Deserialize)]
pub struct GameTables {
    pub game_version: String,
    #[serde(deserialize_with = "heroes_by_id")]
    heroes: HashMap<i32, HeroRow>,
    daily_stages: Vec<DailyStageBracket>,
    /// Every item of the game with its Chinese name, empty where the game has none.
    items: HashMap<i32, String>,
}

#[derive(Deserialize)]
pub struct HeroRow {
    id: i32,
    pub rarity: u8,
    friendship_traits: Vec<u16>,
}

#[derive(Deserialize)]
struct DailyStageBracket {
    lv_min: u16,
    lv_max: u16,
    picks: Vec<StagePick>,
}

#[derive(Deserialize)]
struct StagePick {
    count: usize,
    stages: Vec<i32>,
}

fn heroes_by_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<HashMap<i32, HeroRow>, D::Error> {
    Ok(Vec::<HeroRow>::deserialize(d)?.into_iter().map(|h| (h.id, h)).collect())
}

pub fn tables() -> &'static GameTables {
    static TABLES: Table<GameTables> = Table::new("login", include_str!("../data/login_tables.json"));
    TABLES.get()
}

impl GameTables {
    pub fn hero(&self, hero_table_id: i32) -> Option<&HeroRow> {
        self.heroes.get(&hero_table_id)
    }

    pub fn item_name(&self, item_table_id: i32) -> Option<&str> {
        self.items.get(&item_table_id).map(String::as_str)
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Different daily stages for the commander level; the choice changes with the day only.
    pub fn daily_stages(&self, faith_lv: u16, uid: i64, now_ms: i64) -> Vec<DailyStageEventData> {
        let bracket = self
            .daily_stages
            .iter()
            .find(|b| (b.lv_min..=b.lv_max).contains(&faith_lv))
            .or_else(|| self.daily_stages.last());
        let picks = bracket.map_or(&[][..], |b| &b.picks);
        let chosen = picks.iter().enumerate().flat_map(|(i, pick)| {
            let first = (day_number(now_ms) + uid + i as i64).rem_euclid(pick.stages.len().max(1) as i64) as usize;
            pick.stages.iter().cycle().skip(first).take(pick.count.min(pick.stages.len()))
        });
        chosen
            .enumerate()
            .map(|(i, stage)| DailyStageEventData { stage_event_table_id: *stage, is_complete: 0, index: i as i8 })
            .collect()
    }
}

/// Fills in what the game derives from the hero id, and keeps what the save adds to it: chosen classes,
/// skill levels, learned skills, rolled and common traits, equipment and accessories. Values out of range are corrected.
pub fn complete_hero(hero: &mut HeroData) {
    let row = tables().hero(hero.hero_table_id);
    let growth = growth_tables().hero(hero.hero_table_id);
    // A level from an older save may come without its experience, and the client would show nonsense.
    hero.exp = hero.exp.max(growth.map_or(0, |g| growth_tables().exp_for(g, hero.lv)));
    hero.friendship_lv = hero.friendship_lv.min(growth_tables().max_friendship(hero.hero_table_id));
    let (start, _) = growth_tables().friendship_scores(hero.hero_table_id, hero.friendship_lv);
    let max_score = growth_tables().max_friendship_score(hero.hero_table_id);
    hero.friendship_score = hero.friendship_score.clamp(start, max_score);
    let steps = growth.map_or(&[][..], |g| &g.steps);
    let grade = usize::try_from(hero.class_grade).unwrap_or(0).clamp(growth.map_or(0, |g| g.start), steps.len());
    let chosen = hero.selected_class_types.take().unwrap_or_default();
    let mut classes: Vec<u16> = Vec::new();
    for (i, step) in steps[..grade].iter().enumerate() {
        let choice = chosen.get(i).filter(|c| step.classes.contains(c)).or(step.classes.first());
        classes.extend(choice);
    }

    let mut skills: Vec<HeroSkillData> = Vec::new();
    let start = if hero.hero_table_id == PROTAGONIST { &growth_tables().start_skills[..] } else { &[] };
    let of_classes = classes.iter().filter_map(|c| growth_tables().classes.get(c)).flat_map(|c| &c.skills);
    for id in of_classes.chain(start) {
        if !skills.iter().any(|s| s.skill_table_id == *id) {
            skills.push(HeroSkillData { skill_table_id: *id, skill_lv: 1 });
        }
    }
    for saved in hero.hero_skill_datas.take().into_iter().flatten().flatten() {
        let skill_lv = saved.skill_lv.clamp(1, growth_tables().max_skill_level(saved.skill_table_id));
        match skills.iter_mut().find(|s| s.skill_table_id == saved.skill_table_id) {
            Some(skill) => skill.skill_lv = skill_lv,
            None => skills.push(HeroSkillData { skill_lv, ..*saved }),
        }
    }
    hero.hero_skill_datas = Some(skills.into_iter().map(|s| Some(Box::new(s))).collect());

    hero.class_grade = classes.len() as i8;
    // The client reads index 2 without a length check; 0 marks a class that is not reached yet.
    classes.resize(3, 0);
    hero.selected_class_types = Some(classes);

    let mut traits = growth.map_or(Vec::new(), |g| g.traits.clone());
    if let (Some(row), Some(last)) = (row, traits.get_mut(3)) {
        let level = usize::from(hero.friendship_lv).min(row.friendship_traits.len());
        if level > 0 {
            *last = row.friendship_traits[level - 1];
        }
    }
    let capability = hero.hero_capability_data.get_or_insert_default();
    for rolled in capability.inherent_trait_datas.take().into_iter().flatten().flatten() {
        if let Some(place @ 0) = traits.get_mut(usize::from(rolled.pos_idx)) {
            *place = rolled.trait_id;
        }
    }
    let inborn = traits.into_iter().enumerate().filter(|(_, id)| *id > 0);
    capability.inherent_trait_datas =
        Some(inborn.map(|(i, trait_id)| Some(Box::new(HeroTraitData { pos_idx: i as u8, trait_id }))).collect());
    capability.common_trait_datas.get_or_insert_default();
    capability.equip_inheritance_datas.get_or_insert_default();
    hero.rarity_level = hero.rarity_level.max(row.map_or(1, |r| r.rarity));
    hero.hero_demi_god_data.get_or_insert_default();
    hero.hero_accessory_slot_datas.get_or_insert_default();
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_076_574_000;

    #[test]
    fn embedded_tables_load_and_contain_no_mod_heroes() {
        let t = tables();
        assert_eq!(t.game_version, "1.62.0");
        assert_eq!(t.heroes.len(), 93);
        assert!(t.heroes.values().all(|h| h.id <= 1000));
    }

    #[test]
    fn the_protagonist_starts_with_all_start_skills() {
        let mut h = HeroData { hero_table_id: PROTAGONIST, ..Default::default() };
        complete_hero(&mut h);
        assert_eq!((h.rarity_level, h.class_grade), (1, 1));
        assert_eq!(h.selected_class_types, Some(vec![2, 0, 0]));
        let traits = h.hero_capability_data.unwrap().inherent_trait_datas.unwrap();
        assert_eq!(traits.iter().flatten().map(|t| t.trait_id).collect::<Vec<_>>(), [28, 65001, 63, 29]);
        let skills: Vec<_> =
            h.hero_skill_datas.iter().flatten().flatten().map(|s| (s.skill_table_id, s.skill_lv)).collect();
        assert_eq!(skills, [10461, 10473, 10462, 10463, 10525].map(|id| (id, 1)));
        // An older save has only the first one, and what was learned stays.
        let raised = HeroSkillData { skill_table_id: 10462, skill_lv: 4 };
        let mut old = HeroData {
            hero_table_id: PROTAGONIST,
            hero_skill_datas: Some(vec![Some(Box::new(raised))]),
            ..Default::default()
        };
        complete_hero(&mut old);
        let level =
            |id| old.hero_skill_datas.iter().flatten().flatten().find(|s| s.skill_table_id == id).map(|s| s.skill_lv);
        assert_eq!((level(10462), level(10525)), (Some(4), Some(1)));
        let mut guard = HeroData { hero_table_id: 2, ..Default::default() };
        complete_hero(&mut guard);
        assert!(guard.hero_skill_datas.iter().flatten().flatten().all(|s| s.skill_table_id != 10525));
    }

    #[test]
    fn saved_growth_is_kept_and_corrected() {
        let skill = |skill_table_id, skill_lv| Some(Box::new(HeroSkillData { skill_table_id, skill_lv }));
        let mut h = HeroData {
            hero_table_id: 2,
            class_grade: 9,
            selected_class_types: Some(vec![17, 999]),
            hero_skill_datas: Some(vec![skill(10052, 3), skill(10416, 200), skill(10464, 2)]),
            ..Default::default()
        };
        complete_hero(&mut h);
        assert_eq!((h.class_grade, h.selected_class_types), (3, Some(vec![17, 18, 19])));
        let level =
            |id| h.hero_skill_datas.iter().flatten().flatten().find(|s| s.skill_table_id == id).unwrap().skill_lv;
        assert_eq!((level(10052), level(10464)), (3, 2));
        assert_eq!(level(10416), growth_tables().max_skill_level(10416));
    }

    #[test]
    fn friendship_level_upgrades_the_fourth_trait_and_is_bounded() {
        let fourth = |lv| {
            let mut h = HeroData { hero_table_id: 10, friendship_lv: lv, ..Default::default() };
            complete_hero(&mut h);
            h.hero_capability_data.unwrap().inherent_trait_datas.unwrap()[3].as_ref().unwrap().trait_id
        };
        assert_eq!((fourth(1), fourth(5), fourth(255)), (55017, 55021, 55021));
    }

    #[test]
    fn daily_stages_are_distinct_and_stable_within_a_day() {
        let ids = |now| tables().daily_stages(1, 1, now).iter().map(|s| s.stage_event_table_id).collect::<Vec<_>>();
        let mut today = ids(NOW);
        assert_eq!(today, ids(NOW + 1000));
        today.sort();
        today.dedup();
        assert_eq!(today.len(), 4);
        assert!(!tables().daily_stages(u16::MAX, 1, NOW).is_empty());
    }
}

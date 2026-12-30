//! Classes and skills that only a new hero has. A hero has the skills of its classes, one class after the other.

use anyhow::{ensure, Context, Result};
use hw_core::table::{CLASS_IDS, SKILL_IDS};
use serde_json::{json, Map, Value as Json};

use super::hero::columns;
use super::{one, Copy, Work};
use crate::manifest::{Files, Hero, Skill, Text};
use crate::table::LANGUAGES;

/// Between the least and the most damage of a hit, as almost all skills of the game have it.
const SPREAD: f64 = 1.21;

/// How a text of the game shows a number that grows with the level.
const EACH_LEVEL: &str = "{}";

impl Work<'_> {
    /// Says what the row of the hero has to have for them.
    pub(super) fn skills(&mut self, hero: &Hero, files: &Files, growth: &Json) -> Result<Map<String, Json>> {
        let mut fixed = Vec::new();
        for skill in &hero.skills {
            if !self.skill(skill, files, growth).with_context(|| format!("技能 {} 做不出来", skill.id))? {
                fixed.push(skill.id);
            }
        }
        if hero.classes.is_empty() {
            return Ok(Map::new());
        }
        let steps = growth["heroes"][hero.like.to_string()]["steps"].as_array().map_or(0, Vec::len);
        ensure!(hero.classes.len() == steps, "模板角色有 {steps} 个职业，classes 里也要写 {steps} 个");
        for class in &hero.classes {
            let mut keys = Vec::new();
            for id in &class.skills {
                ensure!(!fixed.contains(id), "技能 {id} 的模板不能升级，职业不能用它");
                let table = self.table("SkillList")?;
                let row = table.matching(&one("SkillListIntID", json!(id)))?.first().copied();
                let row = row.with_context(|| format!("职业 {} 的技能 {id} 不存在", class.id))?;
                keys.push(table.cell(row, "SkillKey")?.as_str().context("an unknown row")?.to_string());
            }
            ensure!(CLASS_IDS.contains(&class.id), "{}", range("职业", class.id, CLASS_IDS.start(), CLASS_IDS.end()));
            let mut set = class.set.clone();
            set.extend(columns(json!({
                "ClassEnum": class.id, "HeroClassIntID": class.id,
                "ClassOwnSkillSets": {"defaultKeys": keys, "defaultIntIDs": class.skills, "firstKeys": keys},
            })));
            let copy = Copy { old: vec![class.like], new: vec![class.id], names: None };
            let like = one("HeroClassIntID", json!(class.like));
            ensure!(!self.copy_rows("HeroClass", &like, &set, &copy)?.is_empty(), "游戏里没有职业 {}", class.like);
            self.copy_rows("DescriptionClass", &like, &one("HeroClassIntID", json!(class.id)), &copy)?;
            // The game shows the word for the number of the class, and there is none for a new one.
            self.texts.insert(format!("HeroClassType.{}", class.id), class.name.clone());
            if let Some(text) = &class.text {
                self.texts.insert(format!("DescriptionClass.DescriptionText1.{}", class.id), text.clone());
            }
            let weapon = &growth["classes"][class.like.to_string()]["weapon"];
            let id = class.id.to_string();
            self.tell_server("growth", json!({"classes": {&id: {"skills": class.skills, "weapon": weapon}}}));
            self.tell_server("catalog", json!({"classes": {&id: class.name.of(LANGUAGES[0])}}));
        }
        self.class_map(&hero.classes)?;
        let classes: Vec<Json> = hero.classes.iter().map(|c| json!({"heroClassType": [c.id]})).collect();
        // What the other hero has to learn first is not among these skills.
        // Empty lists (not null): `Panel_Gacha_Detail.SetHeroData` reads `.Count` without null checks
        // whenever `HeroInbornClassHold >= 2`.
        Ok(columns(json!({
            "heroClassSequentials": classes,
            "HeroSkillLevelSets": {
                "secondClassSkillListIds": [], "secondClassSkillLevels": [],
                "thirdClassSkillListIds": [], "thirdClassSkillLevels": [],
            },
        })))
    }

    /// Says if a hero can learn it. The skills of weapons grow with the weapon instead.
    fn skill(&mut self, skill: &Skill, files: &Files, growth: &Json) -> Result<bool> {
        ensure!(SKILL_IDS.contains(&skill.id), "{}", range("技能", skill.id, SKILL_IDS.start(), SKILL_IDS.end()));
        let is_word = !skill.key.is_empty() && skill.key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        ensure!(is_word, "key 只能用英文字母、数字和下划线");
        let table = self.table("SkillList")?;
        ensure!(table.matching(&one("SkillKey", json!(skill.key)))?.is_empty(), "key「{}」已经有了", skill.key);
        let like = one("SkillKey", json!(skill.like));
        let row = *table.matching(&like)?.first().with_context(|| format!("游戏里没有技能「{}」", skill.like))?;
        let whole = |cell: &rmpv::Value| Some(cell.as_i64()? as i32);
        let old = whole(table.cell(row, "SkillListIntID")?).context("an unknown row")?;
        let old_text = whole(table.cell(row, "SkillDescription")?).context("an unknown row")?;
        let icon = table.cell(row, "SkillIconIDGrid")?.as_str().unwrap_or_default().to_string();
        let copy = Copy { old: vec![old_text], new: vec![skill.id], names: None };

        let mut set = skill.set.clone();
        set.insert("SkillKey".into(), json!(skill.key));
        set.insert("SkillListIntID".into(), json!(skill.id));
        set.insert("SkillDescription".into(), json!(skill.id));
        if let Some(icon) = &skill.icon {
            set.insert("SkillIconIDGrid".into(), json!(self.own_icon(icon, "Skill", skill.id, files)?));
        }
        let icon = set.get("SkillIconIDGrid").and_then(Json::as_str).unwrap_or(&icon).to_string();
        self.copy_rows("SkillList", &like, &set, &copy)?;
        self.copy_rows("DescriptionSkill", &one("SkillID", json!(old_text)), &one("SkillID", json!(skill.id)), &copy)?;
        let table = self.table("SkillLevel")?;
        let mut levels = Vec::new();
        for row in table.matching(&one("SkillIndex", json!(skill.like)))? {
            levels.push(table.cell(row, "Level")?.as_i64().context("an unknown row")?);
        }
        let highest = levels.iter().copied().max().context("模板技能没有等级")?;
        for level in levels {
            let mut set = skill.level.clone();
            if let Some(Json::Array(buffs)) = set.get_mut("skillAssignedBuffs") {
                for buff in buffs.iter_mut().filter_map(Json::as_object_mut) {
                    buff.entry("BuffEffectLV").or_insert(json!(level));
                }
            }
            if let Some(damage) = skill.damage {
                let least = at_level(damage, level, highest);
                let damage = json!({"coefficient": [short(least)], "coefficientMax": [short(least * SPREAD)]});
                set.entry("SkillDamages")
                    .or_insert(json!({}))
                    .as_object_mut()
                    .context("SkillDamages 写错了")?
                    .extend(columns(damage));
            }
            set.extend(columns(json!({
                "SkillLevelKey": format!("{}{level:02}", skill.key),
                "SkillLevelIntID": i64::from(skill.id) * 100 + level,
                "SkillIndex": skill.key, "SkillIntIndex": skill.id,
            })));
            let like = columns(json!({"SkillIndex": skill.like, "Level": level}));
            self.copy_rows("SkillLevel", &like, &set, &copy)?;
        }

        // One text for all levels: the game takes the first that is good up to the level of the skill.
        let text = format!("SkillTooltips.SkillToolTipsLevelDescriptions.DescriptionText.{}.0", skill.id);
        let set = columns(json!({
            "SkillTooltipsID": skill.id,
            "skillToolTipsLevelDescriptions": [{"CheckingLevelLimit": highest, "descriptionText": text}],
        }));
        self.copy_rows("SkillTooltips", &one("SkillTooltipsID", json!(old_text)), &set, &copy)?;

        self.texts.insert(format!("SkillList.SkillName.{}", skill.key), skill.name.clone());
        if let Some(story) = &skill.story {
            self.texts.insert(format!("DescriptionSkill.DescriptionText1.{}", skill.id), story.clone());
        }
        let percents: Vec<String> = (1..=highest)
            .map(|level| short(skill.damage.map_or(0.0, |d| at_level(d, level, highest)) * 100.0))
            .collect();
        let percents = format!("{{{}}}", percents.join(","));
        let shown = |text: &str| text.replace(EACH_LEVEL, &percents);
        let effect = match &skill.text {
            Text::All(text) => Text::All(shown(text)),
            Text::Each(all) => Text::Each(all.iter().map(|(l, t)| (l.clone(), shown(t))).collect()),
        };
        let in_launcher = json!([skill.name.of(LANGUAGES[0]), icon, [[highest, effect.of(LANGUAGES[0])]], []]);
        self.texts.insert(text, effect);

        let id = skill.id.to_string();
        let costs = &growth["skills"][old.to_string()];
        let can_learn = costs.is_array();
        if can_learn {
            self.tell_server("growth", json!({"skills": {&id: costs}}));
        }
        self.tell_server("catalog", json!({"skills": {&id: in_launcher}}));
        self.dominion(skill.id, old)?;
        Ok(can_learn)
    }
}

impl Work<'_> {
    /// What is like a skill that demigods draw can be drawn too. The items with a sure result stay as they are.
    fn dominion(&mut self, id: i32, old: i32) -> Result<()> {
        let like = columns(json!({"DominionSkillID": old, "DominionSkillLevel": 0}));
        let table = self.table("DemiGodDominion")?;
        let mut items = Vec::new();
        for row in table.matching(&like)? {
            items.push(table.cell(row, "DemigodItemID")?.as_i64().context("an unknown row")?);
        }
        if !items.is_empty() {
            self.add_rows("DemiGodDominion", &like, &one("DominionSkillID", json!(id)))?;
        }
        for item in items {
            self.tell_server("growth", json!({"dominions": {item.to_string(): [[id, 0]]}}));
        }
        Ok(())
    }
}

fn range(what: &str, id: i32, start: &i32, end: &i32) -> String {
    format!("{what}的编号 {id} 不行，请用 {start} 到 {end} 之间的数字")
}

fn at_level([first, last]: [f64; 2], level: i64, highest: i64) -> f64 {
    first + (last - first) * (level - 1) as f64 / (highest - 1).max(1) as f64
}

/// As the tables have them: two places at most.
fn short(number: f64) -> String {
    format!("{}", (number * 100.0).round() / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_grow_as_in_the_game() {
        let all: Vec<_> = (1..=10).map(|l| short(at_level([0.6, 1.14], l, 10))).collect();
        assert_eq!(all, ["0.6", "0.66", "0.72", "0.78", "0.84", "0.9", "0.96", "1.02", "1.08", "1.14"]);
        assert_eq!(short(at_level([2.0, 3.0], 1, 1)), "2");
    }
}

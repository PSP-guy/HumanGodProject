//! Equipment, item templates and their launcher and server catalog entries.

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value as Json};

use super::{one, Copy, Work};
use crate::manifest::{Files, Gear, Item};
use crate::table::LANGUAGES;

/// "固有：闪闪发亮" in `EquipSpecialEffectInfo` of 1.6.13: does nothing. Weapons that are only a look have it and no other.
const LOOK_EFFECT: i32 = 1178;
/// What a weapon does: for everybody, and for its own hero.
const EFFECTS: [&str; 2] = ["InheritanceSpecialEffectID", "InheritanceSpecialEffectIDSecend"];

impl Work<'_> {
    /// The launcher shows what a weapon does. That is known only after the tables and texts of the mod are in.
    pub(super) fn tell_effects(&mut self, id: i32) -> Result<()> {
        let numbers = self.effects_of(id)?;
        if numbers == [LOOK_EFFECT, 0] {
            self.tell_server("launcher", json!({"weapon_looks": [id]}));
        }
        let mut shown = Vec::new();
        for number in numbers.into_iter().filter(|n| *n != 0) {
            shown.extend(self.effect(number)?);
        }
        let entries = self.additions.get_mut("catalog").and_then(|c| c["gear"].as_array_mut());
        let entry = entries.into_iter().flatten().find(|e| e[0] == id).context("an unknown weapon")?;
        // Stigmata do something as a set, and that is not changed here.
        if entry[4] == false {
            entry[7] = json!(shown);
        }
        Ok(())
    }

    fn effects_of(&mut self, gear: i32) -> Result<[i32; 2]> {
        let table = self.table("InheritanceInfo")?;
        let row = *table.matching(&one("InheritanceID", json!(gear)))?.first().context("an unknown weapon")?;
        let mut numbers = [0; 2];
        for (number, column) in numbers.iter_mut().zip(EFFECTS) {
            *number = table.cell(row, column)?.as_i64().unwrap_or(0) as i32;
        }
        Ok(numbers)
    }

    /// Name and text of what a weapon does: of a mod, or as a weapon of the game says it.
    fn effect(&mut self, number: i32) -> Result<Option<Json>> {
        let name = format!("EquipSpecialEffectInfo.EquipSpecialEffectName.{number}");
        if let Some(name) = self.texts.get(&name).map(|name| name.of(LANGUAGES[0]).to_string()) {
            let table = self.table("EquipSpecialEffectInfo")?;
            let row = table.matching(&one("EquipSpecialEffectID", json!(number)))?;
            let row = *row.first().with_context(|| format!("EquipSpecialEffectInfo 里没有 {number}"))?;
            let skill =
                table.cell(row, "EquipSpecialSkill")?.as_array().and_then(|s| s.first()?.as_str().map(str::to_string));
            let skill = skill.context("no skill")?;
            let table = self.table("SkillList")?;
            let row = table.matching(&one("SkillKey", json!(skill)))?;
            let row = *row.first().with_context(|| format!("没有技能 {skill}"))?;
            let text = table.cell(row, "SkillDescription")?.as_i64().unwrap_or(0);
            let text = format!("SkillTooltips.SkillToolTipsLevelDescriptions.DescriptionText.{text}.0");
            return Ok(Some(json!([name, self.texts.get(&text).map_or("", |text| text.of(LANGUAGES[0]))])));
        }
        let catalog = self.game.source("catalog")?;
        for (place, column) in EFFECTS.into_iter().enumerate() {
            let table = self.table("InheritanceInfo")?;
            for row in table.matching(&one(column, json!(number)))? {
                let gear = table.cell(row, "InheritanceID")?.as_i64().unwrap_or(0) as i32;
                let found = entry_of(&catalog, &["gear", "unused_gear"], gear).map(|e| e[7][place].clone());
                if let Some(effect) = found.filter(|e| !e.is_null()) {
                    return Ok(Some(effect));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn gear(&mut self, gear: &Gear, files: &Files) -> Result<()> {
        let mut set = gear.set.clone();
        set.insert("InheritanceID".into(), json!(gear.id));
        if gear.look_of.is_some() {
            for (column, effect) in EFFECTS.into_iter().zip([LOOK_EFFECT, 0]) {
                set.entry(column).or_insert(json!(effect));
            }
        }
        let icon = gear.icon.as_ref().map(|icon| self.own_icon(icon, "Gear", gear.id, files)).transpose()?;
        if let Some(icon) = &icon {
            set.insert("InheritanceIconFileName".into(), json!(icon));
            if gear.icon.as_ref() != Some(icon) {
                set.entry("InheritanceFullIMGFileName").or_insert(json!(icon));
            }
        }
        if let Some(picture) = &gear.picture {
            let picture = self.own_icon(picture, "Gear_Full", gear.id, files)?;
            set.insert("InheritanceFullIMGFileName".into(), json!(picture));
        }
        let copy = Copy { old: vec![gear.like], new: vec![gear.id], names: None };
        let like = one("InheritanceID", json!(gear.like));
        ensure!(!self.table("InheritanceInfo")?.matching(&like)?.is_empty(), "游戏里没有编号 {} 的装备", gear.like);
        self.copy_rows("InheritanceInfo", &like, &set, &copy)?;
        self.copy_rows("DescriptionInheritance", &like, &one("InheritanceID", json!(gear.id)), &copy)?;
        let texts = "DescriptionInheritance.DescriptionText";
        self.texts.insert(format!("{texts}1.{}", gear.id), gear.name.clone());
        if let Some(story) = &gear.story {
            self.texts.insert(format!("{texts}2.{}", gear.id), story.clone());
        }

        let (catalog, growth, item) =
            (self.game.source("catalog")?, self.game.source("growth")?, self.game.source("item")?);
        let mut entry = entry_of(&catalog, &["gear", "unused_gear"], gear.like).context("这件装备不能当模板")?;
        entry[0] = json!(gear.id);
        entry[1] = json!(gear.name.of(LANGUAGES[0]));
        if let Some(icon) = icon {
            entry[2] = json!(icon);
        }
        if let Some(story) = &gear.story {
            entry[8] = json!(story.of(LANGUAGES[0]));
        }
        let (id, like) = (gear.id.to_string(), gear.like.to_string());
        self.tell_server("catalog", json!({"gear": [entry]}));
        let mut row = growth["gear"][&like].clone();
        if let Some(effect) = set.get(EFFECTS[0]).filter(|_| gear_is_weapon(&row)) {
            row["skill"] = json!(effect != 0);
        }
        self.tell_server("growth", json!({"gear": {&id: row}}));
        self.tell_server("gacha", json!({"weapon_grades": {&id: growth["gear"][&like]["grade"]}}));
        if let Some(hero) = gear.hero {
            ensure!(gear_is_weapon(&growth["gear"][&like]), "圣痕不能当专属武器");
            self.tell_server("growth", json!({"own_weapons": {hero.to_string(): gear.id}}));
            let found_with = json!({hero.to_string(): {"专属武器": [gear.id]}});
            self.tell_server("launcher", json!({"own_weapons": {&id: hero}, "relations": found_with}));
        }
        if let Some(hero) = gear.look_of {
            ensure!(gear_is_weapon(&growth["gear"][&like]), "圣痕不能当武器外形");
            self.tell_server("launcher", json!({"relations": {hero.to_string(): {"武器外形": [gear.id]}}}));
        }
        if item["stigmata"].get(&like).is_none() {
            self.tell_server("shop", json!({"weapons": [gear.id]}));
        }
        if let Some(options) = item["stigmata"].get(&like) {
            self.tell_server("item", json!({"stigmata": {id: options}}));
        }
        Ok(())
    }

    pub(super) fn item(&mut self, item: &Item, files: &Files) -> Result<()> {
        let mut set = item.set.clone();
        set.insert("ItemID".into(), json!(item.id));
        let icon = item.icon.as_ref().map(|icon| self.own_icon(icon, "Item", item.id, files)).transpose()?;
        if let Some(icon) = &icon {
            set.insert("ItemIconFileName".into(), json!(icon));
        }
        let like = one("ItemID", json!(item.like));
        ensure!(!self.table("Item")?.matching(&like)?.is_empty(), "游戏里没有编号 {} 的道具", item.like);
        self.copy_rows("Item", &like, &set, &Copy { old: vec![item.like], new: vec![item.id], names: None })?;
        let catalog = self.game.source("catalog")?;
        let mut entry = entry_of(&catalog, &["items", "unused_items"], item.like).context("这件道具不能当模板")?;
        entry[0] = json!(item.id);
        if let Some(icon) = icon {
            entry[2] = json!(icon);
        }
        let texts = [
            ("ItemName", 1, Some(&item.name)),
            ("ItemSimpleDescription", 6, item.text.as_ref()),
            ("ItemDescription", 7, item.story.as_ref()),
        ];
        for (key, place, text) in texts {
            if let Some(text) = text {
                self.texts.insert(format!("Item.{key}.{}", item.id), text.clone());
                entry[place] = json!(text.of(LANGUAGES[0]));
            }
        }
        self.tell_server("login", json!({"items": {item.id.to_string(): item.name.of(LANGUAGES[0])}}));
        self.tell_server("catalog", json!({"items": [entry]}));
        Ok(())
    }
}

/// The places of stigmata are 1 to 4.
fn gear_is_weapon(row: &Json) -> bool {
    row["sub"].as_i64() >= Some(10)
}

fn entry_of(catalog: &Json, lists: &[&str], id: i32) -> Option<Json> {
    lists.iter().filter_map(|l| catalog[*l].as_array()).flatten().find(|e| e[0] == id).cloned()
}

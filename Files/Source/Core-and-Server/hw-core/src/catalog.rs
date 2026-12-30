//! Names and pictures for the launcher. `Code-Generator/build_catalog.py` writes the file and lists what the
//! game does not really have apart.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::table::Table;

/// Id, name, icon, rarity, groups from the widest to the finest, kind, use, story and how many fit into one place of the bag.
#[derive(Deserialize, Serialize)]
pub struct ItemEntry(
    pub i32,
    pub String,
    pub String,
    pub u8,
    pub Vec<String>,
    pub String,
    pub String,
    pub String,
    pub i32,
);

/// Id, name, icon, grade, whether it is a stigma, `GearRow::sub`, its set, name and text of its effects, and story.
#[derive(Deserialize, Serialize)]
pub struct GearEntry(
    pub i32,
    pub String,
    pub String,
    pub u8,
    pub bool,
    pub u8,
    pub String,
    pub Vec<(String, String)>,
    pub String,
);

/// Name, icon, texts with the highest level each is for, and short facts such as the cost.
#[derive(Deserialize, Serialize)]
pub struct SkillEntry(pub String, pub String, pub Vec<(u8, String)>, pub Vec<String>);

/// Name, and for each level its name, its effect and the skill it raises, or 0.
#[derive(Deserialize, Serialize)]
pub struct RoadEntry(pub String, pub Vec<(String, String, i32)>);

#[derive(Deserialize)]
pub struct Catalog {
    pub items: Vec<ItemEntry>,
    pub gear: Vec<GearEntry>,
    /// Leftovers of the developers. The game knows them, but there is no way to get them.
    pub unused_items: Vec<ItemEntry>,
    pub unused_gear: Vec<GearEntry>,
    /// Name and picture.
    pub heroes: HashMap<i32, (String, String)>,
    pub skills: HashMap<i32, SkillEntry>,
    classes: HashMap<u16, String>,
    /// Name and picture of the costumes that are free or come from an item.
    skins: HashMap<u16, (String, String)>,
    /// Those that were never released.
    unused_skins: HashSet<u16>,
    /// Name, effect and icon.
    pub traits: BTreeMap<u16, (String, String, String)>,
    /// Options of stigmata: name and whether the value is in percent.
    stats: HashMap<u16, (String, bool)>,
    /// `GearRow::sub`
    pub kinds: HashMap<u8, String>,
    /// The signs of the kinds of weapons.
    pub kind_icons: HashMap<u8, String>,
    /// The god roads of the protagonist.
    pub roads: BTreeMap<u8, RoadEntry>,
}

pub fn catalog() -> &'static Catalog {
    static CATALOG: Table<Catalog> = Table::new("catalog", include_str!("../data/catalog.json"));
    CATALOG.get()
}

/// Pictures of costumes that need two places in a list. `Code-Generator/build_skin_shapes.py` writes the file.
pub fn is_wide_skin(art: &str) -> bool {
    static WIDE: Table<HashSet<String>> = Table::new("wide_skins", include_str!("../data/wide_skins.json"));
    WIDE.get().contains(art)
}

/// What belongs together, only for the page of the launcher. `Code-Generator/build_launcher_tables.py` writes the file.
pub fn launcher_tables() -> &'static serde_json::Value {
    static TABLES: Table<serde_json::Value> = Table::new("launcher", include_str!("../data/launcher_tables.json"));
    TABLES.get()
}

impl Catalog {
    /// Among the unused ones too.
    pub fn item(&self, id: i32) -> Option<&ItemEntry> {
        self.items.iter().chain(&self.unused_items).find(|i| i.0 == id)
    }

    pub fn has_gear(&self, id: i32) -> bool {
        self.gear.iter().any(|g| g.0 == id)
    }

    /// Among the unused ones too.
    pub fn gear(&self, id: i32) -> Option<&GearEntry> {
        self.gear.iter().chain(&self.unused_gear).find(|g| g.0 == id)
    }

    pub fn is_unused_item(&self, id: i32) -> bool {
        self.unused_items.iter().any(|i| i.0 == id)
    }

    pub fn is_unused_gear(&self, id: i32) -> bool {
        self.unused_gear.iter().any(|g| g.0 == id)
    }

    pub fn skill_name(&self, id: i32) -> String {
        self.skills.get(&id).map_or_else(|| format!("技能 {id}"), |s| s.0.clone())
    }

    pub fn class_name(&self, id: u16) -> String {
        self.classes.get(&id).cloned().unwrap_or_else(|| format!("职业 {id}"))
    }

    pub fn road_name(&self, kind: u8) -> String {
        self.roads.get(&kind).map_or_else(|| format!("神王之路 {kind}"), |r| r.0.clone())
    }

    pub fn skins(&self) -> impl Iterator<Item = (u16, &str, &str)> {
        self.skins.iter().map(|(id, (name, art))| (*id, name.as_str(), art.as_str()))
    }

    pub fn is_unused_skin(&self, id: u16) -> bool {
        self.unused_skins.contains(&id)
    }

    pub fn trait_name(&self, id: u16) -> String {
        self.traits.get(&id).map_or_else(|| format!("特性 {id}"), |t| t.0.clone())
    }

    pub fn stat(&self, id: u16) -> (String, bool) {
        self.stats.get(&id).cloned().unwrap_or_else(|| (format!("属性 {id}"), false))
    }

    pub fn kind_name(&self, sub: u8) -> String {
        self.kinds.get(&sub).cloned().unwrap_or_default()
    }

    pub fn hero_name(&self, id: i32) -> String {
        let known = self.heroes.get(&id).filter(|h| !h.0.is_empty());
        known.map_or_else(|| format!("角色 {id}"), |h| h.0.clone())
    }

    /// Empty when the game has no picture.
    pub fn hero_art(&self, id: i32) -> &str {
        self.heroes.get(&id).map_or("", |h| &h.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_tables::item_tables;
    use crate::shop_tables::shop_tables;
    use crate::storage::ledger::{validate, Good};

    #[test]
    fn everything_listed_can_be_given() {
        let c = catalog();
        let is_box = |id| item_tables().item_box(id).is_some();
        for item in &c.items {
            assert!(!shop_tables().abandoned_items.contains(&item.0), "{}", item.0);
            assert!((2..=3).contains(&item.4.len()) && is_box(item.0) == (item.4[0] == "礼盒"), "{}", item.0);
        }
        for item in &c.unused_items {
            assert!(item.4.len() == 2 && item.4[0] == "未实装", "{}", item.0);
        }
        for item in c.items.iter().chain(&c.unused_items) {
            assert!(!item.1.is_empty() && c.item(item.0).is_some_and(|i| i.1 == item.1), "{} is there twice", item.0);
            assert!([1, 9999].contains(&item.8) && !(item.6.is_empty() && item.7.is_empty()), "{}", item.0);
            validate(&[Good::Item { id: item.0, count: 1 }]).unwrap();
        }
        for gear in c.gear.iter().chain(&c.unused_gear) {
            validate(&[Good::Weapon { id: gear.0, count: 1 }]).unwrap();
            assert_eq!(item_tables().is_stigma(gear.0), gear.4, "{}", gear.0);
        }
        assert!(c.items.len() > 800 && c.gear.len() > 250 && c.unused_items.len() > 200 && c.unused_gear.len() > 10);
        // The game gives tokens by the dozen, whatever the table says.
        assert!(c.items.iter().filter(|i| i.4[0] == "代币").all(|i| i.8 == 9999));
        assert_eq!((&*c.hero_name(2), c.hero_art(2)), ("闵恩率", "MinEunsol_N01"));
    }

    #[test]
    fn everything_that_belongs_together_is_listed() {
        let (c, t) = (catalog(), launcher_tables());
        let ids = |v: &serde_json::Value| -> Vec<i32> { serde_json::from_value(v.clone()).unwrap() };
        let keys =
            |name: &str| t[name].as_object().unwrap().keys().map(|k| k.parse::<i32>().unwrap()).collect::<Vec<_>>();
        let is_listed = |id: i32| c.has_gear(id) || c.items.iter().any(|i| i.0 == id);
        for hero in keys("relations") {
            assert!(!c.heroes[&hero].0.is_empty(), "hero {hero}");
            for (group, found) in t["relations"][hero.to_string()].as_object().unwrap() {
                assert!(!ids(found).is_empty() && ids(found).into_iter().all(is_listed), "hero {hero}, {group}");
            }
        }
        // Looks of weapons: all of them do the same, which is nothing, and each belongs to a hero.
        let looks = ids(&t["weapon_looks"]);
        assert!(!looks.is_empty());
        for id in looks {
            let gear = c.gear.iter().find(|g| g.0 == id).unwrap();
            assert!(!gear.4 && gear.7.len() == 1 && gear.7[0].0.contains("闪闪发亮"), "{id}");
            let of = |r: &serde_json::Value| r["武器外形"].as_array().is_some_and(|l| l.iter().any(|i| *i == id));
            assert!(t["relations"].as_object().unwrap().values().any(of), "{id}");
        }
        // Everyone who takes presents is found with them, and with the own weapon.
        for (item, fans) in t["fans"].as_object().unwrap() {
            for hero in ids(&fans[0]).into_iter().chain(ids(&fans[1])) {
                let hers = &t["relations"][hero.to_string()];
                assert!(
                    ids(&hers["喜爱的礼物"]).contains(&item.parse().unwrap()) && !hers["专属武器"].is_null(),
                    "hero {hero}"
                );
            }
        }
        for (weapon, hero) in t["own_weapons"].as_object().unwrap() {
            let hero = hero.as_i64().unwrap() as i32;
            assert_eq!(crate::growth_tables::growth_tables().own_weapon(hero), weapon.parse().ok(), "hero {hero}");
        }
        for item in c.items.iter().filter(|i| i.4[0] == "代币") {
            assert!(!t["origins"][item.0.to_string()].is_null(), "{}", item.0);
        }
        for item in c.items.iter().filter(|i| i.4[1] == "护卫服装") {
            assert!(!t["costumes"][item.0.to_string()].is_null(), "{}", item.0);
        }
        let known: HashSet<char> =
            t["pinyin"].as_object().unwrap().values().flat_map(|v| v.as_str().unwrap().chars()).collect();
        let names =
            c.items.iter().map(|i| &i.1).chain(c.gear.iter().map(|g| &g.1)).chain(c.heroes.values().map(|h| &h.0));
        for sign in names.flat_map(|n| n.chars()).filter(|s| ('\u{4e00}'..='\u{9fff}').contains(s)) {
            assert!(known.contains(&sign), "{sign}");
        }
    }
}

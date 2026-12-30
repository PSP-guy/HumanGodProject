//! The tables of the game, and what the mods that are turned on add to them.
//!
//! A table is read once. Turning mods on or off reads it again; what still uses the old one keeps it, so nothing has
//! to wait. The old ones are not freed: that is a few MB for each change, and only the player makes them.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::{PoisonError, RwLock};

use serde::de::DeserializeOwned;
use serde_json::Value;

/// Numbers the game does not use. What a save has from here belongs to a mod.
pub const HERO_IDS: RangeInclusive<i32> = 9_000..=9_999;
/// The game keeps the class in 8 bits.
pub const CLASS_IDS: RangeInclusive<i32> = 230..=255;
/// The levels of a skill have its number with two digits more.
pub const SKILL_IDS: RangeInclusive<i32> = 900_000..=999_999;
pub const COSTUME_IDS: RangeInclusive<i32> = 60_000..=65_000;
pub const GEAR_IDS: RangeInclusive<i32> = 900_000..=999_999;
pub const ITEM_IDS: RangeInclusive<i32> = 900_000..=999_999;

/// Chats have no more than 16 bits. The game keeps those it does not know to itself.
pub const CHAT_IDS: RangeInclusive<i32> = 20_000..=59_999;

/// What to add, by the name of the table.
pub type Changes = BTreeMap<String, Value>;

struct Additions {
    /// Counts the changes; 0 is the original game.
    version: u64,
    tables: Changes,
}

static ADDITIONS: RwLock<Additions> = RwLock::new(Additions { version: 0, tables: Changes::new() });

/// Replaces everything the mods add. An empty map is the original game.
pub fn set_additions(tables: Changes) {
    let mut now = ADDITIONS.write().unwrap_or_else(PoisonError::into_inner);
    if now.tables != tables {
        now.version += 1;
        now.tables = tables;
    }
}

pub struct Table<T: 'static> {
    name: &'static str,
    json: &'static str,
    /// The version it was read with.
    current: RwLock<Option<(u64, &'static T)>>,
}

impl<T: DeserializeOwned + Sync> Table<T> {
    pub const fn new(name: &'static str, json: &'static str) -> Self {
        Self { name, json, current: RwLock::new(None) }
    }

    pub fn get(&self) -> &'static T {
        let additions = ADDITIONS.read().unwrap_or_else(PoisonError::into_inner);
        let known = |current: &Option<(u64, &'static T)>| current.filter(|c| c.0 == additions.version).map(|c| c.1);
        if let Some(table) = known(&self.current.read().unwrap_or_else(PoisonError::into_inner)) {
            return table;
        }
        let mut current = self.current.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(table) = known(&current) {
            return table;
        }
        let changed = additions.tables.get(self.name).and_then(|added| match with(self.json, added) {
            Ok(table) => Some(table),
            Err(e) => {
                tracing::error!("mods do not fit into {}, the original is used: {e}", self.name);
                None
            }
        });
        let table: &'static T = Box::leak(Box::new(changed.unwrap_or_else(|| read(self.json))));
        *current = Some((additions.version, table));
        table
    }
}

fn read<T: DeserializeOwned>(json: &str) -> T {
    serde_json::from_str(json).expect("embedded tables are checked by tests")
}

fn with<T: DeserializeOwned>(json: &str, added: &Value) -> serde_json::Result<T> {
    let mut all = read(json);
    add(&mut all, added);
    serde_json::from_value(all)
}

/// Objects get the new entries, lists the new members, and everything else is replaced.
fn add(all: &mut Value, added: &Value) {
    match (all, added) {
        (Value::Object(all), Value::Object(added)) => {
            for (key, value) in added {
                match all.get_mut(key) {
                    Some(old) => add(old, value),
                    None => _ = all.insert(key.clone(), value.clone()),
                }
            }
        }
        (Value::Array(all), Value::Array(added)) => all.extend(added.iter().cloned()),
        (all, added) => *all = added.clone(),
    }
}

/// The original tables a new thing can be copied from, by name.
pub const SOURCES: &[(&str, &str)] = &[
    ("catalog", include_str!("../data/catalog.json")),
    ("gacha", include_str!("../data/gacha_tables.json")),
    ("growth", include_str!("../data/growth_tables.json")),
    ("item", include_str!("../data/item_tables.json")),
    ("login", include_str!("../data/login_tables.json")),
    ("stage", include_str!("../data/stage_tables.json")),
];

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Deserialize)]
    struct Small {
        names: HashMap<u16, String>,
        list: Vec<i32>,
    }

    /// Other tests read the real tables at the same time, so only a table of its own is changed.
    #[test]
    fn additions_come_and_go() {
        static SMALL: Table<Small> = Table::new("small", r#"{"names":{"1":"one"},"list":[1]}"#);
        let set = |v: Value| set_additions(serde_json::from_value(v).unwrap());
        let original = SMALL.get();
        assert_eq!((original.names.len(), &original.list[..]), (1, &[1][..]));
        set(json!({"small": {"names": {"2": "two"}, "list": [2]}}));
        let changed = SMALL.get();
        assert_eq!((&*changed.names[&2], &changed.list[..]), ("two", &[1, 2][..]));
        assert!(std::ptr::eq(changed, SMALL.get()), "read once");
        set(json!({"small": {"list": "nonsense"}}));
        assert_eq!(SMALL.get().list, [1], "the original is used");
        set(json!({}));
        assert_eq!((SMALL.get().names.len(), original.list.len()), (1, 1));
    }
}

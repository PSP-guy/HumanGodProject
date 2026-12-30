//! What a save has from mods.
//!
//! The game cannot show a thing it does not know. So while a mod is off, everything that belongs to it waits in the
//! table `put_away`, and it comes back when the mod is on again.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::path::Path;

use anyhow::Result;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{params, params_from_iter, Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction};
use serde_json::{json, Map, Value};

use crate::catalog::catalog;
use crate::game_tables::PROTAGONIST;
use crate::growth_tables::growth_tables;
use crate::storage::ledger::Good;
use crate::storage::NormalizedStore;
use crate::table::{COSTUME_IDS, GEAR_IDS, HERO_IDS, ITEM_IDS, SKILL_IDS};

fn is_gone(id: i64, of_mods: RangeInclusive<i32>, is_known: impl Fn(i32) -> bool) -> bool {
    i32::try_from(id).is_ok_and(|id| of_mods.contains(&id) && !is_known(id))
}

fn hero_is_gone(id: i64) -> bool {
    is_gone(id, HERO_IDS, |id| growth_tables().hero(id).is_some())
}

fn gear_is_gone(id: i64) -> bool {
    is_gone(id, GEAR_IDS, |id| growth_tables().gear(id).is_some())
}

fn item_is_gone(id: i64) -> bool {
    is_gone(id, ITEM_IDS, |id| catalog().item(id).is_some())
}

fn costume_is_gone(id: i64) -> bool {
    is_gone(id, COSTUME_IDS, |id| u16::try_from(id).is_ok_and(|id| growth_tables().skin(id).is_some()))
}

fn dominion_is_gone(id: i64) -> bool {
    is_gone(id, SKILL_IDS, |id| growth_tables().is_dominion(id))
}

/// The numbers of everything a save has from mods, whether they are on or off.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ModThings {
    pub heroes: BTreeSet<i32>,
    pub costumes: BTreeSet<i32>,
    pub gear: BTreeSet<i32>,
    pub items: BTreeSet<i32>,
    pub skills: BTreeSet<i32>,
}

impl ModThings {
    fn lists(&self) -> [(&'static str, &BTreeSet<i32>); 5] {
        [
            ("角色", &self.heroes),
            ("服装", &self.costumes),
            ("装备", &self.gear),
            ("道具", &self.items),
            ("技能", &self.skills),
        ]
    }

    pub fn is_empty(&self) -> bool {
        self.lists().iter().all(|(_, list)| list.is_empty())
    }

    /// How many kinds of things there are, such as "服装 3".
    pub fn counts(&self) -> Vec<String> {
        let some = self.lists().into_iter().filter(|(_, list)| !list.is_empty());
        some.map(|(name, list)| format!("{name} {}", list.len())).collect()
    }

    /// Takes out what is in `own` too.
    pub fn take(&mut self, own: &Self) -> Self {
        let both = |mine: &mut BTreeSet<i32>, own: &BTreeSet<i32>| {
            let (taken, rest) = mine.iter().partition(|id| own.contains(id));
            *mine = rest;
            taken
        };
        Self {
            heroes: both(&mut self.heroes, &own.heroes),
            costumes: both(&mut self.costumes, &own.costumes),
            gear: both(&mut self.gear, &own.gear),
            items: both(&mut self.items, &own.items),
            skills: both(&mut self.skills, &own.skills),
        }
    }

    /// Reads a save without changing it. A very old one has fewer tables, and nothing of mods in them.
    pub fn read(path: &Path, account_id: &str) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let uid = conn.query_row("SELECT uid FROM accounts WHERE account_id = ?1", [account_id], |r| r.get(0));
        Ok(uid.optional()?.map(|uid| Self::of(&conn, uid)).unwrap_or_default())
    }

    pub(super) fn of(conn: &Connection, uid: i64) -> Self {
        let mut found = Self::default();
        for (source, column, only) in [
            ("heroes", "hero_table_id", "1"),
            ("heroes", "demigod_skill", "1"),
            ("hero_skins", "skin_table_id", "1"),
            ("inheritances", "table_id", "1"),
            ("items", "item_table_id", "count > 0"),
            ("mails", "rewards_json", "claimed_at_ms IS NULL"),
        ] {
            let read = || -> rusqlite::Result<Vec<Value>> {
                let mut sql = conn.prepare(&format!("SELECT {column} FROM {source} WHERE uid = ?1 AND {only}"))?;
                let value = |r: &rusqlite::Row| Ok(json_of(r.get_ref(0)?));
                let found = sql.query_map([uid], value)?.collect();
                found
            };
            read().unwrap_or_default().iter().for_each(|value| found.add(column, value));
        }
        let waiting = || -> rusqlite::Result<Vec<String>> {
            let mut sql = conn.prepare("SELECT content FROM put_away WHERE uid = ?1")?;
            let found = sql.query_map([uid], |r| r.get(0))?.collect();
            found
        };
        for content in waiting().unwrap_or_default() {
            let row: Map<String, Value> = serde_json::from_str(&content).unwrap_or_default();
            let is_over = row.get("claimed_at_ms").is_some_and(|t| !t.is_null()) || row.get("count") == Some(&json!(0));
            if !is_over {
                row.iter().for_each(|(column, value)| found.add(column, value));
            }
        }
        found
    }

    /// What is in this column of any table of the save.
    fn add(&mut self, column: &str, value: &Value) {
        let (list, of_mods) = match column {
            "hero_table_id" => (&mut self.heroes, HERO_IDS),
            "skin_table_id" => (&mut self.costumes, COSTUME_IDS),
            "table_id" => (&mut self.gear, GEAR_IDS),
            "item_table_id" => (&mut self.items, ITEM_IDS),
            // The second is what `settle_dominions` calls it.
            "demigod_skill" | "skill" => (&mut self.skills, SKILL_IDS),
            "rewards_json" => {
                let goods: Vec<Good> = value.as_str().and_then(|v| serde_json::from_str(v).ok()).unwrap_or_default();
                for good in goods {
                    match good {
                        Good::Item { id, .. } => self.add("item_table_id", &json!(id)),
                        Good::Hero { id, .. } => self.add("hero_table_id", &json!(id)),
                        Good::Weapon { id, .. } | Good::RaisedWeapon { id, .. } | Good::ChosenStigma { id, .. } => {
                            self.add("table_id", &json!(id))
                        }
                        _ => {}
                    }
                }
                return;
            }
            _ => return,
        };
        let id = value.as_i64().and_then(|id| i32::try_from(id).ok());
        list.extend(id.filter(|id| of_mods.contains(id)));
    }
}

/// A mail waits as a whole.
fn mail_is_gone(rewards: &str) -> bool {
    let Ok(goods) = serde_json::from_str::<Vec<Good>>(rewards) else { return false };
    goods.iter().any(|good| match *good {
        Good::Item { id, .. } => item_is_gone(id.into()),
        Good::Hero { id, .. } => hero_is_gone(id.into()),
        Good::Weapon { id, .. } | Good::RaisedWeapon { id, .. } | Good::ChosenStigma { id, .. } => {
            gear_is_gone(id.into())
        }
        _ => false,
    })
}

/// Whether the thing with this number or these rewards belongs to a mod that is off.
type Check<'a> = dyn Fn(ValueRef) -> bool + 'a;

/// What a hero has, besides the costumes.
const OF_HEROES: [&str; 5] = ["hero_skills", "hero_classes", "hero_traits", "hero_accessories", "hero_skins"];

/// How the skills of demigods are called in `put_away`; all others there are rows of a table.
const DOMINIONS: &str = "dominions";

/// Only temporary ownership records are tied to the deleted instance. Keep stashed gear and items.
pub(super) fn forget_removed_hero(tx: &Transaction, uid: i64, idx: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM put_away WHERE uid = ?1 AND source IN ('hero_skins', ?2)
         AND CASE WHEN json_valid(content) THEN json_extract(content, '$.hero_idx') END = ?3",
        params![uid, DOMINIONS, idx],
    )?;
    Ok(())
}

impl NormalizedStore {
    /// Makes the save fit the mods that are on. Returns how many things were put away and how many came back.
    pub fn settle_mods(&self, account_id: &str) -> Result<(usize, usize)> {
        self.change(account_id, |tx, uid| {
            let (gone, back) = (put_away(tx, uid)?, bring_back(tx, uid)?);
            // Last, because the heroes that came back can have one too.
            let (gone_skills, back_skills) = settle_dominions(tx, uid)?;
            Ok((gone + gone_skills, back + back_skills))
        })
    }
}

/// A demigod always has such a skill. While its own is gone it has the first of the game instead, at the same level.
fn settle_dominions(tx: &Transaction, uid: i64) -> Result<(usize, usize)> {
    let mut sql =
        tx.prepare("SELECT hero_idx, hero_table_id, demigod_skill, demigod_skill_lv FROM heroes WHERE uid = ?1")?;
    let heroes: Vec<(i64, i32, i64, i64)> =
        sql.query_map([uid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
    let instead = |hero: i32| growth_tables().dominions(hero).into_keys().find(|s| !SKILL_IDS.contains(s)).unwrap_or(0);
    let mut gone = 0;
    for &(idx, hero, skill, lv) in heroes.iter().filter(|h| dominion_is_gone(h.2)) {
        let instead = instead(hero);
        let kept = json!({"hero_idx": idx, "skill": skill, "lv": lv, "instead": instead}).to_string();
        tx.execute("INSERT INTO put_away (uid, source, content) VALUES (?1, ?2, ?3)", params![uid, DOMINIONS, kept])?;
        tx.execute("UPDATE heroes SET demigod_skill = ?1 WHERE hero_idx = ?2", params![instead, idx])?;
        gone += 1;
    }
    // One that was drawn and waits for the decision of the player.
    let sql = "SELECT new_demigod_skill, hero_table_id FROM accounts JOIN heroes ON hero_idx = new_demigod_hero
               WHERE accounts.uid = ?1";
    let drawn: Option<(i64, i32)> = tx.query_row(sql, [uid], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    if let Some((_, hero)) = drawn.filter(|d| dominion_is_gone(d.0)) {
        tx.execute("UPDATE accounts SET new_demigod_skill = ?1 WHERE uid = ?2", params![instead(hero), uid])?;
    }

    let mut sql = tx.prepare("SELECT id, content FROM put_away WHERE uid = ?1 AND source = ?2")?;
    let kept: Vec<(i64, String)> =
        sql.query_map(params![uid, DOMINIONS], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut back = 0;
    for (id, content) in kept {
        let row: Map<String, Value> = serde_json::from_str(&content).unwrap_or_default();
        let number = |name: &str| row.get(name).and_then(Value::as_i64).unwrap_or(0);
        if dominion_is_gone(number("skill")) || !heroes.iter().any(|h| h.0 == number("hero_idx")) {
            continue;
        }
        // What the player has chosen meanwhile stays.
        back += tx.execute(
            "UPDATE heroes SET demigod_skill = ?1 WHERE hero_idx = ?2 AND demigod_skill = ?3 AND demigod_skill_lv = ?4",
            [number("skill"), number("hero_idx"), number("instead"), number("lv")],
        )?;
        tx.execute("DELETE FROM put_away WHERE id = ?1", [id])?;
    }
    Ok((gone, back))
}

fn put_away(tx: &Transaction, uid: i64) -> Result<usize> {
    let rows = |sql: &str, is_gone: &Check| -> Result<Vec<i64>> {
        let mut sql = tx.prepare(sql)?;
        let mut rows = sql.query([uid])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            if is_gone(row.get_ref(1)?) {
                found.push(row.get(0)?);
            }
        }
        Ok(found)
    };
    fn number(is_gone: fn(i64) -> bool) -> impl Fn(ValueRef) -> bool {
        move |v| v.as_i64().is_ok_and(is_gone)
    }

    let mut count = 0;
    for idx in rows("SELECT hero_idx, hero_table_id FROM heroes WHERE uid = ?1", &number(hero_is_gone))? {
        // First the hero, so that it is there when the others come back.
        store(tx, uid, "heroes", "hero_idx", idx)?;
        for table in OF_HEROES {
            store(tx, uid, table, "hero_idx", idx)?;
        }
        tx.execute("UPDATE inheritances SET equip_hero_idx = 0, equip_slot = 0 WHERE equip_hero_idx = ?1", [idx])?;
        tx.execute("UPDATE parties SET protect_hero = 0 WHERE uid = ?1 AND protect_hero = ?2", [uid, idx])?;
        tx.execute(
            "UPDATE accounts SET lobby_hero_idx = (SELECT hero_idx FROM heroes WHERE uid = ?1 AND hero_table_id = ?3)
             WHERE uid = ?1 AND lobby_hero_idx = ?2",
            params![uid, idx, PROTAGONIST],
        )?;
        tx.execute("DELETE FROM heroes WHERE hero_idx = ?1", [idx])?;
        count += 1;
    }
    let mail = |v: ValueRef| v.as_str().is_ok_and(mail_is_gone);
    let gear = number(gear_is_gone);
    let (item, costume) = (number(item_is_gone), number(costume_is_gone));
    let things: [(&str, &str, &str, &Check); 4] = [
        ("inheritances", "inheritance_idx", "table_id", &gear),
        ("items", "item_idx", "item_table_id", &item),
        ("hero_skins", "rowid", "skin_table_id", &costume),
        ("mails", "mail_idx", "rewards_json", &mail),
    ];
    for (table, key, column, is_gone) in things {
        for idx in rows(&format!("SELECT {key}, {column} FROM {table} WHERE uid = ?1"), is_gone)? {
            store(tx, uid, table, key, idx)?;
            tx.execute(&format!("DELETE FROM {table} WHERE {key} = ?1"), [idx])?;
            count += 1;
        }
    }
    Ok(count)
}

fn json_of(value: ValueRef) -> Value {
    match value {
        ValueRef::Integer(n) => n.into(),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into(),
        _ => Value::Null,
    }
}

/// Keeps copies of rows, with the names of their columns, so that a later version of the save can still read them.
fn store(tx: &Transaction, uid: i64, table: &str, key: &str, idx: i64) -> Result<()> {
    let mut sql = tx.prepare(&format!("SELECT * FROM {table} WHERE {key} = ?1"))?;
    let names: Vec<String> = sql.column_names().map(String::from).collect();
    let mut rows = sql.query([idx])?;
    while let Some(row) = rows.next()? {
        let mut kept = Map::new();
        for (i, name) in names.iter().enumerate() {
            kept.insert(name.clone(), json_of(row.get_ref(i)?));
        }
        let kept = Value::Object(kept).to_string();
        tx.execute("INSERT INTO put_away (uid, source, content) VALUES (?1, ?2, ?3)", params![uid, table, kept])?;
    }
    Ok(())
}

/// Whether the thing a kept row belongs to is there.
fn is_back(tx: &Transaction, table: &str, row: &Map<String, Value>) -> Result<bool> {
    let number = |name: &str| row.get(name).and_then(Value::as_i64).unwrap_or(0);
    let has_hero = || tx.prepare("SELECT 1 FROM heroes WHERE hero_idx = ?1")?.exists([number("hero_idx")]);
    Ok(match table {
        "heroes" => !hero_is_gone(number("hero_table_id")),
        "inheritances" => !gear_is_gone(number("table_id")),
        "items" => !item_is_gone(number("item_table_id")),
        "mails" => !row.get("rewards_json").and_then(Value::as_str).is_some_and(mail_is_gone),
        "hero_skins" => has_hero()? && !costume_is_gone(number("skin_table_id")),
        _ => has_hero()?,
    })
}

fn bring_back(tx: &Transaction, uid: i64) -> Result<usize> {
    let mut sql = tx.prepare("SELECT id, source, content FROM put_away WHERE uid = ?1 AND source <> ?2 ORDER BY id")?;
    let kept: Vec<(i64, String, String)> = sql
        .query_map(params![uid, DOMINIONS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut count = 0;
    for (id, table, content) in kept {
        let row: Map<String, Value> = serde_json::from_str(&content).unwrap_or_default();
        if !is_back(tx, &table, &row)? {
            continue;
        }
        // The save may have fewer columns than when it was kept.
        let mut sql = tx.prepare("SELECT name FROM pragma_table_info(?1)")?;
        let columns: Vec<String> = sql.query_map([&table], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let row: Vec<(&String, Sql)> = row
            .iter()
            .filter(|(name, _)| columns.contains(name))
            .map(|(name, value)| {
                let value = match value {
                    Value::Number(n) => n.as_i64().map_or(Sql::Null, Sql::Integer),
                    Value::String(s) => Sql::Text(s.clone()),
                    _ => Sql::Null,
                };
                (name, value)
            })
            .collect();
        let names: Vec<&str> = row.iter().map(|(name, _)| name.as_str()).collect();
        let places = vec!["?"; row.len()].join(", ");
        let done = tx.execute(
            &format!("INSERT INTO {table} ({}) VALUES ({places})", names.join(", ")),
            params_from_iter(row.into_iter().map(|(_, value)| value)),
        );
        match done {
            Ok(_) => count += 1,
            // It is there already, or its hero has left.
            Err(e) if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) => {
                tracing::warn!("cannot bring back a row of {table}: {e}");
            }
            Err(e) => return Err(e.into()),
        }
        tx.execute("DELETE FROM put_away WHERE id = ?1", [id])?;
        make_room(tx, &table, &content)?;
    }
    Ok(count)
}

/// Meanwhile the hero may wear something else, which stays.
fn make_room(tx: &Transaction, table: &str, content: &str) -> Result<()> {
    let row: Map<String, Value> = serde_json::from_str(content).unwrap_or_default();
    let number = |name: &str| row.get(name).and_then(Value::as_i64).unwrap_or(0);
    match table {
        "inheritances" if number("equip_hero_idx") > 0 => {
            let (idx, hero, slot) = (number("inheritance_idx"), number("equip_hero_idx"), number("equip_slot"));
            let taken =
                "SELECT 1 FROM inheritances WHERE equip_hero_idx = ?1 AND equip_slot = ?2 AND inheritance_idx <> ?3";
            let is_there = tx.query_row("SELECT 1 FROM heroes WHERE hero_idx = ?1", [hero], |_| Ok(())).optional()?;
            if is_there.is_none() || tx.prepare(taken)?.exists([hero, slot, idx])? {
                let sql = "UPDATE inheritances SET equip_hero_idx = 0, equip_slot = 0 WHERE inheritance_idx = ?1";
                tx.execute(sql, [idx])?;
            }
        }
        "hero_skins" if number("is_equip") == 1 => {
            let (hero, id) = (number("hero_idx"), number("skin_table_id"));
            tx.execute(
                "UPDATE hero_skins SET is_equip = 0 WHERE hero_idx = ?1 AND skin_table_id = ?2 AND EXISTS
                 (SELECT 1 FROM hero_skins WHERE hero_idx = ?1 AND skin_table_id <> ?2 AND is_equip = 1)",
                [hero, id],
            )?;
        }
        _ => {}
    }
    Ok(())
}

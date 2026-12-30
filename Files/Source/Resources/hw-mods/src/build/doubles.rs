//! Doubles of a hero in its moves wear what the hero wears: a costume gets the prefabs with doubles once more, in a
//! small file that has only their objects. Movements, effects and pictures stay in the file of the hero.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use super::model::{objects, pointer, Model};
use super::moves::{each_pointer, Tree};
use super::{new_cab, Open};
use crate::things::{Things, BUNDLE, SCRIPT};
use crate::value::Value;

/// What shows a prefab in a move: at her, or on the way to somebody.
const SHOWN: [&str; 2] = ["prefabGameObject", "hitPrefab"];

pub(super) struct Doubles {
    file: Vec<u8>,
    /// The name inside of the file of the hero.
    cab: Vec<u8>,
    /// The doubles, each with the prefab it is in.
    all: Vec<(i64, i64)>,
}

pub(super) fn archive(cab: &[u8]) -> Result<String> {
    let cab = format!("CAB-{}", std::str::from_utf8(cab)?);
    Ok(format!("archive:/{cab}/{cab}"))
}

impl Doubles {
    /// Everything that decides what `dress` makes, besides the clothes.
    pub(super) fn content(&self) -> Vec<u8> {
        [&self.file[..], &self.cab, format!("{:?}", self.all).as_bytes()].concat()
    }

    /// Those in the file of the hero, as the game gets it. `model` is what it was made from.
    pub(super) fn find(file: &Path, model: &Model) -> Result<Option<Self>> {
        let mut open = Open::read(&fs::read(file)?)?;
        let cab = open.cabs().into_iter().next().context("a file without name")?;
        let (mut all, mut kept, mut prefabs) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
        for prefab in model.effects() {
            let objects = objects(&open.things, prefab)?;
            // Something else that is shown in a move can have a part with the same name, but not the same mesh.
            let mut parts: BTreeMap<usize, BTreeSet<(&str, i64)>> = BTreeMap::new();
            for object in &objects {
                let (Some(skin), Some(parent)) = (object.skin, object.parent) else { continue };
                let mesh = open.things.get(skin)?.get("m_Mesh").and_then(pointer).context("a skin without mesh")?;
                if mesh.0 == 0 {
                    parts.entry(parent).or_default().insert((&object.name, mesh.1));
                }
            }
            let is_double =
                |parts: &BTreeSet<(&str, i64)>| model.has_skins() && model.skins().all(|s| parts.contains(&s));
            let mut found = parts.iter().filter(|p| is_double(p.1)).map(|p| (prefab, objects[*p.0].id)).peekable();
            if found.peek().is_some() {
                all.extend(found);
                kept.extend(Tree::below(&open.things, objects[0].place)?.all);
                prefabs.insert(prefab);
            }
        }
        if all.is_empty() {
            return Ok(None);
        }
        for id in open.things.of(BUNDLE) {
            open.things.change(id, |bundle| list_only(bundle, &prefabs))?;
            kept.insert(id);
        }
        open.things.keep(&kept);
        let hero = open.things.refer_to(&archive(&cab)?);
        for id in &kept {
            open.things.change(*id, |thing| {
                each_pointer(thing, &mut |p| match pointer(p) {
                    Some((0, to)) if to != 0 && !kept.contains(&to) => p.field("m_FileID")?.set_whole(hero),
                    _ => Ok(()),
                })
            })?;
        }
        // The others hold the content of pictures and sounds.
        open.bundle.files.retain(|f| !f.name.contains('.'));
        Ok(Some(Self { file: open.write()?, cab, all }))
    }

    /// The file for a costume. The moves in `opened` show the prefabs in it.
    pub(super) fn dress(&self, clothes: &Model, new: &str, opened: &mut BTreeMap<String, Open>) -> Result<Open> {
        let cab = new_cab(&self.cab, new);
        let mut open = Open::read(&self.file)?;
        open.bundle.main()?.name = format!("CAB-{}", std::str::from_utf8(&cab)?);
        let mut mine = BTreeMap::from([(String::new(), open)]);
        for (prefab, double) in &self.all {
            clothes.dress(&mut mine, "", *prefab, *double)?;
        }
        let (hero, cab) = (archive(&self.cab)?, archive(&cab)?);
        let prefabs: BTreeSet<i64> = self.all.iter().map(|d| d.0).collect();
        for open in opened.values_mut() {
            show_others(&mut open.things, &hero, &cab, &prefabs)?;
        }
        mine.remove("").context("a file is missing")
    }
}

/// Leaves only these prefabs in the list of the file, with what each needs.
fn list_only(bundle: &mut Value, prefabs: &BTreeSet<i64>) -> Result<()> {
    let old = std::mem::take(bundle.field("m_PreloadTable")?.list()?);
    let mut table = Vec::new();
    let list = bundle.field("m_Container")?.list()?;
    list.retain(|entry| {
        let asset = entry.get("second").and_then(|s| pointer(s.get("asset")?));
        asset.is_some_and(|a| a.0 == 0 && prefabs.contains(&a.1))
    });
    for entry in list {
        let entry = entry.field("second")?;
        let number = |name| entry.get(name).and_then(Value::whole).and_then(|n| usize::try_from(n).ok());
        let range = number("preloadIndex").zip(number("preloadSize")).map(|(from, size)| from..from + size);
        let needed = range.and_then(|r| old.get(r)).context("the list of the file is damaged")?;
        entry.field("preloadIndex")?.set_whole(table.len() as i64)?;
        table.extend_from_slice(needed);
    }
    *bundle.field("m_PreloadTable")? = Value::List(table);
    Ok(())
}

/// Moves that show one of the prefabs of the file `from` show the one of `to`.
fn show_others(things: &mut Things, from: &str, to: &str, prefabs: &BTreeSet<i64>) -> Result<()> {
    let Some(from) = things.others.iter().position(|o| o.1.eq_ignore_ascii_case(from)) else { return Ok(()) };
    let from = from as i64 + 1;
    for id in things.of(SCRIPT) {
        let mut script = things.get(id)?;
        for name in SHOWN {
            let shown = script.get(name).and_then(pointer);
            if shown.is_some_and(|(file, prefab)| file == from && prefabs.contains(&prefab)) {
                let to = things.refer_to(to);
                script.field(name)?.field("m_FileID")?.set_whole(to)?;
                things.set(id, &script)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shorter_list_keeps_what_each_prefab_needs() {
        let number = |n: i64| Value::Number(n.to_le_bytes().into());
        let fields = |f: Vec<(&str, Value)>| Value::Fields(f.into_iter().map(|(n, v)| (n.into(), v)).collect());
        let to = |id| fields(vec![("m_FileID", number(0)), ("m_PathID", number(id))]);
        let entry = |id, from, size| {
            let second = vec![("preloadIndex", number(from)), ("preloadSize", number(size)), ("asset", to(id))];
            fields(vec![("second", fields(second))])
        };
        let mut bundle = fields(vec![
            ("m_PreloadTable", Value::List((10..16).map(to).collect())),
            ("m_Container", Value::List(vec![entry(1, 0, 2), entry(2, 2, 3), entry(3, 5, 1)])),
        ]);
        list_only(&mut bundle, &BTreeSet::from([2, 3])).unwrap();
        let ids = |v: &Value| match v {
            Value::List(all) => all.iter().filter_map(pointer).map(|p| p.1).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        assert_eq!(ids(bundle.get("m_PreloadTable").unwrap()), [12, 13, 14, 15]);
        let Some(Value::List(list)) = bundle.get("m_Container") else { panic!() };
        let from = |e: &Value| e.get("second").unwrap().get("preloadIndex").unwrap().whole().unwrap();
        assert_eq!(list.iter().map(from).collect::<Vec<_>>(), [0, 3]);
        list_only(&mut bundle, &BTreeSet::new()).unwrap();
        assert!(ids(bundle.get("m_PreloadTable").unwrap()).is_empty());
    }
}

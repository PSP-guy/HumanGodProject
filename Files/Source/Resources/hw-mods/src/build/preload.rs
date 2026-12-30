//! What a bundle lists as needed by each thing in it. Unity loads that together with the thing. It fetches the rest when
//! it comes across it, and if that is in the middle of loading something else, it reads nonsense and the game stops.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use anyhow::{Context, Result};

use super::model::pointer;
use super::moves::each_pointer;
use super::Open;
use crate::things::{Things, BUNDLE, SOUND, TEXTURE};
use crate::value::Value;

/// Large things that refer to nothing: textures, meshes, movements and sounds. A shader is none of them: it can use a
/// part of another one, for outlines for example, and draws everything black if that one is not there yet.
const ENDS: [i32; 4] = [TEXTURE, 43, 74, SOUND];
/// How the paths of files in bundles start. The others are part of the engine and always there.
const ARCHIVE: &str = "archive:";

/// Something in a file of a bundle: the number that `Files` has for the name of the file, and the id.
type Place = (usize, i64);

/// One of the files, with what the others in its list are called.
struct File<'a> {
    things: &'a Things,
    others: Vec<usize>,
}

/// The files that belong together, by the name that others use for them.
struct Files<'a> {
    names: HashMap<String, usize>,
    all: HashMap<usize, File<'a>>,
    known: HashMap<Place, Vec<Place>>,
}

fn name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

impl File<'_> {
    /// What `number` stands for in this file, which is `own`.
    fn file_of(&self, own: usize, number: i64) -> Option<usize> {
        let Ok(at) = usize::try_from(number - 1) else { return Some(own) };
        self.things.others.get(at).filter(|o| o.1.starts_with(ARCHIVE)).map(|_| self.others[at])
    }
}

impl<'a> Files<'a> {
    fn number(&mut self, name: String) -> usize {
        let next = self.names.len();
        *self.names.entry(name).or_insert(next)
    }

    fn add(&mut self, name: String, things: &'a Things) -> usize {
        let own = self.number(name);
        let others = things.others.iter().map(|other| self.number(self::name(&other.1))).collect();
        self.all.insert(own, File { things, others });
        own
    }

    /// What this refers to. Nothing if the file is not one of these.
    fn refers_to(&mut self, place: &Place) -> Result<&[Place]> {
        if !self.known.contains_key(place) {
            let mut found = Vec::new();
            let file = self.all.get(&place.0);
            let file = file.filter(|f| f.things.class(place.1).is_some_and(|class| !ENDS.contains(&class)));
            if let Some(own) = file {
                each_pointer(&mut own.things.get(place.1)?, &mut |p| {
                    let (file, id) = pointer(p).context("not a reference")?;
                    found.extend(own.file_of(place.0, file).filter(|_| id != 0).map(|file| (file, id)));
                    Ok(())
                })?;
            }
            self.known.insert(*place, found);
        }
        Ok(&self.known[place])
    }

    /// These and everything they need, as the file `own` refers to it. It cannot name files it does not know.
    fn needs(&mut self, own: usize, start: Vec<(i64, i64)>) -> Result<Vec<(i64, i64)>> {
        let file = &self.all[&own];
        let numbers: HashMap<usize, i64> = file.others.iter().copied().zip(1..).chain([(own, 0)]).collect();
        let mut all = start.clone();
        let start = start.into_iter().filter_map(|(other, id)| Some((file.file_of(own, other)?, id)));
        let mut next: VecDeque<Place> = start.collect();
        let mut seen: HashSet<Place> = next.iter().copied().collect();
        while let Some(place) = next.pop_front() {
            for needed in self.refers_to(&place)? {
                let Some(number) = numbers.get(&needed.0) else { continue };
                if seen.insert(*needed) {
                    all.push((*number, needed.1));
                    next.push_back(*needed);
                }
            }
        }
        Ok(all)
    }

    /// The new list of the bundle.
    fn complete(&mut self, own: usize, bundle: &mut Value) -> Result<()> {
        let old = std::mem::take(bundle.field("m_PreloadTable")?.list()?);
        let mut table = Vec::new();
        // Things that are loaded together share a part of the list.
        let mut parts: BTreeMap<(i64, i64), Vec<&mut Value>> = BTreeMap::new();
        for entry in bundle.field("m_Container")?.list()? {
            let entry = entry.field("second")?;
            let number = |name| entry.get(name).and_then(Value::whole);
            let part = number("preloadIndex").zip(number("preloadSize")).context("a thing without list")?;
            parts.entry(part).or_default().push(entry);
        }
        for ((from, size), entries) in parts {
            let listed = usize::try_from(from).ok().zip(usize::try_from(size).ok());
            let listed = listed.and_then(|(from, size)| old.get(from..from.checked_add(size)?));
            let mut start: Vec<_> =
                listed.context("the list of the file is damaged")?.iter().filter_map(pointer).collect();
            for entry in &entries {
                let asset = entry.get("asset").and_then(pointer).filter(|a| a.1 != 0 && !start.contains(a));
                start.extend(asset);
            }
            let (from, all) = (table.len() as i64, self.needs(own, start)?);
            for (file, id) in &all {
                let mut one = entries[0].get("asset").context("a list without a thing")?.clone();
                one.field("m_FileID")?.set_whole(*file)?;
                one.field("m_PathID")?.set_whole(*id)?;
                table.push(one);
            }
            for entry in entries {
                entry.field("preloadIndex")?.set_whole(from)?;
                entry.field("preloadSize")?.set_whole(all.len() as i64)?;
            }
        }
        *bundle.field("m_PreloadTable")? = Value::List(table);
        Ok(())
    }
}

/// Completes the lists of these files, which refer to each other.
pub(super) fn complete<'a>(opened: impl Iterator<Item = &'a mut Open>) -> Result<()> {
    let mut opened: Vec<(String, &mut Open)> = opened
        .filter_map(|open| {
            let cab = open.cabs().into_iter().next()?;
            Some((format!("cab-{}", String::from_utf8(cab).ok()?), open))
        })
        .collect();
    let mut new = Vec::new();
    {
        let mut files = Files { names: HashMap::new(), all: HashMap::new(), known: HashMap::new() };
        let owns: Vec<usize> = opened.iter().map(|(name, open)| files.add(name.clone(), &open.things)).collect();
        for (at, ((_, open), own)) in opened.iter().zip(owns).enumerate() {
            for id in open.things.of(BUNDLE) {
                let mut bundle = open.things.get(id)?;
                files.complete(own, &mut bundle)?;
                new.push((at, id, bundle));
            }
        }
    }
    new.into_iter().try_for_each(|(at, id, bundle)| opened[at].1.things.set(id, &bundle))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clothes were black because the shader for their outline was not in the list.
    #[test]
    fn a_shader_is_followed_to_the_shaders_it_uses() {
        const SHADER: i32 = 48;
        assert!(!ENDS.contains(&SHADER));
    }

    #[test]
    fn a_thing_lists_what_it_needs_in_all_files_it_knows() {
        let fields = |all: Vec<(&str, Value)>| Value::Fields(all.into_iter().map(|(n, v)| (n.into(), v)).collect());
        let number = |n: i64| Value::Number(n.to_le_bytes().into());
        let to = |file, id| fields(vec![("m_FileID", number(file)), ("m_PathID", number(id))]);
        let entry = |from, size, id| {
            let second = vec![("preloadIndex", number(from)), ("preloadSize", number(size)), ("asset", to(0, id))];
            fields(vec![("second", fields(second))])
        };
        // 10 and 11 share a part of the list, and 12 has another.
        let mut bundle = fields(vec![
            ("m_PreloadTable", Value::List(vec![to(0, 10), to(2, 7), to(0, 12)])),
            ("m_Container", Value::List(vec![entry(2, 1, 12), entry(0, 2, 10), entry(0, 2, 11)])),
        ]);
        let hero = Things::only_others(&["archive:/CAB-model/CAB-model", "Library/unity default resources"]);
        let mut files = Files { names: HashMap::new(), all: HashMap::new(), known: HashMap::new() };
        let own = files.add("cab-hero".into(), &hero);
        let mut place = |file: &str, id| (files.number(file.into()), id);
        let known = HashMap::from([
            (place("cab-hero", 10), vec![place("cab-hero", 13), place("cab-model", 5)]),
            (place("cab-hero", 13), vec![place("cab-hero", 10)]),
            (place("cab-model", 5), vec![place("cab-model", 6), place("cab-hero", 14), place("cab-far", 1)]),
        ]);
        files.known = known;
        files.complete(own, &mut bundle).unwrap();

        let list = |name| match bundle.get(name) {
            Some(Value::List(all)) => all.clone(),
            _ => vec![],
        };
        let table: Vec<_> = list("m_PreloadTable").iter().filter_map(pointer).collect();
        let part = |at: usize| {
            let second = list("m_Container")[at].get("second").unwrap().clone();
            let number = |name| second.get(name).and_then(Value::whole).unwrap() as usize;
            table[number("preloadIndex")..][..number("preloadSize")].to_vec()
        };
        assert_eq!(part(0), [(0, 12)]);
        assert_eq!(part(1), [(0, 10), (2, 7), (0, 11), (0, 13), (1, 5), (1, 6), (0, 14)]);
        assert_eq!(part(1), part(2));
    }
}

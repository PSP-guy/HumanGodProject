//! The map of the classes on the page of a hero. The game has one for each first class, and none for a new one.

use anyhow::{Context, Result};

use super::Work;
use crate::manifest::Class;
use crate::things::SCRIPT;
use crate::value::Value;

/// The game puts the name of the first class after it, and for a new one its number.
const MAP: &str = "Assets/AssetBundleResource/UI_Prefab/ClassTreeMap/Hero_ClassTreeMap_";
const ENDING: &str = ".prefab";
/// `UIHeroClassTreeMap`: the way from the first class, and the ways from the second ones.
const FIRST: &str = "_firstClasssIconItem";
const SECOND: &str = "_secondClasssIconItems";
const NEXT: &str = "HigherClassIDs";

impl Work<'_> {
    /// A new hero has one class after the other, so it gets a copy of a map of the game that is one line as well.
    pub(super) fn class_map(&mut self, classes: &[Class]) -> Result<()> {
        let Some((first, rest)) = classes.split_first() else { return Ok(()) };
        let rest: Vec<i64> = rest.iter().map(|class| class.id.into()).collect();
        let game = self.game;
        let mut keys: Vec<&str> =
            game.catalog.keys().filter(|key| key.starts_with(MAP) && key.ends_with(ENDING)).collect();
        keys.sort_unstable();
        for key in keys {
            let Some(place) = game.find(key, "GameObject") else { continue };
            let Some(file) = game.catalog.own_file(place) else { continue };
            // A file that cannot be read is no reason to give up: others will do as well.
            let Ok(mut open) = game.read(&file) else { continue };
            let mut done = false;
            for id in open.things.of(SCRIPT) {
                let Ok(mut map) = open.things.get(id) else { continue };
                if map.get(FIRST).is_some() && renumber(&mut map, &rest)? {
                    open.things.change(id, |old| {
                        *old = map;
                        Ok(())
                    })?;
                    done = true;
                    break;
                }
            }
            if done {
                let name = format!("ClassMap_{}", first.id);
                return self.give_copy(open, &format!("{MAP}{}{ENDING}", first.id), &name, place);
            }
        }
        None.with_context(|| format!("游戏里没有 {} 个职业连成一条线的职业图", classes.len()))
    }
}

/// Puts the classes after the first on the map. Says if it is one line with a place for each of them.
fn renumber(map: &mut Value, classes: &[i64]) -> Result<bool> {
    let mut classes = classes.iter();
    if !set(map.field(FIRST)?.field(NEXT)?, &mut classes)? {
        return Ok(false);
    }
    for step in map.field(SECOND)?.list()? {
        if !set(step.field(NEXT)?, &mut classes)? {
            return Ok(false);
        }
    }
    Ok(classes.next().is_none())
}

fn set<'a>(next: &mut Value, classes: &mut impl Iterator<Item = &'a i64>) -> Result<bool> {
    let places = next.list()?;
    if places.len() > 1 {
        return Ok(false);
    }
    for place in places {
        let Some(class) = classes.next() else { return Ok(false) };
        place.set_whole(*class)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(first: &[i32], second: &[&[i32]]) -> Value {
        let fields = |f: Vec<(&str, Value)>| Value::Fields(f.into_iter().map(|(n, v)| (n.into(), v)).collect());
        let next = |ids: &[i32]| {
            let ids = ids.iter().map(|id| Value::Number(id.to_le_bytes().into())).collect();
            fields(vec![(NEXT, Value::List(ids))])
        };
        fields(vec![(FIRST, next(first)), (SECOND, Value::List(second.iter().map(|ids| next(ids)).collect()))])
    }

    #[test]
    fn only_a_line_of_the_same_length_is_used() {
        let mut line = map(&[53], &[&[54]]);
        assert!(renumber(&mut line, &[242, 243]).unwrap());
        assert_eq!(line.field(FIRST).unwrap().field(NEXT).unwrap().list().unwrap()[0].whole(), Some(242));
        assert_eq!(
            line.field(SECOND).unwrap().list().unwrap()[0].field(NEXT).unwrap().list().unwrap()[0].whole(),
            Some(243)
        );
        assert!(!renumber(&mut map(&[21, 22], &[&[24], &[23, 24]]), &[242, 243]).unwrap());
        assert!(!renumber(&mut map(&[53], &[&[54]]), &[242]).unwrap());
        assert!(!renumber(&mut map(&[53], &[&[54]]), &[242, 243, 244]).unwrap());
        assert!(renumber(&mut map(&[], &[]), &[]).unwrap());
    }
}

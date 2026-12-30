//! How a hero moves and looks in the lobby: when it comes, when nobody does anything, and when it is touched.

use std::collections::BTreeMap;

use anyhow::{bail, ensure, Context, Result};

use crate::manifest::{Reaction, Text};
use crate::things::Things;
use crate::value::Value;

/// Where the game has the reactions of a hero.
pub(super) const REACTIONS: &str = "LobbyHeroData";
/// The levels of friendship, from the one before the first.
pub(super) const LEVELS: std::ops::RangeInclusive<i32> = 0..=5;
/// The parts that can be touched, and what the game calls them.
const PARTS: [(&str, &str); 3] = [("head", "TouchHead"), ("upper", "TouchBreast"), ("lower", "TouchLeg")];

/// The fields that lead to a reaction.
fn way(occasion: &str) -> Result<(String, Option<String>)> {
    if let "enter" | "neglect" = occasion {
        return Ok((format!("_{occasion}Reaction"), None));
    }
    let (part, level) = occasion.split_at(occasion.find(|c: char| c.is_ascii_digit()).unwrap_or(occasion.len()));
    match level.parse() {
        Ok(level) if LEVELS.contains(&level) && PARTS.iter().any(|p| p.0 == part) => {
            Ok((format!("_bodyTouchDataLevel{level}"), Some(format!("{part}Reaction"))))
        }
        _ => bail!("lobby 里没有「{occasion}」，只有 enter、neglect，和 head、upper、lower 后面加 0 到 5"),
    }
}

/// What is said at this level of friendship when a part is touched, with the name that the game has for the part.
pub(super) fn touches(reactions: &BTreeMap<String, Reaction>, level: i32) -> Vec<(&'static str, &Text)> {
    let text = |part: &str, level: i32| reactions.get(&format!("{part}{level}"))?.text.as_ref();
    PARTS.iter().filter_map(|(part, tag)| Some((*tag, (0..=level).rev().find_map(|l| text(part, l))?))).collect()
}

/// `clips` are the animations by their names, each with its file and its number there.
pub(super) fn react(
    things: &mut Things,
    data: i64,
    reactions: &BTreeMap<String, Reaction>,
    clips: &BTreeMap<&str, (String, i64)>,
) -> Result<()> {
    let mut all = Vec::new();
    for (occasion, reaction) in reactions {
        let way = way(occasion)?;
        for (field, name) in [("clip", &reaction.motion), ("faceClip", &reaction.face)] {
            let Some(name) = name else { continue };
            let (file, id) = clips.get(name.as_str()).context("an animation that nobody looked for")?;
            all.push((way.clone(), field, things.refer_to(file), *id));
        }
    }
    things.change(data, |data| {
        for ((first, second), field, file, id) in &all {
            set(data, first, second.as_deref(), field, *file, *id)?;
        }
        Ok(())
    })
}

fn set(data: &mut Value, first: &str, second: Option<&str>, field: &str, file: i64, id: i64) -> Result<()> {
    let mut reaction = data.field(first)?;
    if let Some(second) = second {
        reaction = reaction.field(second)?;
    }
    ensure!(reaction.get(field).is_some(), "模板角色的大厅没有这个反应");
    let clip = reaction.field(field)?;
    clip.field("m_FileID")?.set_whole(file)?;
    clip.field("m_PathID")?.set_whole(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_without_a_text_has_the_one_below() {
        let said = |text: &str| Reaction { motion: None, face: None, text: Some(Text::All(text.into())) };
        let silent = Reaction { motion: None, face: None, text: None };
        let all = [("head0", said("a")), ("head2", silent), ("head3", said("b")), ("lower2", said("c"))];
        let all = BTreeMap::from(all.map(|(k, r)| (k.to_string(), r)));
        let at = |level| touches(&all, level).into_iter().map(|(tag, t)| (tag, t.of(""))).collect::<Vec<_>>();
        assert_eq!(at(0), [("TouchHead", "a")]);
        assert_eq!(at(2), [("TouchHead", "a"), ("TouchLeg", "c")]);
        assert_eq!(at(5), [("TouchHead", "b"), ("TouchLeg", "c")]);
    }

    #[test]
    fn an_occasion_has_a_place() {
        assert_eq!(way("enter").unwrap(), ("_enterReaction".into(), None));
        assert_eq!(way("head0").unwrap(), ("_bodyTouchDataLevel0".into(), Some("headReaction".into())));
        assert_eq!(way("lower5").unwrap(), ("_bodyTouchDataLevel5".into(), Some("lowerReaction".into())));
        for wrong in ["", "head", "head6", "tail1", "enter1", "5"] {
            assert!(way(wrong).is_err(), "{wrong}");
        }
    }
}

//! From where the menus of the game see a hero. Each model has its own cameras for that, set by hand for how that hero
//! stands, so a new hero that stands in another way is seen from the side.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};

use super::model::inside;
use super::Open;
use crate::things::SCRIPT;
use crate::value::Value;

/// `CameraMotor`: the name of the object, and what it looks at.
const CAMERA: &str = "Camera Motor_Hero_";
const LOOK: &str = "lookAt";
const TARGET: &str = "targetTransform";
/// Cameras removed from some vanilla hero prefabs in newer game builds (1.62.0 removed
/// `Camera Motor_Hero_Formation_Info` from `Model_Hero_Pantheri_N01` and `Gulam_N01`).
const OPTIONAL_CAMERAS: [&str; 1] = ["Formation_Info"];

/// Takes the cameras with these names around the hero, together with what they look at, until they are so many degrees
/// beside the front. What is seen keeps its place and its size.
pub(super) fn turn(open: &mut Open, views: &BTreeMap<String, f32>) -> Result<()> {
    let mut known = BTreeSet::new();
    for id in open.things.of(SCRIPT) {
        // Many scripts have nothing to do with cameras, and some cannot be read.
        let Ok(script) = open.things.get(id) else { continue };
        let Some(look) = script.get(LOOK) else { continue };
        let Some(object) = inside(script.get("m_GameObject")) else { continue };
        let object = open.things.get(object)?;
        let Some(name) = object.get("m_Name").and_then(Value::text).and_then(|n| n.strip_prefix(CAMERA)) else {
            continue;
        };
        known.insert(name.to_string());
        let Some(wanted) = views.get(name) else { continue };
        let place = place_of(&object).with_context(|| format!("镜头「{name}」没有位置"))?;
        let (x, z) = beside(&open.things.get(place)?).with_context(|| format!("镜头「{name}」没有位置"))?;
        let by = wanted.to_radians() - x.atan2(z);
        for place in [Some(place), inside(look.get(TARGET))].into_iter().flatten() {
            open.things.change(place, |place| {
                let (x, z) = beside(place).context("a place without position")?;
                let (x, z) = around(x, z, by);
                let position = place.field("m_LocalPosition")?;
                position.field("x")?.set_float(x)?;
                position.field("z")?.set_float(z)
            })?;
        }
    }
    let unknown = unknown_views(views, &known);
    ensure!(unknown.is_empty(), "模型没有镜头「{}」，有的是：{}", unknown.join("、"), Vec::from_iter(known).join("、"));
    Ok(())
}

fn unknown_views<'a>(views: &'a BTreeMap<String, f32>, known: &BTreeSet<String>) -> Vec<&'a str> {
    views
        .keys()
        .filter(|name| !known.contains(*name) && !OPTIONAL_CAMERAS.contains(&name.as_str()))
        .map(String::as_str)
        .collect()
}

/// Every object has its place as the first of its parts.
fn place_of(object: &Value) -> Option<i64> {
    let Some(Value::List(parts)) = object.get("m_Component") else { return None };
    inside(parts.first()?.get("component"))
}

fn beside(place: &Value) -> Option<(f32, f32)> {
    let position = place.get("m_LocalPosition")?;
    Some((position.get("x")?.float()?, position.get("z")?.float()?))
}

/// A place after a turn around the hero, to where x is when it was in front.
fn around(x: f32, z: f32, by: f32) -> (f32, f32) {
    let (sin, cos) = by.sin_cos();
    (x * cos + z * sin, z * cos - x * sin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_goes_around_the_hero() {
        let (x, z) = (-2.54_f32, 3.52_f32);
        let side = |x: f32, z: f32| x.atan2(z).to_degrees();
        assert!((side(x, z) + 35.8).abs() < 0.1);
        let front = around(x, z, -x.atan2(z));
        assert!(front.0.abs() < 1e-5 && (front.1 - x.hypot(z)).abs() < 1e-5);
        let right = around(x, z, 10_f32.to_radians() - x.atan2(z));
        assert!((side(right.0, right.1) - 10.0).abs() < 1e-3);
    }

    #[test]
    fn removed_optional_cameras_are_ignored_while_typos_fail() {
        let known = BTreeSet::from(["BattleChara_Info".into(), "EquipInfo".into(), "Info".into()]);
        let ok = BTreeMap::from([("Info".into(), 0.0), ("Formation_Info".into(), 0.0), ("BattleChara_Info".into(), 0.0)]);
        assert!(unknown_views(&ok, &known).is_empty());
        let bad = BTreeMap::from([("Info".into(), 0.0), ("Formation_Info".into(), 0.0), ("Typo_Cam".into(), 0.0)]);
        assert_eq!(unknown_views(&bad, &known), vec!["Typo_Cam"]);
    }
}

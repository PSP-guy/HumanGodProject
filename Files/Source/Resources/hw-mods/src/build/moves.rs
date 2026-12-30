//! The moves of a new hero in battle. Each is a tree of objects in the prefab with a timeline that says when what comes:
//! a new move is a copy of one the hero has, with a movement and times of its own.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use anyhow::{ensure, Context, Result};
use xxhash_rust::xxh3::xxh3_64;

use super::model::{inside, pointer, Model};
use super::voices::{Sounds, PLAYED};
use super::MOTION;
use crate::manifest::{Effect, GachaCutscene, Hero, Move, Part};
use crate::things::{Things, BUNDLE};
use crate::value::Value;

const OBJECT: i32 = 1;
const PLACE: i32 = 4;
const SCRIPT: i32 = 114;
const DIRECTOR: i32 = 320;
/// Where the script of a hero has its moves: the number a skill asks for is the place in this list.
const MOVES: &str = "_actionDirecting";
/// Where the script of a hero has its gacha acquisition timeline actions.
const GACHA: &str = "_gachaActions";
/// Salt for cloning sound players owned by the hero's gacha timeline.
const GACHA_SALT: usize = 0x6AC4A;
const MAX_PLACE: usize = 63;
/// What the cameras of a move hang on.
const CAMERA: &str = "Cam";
/// How long something is on the timeline that happens at once.
const MOMENT: f64 = 0.3;
const NO_MODEL: &str = "没有模型文件，用不了自己的特效";
/// How the names of models start.
const MODEL: &str = "Model_";
/// What a timeline calls the hero for the effects of a mod. The game has numbers for these names.
const HERE: &str = "1212437843";

/// Calls `f` for everything in the value that refers to something.
pub(super) fn each_pointer(value: &mut Value, f: &mut impl FnMut(&mut Value) -> Result<()>) -> Result<()> {
    if pointer(value).is_some() {
        return f(value);
    }
    match value {
        Value::List(all) => all.iter_mut().try_for_each(|v| each_pointer(v, f)),
        Value::Fields(all) => all.iter_mut().try_for_each(|v| each_pointer(&mut v.1, f)),
        _ => Ok(()),
    }
}

fn is_same(value: Option<&Value>, id: i64) -> bool {
    inside(value) == Some(id)
}

fn listed<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    match value.get(name) {
        Some(Value::List(all)) => all,
        _ => &[],
    }
}

fn number(value: &Value, name: &str) -> Option<f64> {
    match value.get(name)? {
        Value::Number(b) => Some(f64::from_le_bytes((**b).try_into().ok()?)),
        _ => None,
    }
}

fn set_number(value: &mut Value, name: &str, new: f64) -> Result<()> {
    *value.field(name)? = Value::Number(new.to_le_bytes().into());
    Ok(())
}

fn name_of(things: &Things, id: i64) -> Option<String> {
    let thing = things.get(id).ok()?;
    let owner = inside(thing.get("m_GameObject")).and_then(|o| things.get(o).ok());
    Some(owner.as_ref().unwrap_or(&thing).get("m_Name")?.text()?.to_string())
}

/// An id that is not used yet, and always the same for the same thing.
pub(super) fn fresh(things: &Things, id: i64, salt: usize) -> i64 {
    let mut data = [id.to_le_bytes(), (salt as i64).to_le_bytes()].concat();
    loop {
        let new = xxh3_64(&data) as i64;
        if new != 0 && things.class(new).is_none() {
            return new;
        }
        data.push(0);
    }
}

/// The parts of an object.
fn parts_of(things: &Things, object: i64) -> Result<Vec<i64>> {
    let object = things.get(object)?;
    Ok(listed(&object, "m_Component").iter().filter_map(|p| inside(p.get("component"))).collect())
}

/// Puts one more thing of this file at the end of a list that is not empty.
fn list_also(value: &mut Value, list: &str, id: i64) -> Result<()> {
    let list = value.field(list)?.list()?;
    let mut one = list.first().context("an empty list")?.clone();
    one.field("m_FileID")?.set_whole(0)?;
    one.field("m_PathID")?.set_whole(id)?;
    list.push(one);
    Ok(())
}

/// Something that happens at times of a move and that not every hero has. It comes from one who has all of them.
pub(super) struct Borrowed {
    /// Those who have it: their things and their prefab.
    owners: Vec<(Things, i64)>,
    /// By the name of its object.
    all: BTreeMap<&'static str, Lent>,
}

struct Lent {
    owner: usize,
    object: i64,
    /// What starts it, and the part of the timeline for that.
    start: i64,
    track: i64,
}

/// The hero stands at the target.
const TELEPORT: &str = "Action_SkillTeleport";
/// The targets are hit, without damage.
const HIT: &str = "Action_GhostHit";
/// Only the model goes to the target.
const NEAR: &str = "Actions_TransformMoveCharcter_Start";
/// The model is where the hero stands.
const BACK: &str = "Actions_TransformModelMove";
/// The camera sees what is right in front of it, until the end of the move.
const LENS: &str = "Action_CameraNear_0.01";

/// The field of a part for what is seen at those it hits.
const SEEN: &str = "hitPrefab";
/// Nothing on the timeline starts these. `version.dll` looks for the names when somebody loses life.
const DAMAGE: &str = "DamageEffect";
const CRITICAL: &str = "CriticalEffect";
/// This one hits nobody: `version.dll` lets its effect run to those the friend hit.
const RUNNER: &str = "SupportRunner";

impl Borrowed {
    /// Whose moves have it.
    pub(super) const OWNERS: [&str; 2] = ["Prefab_Hero_Gulam_N01", "Prefab_Hero_Hongpamang_N01"];

    pub(super) fn find(owners: Vec<(Things, i64)>) -> Result<Self> {
        let mut all = BTreeMap::new();
        for (owner, (things, _)) in owners.iter().enumerate() {
            for director in things.of(DIRECTOR) {
                for pair in listed(&things.get(director)?, "m_SceneBindings") {
                    let (Some(track), Some(start)) = (inside(pair.get("key")), inside(pair.get("value"))) else {
                        continue;
                    };
                    let name = name_of(things, start);
                    let known = [TELEPORT, HIT, NEAR, BACK, LENS];
                    let Some(name) = known.into_iter().find(|n| name.as_deref() == Some(n)) else { continue };
                    if let Some(object) = inside(things.get(start)?.get("m_GameObject")) {
                        all.entry(name).or_insert(Lent { owner, object, start, track });
                    }
                }
            }
        }
        Ok(Self { owners, all })
    }

    pub(super) fn is_needed(one: &Move) -> bool {
        one.teleport.is_some()
            || one.near.is_some()
            || one.camera.is_some()
            || one.runner.is_some()
            || !one.hits.is_empty()
    }

    /// Gives a move all of this that it wants. Returns the new things.
    fn give_all(
        &self,
        things: &mut Things,
        prefab: i64,
        (place, director): (i64, i64),
        model: Option<&Model>,
        one: &Move,
    ) -> Result<Vec<i64>> {
        let at = |at: f64| Part { at, length: Some(MOMENT), from: None, speed: None };
        // Long enough to be seen when there are few pictures a second, but not until the next one.
        let hit = |(i, t): (usize, &f64)| {
            let next = one.hits.get(i + 1).map_or(MOMENT, |next| (next - t) * 0.9);
            Part { length: Some(next.clamp(0.01, MOMENT)), ..at(*t) }
        };
        let hits: Vec<_> = one.hits.iter().enumerate().map(hit).collect();
        let mut new = Vec::new();
        let mut give = |name, parts: &[Part], distance| {
            new.extend(self.give(things, prefab, place, director, name, parts, distance)?);
            anyhow::Ok(())
        };
        if let Some(part) = &one.teleport {
            give(TELEPORT, std::slice::from_ref(part), None)?;
        }
        if one.camera.is_some() {
            give(LENS, &[at(0.0)], None)?;
        }
        if let Some(near) = &one.near {
            ensure!(near.until > near.at, "near 的 until 要比 at 晚");
            give(NEAR, &[at(near.at)], Some(near.distance))?;
            give(BACK, &[at(near.until)], None)?;
        }
        if !hits.is_empty() && one.hit_effect.is_empty() {
            give(HIT, &hits, None)?;
        }
        if let Some(runner) = &one.runner {
            let model = model.context(NO_MODEL)?;
            new.extend(self.effect(
                things,
                prefab,
                (place, director),
                model,
                (RUNNER, &runner.prefab),
                &[at(runner.at)],
            )?);
        }
        // One part shows one effect, so each has its own, for the hits whose turn it is.
        for (i, effect) in one.hit_effect.iter().enumerate() {
            let turn: Vec<_> = hits.iter().skip(i).step_by(one.hit_effect.len()).cloned().collect();
            if !turn.is_empty() {
                let model = model.context(NO_MODEL)?;
                new.extend(self.effect(things, prefab, (place, director), model, (HIT, effect), &turn)?);
            }
        }
        Ok(new)
    }

    /// Puts an effect at the targets into the prefab. Without `parts` nothing starts it, but `version.dll` finds it by its
    /// name. Returns the new things.
    fn effect(
        &self,
        things: &mut Things,
        prefab: i64,
        (place, director): (i64, i64),
        model: &Model,
        (name, effect): (&str, &str),
        parts: &[Part],
    ) -> Result<Vec<i64>> {
        let new = self.give(things, prefab, place, director, HIT, parts, None)?;
        let (id, file) = (model.effect(effect)?, things.refer_to(model.archive()));
        for one in &new {
            things.change(*one, |thing| {
                if thing.get(SEEN).is_some() {
                    see_at(thing, file, id)?;
                } else if thing.get("m_Component").is_some() {
                    thing.field("m_Name")?.set_text(name);
                }
                Ok(())
            })?;
        }
        Ok(new)
    }

    /// `place` is where the objects of the move are, `distance` is that from the target.
    #[allow(clippy::too_many_arguments)]
    fn give(
        &self,
        things: &mut Things,
        prefab: i64,
        place: i64,
        director: i64,
        name: &str,
        parts: &[Part],
        distance: Option<f64>,
    ) -> Result<Vec<i64>> {
        let lent = self.all.get(name).with_context(|| format!("游戏里没有「{name}」"))?;
        let (theirs, owner) = &self.owners[lent.owner];
        let timeline = inside(things.get(director)?.get("m_PlayableAsset")).context("a timeline without content")?;
        let track = theirs.get(lent.track)?;
        let clip = listed(&track, "m_Clips").first().and_then(|c| inside(c.get("m_Asset")));
        let mut ids = parts_of(theirs, lent.object)?;
        ids.extend([lent.object, lent.track, clip.context("a part without content")?]);
        let mut new: HashMap<i64, i64> = HashMap::new();
        for id in &ids {
            new.insert(*id, fresh(things, *id ^ director, 0));
        }
        let model = animator(things, prefab)?.map(|a| things.get(a)).transpose()?;
        let model = model.and_then(|m| inside(m.get("m_GameObject")));
        for id in &ids {
            let mut thing = theirs.get(*id)?;
            each_pointer(&mut thing, &mut |p| {
                let (file, to) = pointer(p).context("not a reference")?;
                if file != 0 {
                    return p.field("m_FileID")?.set_whole(things.same_file(theirs, file)?);
                }
                let to = match new.get(&to) {
                    Some(new) => *new,
                    None if to == *owner => prefab,
                    None => same(theirs, things, to, model)?.unwrap_or(0),
                };
                p.field("m_PathID")?.set_whole(to)
            })?;
            if let (Some(distance), Some(offset)) = (distance, thing.get("Moveoffset").cloned()) {
                // In front of the target, seen from where the hero stands.
                thing.field("moveOffsetbase")?.set_whole(0)?;
                let mut offset = offset;
                for (axis, value) in [("x", 0.0), ("y", 0.0), ("z", -distance as f32)] {
                    *offset.field(axis)? = Value::Number(value.to_le_bytes().into());
                }
                *thing.field("Moveoffset")? = offset;
            }
            if theirs.class(*id) == Some(PLACE) {
                thing.field("m_Father")?.field("m_PathID")?.set_whole(place)?;
                let new = new[id];
                things.change(place, |place| list_also(place, "m_Children", new))?;
            }
            if *id == lent.track {
                thing.field("m_Parent")?.field("m_PathID")?.set_whole(timeline)?;
                let clips = thing.field("m_Clips")?.list()?;
                let one = clips.first().context("a part without content")?.clone();
                let parts = parts.iter().map(|part| {
                    let mut clip = one.clone();
                    self::place(&mut clip, part).map(|()| clip)
                });
                *clips = parts.collect::<Result<_>>()?;
            }
            things.add_from(theirs, *id, new[id], &thing)?;
        }
        things.change(timeline, |timeline| list_also(timeline, "m_Tracks", new[&lent.track]))?;
        things.change(director, |director| {
            let pairs = director.field("m_SceneBindings")?.list()?;
            let mut pair = pairs.first().context("a timeline without objects")?.clone();
            for (name, id) in [("key", lent.track), ("value", lent.start)] {
                let to = pair.field(name)?;
                to.field("m_FileID")?.set_whole(0)?;
                to.field("m_PathID")?.set_whole(new[&id])?;
            }
            pairs.push(pair);
            Ok(())
        })?;
        Ok(new.into_values().collect())
    }
}

/// What the other hero has in the place of an object: the model, or something with the same name.
fn same(theirs: &Things, things: &Things, object: i64, model: Option<i64>) -> Result<Option<i64>> {
    if theirs.class(object) != Some(OBJECT) {
        return Ok(None);
    }
    let name = name_of(theirs, object);
    if name.as_deref().is_some_and(|n| n.starts_with(MODEL)) {
        return Ok(model);
    }
    Ok(things.of(OBJECT).into_iter().find(|o| name.is_some() && name_of(things, *o) == name))
}

/// The object that holds all of a move, starting from the script that plays it.
pub(super) struct Tree {
    place: i64,
    /// Its objects with all their parts, and the timelines with theirs.
    pub(super) all: BTreeSet<i64>,
    directors: Vec<i64>,
}

/// Where the object of a script is.
pub(super) fn place_of(things: &Things, script: i64) -> Result<i64> {
    let object = inside(things.get(script)?.get("m_GameObject")).context("a script without object")?;
    let place = parts_of(things, object)?.into_iter().find(|p| things.class(*p) == Some(PLACE));
    place.context("an object without place")
}

impl Tree {
    /// Goes up until there is a timeline below.
    fn around(things: &Things, script: i64) -> Result<Self> {
        let mut place = place_of(things, script)?;
        loop {
            let tree = Self::below(things, place)?;
            if !tree.directors.is_empty() {
                return Ok(tree);
            }
            place = inside(things.get(place)?.get("m_Father")).context("a move without timeline")?;
        }
    }

    pub(super) fn below(things: &Things, place: i64) -> Result<Self> {
        let (mut all, mut directors, mut next) = (BTreeSet::new(), Vec::new(), vec![place]);
        while let Some(place) = next.pop() {
            let here = things.get(place)?;
            next.extend(listed(&here, "m_Children").iter().filter_map(|c| inside(Some(c))));
            let object = inside(here.get("m_GameObject")).context("a place without object")?;
            all.insert(object);
            for part in parts_of(things, object)? {
                all.insert(part);
                if things.class(part) == Some(DIRECTOR) {
                    directors.push(part);
                }
            }
        }
        for director in &directors {
            let start = inside(things.get(*director)?.get("m_PlayableAsset"));
            let mut next: VecDeque<i64> = start.into_iter().collect();
            while let Some(id) = next.pop_front() {
                let is_known = matches!(things.class(id), Some(SCRIPT | MOTION));
                if !is_known || all.contains(&id) {
                    continue;
                }
                let mut thing = things.get(id)?;
                if inside(thing.get("m_GameObject")).is_some() {
                    continue;
                }
                all.insert(id);
                each_pointer(&mut thing, &mut |p| {
                    next.extend(inside(Some(p)));
                    Ok(())
                })?;
            }
        }
        Ok(Self { place, all, directors })
    }

    /// The same once more, next to it. Says what became what.
    pub(super) fn copy(&self, things: &mut Things, salt: usize) -> Result<HashMap<i64, i64>> {
        let mut new = HashMap::new();
        for id in &self.all {
            new.insert(*id, fresh(things, *id, salt));
        }
        for (id, other) in &new {
            let mut thing = things.get(*id)?;
            each_pointer(&mut thing, &mut |p| match inside(Some(p)).and_then(|id| new.get(&id)) {
                Some(other) => p.field("m_PathID")?.set_whole(*other),
                None => Ok(()),
            })?;
            things.add(*id, *other, &thing)?;
        }
        if let Some(father) = inside(things.get(self.place)?.get("m_Father")) {
            things.change(father, |father| list_also(father, "m_Children", new[&self.place]))?;
        }
        Ok(new)
    }
}

/// The prefab brings the new things along when it is loaded.
pub(super) fn load_with(things: &mut Things, prefab: i64, new: &[i64]) -> Result<()> {
    for id in things.of(BUNDLE) {
        things.change(id, |bundle| {
            let range = |entry: &Value| Some((entry.get("preloadIndex")?.whole()?, entry.get("preloadSize")?.whole()?));
            let mine = listed(bundle, "m_Container").iter().filter_map(|e| e.get("second"));
            let mine = mine.into_iter().find(|e| is_same(e.get("asset"), prefab)).and_then(range);
            let Some((start, size)) = mine else { return Ok(()) };
            let end = start + size;
            let table = bundle.field("m_PreloadTable")?.list()?;
            ensure!((0..=table.len() as i64).contains(&end), "the list of the file is damaged");
            let Some(mut one) = table.first().cloned() else { return Ok(()) };
            one.field("m_FileID")?.set_whole(0)?;
            let new = new.iter().map(|id| {
                let mut one = one.clone();
                one.field("m_PathID")?.set_whole(*id)?;
                Ok(one)
            });
            let new = new.collect::<Result<Vec<_>>>()?;
            let count = new.len() as i64;
            table.splice(end as usize..end as usize, new);
            for entry in bundle.field("m_Container")?.list()? {
                let entry = entry.field("second")?;
                let (from, size) = range(entry).context("the list of the file is damaged")?;
                if from >= end && size > 0 {
                    entry.field("preloadIndex")?.set_whole(from + count)?;
                } else if from < end && from + size >= end {
                    entry.field("preloadSize")?.set_whole(size + count)?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Puts the parts of a timeline to other times. What the mod does not name does not come.
struct Timing<'a> {
    times: &'a BTreeMap<String, Vec<Part>>,
    /// The movement: where it is, and its length.
    motion: Option<(i64, i64, f64)>,
    camera: Option<(i64, i64, f64)>,
    model: Option<i64>,
    /// Something that shows a prefab for a while: its track, the part of it, and the content of that.
    showing: Option<(i64, Value, i64)>,
    /// What each part of the timeline works on.
    bound: HashMap<i64, i64>,
    exposed: HashMap<String, i64>,
    known: BTreeSet<String>,
    used: BTreeSet<String>,
}

impl Timing<'_> {
    fn timeline(&mut self, things: &mut Things, director: i64) -> Result<()> {
        let director = things.get(director)?;
        for pair in listed(&director, "m_SceneBindings") {
            if let (Some(key), Some(value)) = (inside(pair.get("key")), inside(pair.get("value"))) {
                self.bound.insert(key, value);
            }
        }
        if let Some(references) = director.get("m_ExposedReferences") {
            for pair in listed(references, "m_References") {
                let name = pair.get("first").and_then(|f| f.get("id")?.text());
                if let (Some(name), Some(to)) = (name, inside(pair.get("second"))) {
                    self.exposed.insert(name.to_string(), to);
                }
            }
        }
        let asset = inside(director.get("m_PlayableAsset")).context("a timeline without content")?;
        let mut next: Vec<i64> =
            listed(&things.get(asset)?, "m_Tracks").iter().filter_map(|t| inside(Some(t))).rev().collect();
        while let Some(track) = next.pop() {
            next.extend(listed(&things.get(track)?, "m_Children").iter().filter_map(|t| inside(Some(t))).rev());
            self.track(things, track)?;
        }
        prune_empty_voice_groups(things, asset)?;
        Ok(())
    }

    /// The names by which the mod can ask for a part (raw track/object names plus semantic aliases).
    fn names(&self, things: &Things, track: i64, clip: &Value) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        names.extend(self.bound.get(&track).and_then(|id| name_of(things, *id)));
        let asset = inside(clip.get("m_Asset")).and_then(|a| things.get(a).ok());
        let source = asset.as_ref().and_then(|a| a.get("sourceGameObject")?.get("exposedName")?.get("id")?.text());
        names.extend(source.and_then(|s| self.exposed.get(s)).and_then(|id| name_of(things, *id)));
        names.extend(clip.get("m_DisplayName").and_then(Value::text).map(str::to_string));
        let aliases: Vec<String> = names
            .iter()
            .flat_map(|n| crate::slots::timeline_aliases(n).iter().copied())
            .map(str::to_string)
            .collect();
        for alias in aliases {
            if !names.contains(&alias) {
                names.push(alias);
            }
        }
        names
    }

    fn track(&mut self, things: &mut Things, id: i64) -> Result<()> {
        let mut track = things.get(id)?;
        let clips = listed(&track, "m_Clips").to_vec();
        let recorded = inside(track.get("m_InfiniteClip")).and_then(|c| name_of(things, c));
        let is_model = self.model.is_some() && self.bound.get(&id).copied() == self.model;
        if let Some(name) = recorded {
            self.known.insert(name.clone());
            let is_wanted = self.times.contains_key(&name);
            if is_wanted {
                self.used.insert(name);
            }
            track.field("m_Muted")?.set_whole(i64::from(!is_wanted))?;
            return things.set(id, &track);
        }
        if clips.is_empty() {
            return Ok(());
        }
        if self.showing.is_none() {
            for clip in &clips {
                let Some(asset) = inside(clip.get("m_Asset")) else { continue };
                if things.get(asset)?.get("prefabGameObject").is_some() {
                    self.showing = Some((id, clip.clone(), asset));
                    break;
                }
            }
        }
        let is_camera = self.bound.get(&id).and_then(|b| name_of(things, *b)).is_some_and(|n| n == CAMERA);
        let motion = match (is_model, is_camera) {
            (true, _) => self.motion.take(),
            (_, true) => self.camera.take(),
            _ => None,
        };
        let mut new = Vec::new();
        if let Some((file, motion, length)) = motion {
            // The first one starts the movement, and one is enough.
            let first = clips.iter().min_by(|a, b| {
                let start = |c: &Value| number(c, "m_Start").unwrap_or(0.0);
                start(a).total_cmp(&start(b))
            });
            let mut clip = first.context("a track without parts")?.clone();
            let asset = inside(clip.get("m_Asset")).context("a part without content")?;
            things.change(asset, |asset| {
                let to = asset.field("m_Clip")?;
                to.field("m_FileID")?.set_whole(file)?;
                to.field("m_PathID")?.set_whole(motion)
            })?;
            place(&mut clip, &Part { at: 0.0, length: Some(length), from: Some(0.0), speed: Some(1.0) })?;
            // The template's gacha track fades the hero out to the template's own idle during its
            // last seconds. The mod's movement already fills the whole cutscene and ends in the pose
            // that the mod's idle clip repeats, so a blend-out would show a second, unwanted
            // movement after the cutscene has finished.
            clear_blends(&mut clip)?;
            new.push(clip);
        } else {
            for clip in &clips {
                let names = self.names(things, id, clip);
                let wanted = names.iter().find(|n| self.times.contains_key(*n) && !self.used.contains(*n)).cloned();
                self.known.extend(names);
                let Some(name) = wanted else { continue };
                for part in &self.times[&name] {
                    let mut clip = clip.clone();
                    place(&mut clip, part)?;
                    new.push(clip);
                }
                self.used.insert(name);
            }
            new.sort_by(|a, b| {
                let start = |c: &Value| number(c, "m_Start").unwrap_or(0.0);
                start(a).total_cmp(&start(b))
            });
        }
        *track.field("m_Clips")? = Value::List(new);
        things.set(id, &track)
    }

    /// Shows prefabs of the file `file` where the hero is. Returns the new things.
    fn show(
        &self,
        things: &mut Things,
        director: i64,
        file: i64,
        all: &[(i64, &Effect)],
        exposed_sample: Option<&Value>,
    ) -> Result<Vec<i64>> {
        let (track, clip, asset) = self.showing.as_ref().context("模板招式没有特效，加不上别的特效")?;
        let model = things.get(self.model.context("no model")?)?;
        let model = inside(model.get("m_GameObject")).context("a part without object")?;
        let mut new = Vec::new();
        for (i, (prefab, effect)) in all.iter().enumerate() {
            let id = fresh(things, *asset ^ track, i + 1);
            let mut content = things.get(*asset)?;
            content.field("sourceGameObject")?.field("exposedName")?.field("id")?.set_text(HERE);
            let to = content.field("prefabGameObject")?;
            to.field("m_FileID")?.set_whole(file)?;
            to.field("m_PathID")?.set_whole(*prefab)?;
            // It has its own movement, which goes by itself.
            for part in ["updateParticle", "updateDirector", "updateITimeControl", "searchHierarchy"] {
                content.field(part)?.set_whole(0)?;
            }
            content.field("active")?.set_whole(1)?;
            things.add(*asset, id, &content)?;
            let mut clip = clip.clone();
            clip.field("m_Asset")?.field("m_PathID")?.set_whole(id)?;
            if clip.get("m_ParentTrack").is_some() {
                clip.field("m_ParentTrack")?.field("m_FileID")?.set_whole(0)?;
                clip.field("m_ParentTrack")?.field("m_PathID")?.set_whole(*track)?;
            }
            let part = Part { at: effect.at, length: Some(effect.length), from: Some(0.0), speed: Some(1.0) };
            place(&mut clip, &part)?;
            things.change(*track, |track| {
                track.field("m_Muted")?.set_whole(0)?;
                track.field("m_Clips")?.list()?.push(clip);
                Ok(())
            })?;
            new.push(id);
        }
        things.change(director, |director| {
            let known = director.field("m_ExposedReferences")?.field("m_References")?.list()?;
            let mut one = known.first().or(exposed_sample).context("a timeline without objects")?.clone();
            one.field("first")?.field("id")?.set_text(HERE);
            let to = one.field("second")?;
            to.field("m_FileID")?.set_whole(0)?;
            to.field("m_PathID")?.set_whole(model)?;
            known.push(one);
            Ok(())
        })?;
        Ok(new)
    }
}

/// Plans which `Sound` child tracks to keep and any `Skill_Voice{N}` renumbering.
///
/// At runtime `CharacterManager` collects `Sound`'s children named `Skill_Voice1`, `Skill_Voice2`,
/// ... and randomly mutes all but one on each cast; keeping an empty `Skill_Voice*` group causes
/// the move to go silent whenever that empty group is chosen.
fn plan_sound_children(children: &[(i64, Option<&str>, bool)]) -> Vec<(i64, Option<String>)> {
    let mut out = Vec::with_capacity(children.len());
    let mut next_voice = 1usize;
    for &(id, name, has_clips) in children {
        let is_skill_voice = name
            .and_then(|n| n.strip_prefix("Skill_Voice"))
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        if !is_skill_voice {
            out.push((id, None));
            continue;
        }
        if has_clips {
            let desired = format!("Skill_Voice{next_voice}");
            let rename = (name != Some(desired.as_str())).then_some(desired);
            next_voice += 1;
            out.push((id, rename));
        }
    }
    out
}

fn has_any_clip(things: &Things, track: i64) -> Result<bool> {
    let mut stack = vec![track];
    while let Some(id) = stack.pop() {
        let val = things.get(id)?;
        if !listed(&val, "m_Clips").is_empty() {
            return Ok(true);
        }
        stack.extend(listed(&val, "m_Children").iter().filter_map(|t| inside(Some(t))));
    }
    Ok(false)
}

fn prune_empty_voice_groups(things: &mut Things, timeline_asset: i64) -> Result<()> {
    let root_tracks: Vec<i64> =
        listed(&things.get(timeline_asset)?, "m_Tracks").iter().filter_map(|t| inside(Some(t))).collect();
    for root in root_tracks {
        if things.get(root)?.get("m_Name").and_then(Value::text) != Some("Sound") {
            continue;
        }
        let child_ids: Vec<i64> =
            listed(&things.get(root)?, "m_Children").iter().filter_map(|t| inside(Some(t))).collect();
        let mut meta = Vec::with_capacity(child_ids.len());
        for &cid in &child_ids {
            let name = things.get(cid)?.get("m_Name").and_then(Value::text).map(str::to_string);
            let has_clips = has_any_clip(things, cid)?;
            meta.push((cid, name, has_clips));
        }
        let borrowed: Vec<(i64, Option<&str>, bool)> =
            meta.iter().map(|(id, name, has)| (*id, name.as_deref(), *has)).collect();
        let plan = plan_sound_children(&borrowed);
        let removed = plan.len() != child_ids.len();
        for (id, rename) in &plan {
            if let Some(desired) = rename {
                things.change(*id, |track| {
                    track.field("m_Name")?.set_text(desired);
                    Ok(())
                })?;
            }
        }
        if removed {
            let kept: BTreeSet<i64> = plan.into_iter().map(|(id, _)| id).collect();
            things.change(root, |sound| {
                sound.field("m_Children")?.list()?.retain(|p| inside(Some(p)).is_some_and(|id| kept.contains(&id)));
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// Removes a cloned template clip's blend in/out so a replacement movement cannot fade back to the
/// template's animation before its own end.
fn clear_blends(clip: &mut Value) -> Result<()> {
    for name in ["m_BlendInDuration", "m_BlendOutDuration"] {
        if clip.get(name).is_some() {
            set_number(clip, name, -1.0)?;
        }
    }
    Ok(())
}

fn place(clip: &mut Value, part: &Part) -> Result<()> {
    let length = part.length.or_else(|| number(clip, "m_Duration")).context("a part without length")?;
    set_number(clip, "m_Start", part.at)?;
    set_number(clip, "m_Duration", length)?;
    if let Some(from) = part.from {
        set_number(clip, "m_ClipIn", from)?;
    }
    if let Some(speed) = part.speed {
        set_number(clip, "m_TimeScale", speed)?;
    }
    for ease in ["m_EaseInDuration", "m_EaseOutDuration"] {
        let old = number(clip, ease).unwrap_or(0.0);
        set_number(clip, ease, old.min(length / 2.0))?;
    }
    Ok(())
}

/// Gives the parts of the prefab with these names other sounds.
pub(super) fn sound(things: &mut Things, all: &BTreeMap<String, Vec<String>>, sounds: &Sounds) -> Result<()> {
    if all.is_empty() {
        return Ok(());
    }
    let mut players: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for script in things.of(SCRIPT) {
        if things.get(script)?.get(PLAYED).is_some() {
            players.entry(name_of(things, script).unwrap_or_default()).or_default().push(script);
        }
    }
    for (name, new) in all {
        let scripts = players.get(name).with_context(|| {
            format!("模板角色没有「{name}」，只有 {}", players.keys().cloned().collect::<Vec<_>>().join("、"))
        })?;
        ensure!(sounds.play_in(things, scripts.iter().copied(), new)? > 0, "「{name}」不放声音");
    }
    Ok(())
}

/// What is seen at the targets of a move, when the parts it already has hit them without damage.
fn show_hits(things: &mut Things, tree: &Tree, effect: Option<&String>, model: Option<&Model>) -> Result<()> {
    let Some(name) = effect else { return Ok(()) };
    let model = model.context(NO_MODEL)?;
    let (id, file) = (model.effect(name)?, things.refer_to(model.archive()));
    for script in tree.all.iter().filter(|p| things.class(**p) == Some(SCRIPT)).copied().collect::<Vec<_>>() {
        let mut thing = things.get(script)?;
        // The game does not use the one of the part with damage, which knocks back.
        if thing.get(SEEN).is_some() && thing.get("isKnockBack").is_none() {
            see_at(&mut thing, file, id)?;
            thing.field("useWeaponHitPrefab")?.set_whole(0)?;
            things.set(script, &thing)?;
        }
    }
    Ok(())
}

/// What a part shows at somebody becomes an effect of the mod, in front of the body.
fn see_at(part: &mut Value, file: i64, effect: i64) -> Result<()> {
    const BODY_FRONT_CENTER: i64 = 512;
    let to = part.field(SEEN)?;
    to.field("m_FileID")?.set_whole(file)?;
    to.field("m_PathID")?.set_whole(effect)?;
    part.field("targetHitNode")?.set_whole(BODY_FRONT_CENTER)
}

/// Gives the prefab the moves of the mod.
pub(super) fn arrange(
    things: &mut Things,
    prefab: i64,
    hero: &Hero,
    model: Option<&Model>,
    sounds: Option<&Sounds>,
    borrowed: Option<&Borrowed>,
) -> Result<()> {
    let scripts = parts_of(things, prefab)?.into_iter().filter(|p| things.class(*p) == Some(SCRIPT));
    let script = scripts.into_iter().find(|s| things.get(*s).is_ok_and(|s| s.get(MOVES).is_some()));
    let script = script.context("模板角色没有招式")?;
    let old: Vec<Option<i64>> = listed(&things.get(script)?, MOVES)
        .iter()
        .map(|m| inside(Some(m)).filter(|m| things.class(*m).is_some()))
        .collect();
    let (mut known, mut last) = (Vec::new(), None);
    // Copies are made before a move that is there gets other times.
    let mut order: Vec<&Move> = hero.moves.iter().collect();
    order.sort_by_key(|m| m.place == m.like);
    let mut places = BTreeMap::new();
    for one in order {
        let what = || format!("招式 {}", one.place);
        ensure!(one.place <= MAX_PLACE, "招式的位置不能超过 {MAX_PLACE}");
        let like = old.get(one.like).copied().flatten().with_context(|| {
            let has = old.iter().enumerate().filter(|m| m.1.is_some()).map(|m| m.0.to_string());
            format!("模板角色没有招式 {}，只有 {}", one.like, has.collect::<Vec<_>>().join("、"))
        })?;
        let tree = Tree::around(things, like)?;
        let (mut place, mut directors) = (tree.place, tree.directors.clone());
        if one.place != one.like {
            let new = tree.copy(things, one.place)?;
            place = new[&place];
            directors.iter_mut().for_each(|d| *d = new[d]);
            places.insert(one.place, new[&like]);
            known.extend(new.into_values());
        }
        let mut motion = |name: &Option<String>| -> Result<_> {
            let Some(name) = name else { return Ok(None) };
            let model = model.context("没有模型文件，用不了自己的动作")?;
            let (id, length) = model.motion(name)?;
            Ok(Some((things.refer_to(model.archive()), id, length)))
        };
        let (motion, camera) = (motion(&one.motion).with_context(what)?, motion(&one.camera).with_context(what)?);
        let mut timing = Timing {
            times: &one.times,
            motion,
            camera,
            model: animator(things, prefab)?,
            showing: None,
            bound: HashMap::new(),
            exposed: HashMap::new(),
            known: BTreeSet::new(),
            used: BTreeSet::new(),
        };
        for director in &directors {
            timing.timeline(things, *director).with_context(what)?;
        }
        ensure!(timing.motion.is_none(), "{}换不了动作", what());
        ensure!(timing.camera.is_none(), "{}没有镜头", what());
        if !one.effects.is_empty() {
            let model = model.context(NO_MODEL).with_context(what)?;
            let all = one.effects.iter().map(|e| Ok((model.effect(&e.prefab)?, e))).collect::<Result<Vec<_>>>();
            let file = things.refer_to(model.archive());
            known.extend(timing.show(things, directors[0], file, &all.with_context(what)?, None).with_context(what)?);
        }
        for (name, new) in &one.sounds {
            let sounds = sounds.context("no sounds")?;
            let part = timing.bound.values().find(|id| name_of(things, **id).as_ref() == Some(name));
            let part = *part.with_context(|| format!("{}里没有「{name}」", what()))?;
            // Other moves use the same one.
            let copy = Tree::below(things, place_of(things, part)?)?.copy(things, one.place)?;
            let count = sounds.play_in(things, copy.values().copied(), new).with_context(what)?;
            ensure!(count > 0, "{}里的「{name}」不放声音", what());
            for director in &directors {
                things.change(*director, |director| {
                    for pair in director.field("m_SceneBindings")?.list()? {
                        let to = pair.field("value")?;
                        if let Some(new) = inside(Some(to)).and_then(|id| copy.get(&id)) {
                            to.field("m_PathID")?.set_whole(*new)?;
                        }
                    }
                    Ok(())
                })?;
            }
            known.extend(copy.into_values());
        }
        if let Some(name) = one.times.keys().find(|n| !timing.used.contains(*n)) {
            let has: Vec<_> = timing.known.into_iter().collect();
            anyhow::bail!("{}里没有「{name}」，只有 {}", what(), has.join("、"));
        }
        last = Some((place, directors[0]));
        if let Some(borrowed) = borrowed {
            let there = Tree::below(things, place)?;
            show_hits(things, &there, one.hit_effect.first(), model).with_context(what)?;
            known.extend(borrowed.give_all(things, prefab, (place, directors[0]), model, one).with_context(what)?);
        }
    }
    if let (true, Some(borrowed), Some(place)) = (hero.has_hidden_effect(), borrowed, last) {
        let model = model.context(NO_MODEL)?;
        for (name, effect) in [(DAMAGE, &hero.damage_effect), (CRITICAL, &hero.critical_effect)] {
            if let Some(effect) = effect {
                known.extend(borrowed.effect(things, prefab, place, model, (name, effect), &[])?);
            }
        }
    }
    known.sort_unstable();
    load_with(things, prefab, &known)?;
    things.change(script, |script| {
        let list = script.field(MOVES)?.list()?;
        let mut empty = list.first().context("模板角色没有招式")?.clone();
        empty.field("m_FileID")?.set_whole(0)?;
        empty.field("m_PathID")?.set_whole(0)?;
        for (place, id) in places {
            if list.len() <= place {
                list.resize(place + 1, empty.clone());
            }
            list[place] = empty.clone();
            list[place].field("m_PathID")?.set_whole(id)?;
        }
        Ok(())
    })
}

/// Finds an existing `ControlTrack` + `ControlPlayableAsset` and `m_ExposedReferences` entry from another timeline in
/// the same prefab, so timelines without one (such as gacha timelines) can still spawn effect prefabs.
fn find_control_donor(things: &Things) -> Result<Option<(i64, Value, i64, Value)>> {
    let mut track_template = None;
    let mut exposed_sample = None;
    for director in things.of(DIRECTOR) {
        let dir = things.get(director)?;
        if exposed_sample.is_none() {
            if let Some(sample) = dir.get("m_ExposedReferences").and_then(|r| listed(r, "m_References").first()) {
                exposed_sample = Some(sample.clone());
            }
        }
        if track_template.is_none() {
            if let Some(asset) = inside(dir.get("m_PlayableAsset")) {
                let mut next: Vec<i64> =
                    listed(&things.get(asset)?, "m_Tracks").iter().filter_map(|t| inside(Some(t))).rev().collect();
                while let Some(track) = next.pop() {
                    let value = things.get(track)?;
                    next.extend(listed(&value, "m_Children").iter().filter_map(|t| inside(Some(t))).rev());
                    for clip in listed(&value, "m_Clips") {
                        let Some(clip_asset) = inside(clip.get("m_Asset")) else { continue };
                        if things.get(clip_asset)?.get("prefabGameObject").is_some() {
                            track_template = Some((track, clip.clone(), clip_asset));
                            break;
                        }
                    }
                    if track_template.is_some() {
                        break;
                    }
                }
            }
        }
        if let (Some((track, clip, clip_asset)), Some(sample)) = (&track_template, &exposed_sample) {
            return Ok(Some((*track, clip.clone(), *clip_asset, sample.clone())));
        }
    }
    Ok(None)
}

/// Replaces the template hero's gacha acquisition cutscene (`_gachaActions`) with the mod's own timeline assets.
pub(super) fn gacha(
    things: &mut Things,
    prefab: i64,
    gacha: &GachaCutscene,
    model: Option<&Model>,
    sounds: Option<&Sounds>,
) -> Result<()> {
    let what = || "抽卡演出";
    let scripts = parts_of(things, prefab)?.into_iter().filter(|p| things.class(*p) == Some(SCRIPT));
    let root_script = scripts
        .into_iter()
        .find(|s| things.get(*s).is_ok_and(|s| s.get(GACHA).is_some()))
        .context("模板角色没有抽卡演出")?;
    let gacha_actions = inside(things.get(root_script)?.get(GACHA)).context("模板角色没有抽卡演出")?;
    let tree = Tree::around(things, gacha_actions).with_context(what)?;
    ensure!(!tree.directors.is_empty(), "模板角色的抽卡演出没有时间轴");
    let directors = tree.directors;

    for director in &directors {
        if let Some(asset) = inside(things.get(*director)?.get("m_PlayableAsset")) {
            things.change(asset, |asset| {
                if asset.get("m_DurationMode").is_some() {
                    // Use BasedOnClips (0) so custom cutscenes longer or shorter than the template play their full span.
                    asset.field("m_DurationMode")?.set_whole(0)?;
                }
                Ok(())
            })?;
        }
    }

    let mut load_motion = |name: &Option<String>| -> Result<_> {
        let Some(name) = name else { return Ok(None) };
        let model = model.context("没有模型文件，用不了自己的动作")?;
        let (id, length) = model.motion(name)?;
        Ok(Some((things.refer_to(model.archive()), id, length)))
    };
    let (motion, camera) = (load_motion(&gacha.motion).with_context(what)?, load_motion(&gacha.camera).with_context(what)?);
    let mut timing = Timing {
        times: &gacha.times,
        motion,
        camera,
        model: animator(things, prefab)?,
        showing: None,
        bound: HashMap::new(),
        exposed: HashMap::new(),
        known: BTreeSet::new(),
        used: BTreeSet::new(),
    };
    for director in &directors {
        timing.timeline(things, *director).with_context(what)?;
    }
    ensure!(timing.motion.is_none(), "{}换不了动作", what());
    ensure!(timing.camera.is_none(), "{}没有镜头", what());

    let mut known = Vec::new();
    if !gacha.effects.is_empty() {
        let model = model.context(NO_MODEL).with_context(what)?;
        let all = gacha.effects.iter().map(|e| Ok((model.effect(&e.prefab)?, e))).collect::<Result<Vec<_>>>();
        let file = things.refer_to(model.archive());
        let needs_exposed = things
            .get(directors[0])?
            .get("m_ExposedReferences")
            .is_none_or(|r| listed(r, "m_References").is_empty());
        let donor = if timing.showing.is_none() || needs_exposed {
            find_control_donor(things)?
        } else {
            None
        };
        if timing.showing.is_none() {
            let (donor_track, clip, clip_asset, _) = donor.as_ref().context("模板角色没有可用的特效轨道")?;
            let timeline =
                inside(things.get(directors[0])?.get("m_PlayableAsset")).context("a timeline without content")?;
            let new_track = fresh(things, *donor_track ^ directors[0], GACHA_SALT);
            let mut cloned = things.get(*donor_track)?;
            cloned.field("m_Clips")?.list()?.clear();
            cloned.field("m_Children")?.list()?.clear();
            cloned.field("m_Muted")?.set_whole(0)?;
            cloned.field("m_Parent")?.field("m_FileID")?.set_whole(0)?;
            cloned.field("m_Parent")?.field("m_PathID")?.set_whole(timeline)?;
            things.add(*donor_track, new_track, &cloned)?;
            things.change(timeline, |tl| list_also(tl, "m_Tracks", new_track))?;
            known.push(new_track);
            timing.showing = Some((new_track, clip.clone(), *clip_asset));
        }
        let exposed_sample = donor.as_ref().map(|d| &d.3);
        known.extend(
            timing.show(things, directors[0], file, &all.with_context(what)?, exposed_sample).with_context(what)?,
        );
    }

    for (idx, (name, new)) in gacha.sounds.iter().enumerate() {
        let sounds = sounds.context("no sounds")?;
        let part = timing.bound.values().find(|id| name_of(things, **id).as_ref() == Some(name));
        let part = *part.with_context(|| format!("{}里没有「{name}」", what()))?;
        let copy = Tree::below(things, place_of(things, part)?)?.copy(things, GACHA_SALT + idx)?;
        let count = sounds.play_in(things, copy.values().copied(), new).with_context(what)?;
        ensure!(count > 0, "{}里的「{name}」不放声音", what());
        for director in &directors {
            things.change(*director, |director| {
                for pair in director.field("m_SceneBindings")?.list()? {
                    let to = pair.field("value")?;
                    if let Some(new) = inside(Some(to)).and_then(|id| copy.get(&id)) {
                        to.field("m_PathID")?.set_whole(*new)?;
                    }
                }
                Ok(())
            })?;
        }
        known.extend(copy.into_values());
    }

    if let Some(name) = gacha.times.keys().find(|n| !timing.used.contains(*n)) {
        let has: Vec<_> = timing.known.into_iter().collect();
        anyhow::bail!("{}里没有「{name}」，只有 {}", what(), has.join("、"));
    }

    let idle_clip = match &gacha.idle {
        Some(name) => {
            let model = model.context("没有模型文件，用不了自己的动作")?;
            let (id, _) = model.motion(name).with_context(what)?;
            Some((things.refer_to(model.archive()), id))
        }
        None => None,
    };
    if gacha.hold_after {
        for director in &directors {
            things.change(*director, |director| {
                // DirectorWrapMode.Hold = 0
                director.field("m_WrapMode")?.set_whole(0)
            })?;
        }
    }
    if gacha.hold_after || idle_clip.is_some() {
        let list_id = inside(things.get(gacha_actions)?.get("actionsList"));
        if let Some(list_id) = list_id {
            let action_ids: Vec<i64> = listed(&things.get(list_id)?, "actions")
                .iter()
                .filter_map(|a| inside(Some(a)))
                .collect();
            for action_id in action_ids {
                things.change(action_id, |action| {
                    if gacha.hold_after
                        && action.get("director").is_some()
                        && action.get("operation").and_then(Value::whole) == Some(2)
                    {
                        // ActionTimeline.Operation.Pause = 1 (instead of Stop = 2), keeping ControlPlayableAsset alive.
                        action.field("operation")?.set_whole(1)?;
                    }
                    if let (Some((file, id)), Some(_)) = (idle_clip, action.get("stateClip")) {
                        let to = action.field("stateClip")?;
                        to.field("m_FileID")?.set_whole(file)?;
                        to.field("m_PathID")?.set_whole(id)?;
                    }
                    Ok(())
                })?;
            }
        }
    }

    known.sort_unstable();
    load_with(things, prefab, &known)
}

/// What moves the body: the first one below the prefab whose object has the word for models.
fn animator(things: &Things, prefab: i64) -> Result<Option<i64>> {
    const ANIMATOR: i32 = 95;
    let place =
        things.of(PLACE).into_iter().find(|p| things.get(*p).is_ok_and(|p| is_same(p.get("m_GameObject"), prefab)));
    let mut next: VecDeque<i64> = place.into_iter().collect();
    while let Some(place) = next.pop_front() {
        let place = things.get(place)?;
        next.extend(listed(&place, "m_Children").iter().filter_map(|c| inside(Some(c))));
        let Some(object) = inside(place.get("m_GameObject")) else { continue };
        let object = things.get(object)?;
        if !object.get("m_Name").and_then(Value::text).is_some_and(|n| n.starts_with(MODEL)) {
            continue;
        }
        let mut parts = listed(&object, "m_Component").iter().filter_map(|p| inside(p.get("component")));
        if let Some(found) = parts.find(|p| things.class(*p) == Some(ANIMATOR)) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_moves_and_does_not_fade_longer_than_it_is() {
        let number = |n: f64| Value::Number(n.to_le_bytes().into());
        let names = ["m_Start", "m_Duration", "m_ClipIn", "m_TimeScale", "m_EaseInDuration", "m_EaseOutDuration"];
        let values = [0.8, 2.0, 0.5, 1.0, 0.0, 0.35];
        let mut clip = Value::Fields(names.iter().zip(values).map(|(n, v)| ((*n).into(), number(v))).collect());
        place(&mut clip, &Part { at: 0.1, length: Some(0.4), from: None, speed: Some(2.0) }).unwrap();
        let now: Vec<f64> = names.iter().map(|n| super::number(&clip, n).unwrap()).collect();
        assert_eq!(now, [0.1, 0.4, 0.5, 2.0, 0.0, 0.2]);
    }

    #[test]
    fn a_replacement_movement_keeps_its_last_pose() {
        let number = |n: f64| Value::Number(n.to_le_bytes().into());
        let names = ["m_BlendInDuration", "m_BlendOutDuration"];
        let values = [0.0, 1.45];
        let mut clip = Value::Fields(names.iter().zip(values).map(|(n, v)| ((*n).into(), number(v))).collect());
        clear_blends(&mut clip).unwrap();
        let now: Vec<f64> = names.iter().map(|n| super::number(&clip, n).unwrap()).collect();
        assert_eq!(now, [-1.0, -1.0]);
    }

    #[test]
    fn prunes_empty_skill_voice_groups_and_renumbers_remaining() {
        let children = vec![
            (10, Some("SFX"), true),
            (11, Some("Skill_Voice1"), false),
            (12, Some("Skill_Voice2"), true),
            (13, Some("Skill_Voice3"), false),
            (14, Some("Skill_Voice4"), true),
        ];
        assert_eq!(
            plan_sound_children(&children),
            vec![
                (10, None),
                (12, Some("Skill_Voice1".into())),
                (14, Some("Skill_Voice2".into())),
            ]
        );
    }
}

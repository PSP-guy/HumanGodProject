//! The model of a new hero: one file made with Unity takes the place of what the hero looks like and how it moves.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};

use xxhash_rust::xxh3::xxh3_64;

use super::moves::{self, fresh, place_of, Tree};
use super::{Open, MOTION};
use crate::manifest::{Capsule, Cloth, Wall};
use crate::things::Things;
use crate::value::Value;

const OBJECT: i32 = 1;
const PLACE: i32 = 4;
const MATERIAL: i32 = 21;
const MESH: i32 = 43;
const SCRIPT: i32 = 114;
const SKIN: i32 = 137;
/// Bones a prefab can have, so that a damaged file does not keep the launcher busy forever.
const MAX_OBJECTS: usize = 20_000;

/// A mesh with the names of its bones in order, and the box around it.
struct Skin {
    /// Where it is in the file, and what it is.
    id: i64,
    mesh: Value,
    bones: Vec<String>,
    bounds: Value,
    /// In the file of the model. Without any, those of the game stay.
    materials: Vec<i64>,
}

pub(super) struct Model {
    file: PathBuf,
    /// How other files refer to it.
    archive: String,
    skins: BTreeMap<String, Skin>,
    /// By the path below the object that holds the meshes.
    places: HashMap<String, [Value; 3]>,
    /// The paths by the names of the bones.
    paths: HashMap<String, String>,
    motions: BTreeMap<String, (i64, Value)>,
    /// The other prefabs of the file.
    effects: BTreeMap<String, i64>,
}

/// `ClothNormalAxis.Up`, which is what is worked out as outwards.
const NORMAL: i64 = 1;
/// `NormalAlignmentSettings.AlignmentMode.Transform`
const FROM_A_PLACE: i64 = 2;
/// `InertiaConstraint.TeleportMode.Keep`
const KEEP: i64 = 2;
/// How fast the body can go, in metres and degrees per second, before cloth no longer notices it.
const FASTEST: f32 = 2.5;
const FASTEST_TURN: f32 = 360.0;

/// `ClothProcess.ClothType.MeshCloth`
const OF_A_MESH: i64 = 0;
/// The part of a cloth with what the game worked out before.
const KNOWN: &str = "serializeData2";
/// Bones that are closer than this, in metres, have not moved.
const SAME_PLACE: f32 = 0.0005;

/// The part of a cloth that says what it does not go into.
const COLLISION: &str = "colliderCollisionConstraint";

/// Parts of the head grafted onto a template hero's Secret Room prefabs.
const HEAD_PARTS: [&str; 2] = ["Face", "Hair"];

const PLACE_FIELDS: [&str; 3] = ["m_LocalPosition", "m_LocalRotation", "m_LocalScale"];

pub(super) fn pointer(value: &Value) -> Option<(i64, i64)> {
    Some((value.get("m_FileID")?.whole()?, value.get("m_PathID")?.whole()?))
}

pub(super) fn inside(value: Option<&Value>) -> Option<i64> {
    value.and_then(pointer).filter(|p| p.0 == 0 && p.1 != 0).map(|p| p.1)
}

/// One object of a prefab.
pub(super) struct Object {
    pub(super) id: i64,
    pub(super) name: String,
    /// Where it hangs, without the name of the first one.
    path: String,
    pub(super) place: i64,
    pub(super) parent: Option<usize>,
    /// Its skinned mesh and its scripts.
    pub(super) skin: Option<i64>,
    scripts: Vec<i64>,
}

/// All objects of a prefab, the first one first.
pub(super) fn objects(things: &Things, first: i64) -> Result<Vec<Object>> {
    let mut all: Vec<Object> = Vec::new();
    let mut next: Vec<(i64, Option<usize>)> = vec![(first, None)];
    while let Some((id, parent)) = next.pop() {
        ensure!(all.len() < MAX_OBJECTS, "the prefab has too many objects");
        let object = things.get(id)?;
        let name = object.get("m_Name").and_then(Value::text).context("an object without name")?.to_string();
        let (mut place, mut skin, mut scripts) = (None, None, Vec::new());
        if let Some(Value::List(parts)) = object.get("m_Component") {
            for part in parts.iter().filter_map(|p| inside(p.get("component"))) {
                match things.class(part) {
                    Some(PLACE) => place = Some(part),
                    Some(SKIN) => skin = Some(part),
                    Some(SCRIPT) => scripts.push(part),
                    _ => {}
                }
            }
        }
        let path = match parent {
            Some(at) if all[at].path.is_empty() => name.clone(),
            Some(at) => format!("{}/{name}", all[at].path),
            None => String::new(),
        };
        // A place of another kind belongs to the interface.
        let Some(place) = place else { continue };
        let here = all.len();
        all.push(Object { id, name, path, place, parent, skin, scripts });
        if let Some(Value::List(children)) = things.get(place)?.get("m_Children") {
            for child in children.iter().rev().filter_map(|c| inside(Some(c))) {
                if let Some(object) = inside(things.get(child)?.get("m_GameObject")) {
                    next.push((object, Some(here)));
                }
            }
        }
    }
    Ok(all)
}

/// The object of a place, by its name.
fn names_of(all: &[Object]) -> HashMap<i64, &str> {
    all.iter().map(|o| (o.place, o.name.as_str())).collect()
}

/// The path below the object that holds the meshes, if it is below it.
fn below<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    if base.is_empty() {
        return (!path.is_empty()).then_some(path);
    }
    path.strip_prefix(base)?.strip_prefix('/')
}

fn base_of(all: &[Object], skins: &BTreeSet<&str>) -> Option<String> {
    let first = all.iter().find(|o| o.skin.is_some() && skins.contains(o.name.as_str()))?;
    Some(all[first.parent?].path.clone())
}

fn main_name(value: &Value) -> Result<String> {
    Ok(value.get("m_Name").and_then(Value::text).context("a thing without name")?.to_string())
}

impl Model {
    /// `effects` are the names of the prefabs that are not the model.
    pub(super) fn read(file: &Path, effects: &BTreeSet<&str>) -> Result<Self> {
        let open = Open::read(&fs::read(file)?)?;
        let things = &open.things;
        let mut motions = BTreeMap::new();
        for id in things.of(MOTION) {
            let motion = things.get(id)?;
            motions.insert(main_name(&motion)?, (id, motion));
        }
        let mut firsts = Vec::new();
        for id in things.of(PLACE) {
            let place = things.get(id)?;
            if place.get("m_Father").and_then(pointer).is_some_and(|p| p.1 == 0) {
                firsts.extend(inside(place.get("m_GameObject")));
            }
        }
        let mut around = BTreeMap::new();
        for first in std::mem::take(&mut firsts) {
            let name = main_name(&things.get(first)?)?;
            if effects.contains(name.as_str()) {
                around.insert(name, first);
            } else {
                firsts.push(first);
            }
        }
        ensure!(firsts.len() <= 1, "模型文件里除了招式的特效，只能有一个预制体");
        let (mut skins, mut places, mut paths) = (BTreeMap::new(), HashMap::new(), HashMap::new());
        if let Some(first) = firsts.first() {
            let all = objects(things, *first)?;
            let names = names_of(&all);
            for (object, skin) in all.iter().filter_map(|o| Some((o, o.skin?))) {
                let skin = things.get(skin)?;
                let mesh = inside(skin.get("m_Mesh")).filter(|m| things.class(*m) == Some(MESH));
                let id = mesh.with_context(|| format!("「{}」没有网格", object.name))?;
                let mesh = things.get(id)?;
                let Some(Value::List(bones)) = skin.get("m_Bones") else { continue };
                let bones = bones.iter().map(|b| Some(names.get(&inside(Some(b))?)?.to_string()));
                let bones = bones.collect::<Option<_>>().with_context(|| format!("「{}」缺少骨骼", object.name))?;
                let bounds = skin.get("m_AABB").context("a mesh without bounds")?.clone();
                let materials = match skin.get("m_Materials") {
                    Some(Value::List(all)) => {
                        all.iter().map(|m| inside(Some(m)).filter(|m| things.class(*m) == Some(MATERIAL)))
                    }
                    _ => continue,
                };
                let materials =
                    materials.collect::<Option<Vec<_>>>().with_context(|| format!("「{}」缺少材质", object.name))?;
                skins.insert(object.name.clone(), Skin { id, mesh, bones, bounds, materials });
            }
            let base =
                base_of(&all, &skins.keys().map(String::as_str).collect()).context("预制体里没有带骨骼的网格")?;
            for object in &all {
                if let Some(path) = below(&object.path, &base) {
                    let place = things.get(object.place)?;
                    let part = |name| place.get(name).cloned().context("an unknown place");
                    paths.entry(object.name.clone()).or_insert_with(|| path.to_string());
                    places.insert(
                        path.to_string(),
                        [part(PLACE_FIELDS[0])?, part(PLACE_FIELDS[1])?, part(PLACE_FIELDS[2])?],
                    );
                }
            }
        }
        ensure!(!skins.is_empty() || !motions.is_empty(), "模型文件里没有模型，也没有动作");
        let cab = open.cabs().into_iter().next().context("模型文件不完整")?;
        let cab = format!("CAB-{}", String::from_utf8(cab)?);
        Ok(Self {
            file: file.to_path_buf(),
            archive: format!("archive:/{cab}/{cab}"),
            skins,
            places,
            paths,
            motions,
            effects: around,
        })
    }

    /// How other files refer to it.
    pub(super) fn archive(&self) -> &str {
        &self.archive
    }

    /// Where a movement is in the file, and how long it is.
    pub(super) fn motion(&self, name: &str) -> Result<(i64, f64)> {
        let (id, motion) = self.motions.get(name).with_context(|| {
            format!(
                "模型文件里没有动作「{name}」，只有 {}",
                self.motions.keys().cloned().collect::<Vec<_>>().join("、")
            )
        })?;
        Ok((*id, f64::from(length(motion).filter(|l| *l > 0.0).with_context(|| format!("动作「{name}」是空的"))?)))
    }

    pub(super) fn effect(&self, name: &str) -> Result<i64> {
        self.effects.get(name).copied().with_context(|| format!("模型文件里没有特效「{name}」"))
    }

    /// The first objects of the other prefabs.
    pub(super) fn effects(&self) -> impl Iterator<Item = i64> + '_ {
        self.effects.values().copied()
    }

    pub(super) fn has_skins(&self) -> bool {
        !self.skins.is_empty()
    }

    /// The parts of the body, each with its mesh.
    pub(super) fn skins(&self) -> impl Iterator<Item = (&str, i64)> {
        self.skins.iter().map(|(name, skin)| (name.as_str(), skin.id))
    }

    /// The file itself, if the prefabs need it for their materials or movements.
    pub(super) fn own_file(&self, is_needed: bool) -> Result<Option<Open>> {
        let is_needed = is_needed || self.skins.values().any(|s| !s.materials.is_empty());
        is_needed.then(|| Open::read(&fs::read(&self.file)?)).transpose()
    }

    /// Movements of the game matching either the mod hero's renamed clip (`<new>_*`) or the template's
    /// exact clip name (`<old>_*`) become those of the model file. Says which files changed.
    pub(super) fn move_like(&self, opened: &mut BTreeMap<String, Open>, old: &str, new: &str) -> Result<BTreeSet<String>> {
        let mut changed = BTreeSet::new();
        for (file, open) in opened {
            for id in open.things.of(MOTION) {
                let old_clip = open.things.get(id)?;
                let old_name = main_name(&old_clip)?;
                let Some((_, src)) = crate::slots::motion_candidates(&old_name, old, new)
                    .into_iter()
                    .find_map(|candidate| self.motions.get(&candidate))
                else {
                    continue;
                };
                let mut replacement = src.clone();
                if let Some(name) = old_clip.get("m_Name") {
                    *replacement.field("m_Name")? = name.clone();
                }
                keep_events(&old_clip, &mut replacement)?;
                open.things.set(id, &replacement).context("动作要用 Unity 2022.3 制作")?;
                changed.insert(file.clone());
            }
        }
        Ok(changed)
    }

    /// Gives the object `first` of the prefab `prefab` in `file` the meshes and the measures. Says which files changed.
    pub(super) fn dress(
        &self,
        opened: &mut BTreeMap<String, Open>,
        file: &str,
        prefab: i64,
        first: i64,
    ) -> Result<BTreeSet<String>> {
        let mut changed = BTreeSet::new();
        if self.skins.is_empty() {
            return Ok(changed);
        }
        let open = opened.get_mut(file).context("a file is missing")?;
        let all = objects(&open.things, first)?;
        let base = base_of(&all, &self.skins.keys().map(String::as_str).collect())
            .context("模板角色的结构不一样，换不了模型")?;
        let is_part = |o: &Object| o.path == base || base.is_empty() || below(&o.path, &base).is_some();
        let mut by_name: HashMap<String, i64> = HashMap::new();
        for object in all.iter().filter(|o| is_part(o)) {
            by_name.entry(object.name.clone()).or_insert(object.place);
            if let Some([position, rotation, scale]) = below(&object.path, &base).and_then(|p| self.places.get(p)) {
                open.things.change(object.place, |place| {
                    for (name, value) in PLACE_FIELDS.into_iter().zip([position, rotation, scale]) {
                        *place.field(name)? = value.clone();
                    }
                    Ok(())
                })?;
            }
        }
        self.grow(&mut open.things, prefab, &mut by_name)?;
        let mut meshes = Vec::new();
        let mut replaced = BTreeSet::new();
        for (name, skin) in &self.skins {
            let object = all.iter().find(|o| is_part(o) && o.name == *name && o.skin.is_some());
            let id = object.and_then(|o| o.skin).with_context(|| format!("模板角色没有叫「{name}」的部分"))?;
            replaced.insert(id);
            let old = open.things.get(id)?;
            let (at, mesh) = old.get("m_Mesh").and_then(pointer).filter(|p| p.1 != 0).context("模板角色没有网格")?;
            let bones: Vec<i64> = (skin.bones.iter())
                .map(|b| by_name.get(b.as_str()).copied().with_context(|| format!("模板角色没有骨骼「{b}」")))
                .collect::<Result<_>>()?;
            let model = (!skin.materials.is_empty()).then(|| open.things.refer_to(&self.archive));
            open.things.change(id, |new| {
                if let Some(model) = model {
                    let mut one = new.field("m_Mesh")?.clone();
                    one.field("m_FileID")?.set_whole(model)?;
                    one.field("m_PathID")?.set_whole(skin.id)?;
                    *new.field("m_Mesh")? = one.clone();
                    let list = new.field("m_Materials")?.list()?;
                    list.clear();
                    for material in &skin.materials {
                        one.field("m_PathID")?.set_whole(*material)?;
                        list.push(one.clone());
                    }
                }
                *new.field("m_AABB")? = skin.bounds.clone();
                let list = new.field("m_Bones")?.list()?;
                let mut one = list.first().context("模板角色没有骨骼")?.clone();
                one.field("m_FileID")?.set_whole(0)?;
                list.clear();
                for bone in bones {
                    one.field("m_PathID")?.set_whole(bone)?;
                    list.push(one.clone());
                }
                Ok(())
            })?;
            if model.is_some() {
                continue;
            }
            let other = match at {
                0 => None,
                at => {
                    Some(open.things.others.get(at as usize - 1).context("a file is not known")?.1.to_ascii_lowercase())
                }
            };
            meshes.push((other, mesh, name));
        }
        // The bones of this cloth are where the old hero had them for it, and it would pull them back there.
        for script in all.iter().filter(|o| is_part(o)).flat_map(|o| &o.scripts) {
            let cloth = open.things.get(*script)?;
            let kind = cloth.get("serializeData").and_then(|data| data.get("clothType")).and_then(Value::whole);
            // One of a mesh has its points painted by hand.
            if kind.is_some_and(|kind| kind != OF_A_MESH) && is_from_elsewhere(&open.things, &cloth) {
                open.things.change(*script, forget)?;
            }
        }
        // This cloth knows the points of the old mesh by number.
        for script in all.iter().filter(|o| is_part(o)).flat_map(|o| &o.scripts) {
            let mut value = open.things.get(*script)?;
            let Some(cloth) = value.get("serializeData") else { continue };
            let Some(Value::List(sources)) = cloth.get("sourceRenderers") else { continue };
            let is_mesh_cloth = cloth.get("clothType").and_then(Value::whole) == Some(OF_A_MESH);
            if is_mesh_cloth && sources.iter().any(|s| inside(Some(s)).is_some_and(|s| replaced.contains(&s))) {
                value.field("m_Enabled")?.set_whole(0)?;
                open.things.set(*script, &value)?;
            }
        }
        changed.insert(file.to_string());
        for (other, mesh, name) in meshes {
            let holder = match other {
                None => file.to_string(),
                Some(path) => {
                    let has =
                        |open: &Open| open.cabs().iter().any(|c| path.as_bytes().windows(c.len()).any(|w| w == c));
                    let found = opened.iter().find(|(_, open)| has(open)).map(|(file, _)| file.clone());
                    found.with_context(|| format!("模板角色的「{name}」和别的角色共用，换不了"))?
                }
            };
            let things = &mut opened.get_mut(&holder).expect("just found").things;
            let mut new = self.skins[name].mesh.clone();
            *new.field("m_Name")? = things.get(mesh)?.field("m_Name")?.clone();
            things.set(mesh, &new).context("模型要用 Unity 2022.3 制作")?;
            changed.insert(holder);
        }
        Ok(changed)
    }

    /// Bones of the model that the prefab does not have hang where they do in the model.
    fn grow(&self, things: &mut Things, prefab: i64, by_name: &mut HashMap<String, i64>) -> Result<()> {
        let mut new = Vec::new();
        for bone in self.skins.values().flat_map(|s| &s.bones) {
            let Some(path) = self.paths.get(bone).filter(|_| !by_name.contains_key(bone)) else { continue };
            let mut parent = None;
            let ends = path.match_indices('/').map(|(at, _)| at).chain([path.len()]);
            for path in ends.map(|end| &path[..end]) {
                let name = path.rsplit('/').next().unwrap_or(path);
                if let Some(known) = by_name.get(name) {
                    parent = Some(*known);
                    continue;
                }
                let parent = parent.as_mut().with_context(|| format!("骨骼「{bone}」要接在模板角色的骨骼上"))?;
                let measures = self.places.get(path).context("an unknown place")?;
                let (object, place) = hang(things, *parent, name, measures)?;
                new.extend([object, place]);
                by_name.insert(name.to_string(), place);
                *parent = place;
            }
        }
        ensure!(new.len() <= MAX_OBJECTS, "模型的骨骼太多了");
        moves::load_with(things, prefab, &new)
    }

    /// Gives a Secret Room prefab only the head meshes (`Face`, `Hair`) and the bone measures strictly below
    /// `Bip001 Head`, leaving the template's body, neck/spine skeleton, and body/breast/towel cloth intact.
    pub(super) fn dress_head(
        &self,
        opened: &mut BTreeMap<String, Open>,
        file: &str,
        prefab: i64,
        first: i64,
        face_materials: &HashMap<i64, i64>,
    ) -> Result<BTreeSet<String>> {
        let mut changed = BTreeSet::new();
        let head_skins: Vec<(&String, &Skin)> =
            self.skins.iter().filter(|(name, _)| HEAD_PARTS.contains(&name.as_str())).collect();
        if head_skins.is_empty() {
            return Ok(changed);
        }
        let open = opened.get_mut(file).context("a file is missing")?;
        let all = objects(&open.things, first)?;
        // Follow `m_RootBone` of the template's own Face/Hair renderer so we hit the animated head even when a
        // Secret Room prefab keeps a second unused `Bip001` tree under `Head_Parts`.
        let head_place = head_skins
            .iter()
            .find_map(|(name, _)| {
                let skin = all.iter().find(|o| o.name == **name && o.skin.is_some())?.skin?;
                inside(open.things.get(skin).ok()?.get("m_RootBone"))
            })
            .context("模板秘密房间预制体缺少头部骨骼")?;
        let head_obj = all.iter().find(|o| o.place == head_place).context("模板秘密房间预制体找不到头部节点")?;
        let head_path = head_obj.path.clone();
        let model_head_path = self
            .paths
            .get(&head_obj.name)
            .with_context(|| format!("模型文件里没有头部骨骼「{}」", head_obj.name))?
            .clone();

        let face_skin = head_skins.iter().find(|(name, _)| name.as_str() == "Face").map(|(_, skin)| *skin);
        let face_bone_names: BTreeSet<&str> = face_skin
            .into_iter()
            .flat_map(|s| s.bones.iter().map(String::as_str))
            .filter(|b| *b != head_obj.name)
            .collect();

        let mut by_name: HashMap<String, i64> = HashMap::new();
        let mut head_bones: BTreeSet<i64> = BTreeSet::new();
        by_name.insert(head_obj.name.clone(), head_place);
        for object in &all {
            let Some(rel) = below(&object.path, &head_path) else { continue };
            head_bones.insert(object.place);
            by_name.entry(object.name.clone()).or_insert(object.place);
            if face_bone_names.contains(object.name.as_str()) {
                continue;
            }
            let model_path = format!("{model_head_path}/{rel}");
            if let Some([position, rotation, scale]) = self.places.get(&model_path) {
                open.things.change(object.place, |place| {
                    for (name, value) in PLACE_FIELDS.into_iter().zip([position, rotation, scale]) {
                        *place.field(name)? = value.clone();
                    }
                    Ok(())
                })?;
            }
        }
        let non_face_skins: Vec<(&String, &Skin)> =
            head_skins.iter().copied().filter(|(name, _)| name.as_str() != "Face").collect();
        self.grow_below(&mut open.things, prefab, &non_face_skins, &model_head_path, &mut by_name)?;
        let face_by_name = match face_skin {
            Some(face) => self.isolate_face_bones(&mut open.things, prefab, face, &model_head_path, head_place)?,
            None => HashMap::new(),
        };

        let mut meshes = Vec::new();
        let mut replaced = BTreeSet::new();
        for (name, skin) in &head_skins {
            let object = all.iter().find(|o| o.name == **name && o.skin.is_some());
            let id = object.and_then(|o| o.skin).with_context(|| format!("模板秘密房间没有叫「{name}」的部分"))?;
            replaced.insert(id);
            let old = open.things.get(id)?;
            let (at, mesh) = old.get("m_Mesh").and_then(pointer).filter(|p| p.1 != 0).context("模板角色没有网格")?;
            let lookup = |b: &str| {
                if name.as_str() == "Face" {
                    face_by_name.get(b).or_else(|| by_name.get(b)).copied()
                } else {
                    by_name.get(b).copied()
                }
            };
            let bones: Vec<i64> = (skin.bones.iter())
                .map(|b| lookup(b.as_str()).with_context(|| format!("模板秘密房间没有骨骼「{b}」")))
                .collect::<Result<_>>()?;
            let model = (!skin.materials.is_empty()).then(|| open.things.refer_to(&self.archive));
            open.things.change(id, |new| {
                if let Some(model) = model {
                    let mut one = new.field("m_Mesh")?.clone();
                    one.field("m_FileID")?.set_whole(model)?;
                    one.field("m_PathID")?.set_whole(skin.id)?;
                    *new.field("m_Mesh")? = one.clone();
                    let list = new.field("m_Materials")?.list()?;
                    list.clear();
                    for material in &skin.materials {
                        let mat = if name.as_str() == "Face" {
                            face_materials.get(material).copied().unwrap_or(*material)
                        } else {
                            *material
                        };
                        one.field("m_PathID")?.set_whole(mat)?;
                        list.push(one.clone());
                    }
                }
                *new.field("m_AABB")? = skin.bounds.clone();
                let list = new.field("m_Bones")?.list()?;
                let mut one = list.first().context("模板角色没有骨骼")?.clone();
                one.field("m_FileID")?.set_whole(0)?;
                list.clear();
                for bone in bones {
                    one.field("m_PathID")?.set_whole(bone)?;
                    list.push(one.clone());
                }
                Ok(())
            })?;
            if model.is_some() {
                continue;
            }
            let other = match at {
                0 => None,
                at => {
                    Some(open.things.others.get(at as usize - 1).context("a file is not known")?.1.to_ascii_lowercase())
                }
            };
            meshes.push((other, mesh, name.as_str()));
        }
        // Only hair cloth has bones below `Bip001 Head` that moved; body/breast/towel cloth stays untouched.
        // Also check `rootBones` directly because some Massage prefabs keep `initData` empty and rely on `preBuildData`.
        for script in all.iter().flat_map(|o| &o.scripts) {
            let cloth = open.things.get(*script)?;
            let data = cloth.get("serializeData");
            let kind = data.and_then(|d| d.get("clothType")).and_then(Value::whole);
            let uses_head_bone = matches!(
                data.and_then(|d| d.get("rootBones")),
                Some(Value::List(roots)) if roots.iter().any(|b| inside(Some(b)).is_some_and(|p| head_bones.contains(&p)))
            );
            if kind.is_some_and(|kind| kind != OF_A_MESH) && (uses_head_bone || is_from_elsewhere(&open.things, &cloth)) {
                open.things.change(*script, forget)?;
            }
        }
        for script in all.iter().flat_map(|o| &o.scripts) {
            let mut value = open.things.get(*script)?;
            let Some(cloth) = value.get("serializeData") else { continue };
            let Some(Value::List(sources)) = cloth.get("sourceRenderers") else { continue };
            let is_mesh_cloth = cloth.get("clothType").and_then(Value::whole) == Some(OF_A_MESH);
            if is_mesh_cloth && sources.iter().any(|s| inside(Some(s)).is_some_and(|s| replaced.contains(&s))) {
                value.field("m_Enabled")?.set_whole(0)?;
                open.things.set(*script, &value)?;
            }
        }
        changed.insert(file.to_string());
        for (other, mesh, name) in meshes {
            let holder = match other {
                None => file.to_string(),
                Some(path) => {
                    let has =
                        |open: &Open| open.cabs().iter().any(|c| path.as_bytes().windows(c.len()).any(|w| w == c));
                    let found = opened.iter().find(|(_, open)| has(open)).map(|(file, _)| file.clone());
                    found.with_context(|| format!("模板角色的「{name}」和别的角色共用，换不了"))?
                }
            };
            let things = &mut opened.get_mut(&holder).expect("just found").things;
            let mut new = self.skins[name].mesh.clone();
            *new.field("m_Name")? = things.get(mesh)?.field("m_Name")?.clone();
            things.set(mesh, &new).context("模型要用 Unity 2022.3 制作")?;
            changed.insert(holder);
        }
        Ok(changed)
    }

    /// Extra head/hair bones strictly below `model_head_path` that a Secret Room prefab does not yet have.
    fn grow_below(
        &self,
        things: &mut Things,
        prefab: i64,
        skins: &[(&String, &Skin)],
        model_head_path: &str,
        by_name: &mut HashMap<String, i64>,
    ) -> Result<()> {
        let mut new = Vec::new();
        for bone in skins.iter().flat_map(|(_, s)| &s.bones) {
            let Some(path) = self.paths.get(bone).filter(|_| !by_name.contains_key(bone)) else { continue };
            let Some(rel) = below(path, model_head_path) else { continue };
            let head_name = model_head_path.rsplit('/').next().unwrap_or(model_head_path);
            let mut parent = by_name.get(head_name).copied();
            let ends = rel.match_indices('/').map(|(at, _)| at).chain([rel.len()]);
            for sub in ends.map(|end| &rel[..end]) {
                let name = sub.rsplit('/').next().unwrap_or(sub);
                if let Some(known) = by_name.get(name) {
                    parent = Some(*known);
                    continue;
                }
                let parent = parent.as_mut().with_context(|| format!("骨骼「{bone}」要接在模板角色的头部骨骼上"))?;
                let full = format!("{model_head_path}/{sub}");
                let measures = self.places.get(&full).context("an unknown place")?;
                let (object, place) = hang(things, *parent, name, measures)?;
                new.extend([object, place]);
                by_name.insert(name.to_string(), place);
                *parent = place;
            }
        }
        ensure!(new.len() <= MAX_OBJECTS, "模型的骨骼太多了");
        moves::load_with(things, prefab, &new)
    }

    /// Dedicated non-animated transforms strictly below `Bip001 Head` for `Face` bones (`Bone_L_Eye`,
    /// `Bone_R_Eye`, highlights, etc.), so template Secret Room clips that keyframe eye positions for
    /// the template hero's head geometry cannot displace the mod hero's eyes out of their sockets.
    fn isolate_face_bones(
        &self,
        things: &mut Things,
        prefab: i64,
        face: &Skin,
        model_head_path: &str,
        head_place: i64,
    ) -> Result<HashMap<String, i64>> {
        let head_name = model_head_path.rsplit('/').next().unwrap_or(model_head_path);
        let mut isolated = HashMap::from([(head_name.to_string(), head_place)]);
        let mut new = Vec::new();
        for bone in &face.bones {
            let Some(path) = self.paths.get(bone).filter(|_| !isolated.contains_key(bone)) else { continue };
            let Some(rel) = below(path, model_head_path) else { continue };
            let mut parent = head_place;
            let ends = rel.match_indices('/').map(|(at, _)| at).chain([rel.len()]);
            for sub in ends.map(|end| &rel[..end]) {
                let name = sub.rsplit('/').next().unwrap_or(sub);
                if let Some(&known) = isolated.get(name) {
                    parent = known;
                    continue;
                }
                let full = format!("{model_head_path}/{sub}");
                let measures = self.places.get(&full).context("an unknown place")?;
                let mod_name = format!("Mod_{name}");
                let (object, place) = hang(things, parent, &mod_name, measures)?;
                new.extend([object, place]);
                isolated.insert(name.to_string(), place);
                parent = place;
            }
        }
        ensure!(new.len() <= MAX_OBJECTS, "模型的骨骼太多了");
        moves::load_with(things, prefab, &new)?;
        Ok(isolated)
    }

    /// Softens and balances UTS2 face + UTS2/TCP2 body skin materials in-place inside a hero or costume
    /// bundle so face and body share Horizon Walker's bright creamy anime skin tone without studio white
    /// blowout on the face or dark-orange shadow bands on the body.
    pub(super) fn tune_lobby_skin_materials(&self, own: &mut Open) -> Result<bool> {
        let mut changed = false;
        let mut seen = std::collections::HashSet::new();
        if let Some(face) = self.skins.get("Face") {
            for &mat_id in &face.materials {
                if !seen.insert(mat_id) {
                    continue;
                }
                let mut material = own.things.get(mat_id)?;
                if tune_lobby_face_material(&mut material)? {
                    own.things.set(mat_id, &material)?;
                    changed = true;
                }
            }
        }
        if let Some(body) = self.skins.get("Body") {
            for &mat_id in &body.materials {
                if !seen.insert(mat_id) {
                    continue;
                }
                let mut material = own.things.get(mat_id)?;
                if tune_lobby_body_skin_material(&mut material)? {
                    own.things.set(mat_id, &material)?;
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    /// Clones and softens UTS2 face skin materials inside the model's own bundle so Secret Room prefabs
    /// (especially backlit scenes like BubbleRoom) match the template body's neutral shadow tone without
    /// altering battle or lobby materials.
    pub(super) fn secret_face_materials(&self, own: &mut Open) -> Result<HashMap<i64, i64>> {
        let Some(face) = self.skins.get("Face") else { return Ok(HashMap::new()) };
        let mut map = HashMap::new();
        for &mat_id in &face.materials {
            if map.contains_key(&mat_id) {
                continue;
            }
            let mut material = own.things.get(mat_id)?;
            if !tune_secret_face_material(&mut material)? {
                continue;
            }
            let seed = xxh3_64(b"secret_room_face") as i64 ^ mat_id;
            let new_id = fresh(&own.things, seed, 0);
            if let Some(name) = material.get("m_Name").and_then(Value::text).map(str::to_string) {
                material.field("m_Name")?.set_text(&format!("{name}_SecretRoom"));
            }
            own.things.add(mat_id, new_id, &material)?;
            map.insert(mat_id, new_id);
        }
        Ok(map)
    }

    /// Some of the bones swing like others of the prefab do.
    pub(super) fn drape(things: &mut Things, first: i64, cloth: &[Cloth]) -> Result<()> {
        let mut new = Vec::new();
        let mut capsules: Vec<(Capsule, i64)> = Vec::new();
        for (salt, cloth) in cloth.iter().enumerate() {
            let all = objects(things, first)?;
            let is_like = |id: &&i64| {
                things.get(**id).is_ok_and(|s| s.get("serializeData").and_then(|s| s.get("rootBones")).is_some())
            };
            let like = all.iter().filter(|o| o.name == cloth.like).flat_map(|o| &o.scripts).find(is_like);
            let like = *like.with_context(|| format!("模板角色没有会摆动的「{}」", cloth.like))?;
            let bone = |name: &str| {
                let found = all.iter().find(|o| o.name == name).map(|o| o.place);
                found.with_context(|| format!("没有骨骼「{name}」"))
            };
            let bones = cloth.bones.iter().map(|name| bone(name)).collect::<Result<Vec<_>>>()?;
            let of_capsules = cloth.around.iter().flatten().flat_map(|c| [c.radius, c.length]);
            let mut lengths = cloth.radius.into_iter().chain(cloth.wall.iter().map(|w| w.distance)).chain(of_capsules);
            ensure!(lengths.all(|m| (0.0..=10.0).contains(&m)), "cloth 里的长度要在 0 到 10 米之间");
            let copies = Tree::below(things, place_of(things, like)?)?.copy(things, salt + 1)?;
            let around = match &cloth.around {
                None => None,
                Some(around) => {
                    let list = |s: &Value| Some(s.get("serializeData")?.get(COLLISION)?.get("colliderList")?.clone());
                    let mut ids = Vec::new();
                    for one in around {
                        let known = capsules.iter().find(|(c, _)| c == one).map(|(_, id)| *id);
                        ids.push(match known {
                            Some(id) => id,
                            None => {
                                let Some(Value::List(theirs)) = list(&things.get(like)?) else {
                                    bail!("模板角色的布料没有碰撞体")
                                };
                                let theirs = theirs.iter().filter_map(|c| inside(Some(c)));
                                let is_capsule =
                                    |id: &i64| things.get(*id).is_ok_and(|c| c.get("radiusSeparation").is_some());
                                let theirs = theirs.into_iter().find(is_capsule).context("模板角色的布料没有碰撞体")?;
                                let made = capsule(things, bone(&one.bone)?, theirs, one, capsules.len())?;
                                new.extend(made);
                                capsules.push((one.clone(), made[2]));
                                made[2]
                            }
                        });
                    }
                    Some(ids)
                }
            };
            let wall = match &cloth.wall {
                None => None,
                Some(wall) => {
                    let bone = bone(&wall.bone)?;
                    let made =
                        hang(things, bone, &format!("Mod Centre {salt}"), &measures(&things.get(bone)?, wall.at)?)?;
                    new.extend([made.0, made.1]);
                    Some((wall, made.1))
                }
            };
            things.change(copies[&like], |script| {
                let data = script.field("serializeData")?;
                data.field("connectionMode")?.set_whole(cloth.joined.into())?;
                let list = data.field("rootBones")?.list()?;
                let one = list.first().context("模板角色没有骨骼")?.clone();
                list.clear();
                for bone in bones {
                    let mut one = one.clone();
                    one.field("m_FileID")?.set_whole(0)?;
                    one.field("m_PathID")?.set_whole(bone)?;
                    list.push(one);
                }
                if let Some(radius) = cloth.radius {
                    slope(data.field("radius")?, radius, cloth.widens)?;
                }
                if let Some((Wall { distance, .. }, centre)) = &wall {
                    let motion = data.field("motionConstraint")?;
                    motion.field("useBackstop")?.set_whole(1)?;
                    // As flat as it can be.
                    motion.field("backstopRadius")?.set_float(10.0)?;
                    slope(motion.field("backstopDistance")?, *distance, true)?;
                    data.field("normalAxis")?.set_whole(NORMAL)?;
                    let outwards = data.field("normalAlignmentSetting")?;
                    outwards.field("alignmentMode")?.set_whole(FROM_A_PLACE)?;
                    let from = outwards.field("adjustmentTransform")?;
                    from.field("m_FileID")?.set_whole(0)?;
                    from.field("m_PathID")?.set_whole(*centre)?;
                    // Who is somewhere else in the next frame does not drag it through herself.
                    let inertia = data.field("inertiaConstraint")?;
                    inertia.field("teleportMode")?.set_whole(KEEP)?;
                    // A dash within a movement does not count as that, and at full speed it turns a skirt inside out.
                    for (limit, most) in
                        [("localMovementSpeedLimit", FASTEST), ("localRotationSpeedLimit", FASTEST_TURN)]
                    {
                        let limit = inertia.field(limit)?;
                        limit.field("use")?.set_whole(1)?;
                        limit.field("value")?.set_float(most)?;
                    }
                }
                if let Some(around) = &around {
                    let list = data.field(COLLISION)?.field("colliderList")?.list()?;
                    // There is one to copy if there is anything to put in.
                    let one = list.first().cloned();
                    list.clear();
                    for (id, mut one) in around.iter().zip(std::iter::repeat_with(|| one.clone()).flatten()) {
                        one.field("m_FileID")?.set_whole(0)?;
                        one.field("m_PathID")?.set_whole(*id)?;
                        list.push(one);
                    }
                }
                forget(script)
            })?;
            new.extend(copies.into_values());
        }
        moves::load_with(things, first, &new)
    }
}

/// A place on a bone that is turned like it.
fn measures(like: &Value, at: [f32; 3]) -> Result<[Value; 3]> {
    let make = |name: &str, all: [f32; 4]| -> Result<Value> {
        let mut value = like.get(name).context("a place without measures")?.clone();
        for (axis, number) in ["x", "y", "z", "w"].into_iter().zip(all) {
            if value.get(axis).is_some() {
                value.field(axis)?.set_float(number)?;
            }
        }
        Ok(value)
    };
    let [x, y, z] = at;
    let [place, turn, size] = PLACE_FIELDS;
    Ok([make(place, [x, y, z, 0.0])?, make(turn, [0.0, 0.0, 0.0, 1.0])?, make(size, [1.0; 4])?])
}

/// Where the bones of a cloth were when the game worked it out, next to their parents.
fn known_places(cloth: &Value) -> Option<(&[Value], &[Value])> {
    let Value::List(all) = cloth.get(KNOWN)?.get("initData")?.get("clothSetupDataList")? else { return None };
    let known = all.first()?;
    match (known.get("transformArray")?, known.get("transformLocalPositions")?) {
        (Value::List(bones), Value::List(places)) => Some((bones, places)),
        _ => None,
    }
}

/// If a bone of a cloth is no longer where it was when the game worked the cloth out.
fn is_from_elsewhere(things: &Things, cloth: &Value) -> bool {
    let Some((bones, places)) = known_places(cloth) else { return false };
    let at = |place: &Value| -> Option<[f32; 3]> {
        Some([place.get("x")?.float()?, place.get("y")?.float()?, place.get("z")?.float()?])
    };
    bones.iter().zip(places).any(|(bone, before)| {
        let now = inside(Some(bone)).and_then(|bone| things.get(bone).ok());
        let (Some(now), Some(before)) = (now.as_ref().and_then(|n| at(n.get(PLACE_FIELDS[0])?)), at(before)) else {
            return false;
        };
        now.iter().zip(before).any(|(now, before)| (now - before).abs() > SAME_PLACE)
    })
}

/// Drops what was worked out for a cloth with other bones. The game does it again if there is nothing.
fn forget(cloth: &mut Value) -> Result<()> {
    let known = cloth.field(KNOWN)?;
    for name in ["initVersion", "localHash", "globalHash"] {
        known.field("initData")?.field(name)?.set_whole(0)?;
    }
    for name in ["positions", "attributes"] {
        known.field("selectionData")?.field(name)?.list()?.clear();
    }
    known.field("preBuildData")?.field("enabled")?.set_whole(0)
}

/// A number of a cloth, the same for all bones of a strand or from nothing at the first to all of it at the last.
fn slope(field: &mut Value, all: f32, widens: bool) -> Result<()> {
    field.field("value")?.set_float(all)?;
    field.field("useCurve")?.set_whole(widens.into())?;
    let keys = field.field("curve")?.field("m_Curve")?.list()?;
    ensure!(keys.len() == 2, "a number of the cloth has another form");
    for (key, value) in keys.iter_mut().zip([0.0, 1.0]) {
        for (name, number) in [("time", value), ("value", value), ("inSlope", 1.0), ("outSlope", 1.0)] {
            key.field(name)?.set_float(number)?;
        }
    }
    Ok(())
}

/// A new capsule on a bone, made like one of the prefab. Returns its object, its place and itself.
fn capsule(things: &mut Things, bone: i64, like: i64, one: &Capsule, number: usize) -> Result<[i64; 3]> {
    let still = measures(&things.get(bone)?, [0.0; 3])?;
    let (object, own) = hang(things, bone, &format!("Mod Capsule {number}"), &still)?;
    let id = fresh(things, like, number);
    let mut script = things.get(like)?;
    script.field("m_GameObject")?.field("m_FileID")?.set_whole(0)?;
    script.field("m_GameObject")?.field("m_PathID")?.set_whole(object)?;
    for name in ["symmetryMode", "reverseDirection", "radiusSeparation"] {
        script.field(name)?.set_whole(0)?;
    }
    script.field("alignedOnCenter")?.set_whole(1)?;
    script.field("direction")?.set_whole(one.along as i64)?;
    let size = [one.radius, one.radius, one.length.max(2.0 * one.radius)];
    for (name, all) in [("center", one.at), ("size", size)] {
        for (axis, number) in ["x", "y", "z"].into_iter().zip(all) {
            script.field(name)?.field(axis)?.set_float(number)?;
        }
    }
    things.add(like, id, &script)?;
    things.change(object, |object| {
        let parts = object.field("m_Component")?.list()?;
        let mut part = parts.first().context("an object without place")?.clone();
        part.field("component")?.field("m_PathID")?.set_whole(id)?;
        parts.push(part);
        Ok(())
    })?;
    Ok([object, own, id])
}

/// A new object below another one. Returns it and its place.
fn hang(things: &mut Things, parent: i64, name: &str, measures: &[Value; 3]) -> Result<(i64, i64)> {
    let mut place = things.get(parent)?;
    let like = inside(place.get("m_GameObject")).context("a place without object")?;
    let mut object = things.get(like)?;
    let seed = xxh3_64(name.as_bytes()) as i64 ^ parent;
    let ids = (fresh(things, seed, 0), fresh(things, seed, 1));
    object.field("m_Name")?.set_text(name);
    let parts = object.field("m_Component")?.list()?;
    parts.truncate(1);
    let part = parts.first_mut().context("an object without place")?.field("component")?;
    part.field("m_FileID")?.set_whole(0)?;
    part.field("m_PathID")?.set_whole(ids.1)?;
    let mut to = place.field("m_GameObject")?.clone();
    place.field("m_GameObject")?.field("m_PathID")?.set_whole(ids.0)?;
    place.field("m_Children")?.list()?.clear();
    let father = place.field("m_Father")?;
    father.field("m_FileID")?.set_whole(0)?;
    father.field("m_PathID")?.set_whole(parent)?;
    for (name, value) in PLACE_FIELDS.into_iter().zip(measures) {
        *place.field(name)? = value.clone();
    }
    things.add(like, ids.0, &object)?;
    things.add(parent, ids.1, &place)?;
    to.field("m_PathID")?.set_whole(ids.1)?;
    things.change(parent, |parent| {
        parent.field("m_Children")?.list()?.push(to);
        Ok(())
    })?;
    Ok(ids)
}

fn length(motion: &Value) -> Option<f32> {
    let clip = motion.get("m_MuscleClip")?;
    let at = |name| clip.get(name).and_then(Value::float);
    Some(at("m_StopTime")? - at("m_StartTime")?)
}

/// Sounds of steps and the like come at the same part of the movement as before, if the new one has none.
fn keep_events(old: &Value, new: &mut Value) -> Result<()> {
    let (Some(before), Some(now)) = (length(old).filter(|l| *l > 0.0), length(new)) else { return Ok(()) };
    let Some(events) = old.get("m_Events").cloned() else { return Ok(()) };
    let list = new.field("m_Events")?;
    if list.list()?.is_empty() {
        *list = events;
        for event in list.list()? {
            let time = event.field("time")?;
            let at = time.float().context("an event without time")?;
            time.set_float(at / before * now)?;
        }
    }
    Ok(())
}

/// The game finds the hero of a model by the names of its objects, such as in stories. A model is also inside of the
/// prefab for battles, so everything with the same hero and look in its name gets the new ones.
pub(super) fn call(open: &mut Open, first: i64, name: &str) -> Result<()> {
    const HERO: &str = "_Hero_";
    let before = open.things.get(first)?;
    let before = before.get("m_Name").and_then(Value::text).context("an object without name")?.to_string();
    let (Some((_, old)), Some((_, new))) = (before.split_once(HERO), name.split_once(HERO)) else { return Ok(()) };
    for id in open.things.of(OBJECT) {
        let object = open.things.get(id)?;
        let kind = object.get("m_Name").and_then(Value::text).and_then(|n| n.split_once(HERO));
        if let Some((kind, _)) = kind.filter(|(_, look)| *look == old) {
            let name = format!("{kind}{HERO}{new}");
            open.things.change(id, |object| {
                object.field("m_Name")?.set_text(&name);
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// Calibrates UTS2 face skin materials for Lobby/Story/Costume scenes in Horizon Walker's Gamma
/// color space (`m_ActiveColorSpace = 0`). Keeps `_GI_Intensity` low (`0.05`) so UTS2's post-clamp
/// additive SH GI does not clip bright studio scenes (Character Info / Wardrobe) to flat white bloom,
/// while softening `_1st_ShadeColor` and `_BaseColor_Step` to match vanilla Horizon Walker heroes
/// (`_Skin_MatShadow_Color` ≈ `(0.84–0.88, 0.75–0.80, 0.73–0.78)`).
/// Keeps `_Is_BlendAddToHiColor = 1.0` with `_HighColor = (0,0,0)` and `_Tweak_HighColorMaskLevel = -1.0`:
/// in UTS2 `Toon_ShadingGradeMap`, `_Is_BlendAddToHiColor = 0.0` switches HighColor to subtractive replace mode,
/// which punches dark grey-beige specular cutouts (`skin - 0.15`) into the cheekbone and upper lip.
fn tune_lobby_face_material(material: &mut Value) -> Result<bool> {
    const COLORS: [(&str, [f32; 4]); 7] = [
        ("_BaseColor", [0.960, 0.970, 0.970, 1.0]),
        ("_Color", [0.960, 0.970, 0.970, 1.0]),
        ("_HColor", [0.960, 0.970, 0.970, 1.0]),
        ("_1st_ShadeColor", [0.865, 0.780, 0.765, 1.0]),
        ("_2nd_ShadeColor", [0.795, 0.695, 0.680, 1.0]),
        ("_SColor", [0.795, 0.695, 0.680, 1.0]),
        ("_HighColor", [0.0, 0.0, 0.0, 1.0]),
    ];
    const FLOATS: [(&str, f32); 12] = [
        ("_Set_SystemShadowsToBase", 0.0),
        ("_BaseColor_Step", 0.45),
        ("_1st_ShadeColor_Step", 0.45),
        ("_2nd_ShadeColor_Step", 0.22),
        ("_BaseShade_Feather", 0.25),
        ("_1st_ShadeColor_Feather", 0.25),
        ("_1st2nd_Shades_Feather", 0.25),
        ("_Is_BlendAddToHiColor", 1.0),
        ("_Tweak_HighColorMaskLevel", -1.0),
        ("_SpecularHighlights", 0.0),
        ("_RimLight", 0.0),
        ("_GI_Intensity", 0.05),
    ];
    apply_uts_skin_tuning(material, &COLORS, &FLOATS)
}

/// Identifies skin materials on a `Body` SkinnedMeshRenderer (`mat_*skin*` and `mat_*_body_*`),
/// excluding cloth, ribbons, armor and hair.
fn is_body_skin_material(material: &Value) -> bool {
    let Some(name) = material.get("m_Name").and_then(Value::text) else { return false };
    let low = name.to_ascii_lowercase();
    low.contains("skin") || low.contains("_body_")
}

/// Calibrates body skin materials (both UTS2 on the base hero bundle and eTOYLab TCP2 on all costume
/// bundles) to match the tuned face and vanilla Horizon Walker body skin brightness and neutral
/// rosy-peach shadow tint.
fn tune_lobby_body_skin_material(material: &mut Value) -> Result<bool> {
    if !is_body_skin_material(material) {
        return Ok(false);
    }
    if has_saved_color(material, "_1st_ShadeColor") {
        // UTS2 body skin (base hero bundle): lifts darker/redder Action Taimanin body texture onto
        // face & vanilla Horizon Walker body diffuse while matching face shadow & GI fill.
        const COLORS: [(&str, [f32; 4]); 7] = [
            ("_BaseColor", [1.010, 1.080, 1.080, 1.0]),
            ("_Color", [1.010, 1.080, 1.080, 1.0]),
            ("_HColor", [1.010, 1.080, 1.080, 1.0]),
            ("_1st_ShadeColor", [0.865, 0.780, 0.765, 1.0]),
            ("_2nd_ShadeColor", [0.795, 0.695, 0.680, 1.0]),
            ("_SColor", [0.795, 0.695, 0.680, 1.0]),
            ("_HighColor", [0.0, 0.0, 0.0, 1.0]),
        ];
        const FLOATS: [(&str, f32); 12] = [
            ("_Set_SystemShadowsToBase", 0.0),
            ("_BaseColor_Step", 0.45),
            ("_1st_ShadeColor_Step", 0.45),
            ("_2nd_ShadeColor_Step", 0.22),
            ("_BaseShade_Feather", 0.25),
            ("_1st_ShadeColor_Feather", 0.25),
            ("_1st2nd_Shades_Feather", 0.25),
            ("_Is_BlendAddToHiColor", 1.0),
            ("_Tweak_HighColorMaskLevel", -1.0),
            ("_SpecularHighlights", 0.0),
            ("_RimLight", 0.0),
            ("_GI_Intensity", 0.05),
        ];
        return apply_uts_skin_tuning(material, &COLORS, &FLOATS);
    }
    if has_saved_color(material, "_SColor") && has_saved_float(material, "_RampThreshold") {
        // TCP2 body skin (costume bundles): `out = tex * _Color * _LightColor0 * lerp(_SColor, 1, ramp)`.
        // Lowers `_RampThreshold` from 0.70 -> 0.45, shifts `_SColor` from orange `(0.886, 0.702, 0.600)`
        // to vanilla rosy-peach `(0.865, 0.780, 0.765)`, and lifts `_Color` from `0.933` to `(1.01, 1.07, 1.07)`
        // so studio peak matches vanilla `_Final_LightMaxClamp = 1.1` without bloom blowout.
        const COLORS: [(&str, [f32; 4]); 3] = [
            ("_Color", [1.010, 1.070, 1.070, 1.0]),
            ("_HColor", [1.010, 1.070, 1.070, 1.0]),
            ("_SColor", [0.865, 0.780, 0.765, 1.0]),
        ];
        const FLOATS: [(&str, f32); 2] = [
            ("_RampThreshold", 0.45),
            ("_RampSmooth", 0.25),
        ];
        return apply_material_tuning(material, &COLORS, &FLOATS);
    }
    Ok(false)
}

/// Softens UTS2 face skin shade colors to match Horizon Walker Secret Room body shading
/// (`_Skin_MatShadow_Color` ≈ (0.84, 0.76, 0.74)) when a Material defines `_1st_ShadeColor`.
/// Returns `false` for non-UTS2 materials such as eye overlays (`mat_asagi_eye`).
fn tune_secret_face_material(material: &mut Value) -> Result<bool> {
    const COLORS: [(&str, [f32; 4]); 6] = [
        ("_BaseColor", [0.985, 0.985, 0.985, 1.0]),
        ("_Color", [0.985, 0.985, 0.985, 1.0]),
        ("_1st_ShadeColor", [0.855, 0.775, 0.755, 1.0]),
        ("_2nd_ShadeColor", [0.780, 0.675, 0.650, 1.0]),
        ("_SColor", [0.780, 0.675, 0.650, 1.0]),
        ("_HighColor", [0.0, 0.0, 0.0, 1.0]),
    ];
    const FLOATS: [(&str, f32); 7] = [
        ("_Set_SystemShadowsToBase", 0.0),
        ("_BaseColor_Step", 0.50),
        ("_1st_ShadeColor_Step", 0.50),
        ("_BaseShade_Feather", 0.20),
        ("_1st_ShadeColor_Feather", 0.20),
        ("_Is_BlendAddToHiColor", 1.0),
        ("_Tweak_HighColorMaskLevel", -1.0),
    ];
    apply_uts_skin_tuning(material, &COLORS, &FLOATS)
}

fn has_saved_color(material: &Value, name: &str) -> bool {
    matches!(
        material.get("m_SavedProperties").and_then(|s| s.get("m_Colors")),
        Some(Value::List(entries)) if entries.iter().any(|e| e.get("first").and_then(Value::text) == Some(name))
    )
}

fn has_saved_float(material: &Value, name: &str) -> bool {
    matches!(
        material.get("m_SavedProperties").and_then(|s| s.get("m_Floats")),
        Some(Value::List(entries)) if entries.iter().any(|e| e.get("first").and_then(Value::text) == Some(name))
    )
}

fn apply_uts_skin_tuning(material: &mut Value, colors_cfg: &[(&str, [f32; 4])], floats_cfg: &[(&str, f32)]) -> Result<bool> {
    if !has_saved_color(material, "_1st_ShadeColor") {
        return Ok(false);
    }
    apply_material_tuning(material, colors_cfg, floats_cfg)
}

fn apply_material_tuning(material: &mut Value, colors_cfg: &[(&str, [f32; 4])], floats_cfg: &[(&str, f32)]) -> Result<bool> {
    let saved = material.field("m_SavedProperties")?;
    if let Ok(colors) = saved.field("m_Colors").and_then(Value::list) {
        for entry in colors {
            let Some(key) = entry.get("first").and_then(Value::text) else { continue };
            let Some((_, rgba)) = colors_cfg.iter().find(|(k, _)| *k == key) else { continue };
            let color = entry.field("second")?;
            for (channel, value) in ["r", "g", "b", "a"].into_iter().zip(*rgba) {
                color.field(channel)?.set_float(value)?;
            }
        }
    }
    if let Ok(floats) = saved.field("m_Floats").and_then(Value::list) {
        for entry in floats {
            let Some(key) = entry.get("first").and_then(Value::text) else { continue };
            let Some((_, value)) = floats_cfg.iter().find(|(k, _)| *k == key) else { continue };
            entry.field("second")?.set_float(*value)?;
        }
    }
    Ok(true)
}

/// The things a prefab with this name starts with, for `dress`.
pub(super) fn first_object(open: &Open, name: &str) -> Result<i64> {
    open.thing(name, OBJECT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_face_material_tuning_only_touches_uts_skin() {
        let num = |n: f32| Value::Number(n.to_le_bytes().into());
        let fields = |f: Vec<(&str, Value)>| Value::Fields(f.into_iter().map(|(n, v)| (n.into(), v)).collect());
        let rgba = |c: [f32; 4]| fields(vec![("r", num(c[0])), ("g", num(c[1])), ("b", num(c[2])), ("a", num(c[3]))]);
        let color_entry = |k: &str, c: [f32; 4]| fields(vec![("first", Value::Bytes(k.into())), ("second", rgba(c))]);
        let float_entry = |k: &str, v: f32| fields(vec![("first", Value::Bytes(k.into())), ("second", num(v))]);

        let mut skin = fields(vec![(
            "m_SavedProperties",
            fields(vec![
                (
                    "m_Colors",
                    Value::List(vec![
                        color_entry("_BaseColor", [0.933, 0.933, 0.933, 1.0]),
                        color_entry("_1st_ShadeColor", [0.906, 0.655, 0.517, 1.0]),
                        color_entry("_HighColor", [1.0, 1.0, 1.0, 1.0]),
                    ]),
                ),
                (
                    "m_Floats",
                    Value::List(vec![
                        float_entry("_Set_SystemShadowsToBase", 1.0),
                        float_entry("_BaseColor_Step", 0.65),
                        float_entry("_Is_BlendAddToHiColor", 0.0),
                        float_entry("_Tweak_HighColorMaskLevel", -0.85),
                    ]),
                ),
            ]),
        )]);
        assert!(tune_secret_face_material(&mut skin).unwrap());
        let saved = skin.get("m_SavedProperties").unwrap();
        let Value::List(colors) = saved.get("m_Colors").unwrap() else { panic!() };
        let shade = colors[1].get("second").unwrap();
        assert!((shade.get("r").unwrap().float().unwrap() - 0.855).abs() < 1e-5);
        assert!((shade.get("g").unwrap().float().unwrap() - 0.775).abs() < 1e-5);
        assert!((shade.get("b").unwrap().float().unwrap() - 0.755).abs() < 1e-5);
        let Value::List(floats) = saved.get("m_Floats").unwrap() else { panic!() };
        assert_eq!(floats[0].get("second").unwrap().float(), Some(0.0));
        assert!((floats[1].get("second").unwrap().float().unwrap() - 0.50).abs() < 1e-5);

        let mut eye = fields(vec![(
            "m_SavedProperties",
            fields(vec![("m_Colors", Value::List(vec![color_entry("_Color", [1.0, 1.0, 1.0, 1.0])]))]),
        )]);
        assert!(!tune_secret_face_material(&mut eye).unwrap());
        assert!(!tune_lobby_face_material(&mut eye).unwrap());

        assert!(tune_lobby_face_material(&mut skin).unwrap());
        let saved = skin.get("m_SavedProperties").unwrap();
        let Value::List(colors) = saved.get("m_Colors").unwrap() else { panic!() };
        let base = colors[0].get("second").unwrap();
        assert!((base.get("r").unwrap().float().unwrap() - 0.960).abs() < 1e-5);
        assert!((base.get("g").unwrap().float().unwrap() - 0.970).abs() < 1e-5);
        let shade = colors[1].get("second").unwrap();
        assert!((shade.get("r").unwrap().float().unwrap() - 0.865).abs() < 1e-5);
        assert!((shade.get("g").unwrap().float().unwrap() - 0.780).abs() < 1e-5);
        let hi = colors[2].get("second").unwrap();
        assert_eq!(hi.get("r").unwrap().float(), Some(0.0));
        let Value::List(floats) = saved.get("m_Floats").unwrap() else { panic!() };
        assert_eq!(floats[0].get("second").unwrap().float(), Some(0.0));
        assert!((floats[1].get("second").unwrap().float().unwrap() - 0.45).abs() < 1e-5);
        assert_eq!(floats[2].get("second").unwrap().float(), Some(1.0));
        assert_eq!(floats[3].get("second").unwrap().float(), Some(-1.0));

        let mut tcp2_skin = fields(vec![
            ("m_Name", Value::Bytes(b"mat_asagi_skin_32".to_vec())),
            (
                "m_SavedProperties",
                fields(vec![
                    (
                        "m_Colors",
                        Value::List(vec![
                            color_entry("_Color", [0.933, 0.933, 0.933, 1.0]),
                            color_entry("_SColor", [0.886, 0.702, 0.600, 1.0]),
                        ]),
                    ),
                    (
                        "m_Floats",
                        Value::List(vec![
                            float_entry("_RampThreshold", 0.70),
                            float_entry("_RampSmooth", 0.20),
                        ]),
                    ),
                ]),
            ),
        ]);
        assert!(tune_lobby_body_skin_material(&mut tcp2_skin).unwrap());
        let saved = tcp2_skin.get("m_SavedProperties").unwrap();
        let Value::List(colors) = saved.get("m_Colors").unwrap() else { panic!() };
        assert!((colors[0].get("second").unwrap().get("g").unwrap().float().unwrap() - 1.070).abs() < 1e-5);
        assert!((colors[1].get("second").unwrap().get("b").unwrap().float().unwrap() - 0.765).abs() < 1e-5);
        let Value::List(floats) = saved.get("m_Floats").unwrap() else { panic!() };
        assert!((floats[0].get("second").unwrap().float().unwrap() - 0.45).abs() < 1e-5);
        assert!((floats[1].get("second").unwrap().float().unwrap() - 0.25).abs() < 1e-5);

        let mut cloth = fields(vec![
            ("m_Name", Value::Bytes(b"mat_asagi_pink_32_01".to_vec())),
            (
                "m_SavedProperties",
                fields(vec![
                    ("m_Colors", Value::List(vec![color_entry("_SColor", [0.5, 0.1, 0.2, 1.0])])),
                    ("m_Floats", Value::List(vec![float_entry("_RampThreshold", 0.70)])),
                ]),
            ),
        ]);
        assert!(!tune_lobby_body_skin_material(&mut cloth).unwrap());

        let mut body11 = fields(vec![
            ("m_Name", Value::Bytes(b"mat_asagi_body_11".to_vec())),
            (
                "m_SavedProperties",
                fields(vec![
                    ("m_Colors", Value::List(vec![color_entry("_Color", [0.933, 0.933, 0.933, 1.0]), color_entry("_SColor", [0.886, 0.702, 0.600, 1.0])])),
                    ("m_Floats", Value::List(vec![float_entry("_RampThreshold", 0.70)])),
                ]),
            ),
        ]);
        assert!(tune_lobby_body_skin_material(&mut body11).unwrap());
    }

    #[test]
    fn paths_are_counted_from_the_object_with_the_meshes() {
        assert_eq!(below("Bip001/Head", ""), Some("Bip001/Head"));
        assert_eq!(below("", ""), None);
        assert_eq!(below("Model/Bip001/Head", "Model"), Some("Bip001/Head"));
        assert_eq!(below("Model", "Model"), None);
        assert_eq!(below("Model2/Head", "Model"), None);
    }

    #[test]
    fn events_move_with_the_length() {
        let number = |n: f32| Value::Number(n.to_le_bytes().into());
        let fields = |f: Vec<(&str, Value)>| Value::Fields(f.into_iter().map(|(n, v)| (n.into(), v)).collect());
        let motion = |stop: f32, events: Vec<f32>| {
            let events = events.into_iter().map(|t| fields(vec![("time", number(t))])).collect();
            let clip = fields(vec![("m_StartTime", number(0.0)), ("m_StopTime", number(stop))]);
            fields(vec![("m_MuscleClip", clip), ("m_Events", Value::List(events))])
        };
        let times = |m: &Value| match m.get("m_Events") {
            Some(Value::List(all)) => all.iter().filter_map(|e| e.get("time")?.float()).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let mut new = motion(1.0, vec![]);
        keep_events(&motion(2.0, vec![0.5, 1.0]), &mut new).unwrap();
        assert_eq!(times(&new), [0.25, 0.5]);
        let mut own = motion(1.0, vec![0.9]);
        keep_events(&motion(2.0, vec![0.5]), &mut own).unwrap();
        assert_eq!(times(&own), [0.9]);
    }
}

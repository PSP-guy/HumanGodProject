//! What a mod says about itself: its folder with `mod.json`, pictures and sounds.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use hw_core::table::{CHAT_IDS, COSTUME_IDS, GEAR_IDS, HERO_IDS, ITEM_IDS};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::chat::Chat;
use crate::post::Post;
use crate::slots::{PortraitSlot, CRYSTAL_SLOT};
use crate::story::Story;
use crate::table::LANGUAGES;

pub const FORMAT: u32 = 2;
const FILE: &str = "mod.json";
const MAX_FILES: usize = 5000;

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    /// By the key of the game: one text for all languages, or one for each.
    #[serde(default)]
    pub texts: BTreeMap<String, Text>,
    #[serde(default)]
    pub heroes: Vec<Hero>,
    #[serde(default)]
    pub costumes: Vec<Costume>,
    #[serde(default)]
    pub gear: Vec<Gear>,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub tables: BTreeMap<String, Rows>,
    /// Files made with Unity: by the name of the file, what is in it, by the key the game asks for.
    #[serde(default)]
    pub bundles: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Deserialize, Clone)]
#[serde(untagged)]
pub enum Text {
    All(String),
    Each(BTreeMap<String, String>),
}

impl Text {
    /// A language the mod does not have gets the first one it has.
    pub fn of(&self, language: &str) -> &str {
        match self {
            Self::All(text) => text,
            Self::Each(all) => all.get(language).or(all.values().next()).map_or("", String::as_str),
        }
    }
}

/// A hero with a number of its own, made like one the game has. Everything that is not here comes from that one, except
/// for chats, events and visits: a new hero has none until the mod brings some.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Hero {
    pub id: i32,
    pub like: i32,
    pub name: Text,
    /// The number of the look it starts with.
    pub costume: i32,
    /// The word for it in the names of files; there is one if this is missing.
    pub file: Option<String>,
    pub title: Option<Text>,
    pub story: Option<Text>,
    /// What stands under the name in the list of friends.
    pub message: Option<Text>,
    /// What it says in the lobby.
    #[serde(default)]
    pub greetings: Vec<Text>,
    /// Lines of the profile by their name in the game, such as `Age`.
    #[serde(default)]
    pub profile: BTreeMap<String, Text>,
    /// The name of its account in chats and posts.
    pub account: Option<String>,
    /// Presents.
    pub likes: Option<Vec<i32>>,
    pub loves: Option<Vec<i32>>,
    /// A file in the folder `bundles`, made with Unity: a prefab with other meshes for the same parts, and movements
    /// with the names of the game.
    pub model: Option<String>,
    /// Skills of its own.
    #[serde(default)]
    pub skills: Vec<Skill>,
    /// Classes of its own, one after the other. Without any it has those of the hero it is like.
    #[serde(default)]
    pub classes: Vec<Class>,
    /// The trait at each level of friendship, from the first to the last. Those of the hero it is like if missing.
    pub friendship_traits: Option<Vec<i32>>,
    /// From where the menus see it: the name of a camera of the model, and how many degrees beside the front it stands.
    #[serde(default)]
    pub views: BTreeMap<String, f32>,
    /// It can become a demigod, and lead a party in the place of the protagonist.
    pub demigod: Option<Demigod>,
    /// How it moves in battle.
    #[serde(default)]
    pub moves: Vec<Move>,
    /// Custom hero-obtain cutscene played when contracting this hero in gacha.
    #[serde(default)]
    pub gacha: Option<GachaCutscene>,
    /// A prefab of the model file that is seen at whom the hero hurts.
    pub damage_effect: Option<String>,
    /// The same for critical hits, instead of `damage_effect`.
    pub critical_effect: Option<String>,
    /// What it says: sounds in its folder by the occasion, one of them each time.
    #[serde(default)]
    pub voices: BTreeMap<String, Vec<String>>,
    /// How it moves in the lobby, by the occasion.
    #[serde(default)]
    pub lobby: BTreeMap<String, Reaction>,
    /// The same for the parts of its prefab that play sounds, by their name.
    #[serde(default)]
    pub sounds: BTreeMap<String, Vec<String>>,
    /// Unlocks the template hero's Secret Room (Massage / Jacuzzi / Bed) with this hero's Face and Hair grafted on.
    #[serde(default)]
    pub secret_room: bool,
    /// Pickup gacha banner settings. Enabled automatically for every mod hero unless `enabled: false` is set.
    #[serde(default)]
    pub pickup: Option<Pickup>,
    #[serde(default)]
    pub set: Map<String, Value>,
}

impl Hero {
    /// Auto-generated future crystal (duplicate / promotion shard) item ID in `ITEM_IDS`.
    pub fn shard_id(&self) -> i32 {
        *ITEM_IDS.start() + self.id
    }

    /// The word for this hero in file names (`file`, or `Hero<id>` when omitted).
    pub fn file_word(&self) -> String {
        self.file.clone().unwrap_or_else(|| format!("Hero{}", self.id))
    }

    /// Conventional picture name in `pictures/` for this hero's future crystal icon.
    pub fn shard_icon(&self) -> String {
        format!("ItemIcon_RaiseMaterial_Hero_{}FutureCrystal", self.file_word())
    }
}

fn default_true() -> bool {
    true
}

/// Automatic pickup gacha banner configuration for a mod hero (and its exclusive weapon, if any).
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Pickup {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Picture name in `pictures/` for the 2048x2048 banner scene background.
    pub background: Option<String>,
    /// Picture name in `pictures/` for the left tab & lobby rolling banner background strip.
    pub tab_background: Option<String>,
    /// Picture name in `pictures/` for the 400x400 transparent RGBA hero banner title logo.
    pub logo: Option<String>,
    /// Optional picture name in `pictures/` for the banner standing character art (defaults to hero's own full portrait).
    pub character: Option<String>,
    /// Optional exclusive weapon ID for a paired weapon pickup banner (auto-detected from `gear` with `hero == hero.id` if omitted).
    pub weapon: Option<i32>,
    /// Picture name in `pictures/` for the weapon banner background.
    pub weapon_background: Option<String>,
    /// Picture name in `pictures/` for the weapon tab & lobby rolling banner strip.
    pub weapon_tab_background: Option<String>,
    /// Picture name in `pictures/` for the 400x400 transparent RGBA weapon banner title logo.
    pub weapon_logo: Option<String>,
    /// Whether to add lobby rolling PhoneBanner card(s) linking to this pickup pool.
    #[serde(default = "default_true")]
    pub lobby_banner: bool,
    /// Exposure start time (`YYYY-MM-DD HH:MM:SS` KST). Defaults to `"2026-01-01 00:00:00"`.
    pub start: Option<String>,
    /// Exposure end time (`YYYY-MM-DD HH:MM:SS` KST). Defaults to `"2035-12-31 23:59:59"`.
    pub end: Option<String>,
}

impl Default for Pickup {
    fn default() -> Self {
        Self {
            enabled: true,
            background: None,
            tab_background: None,
            logo: None,
            character: None,
            weapon: None,
            weapon_background: None,
            weapon_tab_background: None,
            weapon_logo: None,
            lobby_banner: true,
            start: None,
            end: None,
        }
    }
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Class {
    pub id: i32,
    pub like: i32,
    pub name: Text,
    pub text: Option<Text>,
    /// By their numbers: own ones, or those of the game.
    pub skills: Vec<i32>,
    /// Columns of the table `HeroClass`.
    #[serde(default)]
    pub set: Map<String, Value>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Demigod {
    /// The skill it gets by that: an own one, or one of the game.
    pub power: i32,
    /// What is added to strength, intelligence, agility, constitution and dexterity. Those of the template if missing.
    pub stats: Option<[i32; 5]>,
}

/// A skill made like one the game has.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub id: i32,
    /// The word by which effects refer to it.
    pub key: String,
    /// The word of the other skill.
    pub like: String,
    pub name: Text,
    /// What it does. `{}` is the damage at each level, in percent.
    pub text: Text,
    pub story: Option<Text>,
    /// A picture in the folder `pictures`, or an icon of the game.
    pub icon: Option<String>,
    /// How much of the attack power a hit does, at the first and at the last level.
    pub damage: Option<[f64; 2]>,
    /// Columns of the table `SkillList`.
    #[serde(default)]
    pub set: Map<String, Value>,
    /// Columns of the table `SkillLevel`, the same for all levels.
    #[serde(default)]
    pub level: Map<String, Value>,
}

/// A move in battle, made from one of the hero it is like.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Move {
    /// The number by which skills ask for it.
    pub place: usize,
    pub like: usize,
    /// A movement in the file of the model.
    pub motion: Option<String>,
    /// When things come, by the name they have in the prefab. What is not here does not come.
    #[serde(default)]
    pub times: BTreeMap<String, Vec<Part>>,
    /// When the hero goes to the target, for skills that move the hero. Without it that comes after the move.
    pub teleport: Option<Part>,
    /// When only the model of the hero is at the target, however far away that is.
    pub near: Option<Near>,
    /// When the targets are hit before the damage comes, for moves that hit more than once.
    #[serde(default)]
    pub hits: Vec<f64>,
    /// Prefabs of the model file that are seen at the targets for each of `hits`, one after the other: a name or a list.
    #[serde(default, deserialize_with = "one_or_more")]
    pub hit_effect: Vec<String>,
    /// For the move that supports a friend: something that runs from the hero to everybody the friend hit. With it the
    /// support is for all of them.
    pub runner: Option<Runner>,
    /// A movement in the file of the model for the camera of the move, if it has one.
    pub camera: Option<String>,
    /// Prefabs in the file of the model that are around the hero for a while.
    #[serde(default)]
    pub effects: Vec<Effect>,
    /// Sounds of the hero for parts that play some, by the name of the part. Only this move has them.
    #[serde(default)]
    pub sounds: BTreeMap<String, Vec<String>>,
}

/// A hero-obtain cutscene played when contracting a new hero in gacha, replacing the template's `_gachaActions` timeline.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct GachaCutscene {
    /// A movement in the file of the model for the hero track.
    pub motion: Option<String>,
    /// Optional idle movement in the file of the model played after the timeline finishes (`stateClip`).
    pub idle: Option<String>,
    /// A movement in the file of the model for the `Cam` track.
    pub camera: Option<String>,
    /// When parts of the template gacha timeline run, by their name in the prefab. What is not here does not run.
    #[serde(default)]
    pub times: BTreeMap<String, Vec<Part>>,
    /// Prefabs in the file of the model shown around the hero during the gacha timeline.
    #[serde(default)]
    pub effects: Vec<Effect>,
    /// Sounds of the hero for parts of the gacha timeline that play some, by the name of the part.
    #[serde(default)]
    pub sounds: BTreeMap<String, Vec<String>>,
    /// Keep the timeline paused at its end (`Hold` + `Pause` instead of `Stop`) so spawned stage effects stay visible
    /// behind the hero acquisition nameplate UI.
    #[serde(default)]
    pub hold_after: bool,
}

impl GachaCutscene {
    /// Whether there is something in it from the file of the model.
    pub fn needs_model(&self) -> bool {
        self.motion.is_some() || self.idle.is_some() || self.camera.is_some() || !self.effects.is_empty()
    }
}

fn one_or_more<'a, D: serde::Deserializer<'a>>(from: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        One(String),
        More(Vec<String>),
    }
    Ok(match Names::deserialize(from)? {
        Names::One(name) => vec![name],
        Names::More(names) => names,
    })
}

impl Hero {
    /// Whether it has an effect that no timeline starts.
    pub fn has_hidden_effect(&self) -> bool {
        self.damage_effect.is_some() || self.critical_effect.is_some()
    }

    /// The prefabs of the model file that are effects.
    pub fn effects(&self) -> impl Iterator<Item = &str> {
        let of_moves = self
            .moves
            .iter()
            .flat_map(|m| m.effects.iter().map(|e| &e.prefab).chain(&m.hit_effect).map(String::as_str));
        let of_gacha = self.gacha.iter().flat_map(|g| g.effects.iter().map(|e| e.prefab.as_str()));
        let runners = self.moves.iter().filter_map(|m| m.runner.as_ref()).map(|r| r.prefab.as_str());
        of_moves
            .chain(of_gacha)
            .chain(runners)
            .chain(self.damage_effect.as_deref())
            .chain(self.critical_effect.as_deref())
    }
}

impl Move {
    /// Whether there is something in it from the file of the model.
    pub fn needs_model(&self) -> bool {
        self.motion.is_some() || self.camera.is_some() || !self.effects.is_empty()
    }
}

#[derive(Deserialize, Clone)]
pub struct Near {
    pub at: f64,
    pub until: f64,
    /// How far in front of the target.
    pub distance: f64,
}

/// Animations of the template, by their names in the game, and what is said then. What is left out stays.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Reaction {
    pub motion: Option<String>,
    pub face: Option<String>,
    /// Without it a touch has the text of the level below, and a part without any cannot be touched. The other
    /// occasions have the greetings then.
    pub text: Option<Text>,
}

/// Made with the parts `Way/Runner/Body/Upright`: the runner goes from 0 to 1 along z, and `version.dll` makes that as
/// long as the way to the enemy.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Runner {
    pub prefab: String,
    pub at: f64,
}

#[derive(Deserialize, Clone)]
pub struct Effect {
    pub prefab: String,
    #[serde(default)]
    pub at: f64,
    pub length: f64,
}

/// In seconds.
#[derive(Deserialize, Clone)]
#[serde(from = "Time")]
pub struct Part {
    pub at: f64,
    pub length: Option<f64>,
    /// Where it starts inside of what is played.
    pub from: Option<f64>,
    pub speed: Option<f64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Time {
    At(f64),
    Part { at: f64, length: Option<f64>, from: Option<f64>, speed: Option<f64> },
}

impl From<Time> for Part {
    fn from(time: Time) -> Self {
        match time {
            Time::At(at) => Self { at, length: None, from: None, speed: None },
            Time::Part { at, length, from, speed } => Self { at, length, from, speed },
        }
    }
}

/// A costume of its own for a hero, made like one the game has.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Costume {
    pub id: i32,
    /// The look of a new hero of the same mod is possible too.
    pub like: i32,
    pub name: Text,
    /// The number of the present that brings it. Without one everybody who has the hero has the costume.
    pub gift: Option<i32>,
    /// The story of the present.
    pub story: Option<Text>,
    /// Only for a new hero: a file like the one of the hero. Parts that are not in it stay as the hero has them.
    pub model: Option<String>,
    /// What swings by itself in the model.
    #[serde(default)]
    pub cloth: Vec<Cloth>,
}

/// Bones that move like the ones of the hero it is made from.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Cloth {
    /// The name of the thing in the prefab that moves those, such as `Magica Cloth_Back Hair`.
    pub like: String,
    /// The first bone of each strand. It stays where it is, and those below it swing.
    pub bones: Vec<String>,
    /// Whether the strands hold on to each other, as in a skirt.
    #[serde(default)]
    pub joined: bool,
    /// How far, in metres, each bone stays away from what the cloth lies on. Without it like the hero's.
    pub radius: Option<f32>,
    /// The first bone of a strand has none of that distance and the last one all of it.
    #[serde(default)]
    pub widens: bool,
    /// What the cloth does not go into. Without it the capsules of the hero, which fit the hero's own cloth.
    pub around: Option<Vec<Capsule>>,
    /// A wall that not even the fastest move gets the cloth through, unlike the capsules.
    pub wall: Option<Wall>,
}

/// How far cloth can go towards the body from where the model has it. Outwards there is no end.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Wall {
    /// For the last bone of a strand, in metres. The first one stays where it is.
    pub distance: f32,
    /// Outwards is away from a place on this bone. It has to be below or behind all of the cloth, not above it.
    pub bone: String,
    #[serde(default)]
    pub at: [f32; 3],
}

/// A capsule that goes with a bone. Shorter than twice its radius it is a ball.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Capsule {
    pub bone: String,
    /// The middle, as the bone sees it.
    #[serde(default)]
    pub at: [f32; 3],
    pub radius: f32,
    /// From end to end, along this axis of the bone.
    #[serde(default)]
    pub length: f32,
    #[serde(default)]
    pub along: Axis,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    #[default]
    X,
    Y,
    Z,
}

/// A weapon or stigma.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Gear {
    pub id: i32,
    pub like: i32,
    pub name: Text,
    pub story: Option<Text>,
    /// A picture in the folder `pictures`, or an icon of the game.
    pub icon: Option<String>,
    /// The large picture on its page, the same way. Without it that is the icon.
    pub picture: Option<String>,
    /// The hero who has it as the exclusive weapon.
    pub hero: Option<i32>,
    /// The hero it is a look for. The launcher shows it with that hero.
    pub look_of: Option<i32>,
    /// Columns of the game to change.
    #[serde(default)]
    pub set: Map<String, Value>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: i32,
    pub like: i32,
    pub name: Text,
    /// What it is for, and its story.
    pub text: Option<Text>,
    pub story: Option<Text>,
    pub icon: Option<String>,
    #[serde(default)]
    pub set: Map<String, Value>,
}

/// Rows of a table of the game.
#[derive(Deserialize, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Rows {
    pub change: Vec<Change>,
    pub add: Vec<Add>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(rename = "where")]
    pub wanted: Map<String, Value>,
    pub set: Map<String, Value>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub like: Map<String, Value>,
    pub set: Map<String, Value>,
}

/// A mod that can be used.
#[derive(Clone)]
pub struct Mod {
    /// The name of its folder.
    pub id: String,
    pub folder: PathBuf,
    pub manifest: Manifest,
    pub files: Files,
    pub chats: Vec<Chat>,
    pub stories: Vec<Story>,
    pub posts: Vec<Post>,
}

/// Pictures and sounds belonging to a single mod hero (`heroes/<id>/`) or costume (`costumes/<id>/`).
#[derive(Clone, Default)]
pub struct EntityFiles {
    /// Semantic portrait slots (`face`, `party`, `full`, `*_non_adult`).
    pub slots: BTreeMap<PortraitSlot, PathBuf>,
    /// Optional future crystal icon (`crystal.png`, hero folders only).
    pub crystal: Option<PathBuf>,
    /// Raw template-named texture overrides (`overrides/` subdir in format 2, or direct files in format 1).
    pub overrides: BTreeMap<String, PathBuf>,
    /// Audio clips (e.g. `voices/*.wav`).
    pub sounds: BTreeMap<String, PathBuf>,
}

impl EntityFiles {
    pub fn slot_or_legacy(&self, slot: PortraitSlot) -> Option<&PathBuf> {
        self.slots
            .get(&slot)
            .or_else(|| self.overrides.iter().find(|(k, _)| slot.matches_legacy_name(k)).map(|(_, v)| v))
    }

    fn count(&self) -> usize {
        self.slots.len() + usize::from(self.crystal.is_some()) + self.overrides.len() + self.sounds.len()
    }

    fn read(folder: &Path, format: u32, allow_crystal: bool) -> Result<Self> {
        let mut out = Self::default();
        if !folder.is_dir() {
            return Ok(out);
        }
        out.add_dir(folder, format, allow_crystal, false)?;
        Ok(out)
    }

    fn add_dir(&mut self, folder: &Path, format: u32, allow_crystal: bool, in_overrides: bool) -> Result<()> {
        for entry in fs::read_dir(folder).with_context(|| format!("无法读取 {}", folder.display()))? {
            let path = entry?.path();
            if path.is_dir() {
                let is_override_dir =
                    in_overrides || path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("overrides"));
                self.add_dir(&path, format, allow_crystal, is_override_dir)?;
                continue;
            }
            let (name, kind) = split_file(&path);
            match &*kind {
                "png" | "jpg" | "jpeg" | "webp" => {
                    if in_overrides {
                        ensure!(self.overrides.insert(name.clone(), path).is_none(), "有两个文件都叫「{name}」");
                    } else if let Some(slot) = PortraitSlot::parse(&name) {
                        ensure!(self.slots.insert(slot, path).is_none(), "有两个文件都叫「{}」", slot.stem());
                    } else if allow_crystal && name.eq_ignore_ascii_case(CRYSTAL_SLOT) {
                        ensure!(self.crystal.replace(path).is_none(), "有两个文件都叫「{CRYSTAL_SLOT}」");
                    } else if format == 1 {
                        ensure!(self.overrides.insert(name.clone(), path).is_none(), "有两个文件都叫「{name}」");
                    } else {
                        let allowed = if allow_crystal {
                            "face、party、full、crystal（以及 *_non_adult）"
                        } else {
                            "face、party、full（以及 *_non_adult）"
                        };
                        let who = if allow_crystal { "角色" } else { "服装" };
                        bail!("{who}目录里的图片「{name}」不是标准槽位名：请用 {allowed}，或把原始模板覆盖图放进 overrides/ 子目录");
                    }
                }
                "wav" => {
                    ensure!(self.sounds.insert(name.clone(), path).is_none(), "有两个文件都叫「{name}」");
                }
                "mp3" | "ogg" | "flac" | "m4a" => bail!("声音「{name}」要用 WAV 格式"),
                _ => continue,
            }
            ensure!(self.count() <= MAX_FILES, "文件太多了，最多 {MAX_FILES} 个");
        }
        Ok(())
    }
}

/// Pictures and sounds of a mod, separated into private mod assets and explicit vanilla game overrides.
#[derive(Clone, Default)]
pub struct Files {
    /// Mod-private images (`assets/` in format 2; mirrored from `pictures/` in format 1).
    pub assets: BTreeMap<String, PathBuf>,
    /// Vanilla game picture overrides (`overrides/` in format 2; `pictures/` in format 1).
    pub override_pictures: BTreeMap<String, PathBuf>,
    /// Vanilla game sound overrides (`overrides/` in format 2; `sounds/` in format 1).
    pub override_sounds: BTreeMap<String, PathBuf>,
    /// Per-costume files (`costumes/<id>/`).
    pub costumes: BTreeMap<i32, EntityFiles>,
    /// Per-hero files (`heroes/<id>/`).
    pub heroes: BTreeMap<i32, EntityFiles>,
}

fn split_file(path: &Path) -> (String, String) {
    let part = |p: Option<&std::ffi::OsStr>| p.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    (part(path.file_stem()), part(path.extension()).to_ascii_lowercase())
}

fn collect_media(
    folder: &Path,
    pictures: &mut BTreeMap<String, PathBuf>,
    mut sounds: Option<&mut BTreeMap<String, PathBuf>>,
    reject_wav: Option<&str>,
) -> Result<()> {
    if !folder.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(folder).with_context(|| format!("无法读取 {}", folder.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            collect_media(&path, pictures, sounds.as_deref_mut(), reject_wav)?;
            continue;
        }
        let (name, kind) = split_file(&path);
        match &*kind {
            "png" | "jpg" | "jpeg" | "webp" => {
                ensure!(pictures.insert(name.clone(), path).is_none(), "有两个文件都叫「{name}」");
            }
            "wav" => {
                if let Some(reason) = reject_wav {
                    bail!("声音「{name}」不能放在这里：{reason}");
                }
                if let Some(sounds) = sounds.as_deref_mut() {
                    ensure!(sounds.insert(name.clone(), path).is_none(), "有两个文件都叫「{name}」");
                }
            }
            "mp3" | "ogg" | "flac" | "m4a" => bail!("声音「{name}」要用 WAV 格式"),
            _ => continue,
        }
        let total = pictures.len() + sounds.as_deref().map_or(0, BTreeMap::len);
        ensure!(total <= MAX_FILES, "文件太多了，最多 {MAX_FILES} 个");
    }
    Ok(())
}

fn check_ids(what: &str, ids: impl Iterator<Item = i32>, allowed: &RangeInclusive<i32>) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        ensure!(
            allowed.contains(&id),
            "{what}的编号 {id} 不行，请用 {} 到 {} 之间的数字",
            allowed.start(),
            allowed.end()
        );
        ensure!(seen.insert(id), "{what}的编号 {id} 用了两次");
    }
    Ok(())
}

/// One text file for each chat or post, with its number as the name.
/// The text files of a folder by their names.
fn text_files(folder: &Path) -> Result<BTreeMap<String, String>> {
    let mut all = BTreeMap::new();
    if !folder.is_dir() {
        return Ok(all);
    }
    for entry in fs::read_dir(folder).with_context(|| format!("无法读取 {}", folder.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")) {
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let text = String::from_utf8(fs::read(&path)?).ok();
            all.insert(name.clone(), text.with_context(|| format!("「{name}.txt」要用 UTF-8 保存"))?);
        }
    }
    Ok(all)
}

/// One of several texts in a file: what it is, its number, the file and the text.
struct Section {
    kind: String,
    id: String,
    file: String,
    text: String,
}

/// One file can have many chats, stories and posts, each below a line like `=== story 29160 ===`.
fn parts(folder: &Path) -> Result<Vec<Section>> {
    let mut all: Vec<Section> = Vec::new();
    for (file, text) in text_files(folder)? {
        let mut is_open = false;
        for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let at = i + 1;
            if let Some(title) = line.trim().strip_prefix("===") {
                let title = title.trim_matches(['=', ' ']);
                let (kind, id) = title.split_once(' ').unwrap_or((title, ""));
                let is_known = ["chat", "story", "post"].contains(&kind);
                ensure!(is_known, "「{file}」第 {at} 行应该像「=== story 29160 ===」，种类只能是 chat、story、post");
                // With as many empty lines before it, mistakes name the line of the whole file.
                let (kind, id, text) = (kind.to_string(), id.trim().to_string(), "\n".repeat(at));
                all.push(Section { kind, id, file: file.clone(), text });
                is_open = true;
                continue;
            }
            // An AI puts these around what it writes.
            let line = if line.trim_start().starts_with("```") { "" } else { line };
            match all.last_mut().filter(|_| is_open) {
                Some(part) => part.text.extend([line, "\n"]),
                None => ensure!(line.trim().is_empty(), "「{file}」第 {at} 行前面要先有一行「=== 种类 编号 ===」"),
            }
        }
    }
    Ok(all)
}

fn texts<T>(
    folder: &Path,
    what: &str,
    parts: &[Section],
    kind: &str,
    read: fn(i32, &str) -> Result<T>,
) -> Result<Vec<T>> {
    let mut all = BTreeMap::new();
    let files = text_files(folder)?.into_iter().map(|(name, text)| (name, String::new(), text));
    let parts = parts.iter().filter(|part| part.kind == kind);
    let parts = parts.map(|part| (part.id.clone(), format!("（在「{}」里）", part.file), part.text.clone()));
    for (name, place, text) in files.chain(parts) {
        let id = name
            .parse()
            .ok()
            .with_context(|| format!("{what}「{name}」的名字要是编号{place}，例如 {}", CHAT_IDS.start()))?;
        check_ids(what, std::iter::once(id), &CHAT_IDS)?;
        let one = read(id, &text).with_context(|| format!("{what} {name} 写错了{place}"))?;
        ensure!(all.insert(id, one).is_none(), "{what}的编号 {id} 用了两次");
        ensure!(all.len() <= MAX_FILES, "{what}太多了，最多 {MAX_FILES} 个");
    }
    Ok(all.into_values().collect())
}

impl Manifest {
    fn read(text: &str) -> Result<Self> {
        let text = text.trim_start_matches('\u{feff}');
        // The version comes first: a newer format can have anything else.
        let format = serde_json::from_str::<Value>(text)
            .map_err(|e| anyhow::anyhow!("{FILE} 第 {} 行写错了（{e}）", e.line()))?
            .get("format")
            .and_then(Value::as_u64)
            .with_context(|| format!("{FILE} 里没有写 format"))?;
        ensure!(format >= 1, "{FILE} 的 format 至少为 1");
        ensure!(format <= FORMAT.into(), "这个 Mod 需要更新版本的启动器");
        let all: Self =
            serde_json::from_str(text).map_err(|e| anyhow::anyhow!("{FILE} 第 {} 行写错了（{e}）", e.line()))?;
        ensure!(!all.name.trim().is_empty(), "{FILE} 里没有写名字");
        check_ids("角色", all.heroes.iter().map(|h| h.id), &HERO_IDS)?;
        let looks = all.costumes.iter().map(|c| c.id).chain(all.heroes.iter().map(|h| h.costume));
        check_ids("服装", looks, &COSTUME_IDS)?;
        // Whoever has put on nothing wears the first of what is free.
        for one in &all.costumes {
            ensure!(one.like != one.id, "服装 {} 不能照着自己做", one.id);
            let is_late = all.heroes.iter().all(|h| h.costume != one.like || h.costume < one.id);
            ensure!(is_late, "服装 {} 的编号要大于这名角色自带的服装 {}", one.id, one.like);
        }
        for name in all.heroes.iter().filter_map(|h| h.file.as_ref()) {
            let is_word = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric());
            ensure!(is_word, "角色的文件名「{name}」只能用英文字母和数字");
        }
        for hero in &all.heroes {
            let mut places = HashSet::new();
            for one in &hero.moves {
                ensure!(places.insert(one.place), "招式 {} 写了两次", one.place);
                for (name, part) in one.times.iter().flat_map(|(name, all)| all.iter().map(move |p| (name, p))) {
                    let is_ok = part.at >= 0.0
                        && part.from.unwrap_or(0.0) >= 0.0
                        && [part.length, part.speed].into_iter().flatten().all(|n| n > 0.0);
                    ensure!(is_ok, "招式 {} 里「{name}」的时间不对", one.place);
                }
            }
            if let Some(gacha) = &hero.gacha {
                for (name, part) in gacha.times.iter().flat_map(|(name, all)| all.iter().map(move |p| (name, p))) {
                    let is_ok = part.at >= 0.0
                        && part.from.unwrap_or(0.0) >= 0.0
                        && [part.length, part.speed].into_iter().flatten().all(|n| n > 0.0);
                    ensure!(is_ok, "抽卡演出里「{name}」的时间不对");
                }
            }
        }
        check_ids("武器或圣痕", all.gear.iter().map(|g| g.id), &GEAR_IDS)?;
        let gifts = all.costumes.iter().filter_map(|c| c.gift);
        let shards = all.heroes.iter().map(Hero::shard_id);
        check_ids("道具", all.items.iter().map(|i| i.id).chain(gifts).chain(shards), &ITEM_IDS)?;
        let languages = all.texts.values().filter_map(|t| match t {
            Text::Each(all) => Some(all.keys()),
            Text::All(_) => None,
        });
        if let Some(unknown) = languages.flatten().find(|l| !LANGUAGES.contains(&l.as_str())) {
            bail!("游戏没有「{unknown}」这种语言，可以用：{}", LANGUAGES.join("、"));
        }
        Ok(all)
    }
}

impl Manifest {
    /// The names of all icons it asks for.
    pub fn icons(&self) -> HashSet<&String> {
        let skills = self.heroes.iter().flat_map(|h| &h.skills).filter_map(|s| s.icon.as_ref());
        let gear = self.gear.iter().flat_map(|g| [&g.icon, &g.picture]).flatten();
        let pickups = self.heroes.iter().filter_map(|h| h.pickup.as_ref()).flat_map(|p| {
            [
                &p.background,
                &p.tab_background,
                &p.logo,
                &p.character,
                &p.weapon_background,
                &p.weapon_tab_background,
                &p.weapon_logo,
            ]
            .into_iter()
            .flatten()
        });
        skills.chain(gear).chain(pickups).chain(self.items.iter().filter_map(|i| i.icon.as_ref())).collect()
    }

    /// Conventional custom future crystal icon names that `pictures/` may supply for mod heroes.
    pub fn shard_icons(&self) -> HashSet<String> {
        self.heroes.iter().map(Hero::shard_icon).collect()
    }
}

impl Mod {
    /// What it brings, in a few words.
    pub fn content(&self) -> Vec<String> {
        let (m, f) = (&self.manifest, &self.files);
        let rows: usize = m.tables.values().map(|t| t.change.len() + t.add.len()).sum();
        let picture_overrides = if m.format >= 2 {
            f.override_pictures.len()
        } else {
            let icons = m.icons();
            let shard_icons = m.shard_icons();
            let own_icons = f
                .override_pictures
                .keys()
                .filter(|name| icons.contains(name) || shard_icons.contains(*name))
                .count();
            f.override_pictures.len().saturating_sub(own_icons)
        };
        let models = m.heroes.iter().map(|h| &h.model).chain(m.costumes.iter().map(|c| &c.model));
        let counts = [
            ("新角色", m.heroes.len()),
            ("新服装", m.costumes.len()),
            ("新装备", m.gear.len()),
            ("新道具", m.items.len()),
            ("图片", picture_overrides),
            ("聊天", self.chats.len()),
            ("剧情", self.stories.len()),
            ("帖子", self.posts.len()),
            ("声音", f.override_sounds.len()),
            ("文字", m.texts.len()),
            ("数据", rows),
            ("模型文件", m.bundles.len() + models.flatten().count()),
        ];
        counts.into_iter().filter(|c| c.1 > 0).map(|(name, count)| format!("{name} {count}")).collect()
    }

    pub fn read(folder: &Path) -> Result<Self> {
        let id = folder.file_name().context("not a folder")?.to_string_lossy().into_owned();
        let text = fs::read(folder.join(FILE)).with_context(|| format!("文件夹里没有 {FILE}"))?;
        let text = String::from_utf8(text).with_context(|| format!("{FILE} 要用 UTF-8 保存"))?;
        let manifest = Manifest::read(&text)?;
        let mut files = Files::default();
        if manifest.format >= 2 {
            ensure!(
                !folder.join("pictures").is_dir(),
                "format 2 不再使用 pictures/ 目录：Mod 自有素材请放进 assets/，覆盖原版游戏图片请放进 overrides/"
            );
            ensure!(
                !folder.join("sounds").is_dir(),
                "format 2 不再使用 sounds/ 目录：覆盖原版游戏声音请放进 overrides/，新角色语音请放进 heroes/<编号>/voices/"
            );
            collect_media(
                &folder.join("assets"),
                &mut files.assets,
                None,
                Some("Mod 私有声音请放进 heroes/<编号>/voices/，覆盖原版声音请放进 overrides/"),
            )?;
            collect_media(
                &folder.join("overrides"),
                &mut files.override_pictures,
                Some(&mut files.override_sounds),
                None,
            )?;
        } else {
            collect_media(&folder.join("pictures"), &mut files.override_pictures, Some(&mut files.override_sounds), None)?;
            collect_media(&folder.join("sounds"), &mut files.override_pictures, Some(&mut files.override_sounds), None)?;
            files.assets = files.override_pictures.clone();
        }
        for costume in &manifest.costumes {
            files.costumes.insert(
                costume.id,
                EntityFiles::read(&folder.join("costumes").join(costume.id.to_string()), manifest.format, false)?,
            );
        }
        for hero in &manifest.heroes {
            files.heroes.insert(
                hero.id,
                EntityFiles::read(&folder.join("heroes").join(hero.id.to_string()), manifest.format, true)?,
            );
        }
        let parts = parts(&folder.join("scripts"))?;
        let chats = texts(&folder.join("chats"), "聊天", &parts, "chat", Chat::read)?;
        let stories = texts(&folder.join("stories"), "剧情", &parts, "story", Story::read)?;
        if let Some(chat) = chats.iter().find(|c| c.story.is_some_and(|id| stories.iter().all(|s| s.id != id))) {
            anyhow::bail!("聊天 {} 后面的剧情找不到", chat.id);
        }
        let posts = texts(&folder.join("posts"), "帖子", &parts, "post", Post::read)?;
        let models = manifest.heroes.iter().map(|h| &h.model).chain(manifest.costumes.iter().map(|c| &c.model));
        for file in manifest.bundles.keys().chain(models.flatten()) {
            let is_plain = Path::new(file).components().all(|c| matches!(c, std::path::Component::Normal(_)));
            ensure!(is_plain && folder.join("bundles").join(file).is_file(), "文件夹 bundles 里没有「{file}」");
        }
        Ok(Self { id, folder: folder.to_path_buf(), manifest, files, chats, stories, posts })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_of_the_guide_is_right() {
        let guide = include_str!("../../../../Docs/Story_Script_Guide.md");
        let example = guide.split("```text\n").nth(1).unwrap().split("```").next().unwrap();
        let folder = std::env::temp_dir().join(format!("hw-mods-guide-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("all.txt"), example).unwrap();
        let all = parts(&folder).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let none = Path::new("nothing");
        assert_eq!(texts(none, "聊天", &all, "chat", Chat::read).unwrap().len(), 2);
        assert_eq!(texts(none, "剧情", &all, "story", Story::read).unwrap()[0].lines.len(), 8);
    }

    #[test]
    fn one_file_can_have_many_texts() {
        let folder = std::env::temp_dir().join(format!("hw-mods-scripts-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let put = |text: &str| fs::write(folder.join("all.txt"), text).unwrap();
        put("\n=== chat 20001 ===\n```\nhero: 17\n\nHello.\n```\n=== story 20001 ===\nhero: 17\nbackground: A\n\nHi.\n[jump: 1]\n");
        let all = parts(&folder).unwrap();
        let chats = texts(Path::new("nothing"), "聊天", &all, "chat", Chat::read).unwrap();
        assert_eq!((chats.len(), chats[0].id, chats[0].hero), (1, 20_001, 17));
        let error = format!("{:#}", texts(Path::new("nothing"), "剧情", &all, "story", Story::read).err().unwrap());
        // The line of the whole file.
        assert!(error.contains("第 13 行") && error.contains("all"), "{error}");
        for text in ["Hello", "=== song 1 ===\n"] {
            put(text);
            assert!(parts(&folder).is_err(), "{text}");
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn mistakes_are_explained() {
        let why = |text: &str| Manifest::read(text).err().map(|e| e.to_string()).unwrap_or_default();
        assert_eq!(why("\u{feff}{\"format\":1,\"name\":\"a\"}"), "");
        assert_eq!(why("{\"format\":2,\"name\":\"a\"}"), "");
        assert!(why("{\"format\":0,\"name\":\"a\"}").contains("format"));
        assert!(why("{\"name\":\"a\"}").contains("format"));
        assert!(why("{\"format\":3,\"new\":1}").contains("启动器"));
        assert!(why("{\"format\":1,\n\"name\":\"a\",\n\"nmae\":1}").contains("第 3 行"));
        assert!(why("{\"format\":1,\"name\":\" \"}").contains("名字"));
        let costume = |id: i32| format!("{{\"id\":{id},\"like\":8,\"name\":\"x\"}}");
        let with = |list: String| why(&format!("{{\"format\":1,\"name\":\"a\",\"costumes\":[{list}]}}"));
        assert_eq!(with(costume(60008)), "");
        assert!(with(costume(8)).contains("60000"));
        assert!(with([costume(60008), costume(60008)].join(",")).contains("两次"));
        let present = |id: i32, gift: i32| format!("{{\"id\":{id},\"like\":8,\"name\":\"x\",\"gift\":{gift}}}");
        assert_eq!(with(present(60008, 960008)), "");
        assert!(with(present(60008, 66)).contains("道具"));
        assert!(with([present(60008, 960008), present(60009, 960008)].join(",")).contains("两次"));
        let hers = |look: i32| {
            why(&format!(
                "{{\"format\":1,\"name\":\"a\",\"heroes\":[{{\"id\":9000,\"like\":16,\"costume\":{look},\"name\":\"x\"}}],\
                 \"costumes\":[{{\"id\":60008,\"like\":{look},\"name\":\"x\",\"model\":\"x.bundle\",\
                 \"cloth\":[{{\"like\":\"Magica Cloth_Cloak\",\"bones\":[\"b\"],\"radius\":0.1,\"widens\":true,\
                 \"around\":[{{\"bone\":\"b\",\"at\":[0,0,0],\"radius\":0.1,\"length\":0.4,\"along\":\"x\"}}],\
                 \"wall\":{{\"distance\":0.1,\"bone\":\"b\"}}}}]}}]}}"
            ))
        };
        assert_eq!(hers(60007), "");
        assert!(hers(60009).contains("大于"));
        assert!(
            why("{\"format\":1,\"name\":\"a\",\"texts\":{\"k\":{\"Chinese\":\"x\"}}}").contains("ChineseSimplified")
        );
    }

    #[test]
    fn hits_can_look_the_same_or_not() {
        let looks = |hit_effect: &str| {
            let text = format!("{{\"place\":0,\"like\":0{hit_effect}}}");
            serde_json::from_str::<Move>(&text).unwrap().hit_effect
        };
        assert!(looks("").is_empty());
        assert_eq!(looks(",\"hit_effect\":\"A\""), ["A"]);
        assert_eq!(looks(",\"hit_effect\":[\"A\",\"B\"]"), ["A", "B"]);
    }

    #[test]
    fn a_missing_language_gets_another_one() {
        let text: Text = serde_json::from_str("{\"English\":\"one\"}").unwrap();
        assert_eq!((text.of("English"), text.of("Japanese")), ("one", "one"));
    }

    #[test]
    fn gacha_cutscene_registers_effects_and_validates_times() {
        let ok = r#"{"format":1,"name":"a","heroes":[{"id":9916,"like":16,"costume":60100,"name":"x",
            "gacha":{"motion":"M","idle":"I","camera":"C","hold_after":true,
            "effects":[{"prefab":"Show_Gacha","length":14.0}],
            "times":{"Action_ChangeCamera":[{"at":0.0,"length":1.0}]},
            "sounds":{"97.Voice":["V1"]}}}]}"#;
        let m = Manifest::read(ok).unwrap();
        let hero = &m.heroes[0];
        let g = hero.gacha.as_ref().unwrap();
        assert!(g.needs_model());
        assert!(g.hold_after);
        assert_eq!(hero.effects().collect::<Vec<_>>(), ["Show_Gacha"]);

        let bad = r#"{"format":1,"name":"a","heroes":[{"id":9916,"like":16,"costume":60100,"name":"x",
            "gacha":{"times":{"97.Voice":[{"at":-1.0,"length":1.0}]}}}]}"#;
        assert!(Manifest::read(bad).err().unwrap().to_string().contains("抽卡演出"));
    }

    #[test]
    fn shard_icon_name_follows_hero_file_word_and_content_counts_it_as_own() {
        let manifest = Manifest::read(
            r#"{"format":1,"name":"a","heroes":[
                {"id":9916,"like":16,"costume":60100,"file":"MyHero","name":"示例先锋"},
                {"id":9917,"like":16,"costume":60101,"name":"无文件名"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(manifest.heroes[0].shard_icon(), "ItemIcon_RaiseMaterial_Hero_MyHeroFutureCrystal");
        assert_eq!(manifest.heroes[1].shard_icon(), "ItemIcon_RaiseMaterial_Hero_Hero9917FutureCrystal");
        let shard_icons = manifest.shard_icons();
        assert!(shard_icons.contains("ItemIcon_RaiseMaterial_Hero_MyHeroFutureCrystal"));
        assert!(shard_icons.contains("ItemIcon_RaiseMaterial_Hero_Hero9917FutureCrystal"));

        let mut files = Files::default();
        files.override_pictures.insert("ItemIcon_RaiseMaterial_Hero_MyHeroFutureCrystal".into(), PathBuf::from("x.png"));
        files.assets = files.override_pictures.clone();
        let m = Mod {
            id: "myhero".into(),
            folder: PathBuf::from("myhero"),
            manifest,
            files,
            chats: Vec::new(),
            stories: Vec::new(),
            posts: Vec::new(),
        };
        assert!(!m.content().iter().any(|item| item.starts_with("图片")), "{:?}", m.content());
    }

    #[test]
    fn format2_separates_assets_overrides_and_semantic_hero_slots() {
        let root = std::env::temp_dir().join(format!("hw-mods-fmt2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let hero_dir = root.join("heroes").join("9916");
        let costume_dir = root.join("costumes").join("60102");
        let assets_dir = root.join("assets").join("skills");
        let overrides_dir = root.join("overrides");
        for d in [&hero_dir, &costume_dir, &assets_dir, &overrides_dir] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(
            root.join("mod.json"),
            r#"{"format":2,"name":"v2","heroes":[{"id":9916,"like":16,"costume":60100,"file":"MyHero","name":"示例先锋"}],"costumes":[{"id":60102,"like":60100,"name":"女仆"}]}"#,
        )
        .unwrap();
        fs::write(hero_dir.join("face.png"), b"f").unwrap();
        fs::write(hero_dir.join("party.png"), b"p").unwrap();
        fs::write(hero_dir.join("full.png"), b"u").unwrap();
        fs::write(hero_dir.join("crystal.png"), b"c").unwrap();
        fs::write(costume_dir.join("face.png"), b"cf").unwrap();
        fs::write(assets_dir.join("myhero_skill_1.png"), b"s").unwrap();
        fs::write(overrides_dir.join("UI_BG_Main.png"), b"o").unwrap();

        let m = Mod::read(&root).unwrap();
        assert_eq!(m.files.assets.len(), 1);
        assert_eq!(m.files.override_pictures.len(), 1);
        let h = &m.files.heroes[&9916];
        assert_eq!(h.slots.len(), 3);
        assert!(h.crystal.is_some());
        assert_eq!(m.files.costumes[&60102].slots.len(), 1);
        assert!(m.content().contains(&"图片 1".to_string()), "{:?}", m.content());

        // Reject legacy pictures/ in format 2
        fs::create_dir_all(root.join("pictures")).unwrap();
        assert!(Mod::read(&root).err().unwrap().to_string().contains("assets/"));
        fs::remove_dir_all(root.join("pictures")).unwrap();

        // Reject raw template-named icon placed directly in format 2 hero folder
        fs::write(hero_dir.join("UI_Icon_Hero_Pantheri_N01.png"), b"legacy").unwrap();
        assert!(Mod::read(&root).err().unwrap().to_string().contains("标准槽位名"));
        fs::remove_file(hero_dir.join("UI_Icon_Hero_Pantheri_N01.png")).unwrap();

        // Format 1 still accepts legacy pictures/ and template-named hero icons
        fs::write(
            root.join("mod.json"),
            r#"{"format":1,"name":"v1","heroes":[{"id":9916,"like":16,"costume":60100,"file":"MyHero","name":"示例先锋"}]}"#,
        )
        .unwrap();
        fs::write(hero_dir.join("UI_Icon_Hero_Pantheri_N01.png"), b"legacy").unwrap();
        let m1 = Mod::read(&root).unwrap();
        assert!(m1.files.heroes[&9916].overrides.contains_key("UI_Icon_Hero_Pantheri_N01"));
        let _ = fs::remove_dir_all(&root);
    }
}

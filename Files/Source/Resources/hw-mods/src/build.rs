//! Makes what the game needs out of the mods that are turned on.
//!
//! The files of the game stay as they are. A changed file is a copy the game opens instead. Something new gets a file
//! of its own and an entry in a second catalog. Everything new is made like something the game already has: its rows
//! and files are copied and get a number and names of their own.

mod class_map;
mod costume;
mod doubles;
mod equipment;
mod gacha;
mod hero;
mod jobs;
mod lobby;
mod model;
mod moves;
mod photos;
mod post;
mod preload;
mod skills;
mod story;
mod talk;
mod views;
mod voices;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use hw_core::table::Changes;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};
use xxhash_rust::xxh3::Xxh3;

use self::jobs::Job;
pub use self::jobs::{Last, Made, Progress, Tell};
use self::moves::Borrowed;
use self::photos::Photo;
use crate::catalog::{File, Place, Writer};
pub(crate) use crate::game::{new_cab, Game, Open};
use crate::manifest::{Files, GachaCutscene, Hero, Mod, Move, Text};
use crate::slots::renamed;
use crate::table::{self, Table, LANGUAGES};
use crate::things::{MOTION, SCRIPT, SOUND, SPRITE, TEXT, TEXTURE};
use crate::value::Value;
use crate::picture;

const TABLES: &str = "Assets/AssetBundleResource/Tables/";
/// The names under which the patch finds icons, see `hooks/mods.rs`.
const ICON: &str = "HorizonWalkerPS/Icon/";
/// How the names of the small pictures of heroes start.
pub(super) const FACE: &str = "UI_Icon_Hero_";
/// The game remembers what it loaded by the name inside of the file, so copies need others.
const OWN: &str = "HorizonWalkerPS/";
/// Stands for the file of a model among the files of the game.
const MODEL: &str = "/model";
/// The same for its sounds.
const SOUNDS: &str = "/sounds";
/// How many files are looked at to find one with a single picture.
const TEMPLATES: usize = 20;

/// The key of a text ends with numbers, and the first ones say what it belongs to.
fn own_text(key: &str, table: &str, old: &[i32], new: &[i32]) -> Option<String> {
    let rest = key.strip_prefix(table)?.strip_prefix('.')?;
    let parts: Vec<&str> = rest.split('.').collect();
    let at = parts.iter().position(|p| p.parse::<i32>().is_ok())?;
    let numbers = parts.get(at..at + old.len())?;
    if !numbers.iter().zip(old).all(|(part, old)| part.parse() == Ok(*old)) {
        return None;
    }
    let mut own = vec![table.to_string()];
    own.extend(parts[..at].iter().map(|p| p.to_string()));
    own.extend(new.iter().map(i32::to_string));
    own.extend(parts[at + old.len()..].iter().map(|p| p.to_string()));
    Some(own.join("."))
}

/// What changes in the rows of something new.
#[derive(Clone)]
struct Copy<'a> {
    /// The numbers its texts have in their keys.
    old: Vec<i32>,
    new: Vec<i32>,
    names: Option<&'a Names>,
}

impl Copy<'_> {
    fn rename(&self, cell: &mut rmpv::Value, table: &str) {
        match cell {
            rmpv::Value::Array(cells) => cells.iter_mut().for_each(|cell| self.rename(cell, table)),
            rmpv::Value::String(text) => {
                let Some(text) = text.as_str() else { return };
                let name = || self.names.and_then(|names| names.own(text));
                if let Some(new) = own_text(text, table, &self.old, &self.new).or_else(name) {
                    *cell = new.into();
                }
            }
            _ => {}
        }
    }
}

/// The names of copied files.
struct Names {
    old: String,
    new: String,
    /// The new keys, and the names of files in them.
    all: HashSet<String>,
}

/// The new files of a copy.
#[derive(Clone, Default)]
struct Own {
    /// By the name of the file they are made from: where they are, and what their things have before their names.
    files: HashMap<String, (PathBuf, String)>,
    /// Files that the game does not have, and which of the others need them.
    more: Vec<(PathBuf, HashSet<String>)>,
    /// Which of them refer to which others: the user first.
    links: Vec<(String, String)>,
    /// The one of them with the model.
    model: Option<PathBuf>,
}

/// What costumes of a new hero are made from.
struct Wardrobe {
    /// The look of the game, and the word for it in the names of files.
    like: i32,
    old: String,
    prefabs: Vec<String>,
    own: Own,
    doubles: Option<doubles::Doubles>,
    pictures: BTreeMap<String, PathBuf>,
    secret_room: bool,
    /// Another one when anything but the pictures is.
    stamp: String,
}

impl Wardrobe {
    fn stamped(mut self) -> Result<Self> {
        let mut hash = Xxh3::new();
        hash.update(
            format!(
                "{} {:?} {} sr={} skin=3",
                self.old,
                self.prefabs,
                self.doubles.is_some(),
                if self.secret_room { 3 } else { 0 }
            )
            .as_bytes(),
        );
        for (name, (path, before)) in self.own.files.iter().collect::<BTreeMap<_, _>>() {
            hash.update(format!("{name} {before}").as_bytes());
            hash.update(&fs::read(path)?);
        }
        if let Some(doubles) = &self.doubles {
            hash.update(&doubles.content());
        }
        self.stamp = format!("{:032x}", hash.digest128());
        Ok(self)
    }
}

impl Names {
    /// The new name of a file, if there is one.
    fn own(&self, name: &str) -> Option<String> {
        renamed(name, &self.old, &self.new).filter(|name| self.all.contains(name))
    }
}

/// How a copy looks, moves and sounds: the model of the mod, the prefabs that get it, and the hero with the moves and
/// sounds of the first of them.
struct Look<'a> {
    model: Option<model::Model>,
    prefabs: Vec<String>,
    secret_prefabs: Vec<String>,
    hero: &'a Hero,
    sounds: Option<voices::Sounds>,
}

/// What the launcher keeps about the mods it prepared.
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Built {
    /// For the patch, see `hooks/mods.rs`.
    pub lines: String,
    /// For the server.
    pub additions: Changes,
    /// By the id of the mod: why it cannot be used.
    pub problems: BTreeMap<String, String>,
    /// By the id of the mod: what else to know.
    pub notes: BTreeMap<String, Vec<String>>,
    /// Pictures for the launcher, by the name in the game.
    pub pictures: BTreeMap<String, PathBuf>,
}

/// A mod that does not work is left out, and the others are made without it. The new `folder` is filled; what is in the
/// one of the last time can become a part of it.
pub fn build(game: &Game, mods: &[Mod], folder: &Path, last: &Last, tell: Tell) -> Result<(Built, Made)> {
    let mut problems = BTreeMap::new();
    loop {
        // What a mod that failed has left there may be the same files as those of the last time, so nothing is written over.
        if folder.exists() {
            fs::remove_dir_all(folder).with_context(|| format!("无法清理 {}", folder.display()))?;
        }
        fs::create_dir_all(folder).with_context(|| format!("无法写入 {}", folder.display()))?;
        let mut work = Work::new(game, folder);
        let mut used = mods.iter().filter(|m| !problems.contains_key(&m.id));
        let failed = used.find_map(|m| work.add(m, last, tell).err().map(|e| (m.id.clone(), format!("{e:#}"))));
        match failed {
            Some((id, why)) => _ = problems.insert(id, why),
            None => {
                tell(Progress { step: "正在写入文字和数据", ..Default::default() });
                let made = std::mem::take(&mut work.made);
                return Ok((Built { problems, ..work.finish()? }, made));
            }
        }
    }
}

struct Work<'a> {
    game: &'a Game,
    folder: &'a Path,
    /// Manifest format version of the mod currently being processed (1 or 2).
    format: u32,
    writer: Writer<'a>,
    /// Changed files of the game by name.
    open: BTreeMap<String, Open>,
    tables: BTreeMap<String, Table>,
    /// By key.
    texts: BTreeMap<String, Text>,
    /// The keys of the texts of the game, by their table and the first number in them.
    keys: Option<HashMap<(String, i32), Vec<String>>>,
    /// Texts that become others: the new key and the one it is like.
    copies: BTreeMap<String, String>,
    /// The names of new heroes.
    heroes: BTreeMap<i32, Text>,
    icons: BTreeSet<String>,
    /// The files with the faces of heroes among them.
    faces: Vec<File>,
    photos: Vec<Photo>,
    additions: Changes,
    /// Which mod last did something, by what it is.
    claims: HashMap<String, (String, String)>,
    notes: BTreeMap<String, Vec<String>>,
    pictures: BTreeMap<String, PathBuf>,
    /// A file with one picture.
    template: Option<(String, Place, Place)>,
    count: usize,
    /// By the number of the first look of a new hero.
    wardrobes: BTreeMap<i32, Arc<Wardrobe>>,
    /// What still has to be made for the mod that is being added.
    jobs: Vec<Job<'a>>,
    pickups: Vec<gacha::PendingPickup>,
    made: Made,
}

impl<'a> Work<'a> {
    fn new(game: &'a Game, folder: &'a Path) -> Self {
        Self {
            game,
            folder,
            format: 1,
            writer: Writer::new(&game.catalog),
            open: BTreeMap::new(),
            tables: BTreeMap::new(),
            texts: BTreeMap::new(),
            keys: None,
            copies: BTreeMap::new(),
            heroes: BTreeMap::new(),
            icons: BTreeSet::new(),
            faces: Vec::new(),
            photos: Vec::new(),
            additions: Changes::new(),
            claims: HashMap::new(),
            notes: BTreeMap::new(),
            pictures: BTreeMap::new(),
            template: None,
            count: 0,
            wardrobes: BTreeMap::new(),
            jobs: Vec::new(),
            pickups: Vec::new(),
            made: Made::new(),
        }
    }

    fn add(&mut self, m: &Mod, last: &Last, tell: Tell) -> Result<()> {
        tell(Progress { step: "正在读取 Mod", ..Default::default() });
        self.format = m.manifest.format;
        for hero in &m.manifest.heroes {
            self.claim_number(m, "角色", hero.id)?;
            self.claim_number(m, "服装", hero.costume)?;
            self.claim_number(m, "道具", hero.shard_id())?;
            self.hero(hero, &m.files, &m.folder.join("bundles"))
                .with_context(|| format!("角色 {} 做不出来", hero.id))?;
        }
        for costume in &m.manifest.costumes {
            self.claim_number(m, "服装", costume.id)?;
            costume.gift.map(|gift| self.claim_number(m, "道具", gift)).transpose()?;
            self.costume(costume, &m.files, &m.folder.join("bundles"))
                .with_context(|| format!("服装 {} 做不出来", costume.id))?;
        }
        for gear in &m.manifest.gear {
            self.claim_number(m, "武器或圣痕", gear.id)?;
            self.gear(gear, &m.files).with_context(|| format!("装备 {} 做不出来", gear.id))?;
        }
        for item in &m.manifest.items {
            self.claim_number(m, "道具", item.id)?;
            self.item(item, &m.files).with_context(|| format!("道具 {} 做不出来", item.id))?;
        }
        if m.manifest.format >= 2 {
            // Format 2 strictly separates `assets/` (private mod art) from `overrides/` (vanilla replacements).
            for (name, file) in &m.files.override_pictures {
                self.claim(m, "图片", name);
                self.picture(name, file).with_context(|| format!("覆盖原版图片「{name}」不能用"))?;
            }
        } else {
            let mut own = m.manifest.icons();
            let shard_icons = m.manifest.shard_icons();
            let photos = crate::chat::pictures(&m.chats)?;
            own.extend(&photos);
            own.extend(m.posts.iter().map(|p| &p.picture));
            own.extend(m.stories.iter().flat_map(|s| s.lines.iter().map(|l| &l.stage.background)));
            for (name, file) in &m.files.override_pictures {
                self.claim(m, "图片", name);
                if (!own.contains(name) && !shard_icons.contains(name)) || self.is_picture(name) {
                    self.picture(name, file).with_context(|| format!("图片「{name}」不能用"))?;
                }
            }
        }
        for (name, file) in &m.files.override_sounds {
            self.claim(m, "声音", name);
            self.sound(name, file).with_context(|| format!("声音「{name}」不能用"))?;
        }
        for chat in &m.chats {
            self.claim_number(m, "聊天", chat.id)?;
        }
        for story in &m.stories {
            self.claim_number(m, "剧情", story.id)?;
        }
        self.stories(&m.stories, &m.files)?;
        self.chats(&m.chats, &m.files)?;
        self.posts(&m.posts, &m.files)?;
        for (name, rows) in &m.manifest.tables {
            for change in &rows.change {
                self.claim(m, "数据", &format!("{name} {}", json!(change.wanted)));
                let table = self.table(name)?;
                let found = table.matching(&change.wanted)?;
                ensure!(!found.is_empty(), "数据表 {name} 里没有 {}", json!(change.wanted));
                for row in found {
                    table.set(row, &change.set)?;
                }
            }
            for add in &rows.add {
                self.add_rows(name, &add.like, &add.set)?;
            }
        }
        for (key, text) in &m.manifest.texts {
            self.claim(m, "文字", key);
            self.texts.insert(key.clone(), text.clone());
        }
        for gear in &m.manifest.gear {
            self.tell_effects(gear.id).with_context(|| format!("装备 {} 的效果写错了", gear.id))?;
        }
        self.collect_pickups(m)?;
        self.unity(m)?;
        let step = "正在制作图片和服装";
        self.made
            .extend(jobs::run(std::mem::take(&mut self.jobs), last, &|done, all| tell(Progress { step, done, all }))?);
        Ok(())
    }

    /// Two mods can change the same: the later one wins, and the player is told.
    fn claim(&mut self, m: &Mod, what: &str, name: &str) {
        let owner = (m.id.clone(), m.manifest.name.clone());
        if let Some((_, other)) = self.claims.insert(format!("{what} {name}"), owner).filter(|o| o.0 != m.id) {
            let note = format!("{what}「{name}」和《{other}》重复，用的是这个 Mod 的");
            self.notes.entry(m.id.clone()).or_default().push(note);
        }
    }

    /// Two new things cannot have the same number, because saves know them by it.
    fn claim_number(&mut self, m: &Mod, what: &str, id: i32) -> Result<()> {
        let owner = (m.id.clone(), m.manifest.name.clone());
        if let Some((_, other)) = self.claims.insert(format!("{what} {id}"), owner) {
            anyhow::bail!("{what}的编号 {id} 已经被《{other}》用了，两个 Mod 不能一起开");
        }
        Ok(())
    }

    // ---- tables and texts ----

    fn has_table(&self, name: &str) -> bool {
        let key = format!("{TABLES}{name}.bytes");
        self.game.catalog.find(&key).first().is_some()
    }

    fn table_file(&self, name: &str) -> Result<(String, String)> {
        let key = format!("{TABLES}{name}.bytes");
        let place = *self.game.catalog.find(&key).first().with_context(|| format!("游戏没有数据表 {name}"))?;
        Ok((self.game.catalog.own_file(place).context("a table without file")?, self.game.catalog.id(place)))
    }

    fn table(&mut self, name: &str) -> Result<&mut Table> {
        if !self.tables.contains_key(name) {
            ensure!(!LANGUAGES.contains(&name), "文字请写在 texts 里");
            let (file, id) = self.table_file(name)?;
            let table = read_table(&self.game.read(&file)?, name, &id)?;
            table.check()?;
            self.tables.insert(name.to_string(), table);
        }
        Ok(self.tables.get_mut(name).expect("just added"))
    }

    fn add_rows(&mut self, name: &str, like: &Map<String, Json>, set: &Map<String, Json>) -> Result<()> {
        let table = self.table(name)?;
        let found = table.matching(like)?;
        ensure!(!found.is_empty(), "数据表 {name} 里没有 {}", json!(like));
        for row in found {
            table.rows.push(table.rows[row].clone());
            let new = table.rows.len() - 1;
            table.set(new, set)?;
            ensure!(!table.rows[..new].contains(&table.rows[new]), "数据表 {name} 新加的行和原来的一样");
        }
        Ok(())
    }

    /// Copies rows for something new, with the names of its own files and texts. Returns where the new ones are.
    fn copy_rows(
        &mut self,
        table: &str,
        like: &Map<String, Json>,
        set: &Map<String, Json>,
        copy: &Copy,
    ) -> Result<std::ops::Range<usize>> {
        let first = self.table(table)?.rows.len();
        if self.table(table)?.matching(like)?.is_empty() {
            return Ok(first..first);
        }
        self.add_rows(table, like, set)?;
        let rows = &mut self.table(table)?.rows;
        let new = first..rows.len();
        for row in &mut rows[first..] {
            copy.rename(row, table);
        }
        self.copy_texts(table, &copy.old, &copy.new)?;
        Ok(new)
    }

    /// The texts of a new thing are those of the one it is like, until the mod has others.
    fn copy_texts(&mut self, table: &str, old: &[i32], new: &[i32]) -> Result<()> {
        if self.keys.is_none() {
            let (file, asset) = self.table_file(LANGUAGES[0])?;
            let table = read_table(&self.game.read(&file)?, LANGUAGES[0], &asset)?;
            let mut keys = HashMap::<_, Vec<_>>::new();
            for (key, _) in table::texts(&table) {
                let number = |rest: &str| rest.split('.').find_map(|part| part.parse().ok());
                if let Some(place) = key.split_once('.').and_then(|(table, rest)| Some((table.into(), number(rest)?))) {
                    keys.entry(place).or_default().push(key.to_string());
                }
            }
            self.keys = Some(keys);
        }
        let known = old.first().and_then(|first| self.keys.as_ref()?.get(&(table.to_string(), *first)));
        for key in known.into_iter().flatten() {
            if let Some(new) = own_text(key, table, old, new) {
                self.copies.insert(new, key.clone());
            }
        }
        // The other one can be new too; chain through `key` so mod overrides on the base skin flow to its costumes.
        let more = self.copies.keys().filter_map(|key| Some((own_text(key, table, old, new)?, key.clone())));
        let more: Vec<_> = more.collect();
        self.copies.extend(more);
        let more = self.texts.iter().filter_map(|(key, text)| Some((own_text(key, table, old, new)?, text.clone())));
        let more: Vec<_> = more.collect();
        self.texts.extend(more);
        Ok(())
    }

    /// Something for the tables of the server.
    fn tell_server(&mut self, table: &str, value: Json) {
        fn merge(all: &mut Json, new: Json) {
            match (all, new) {
                (Json::Object(all), Json::Object(new)) => {
                    for (key, value) in new {
                        merge(all.entry(key).or_insert(Json::Null), value);
                    }
                }
                (Json::Array(all), Json::Array(new)) => all.extend(new),
                (all, new) => *all = new,
            }
        }
        merge(self.additions.entry(table.into()).or_insert(Json::Null), value);
    }

    // ---- pictures and sounds ----

    fn is_picture(&self, name: &str) -> bool {
        ["Texture2D", "Sprite"].iter().any(|class| self.game.find(name, class).is_some())
    }

    fn picture(&mut self, name: &str, file: &Path) -> Result<()> {
        if let Some(place) = self.game.find(name, "Texture2D") {
            let id = self.game.catalog.id(place);
            self.change(place)?.put_picture(&id, file)?;
        } else {
            ensure!(self.game.find(name, "Sprite").is_some(), "游戏里没有叫这个名字的图片");
            self.icon(name, file)?;
        }
        self.pictures.insert(name.to_string(), file.to_path_buf());
        Ok(())
    }

    fn sound(&mut self, name: &str, file: &Path) -> Result<()> {
        let place = self.game.find(name, "AudioClip").context("游戏里没有叫这个名字的声音")?;
        let id = self.game.catalog.id(place);
        self.change(place)?.put_sound(&id, file)
    }

    /// The file a thing is in, to be changed.
    fn change(&mut self, place: Place) -> Result<&mut Open> {
        let file = self.game.catalog.own_file(place).context("a thing without file")?;
        if !self.open.contains_key(&file) {
            self.open.insert(file.clone(), self.game.read(&file)?);
        }
        Ok(self.open.get_mut(&file).expect("just added"))
    }

    fn new_file(&mut self) -> PathBuf {
        self.count += 1;
        self.folder.join(format!("new{}.bundle", self.count))
    }

    /// A file of the game with one picture and nothing else, from which all icons are made.
    fn template(&mut self) -> Result<(String, Place, Place)> {
        if let Some(found) = &self.template {
            return Ok(found.clone());
        }
        let catalog = &self.game.catalog;
        let mut all = Vec::new();
        for key in catalog.keys().filter(|k| k.ends_with(".png")) {
            let of = |class: &str| catalog.find(key).iter().find(|p| catalog.class(**p) == class).copied();
            let (Some(texture), Some(sprite)) = (of("Texture2D"), of("Sprite")) else { continue };
            let (Some(file), [_]) = (catalog.own_file(sprite), catalog.files(sprite)) else { continue };
            if let Some(size) = self.game.path(&file).ok().and_then(|p| Some(p.metadata().ok()?.len())) {
                all.push((size, file, texture, sprite));
            }
        }
        all.sort();
        for (_, file, texture, sprite) in all.into_iter().take(TEMPLATES) {
            let Ok(open) = self.game.read(&file) else { continue };
            if open.things.of(TEXTURE).len() == 1 && open.things.of(SPRITE).len() == 1 {
                return Ok(self.template.insert((file, texture, sprite)).clone());
            }
        }
        anyhow::bail!("找不到可以用来做图标的游戏文件")
    }

    /// A picture that is asked for by its name and is not in a file of its own in the game.
    fn icon(&mut self, name: &str, file: &Path) -> Result<()> {
        self.own_picture(name, file, 1.0)?;
        self.pictures.insert(name.to_string(), file.to_path_buf());
        Ok(())
    }

    /// `size` says how much larger the picture gets, see `picture::wider`.
    fn own_picture(&mut self, name: &str, file: &Path, size: f32) -> Result<()> {
        let (template, _, sprite) = self.template()?;
        let (game, own, source) = (self.game, name.to_string(), file.to_path_buf());
        let folder = format!("{OWN}{name}/");
        let id = format!("{folder}{}", game.catalog.id(sprite));
        let from = format!("picture {template} {} {name} {size}", game.catalog.id(sprite));
        let make = move || {
            let mut picture = picture::read(&fs::read(source)?)?;
            if size != 1.0 {
                picture = picture::wider(&picture, size);
            }
            let mut open = game.read(&template)?;
            let texture = open.thing(&game.catalog.id(sprite), TEXTURE)?;
            picture::replace(&mut open.things, texture, &picture)?;
            for class in [TEXTURE, SPRITE] {
                for id in open.things.of(class) {
                    open.things.change(id, |t| {
                        t.field("m_Name")?.set_text(&own);
                        Ok(())
                    })?;
                }
            }
            let names = open.cabs().into_iter().map(|c| (c.clone(), new_cab(&c, &own))).collect();
            open.detach(&names, &folder)?;
            Ok(vec![open.write()?])
        };
        let path = self.new_file();
        let what = format!("图片「{}」不能用", file.file_stem().unwrap_or_default().to_string_lossy());
        let (files, to) = (vec![file.to_path_buf()], vec![path.clone()]);
        self.jobs.push(Job { what, from, files, to, make: Box::new(make) });
        let files = [self.writer.own_file(&path, game.catalog.files(sprite)[0])?];
        for key in [name.to_string(), format!("{ICON}{name}")] {
            self.writer.thing(&key, id.clone(), &files, sprite);
        }
        if name.starts_with(FACE) {
            self.faces.extend(files);
        }
        self.icons.insert(name.to_string());
        Ok(())
    }

    /// A changed copy of the thing `like` of the game, in a file of its own called `name`. The game asks for it by `key`.
    fn give_copy(&mut self, mut open: Open, key: &str, name: &str, like: Place) -> Result<()> {
        let inside = format!("{OWN}{name}/");
        let names = open.cabs().into_iter().map(|c| (c.clone(), new_cab(&c, name))).collect();
        open.detach(&names, &inside)?;
        let path = self.new_file();
        fs::write(&path, open.write()?)?;
        let catalog = &self.game.catalog;
        let mut files = vec![self.writer.own_file(&path, catalog.files(like)[0])?];
        for needed in catalog.files(like).iter().skip(1) {
            files.push(self.writer.game_file(*needed)?);
        }
        self.writer.thing(key, format!("{inside}{}", catalog.id(like)), &files, like);
        Ok(())
    }

    /// The icon of a new thing: a picture of the mod under a name of its own, or the name of one the game has.
    fn own_icon(&mut self, icon: &str, kind: &str, id: i32, files: &Files) -> Result<String> {
        if let Some(file) = files.assets.get(icon).filter(|_| self.format >= 2 || !self.is_picture(icon)) {
            let name = format!("HorizonWalkerPS_Icon_{kind}_{id}");
            self.icon(&name, file)?;
            return Ok(name);
        }
        // The faces of new costumes are not among the pictures of the game.
        let dir = if self.format >= 2 { "assets" } else { "pictures" };
        ensure!(
            self.is_picture(icon) || self.pictures.contains_key(icon),
            "没有图标「{icon}」：{dir} 文件夹和游戏里都没有"
        );
        Ok(icon.to_string())
    }

    // ---- new things ----

    fn borrowed(&self) -> Result<Borrowed> {
        let owner = |name: &str| {
            let place = self.game.find(name, "GameObject").with_context(|| format!("游戏里没有「{name}」"))?;
            let open = self.game.read(&self.game.catalog.own_file(place).context("a thing without file")?)?;
            let prefab = model::first_object(&open, &self.game.catalog.id(place))?;
            anyhow::Ok((open.things, prefab))
        };
        Borrowed::find(Borrowed::OWNERS.into_iter().map(owner).collect::<Result<_>>()?)
    }

    /// Everything the game has under names with the word `old` is there with `new` too, and with the files of the mod.
    fn copy_things(
        &mut self,
        old: &str,
        new: &str,
        entity_pictures: &BTreeMap<String, PathBuf>,
        entity_sounds: &BTreeMap<String, PathBuf>,
        look: Option<&Look>,
    ) -> Result<(Names, Own)> {
        let game = self.game;
        let catalog = &game.catalog;
        let keys = game.keys_with(old);
        let mut own = BTreeMap::new();
        for place in keys.iter().flat_map(|k| catalog.find(k)) {
            if let Some(file) = catalog.own_file(*place) {
                let is_sound = own.entry(file).or_insert(true);
                *is_sound &= catalog.class(*place) == "AudioClip";
            }
        }

        // The changed files, and then those that refer to them.
        let mut changed: BTreeMap<String, Open> = BTreeMap::new();
        let mut icons = BTreeMap::new();
        // The files with the prefabs of a model that brings its own materials.
        let mut dressed = HashSet::new();
        // The same for sounds.
        let mut sounding = HashSet::new();
        let sounds = look.and_then(|look| look.sounds.as_ref());
        let pictures = entity_pictures.iter().map(|f| (f, "Texture2D", "图片"));
        let other_sounds = entity_sounds.iter().filter(|f| !sounds.is_some_and(|s| s.has(f.0)));
        for ((name, file), class, what) in pictures.chain(other_sounds.map(|f| (f, "AudioClip", "声音"))) {
            ensure!(renamed(name, old, new).is_some(), "{what}「{name}」的名字里没有「{old}」");
            let Some(place) = game.find(name, class) else {
                ensure!(class == "Texture2D" && game.find(name, "Sprite").is_some(), "游戏里没有{what}「{name}」");
                icons.insert(name, file);
                continue;
            };
            let bundle = catalog.own_file(place).context("a thing without file")?;
            if !changed.contains_key(&bundle) {
                changed.insert(bundle.clone(), game.read(&bundle)?);
            }
            let open = changed.get_mut(&bundle).expect("just added");
            let id = catalog.id(place);
            let done = if class == "AudioClip" { open.put_sound(&id, file) } else { open.put_picture(&id, file) };
            done.with_context(|| format!("{what}「{name}」不能用"))?;
            if let Some(name) = renamed(name, old, new).filter(|_| class == "Texture2D") {
                open.name_picture(&id, &name)?;
                self.pictures.insert(name, file.clone());
            }
        }
        let has_motions = |look: &Look| {
            look.hero.moves.iter().any(Move::needs_model)
                || look.hero.gacha.as_ref().is_some_and(GachaCutscene::needs_model)
        };
        let mut own_model = look
            .and_then(|look| Some(look.model.as_ref()?.own_file(has_motions(look))))
            .transpose()?
            .flatten();
        if !changed.is_empty() || look.is_some() {
            let others = own.iter().filter(|(file, is_sound)| !**is_sound && !changed.contains_key(*file));
            let mut others = jobs::each(others.collect(), |(file, _)| Ok((file.clone(), game.read(file)?)))?;
            if let Some(look) = look {
                let mut all = std::mem::take(&mut changed);
                let mut touched: BTreeSet<String> = all.keys().cloned().collect();
                all.extend(others);
                if let Some(model) = &look.model {
                    touched.extend(model.move_like(&mut all, old, new)?);
                }
                for (at, name) in look.prefabs.iter().enumerate() {
                    let place = game.find(name, "GameObject").with_context(|| format!("游戏里没有「{name}」"))?;
                    let file = catalog.own_file(place).context("a thing without file")?;
                    let open = all.get(&file).with_context(|| format!("「{name}」不能换模型"))?;
                    let first = model::first_object(open, &catalog.id(place))?;
                    if let Some(model) = &look.model {
                        touched.extend(model.dress(&mut all, &file, first, first)?);
                    }
                    let hero = look.hero;
                    if let Some(sounds) = sounds.filter(|_| at == 0) {
                        moves::sound(&mut all.get_mut(&file).expect("just found").things, &hero.sounds, sounds)?;
                        sounding.insert(file.clone());
                        touched.insert(file.clone());
                    }
                    if at == 0 && !hero.moves.is_empty() {
                        let borrowed = (hero.has_hidden_effect() || hero.moves.iter().any(Borrowed::is_needed))
                            .then(|| self.borrowed());
                        let things = &mut all.get_mut(&file).expect("just found").things;
                        let borrowed = borrowed.transpose()?;
                        moves::arrange(things, first, hero, look.model.as_ref(), sounds, borrowed.as_ref())?;
                        touched.insert(file.clone());
                    }
                    if at == 0 {
                        if let Some(gacha) = &hero.gacha {
                            let things = &mut all.get_mut(&file).expect("just found").things;
                            moves::gacha(things, first, gacha, look.model.as_ref(), sounds)?;
                            touched.insert(file.clone());
                        }
                    }
                    if let Some(name) = renamed(name, old, new) {
                        model::call(all.get_mut(&file).expect("just found"), first, &name)?;
                        touched.insert(file.clone());
                    }
                    if !hero.views.is_empty() {
                        views::turn(all.get_mut(&file).expect("just found"), &hero.views)?;
                        touched.insert(file.clone());
                    }
                    dressed.insert(file);
                }
                let secret_face_mats = match (&look.model, &mut own_model) {
                    (Some(model), Some(own)) if !look.secret_prefabs.is_empty() => model.secret_face_materials(own)?,
                    _ => HashMap::new(),
                };
                if let (Some(model), Some(own)) = (&look.model, &mut own_model) {
                    model.tune_lobby_skin_materials(own)?;
                }
                for name in &look.secret_prefabs {
                    let place = game.find(name, "GameObject").with_context(|| format!("游戏里没有「{name}」"))?;
                    let file = catalog.own_file(place).context("a thing without file")?;
                    let open = all.get(&file).with_context(|| format!("「{name}」不能换秘密房间模型"))?;
                    let first = model::first_object(open, &catalog.id(place))?;
                    if let Some(model) = &look.model {
                        touched.extend(model.dress_head(&mut all, &file, first, first, &secret_face_mats)?);
                    }
                    if let Some(name) = renamed(name, old, new) {
                        model::call(all.get_mut(&file).expect("just found"), first, &name)?;
                        touched.insert(file.clone());
                    }
                    dressed.insert(file);
                }
                if let Some(sounds) = sounds.filter(|_| !look.hero.voices.is_empty()) {
                    for place in keys.iter().flat_map(|k| catalog.find(k)) {
                        if !catalog.class(*place).ends_with(voices::VOICES) {
                            continue;
                        }
                        let file = catalog.own_file(*place).context("a thing without file")?;
                        let open = all.get_mut(&file).context("a voice without file")?;
                        let voice = open.thing(&catalog.id(*place), SCRIPT)?;
                        open.things.change(voice, |voice| sounds.say(voice, &look.hero.voices))?;
                        touched.insert(file);
                    }
                }
                for place in keys.iter().flat_map(|k| catalog.find(k)) {
                    if look.hero.lobby.is_empty() || !catalog.class(*place).ends_with(lobby::REACTIONS) {
                        continue;
                    }
                    let mut used_model = false;
                    let mut find = |name: &str| {
                        if let Some(place) = crate::slots::template_motion_candidates(name, old, new)
                            .into_iter()
                            .find_map(|cand| game.find(&cand, "AnimationClip"))
                        {
                            let file = catalog.own_file(place).context("an animation without file")?;
                            let read = if all.contains_key(&file) { None } else { Some(game.read(&file)?) };
                            let open = read.as_ref().or_else(|| all.get(&file)).expect("one of the two");
                            let cab = open.cabs().into_iter().next().context("a file without name")?;
                            return anyhow::Ok((doubles::archive(&cab)?, open.thing(&catalog.id(place), MOTION)?));
                        }
                        if let Some(model) = &look.model {
                            if let Ok((id, _)) = model.motion(name) {
                                used_model = true;
                                return Ok((model.archive().to_string(), id));
                            }
                        }
                        anyhow::bail!("游戏里没有它");
                    };
                    let file = catalog.own_file(*place).context("a thing without file")?;
                    let id = all.get(&file).context("a lobby without file")?.thing(&catalog.id(*place), SCRIPT)?;
                    let names = look.hero.lobby.values().flat_map(|r| [&r.motion, &r.face]).flatten();
                    let clips = names
                        .map(|name| {
                            Ok((name.as_str(), find(name).with_context(|| format!("lobby 不能用动作「{name}」"))?))
                        })
                        .collect::<Result<_>>()?;
                    let things = &mut all.get_mut(&file).expect("just found").things;
                    lobby::react(things, id, &look.hero.lobby, &clips)?;
                    if used_model {
                        dressed.insert(file.clone());
                    }
                    touched.insert(file);
                }
                (changed, others) = {
                    let (new, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|(file, _)| touched.contains(file));
                    (new.into_iter().collect(), rest)
                };
            }
            loop {
                let cabs: HashSet<Vec<u8>> = changed.values().flat_map(Open::cabs).collect();
                let (more, rest): (Vec<_>, Vec<_>) = others.into_iter().partition(|(_, o)| o.refers_to(&cabs));
                others = rest;
                if more.is_empty() {
                    break;
                }
                changed.extend(more);
            }
        }

        if let Some(open) = own_model {
            changed.insert(MODEL.into(), open);
        }
        if let Some(sounds) = sounds {
            changed.insert(SOUNDS.into(), sounds.own_file()?);
        }

        preload::complete(changed.values_mut())?;
        let folder = format!("{OWN}{new}/");
        let cabs = changed.values().flat_map(Open::cabs).map(|c| (c.clone(), new_cab(&c, new))).collect();
        let mut links = Vec::new();
        for (file, open) in &changed {
            let cabs = open.cabs().into_iter().collect();
            let users = changed.iter().filter(|(user, open)| *user != file && open.refers_to(&cabs));
            links.extend(users.map(|(user, _)| (user.clone(), file.clone())));
        }
        let changed = changed.into_iter().map(|(file, open)| (file, open, self.new_file())).collect();
        let paths = jobs::each(changed, |(file, mut open, path)| {
            open.detach(&cabs, &folder)?;
            fs::write(&path, open.write()?)?;
            Ok((file, path))
        });
        let mut paths: HashMap<_, _> = paths?.into_iter().collect();
        let sounds_file = paths.remove(SOUNDS);
        let model = paths.remove(MODEL);
        let more = [(model.clone(), dressed), (sounds_file.clone(), sounding)];
        let own = Own {
            files: paths.into_iter().map(|(name, path)| (name, (path, folder.clone()))).collect(),
            more: more.into_iter().filter_map(|(file, users)| Some((file?, users))).collect(),
            links,
            model,
        };
        let mut done = HashSet::new();
        for (name, file) in icons {
            let name = renamed(name, old, new).expect("checked above");
            self.icon(&name, file)?;
            done.insert(name);
        }
        let names = self.list(old, new, &own, done)?;
        if let (Some(sounds), Some(path)) = (sounds, &sounds_file) {
            let file = self.writer.own_file(path, catalog.files(sounds.like)[0])?;
            for (key, name) in sounds.keys() {
                self.writer.thing(key, format!("{folder}{name}"), &[file], sounds.like);
            }
        }
        Ok((names, own))
    }

    /// Everything under names with the word `old` can be found with `new` too, but for the keys in `done`.
    fn list(&mut self, old: &str, new: &str, own: &Own, mut done: HashSet<String>) -> Result<Names> {
        let catalog = &self.game.catalog;
        for key in self.game.keys_with(old).iter() {
            let new_key = renamed(key, old, new).expect("it has the word");
            // The folder has only the name of the hero, and a new one has another.
            let of_hero = old.rsplit_once('_').zip(new.rsplit_once('_'));
            let new_key = of_hero.and_then(|(old, new)| renamed(&new_key, old.0, new.0)).unwrap_or(new_key);
            if done.contains(&new_key) {
                continue;
            }
            for place in catalog.find(key) {
                let mut id = catalog.id(*place);
                if let Some((_, folder)) = catalog.own_file(*place).and_then(|f| own.files.get(&f)) {
                    id.insert_str(0, folder);
                }
                let files = self.files(catalog.files(*place), own)?;
                self.writer.thing(&new_key, id.clone(), &files, *place);
                if catalog.class(*place) == "Sprite" && !new_key.contains('/') {
                    self.writer.thing(&format!("{ICON}{new_key}"), id, &files, *place);
                    self.icons.insert(new_key.clone());
                }
            }
            done.insert(new_key);
        }
        let of_paths: Vec<String> = done
            .iter()
            .filter_map(|key| key.rsplit_once('/')?.1.rsplit_once('.').map(|(name, _)| name.to_string()))
            .collect();
        done.extend(of_paths);
        Ok(Names { old: old.into(), new: new.into(), all: done })
    }

    fn files(&mut self, places: &[Place], own: &Own) -> Result<Vec<File>> {
        let name = |place: &Place| self.game.catalog.file_name(*place);
        let one = |place: &Place| match name(place).and_then(|name| own.files.get(&name)) {
            Some((path, _)) => self.writer.own_file(path, *place),
            None => self.writer.game_file(*place),
        };
        let mut files = places.iter().map(one).collect::<Result<Vec<_>>>()?;
        for (more, users) in &own.more {
            if let Some(like) = places.iter().find(|f| name(f).is_some_and(|name| users.contains(&name))) {
                files.push(self.writer.own_file(more, *like)?);
            }
        }
        Ok(files)
    }

    /// Files somebody made with Unity, or changed from one of the game.
    fn unity(&mut self, m: &Mod) -> Result<()> {
        let mut opened = Vec::new();
        for (file, things) in &m.manifest.bundles {
            let open =
                fs::read(m.folder.join("bundles").join(file)).map_err(Into::into).and_then(|data| Open::read(&data));
            opened.push((file, things, open.with_context(|| format!("文件「{file}」不能用"))?));
        }
        // Unity names the inside after the file, so two mods can have the same, and the game refuses the second.
        let cabs: Vec<HashSet<Vec<u8>>> = opened.iter().map(|(_, _, open)| open.cabs().into_iter().collect()).collect();
        let names = cabs.iter().flatten().map(|c| (c.clone(), new_cab(c, &m.id))).collect();
        let needs: Vec<Vec<usize>> = opened
            .iter()
            .enumerate()
            .map(|(i, (_, _, open))| (0..cabs.len()).filter(|j| *j != i && open.refers_to(&cabs[*j])).collect())
            .collect();

        let (mut paths, mut found, mut motions) = (Vec::new(), Vec::new(), Vec::new());
        for (i, (file, things, mut open)) in opened.into_iter().enumerate() {
            // In files of the usual tools of Unity the engine searches for small letters only.
            let folder = format!("{OWN}{}/{file}/", m.id).to_ascii_lowercase();
            for (key, name) in things {
                self.claim(m, "内容", key);
                let own = CLASSES.iter().find_map(|c| Some((open.named(name, c.0).ok()?.1, c.1)));
                let (own, class) =
                    own.with_context(|| format!("文件「{file}」里没有「{name}」，或者是不支持的种类"))?;
                match self.game.find(key, class).filter(|_| class == "AnimationClip") {
                    Some(original) => motions.push((original, open.things.get(open.thing(name, MOTION)?)?)),
                    None => found.push((i, key, format!("{folder}{own}"), class)),
                }
            }
            open.detach(&names, &folder)?;
            let path = self.new_file();
            fs::write(&path, open.write()?)?;
            paths.push(path);
        }
        // Models hold their motions themselves and do not ask for them by name.
        for (original, mut motion) in motions {
            let id = self.game.catalog.id(original);
            let open = self.change(original)?;
            let thing = open.thing(&id, MOTION)?;
            *motion.field("m_Name")? = open.things.get(thing)?.field("m_Name")?.clone();
            open.things.set(thing, &motion).context("动作要用 Unity 2022.3 制作")?;
        }
        for (i, key, id, class) in found {
            let any = *self.game.classes.get(class).context("the game has nothing of this class")?;
            let mut all = vec![i];
            let mut at = 0;
            while let Some(one) = all.get(at) {
                let more: Vec<usize> = needs[*one].iter().filter(|n| !all.contains(n)).copied().collect();
                all.extend(more);
                at += 1;
            }
            let like = self.game.catalog.files(any)[0];
            let mut files = all.iter().map(|i| self.writer.own_file(&paths[*i], like)).collect::<Result<Vec<_>>>()?;
            // One changed from the original still needs what that needs, such as shaders.
            if let Some(original) = self.game.find(key, class) {
                files.extend(self.files(self.game.catalog.files(original), &Own::default())?);
            }
            self.writer.thing(key, id, &files, any);
        }
        Ok(())
    }

    // ---- the result ----

    fn finish(mut self) -> Result<Built> {
        self.build_pickups()?;
        let tables = std::mem::take(&mut self.tables);
        for (name, table) in tables {
            let (file, id) = self.table_file(&name)?;
            self.put_table(&file, &id, &table)?;
        }
        if !self.texts.is_empty() || !self.copies.is_empty() {
            let langs: Vec<_> = LANGUAGES.into_iter().filter(|l| self.has_table(l)).collect();
            ensure!(!langs.is_empty(), "游戏没有语言数据表");
            let done = jobs::each(langs, |language| self.language(language))?;
            self.open.extend(done);
        }
        let mut lines = String::new();
        let folder = self.folder;
        let open = std::mem::take(&mut self.open).into_iter().collect();
        lines.extend(jobs::each(open, |(name, mut open)| {
            let path = folder.join(&name);
            fs::write(&path, open.write()?)?;
            Ok(format!("file\t{name}\t{}\n", path.display()))
        })?);
        self.list_photos();
        if !self.writer.is_empty() {
            let path = self.folder.join("catalog.json");
            fs::write(&path, self.writer.write()?)?;
            lines += &format!("catalog\t{}\n", path.display());
        }
        for icon in &self.icons {
            lines += &format!("icon\t{icon}\n");
        }
        Ok(Built {
            lines,
            additions: self.additions,
            problems: BTreeMap::new(),
            notes: self.notes,
            pictures: self.pictures,
        })
    }

    fn put_table(&mut self, file: &str, id: &str, table: &Table) -> Result<()> {
        if !self.open.contains_key(file) {
            self.open.insert(file.to_string(), self.game.read(file)?);
        }
        write_table(self.open.get_mut(file).expect("just added"), id, table)
    }

    fn language(&self, language: &str) -> Result<(String, Open)> {
        let (file, id) = self.table_file(language)?;
        let mut open = self.game.read(&file)?;
        let mut table = read_table(&open, language, &id)?;
        let old: HashMap<&str, &str> = table::texts(&table).collect();
        let copies: Vec<(String, String)> = self
            .copies
            .keys()
            .filter_map(|key| Some((key.clone(), resolve_copy(key, &self.copies, &self.texts, &old, language)?)))
            .collect();
        let copies = copies.iter().map(|(key, text)| (key.as_str(), text.as_str()));
        let texts = self.texts.iter().map(|(key, text)| (key.as_str(), text.of(language)));
        table::set_texts(&mut table, copies.chain(texts))?;
        write_table(&mut open, &id, &table)?;
        Ok((file, open))
    }
}

/// What a file made with Unity can have: the number of the class and its name.
const CLASSES: [(i32, &str); 8] = [
    (1, "GameObject"),
    (SPRITE, "Sprite"),
    (TEXTURE, "Texture2D"),
    (21, "Material"),
    (43, "Mesh"),
    (MOTION, "AnimationClip"),
    (SOUND, "AudioClip"),
    (TEXT, "TextAsset"),
];

fn read_table(open: &Open, name: &str, id: &str) -> Result<Table> {
    match open.things.get(open.thing(id, TEXT)?)?.field("m_Script")? {
        Value::Bytes(data) => Table::read(name, data),
        _ => anyhow::bail!("the table {name} cannot be read"),
    }
}

fn write_table(open: &mut Open, id: &str, table: &Table) -> Result<()> {
    let (thing, data) = (open.thing(id, TEXT)?, table.write()?);
    open.things.change(thing, |t| {
        *t.field("m_Script")? = Value::Bytes(data);
        Ok(())
    })
}

fn one(column: &str, value: Json) -> Map<String, Json> {
    Map::from_iter([(column.to_string(), value)])
}

/// Resolves a copied localization key through any intermediate mod keys (`costume -> base skin -> vanilla`),
/// preferring explicit mod `texts` on intermediate keys over the original game table.
fn resolve_copy(
    key: &str,
    copies: &BTreeMap<String, String>,
    texts: &BTreeMap<String, Text>,
    old: &HashMap<&str, &str>,
    language: &str,
) -> Option<String> {
    let mut current = copies.get(key)?.as_str();
    for _ in 0..8 {
        if let Some(text) = texts.get(current) {
            return Some(text.of(language).to_string());
        }
        match copies.get(current) {
            Some(next) if next != current => current = next.as_str(),
            _ => return old.get(current).map(|s| (*s).to_string()),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_words_are_renamed() {
        let to = |text: &str| renamed(text, "Bella_N01", "Bella_S60008");
        assert_eq!(to("Bella_N01_Body").as_deref(), Some("Bella_S60008_Body"));
        assert_eq!(to("a/Bella_N01/x_Bella_N01.png").as_deref(), Some("a/Bella_S60008/x_Bella_S60008.png"));
        assert_eq!((to("LunaBella_N01"), to("Bella_N011"), to("Bella")), (None, None, None));
    }

    #[test]
    fn chained_copy_texts_prefer_base_skin_overrides() {
        let copies = BTreeMap::from([
            ("BodyTouch1227.EnterReactions.Text.60100.20.0".into(), "BodyTouch1227.EnterReactions.Text.21.20.0".into()),
            ("BodyTouch1227.EnterReactions.Text.60104.20.0".into(), "BodyTouch1227.EnterReactions.Text.60100.20.0".into()),
            ("Achievement.AchievementUIName.96.1".into(), "ReplayLove.ReplayEvent.EventUIName.9916.1.1".into()),
        ]);
        let texts = BTreeMap::from([
            ("BodyTouch1227.EnterReactions.Text.60100.20.0".into(), Text::All("Asagi lounge".into())),
            ("ReplayLove.ReplayEvent.EventUIName.9916.1.1".into(), Text::All("异界而来的最强对魔忍".into())),
        ]);
        let old = HashMap::from([("BodyTouch1227.EnterReactions.Text.21.20.0", "Pantheri lounge")]);
        assert_eq!(
            resolve_copy("BodyTouch1227.EnterReactions.Text.60104.20.0", &copies, &texts, &old, LANGUAGES[0]).as_deref(),
            Some("Asagi lounge")
        );
        assert_eq!(
            resolve_copy("Achievement.AchievementUIName.96.1", &copies, &texts, &old, LANGUAGES[0]).as_deref(),
            Some("异界而来的最强对魔忍")
        );
        assert_eq!(
            resolve_copy("BodyTouch1227.EnterReactions.Text.60100.20.0", &copies, &BTreeMap::new(), &old, LANGUAGES[0])
                .as_deref(),
            Some("Pantheri lounge")
        );
    }
}

//! Stories of the friendship: lines of a table, and a file of the game that says what is seen with each of them.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value as Json};
use xxhash_rust::xxh3::xxh3_128;

use super::talk::object;
use super::{one, Work};
use crate::manifest::{Files, Text};
use crate::story::{Color, Line, Story, Voice, Way};
use crate::things::SCRIPT;
use crate::value::Value;

/// The numbers of the game end before.
const GROUPS: i32 = 80_000_000;
/// The game looks for `DialogueGroup_<group>`. This one is small, and nothing happens in it.
const DIRECTOR: &str = "DialogueGroup_";
const LIKE: i32 = 2_003_400;
const LIKE_LINE: &str = "2003400001";
/// Who speaks without a face of its own.
const NOBODY: &str = "UI_Icon_Mystery_N01";
/// `FriendshipEventFlowType`
const CHAT: i32 = 1;
const DIALOGUE: i32 = 4;
/// `DialogueFadeEffect`
const FADE_IN: i64 = 1;
const FADE_OUT: i64 = 2;
/// The places in the names of columns, from left to right.
const PLACES: [&str; 9] = [
    "LeftOuterSide",
    "LeftOuter",
    "Left",
    "LeftInner",
    "Center",
    "RightInner",
    "Right",
    "RightOuter",
    "RightOuterSide",
];
/// Seconds of a walk into or out of the picture, how far the hero is turned then, and seconds of the animation of
/// walking. The game has these numbers most of the time.
const WALK_TIME: f32 = 1.2;
const WALK_TURN: f32 = 30.0;
const STEPS_TIME: f32 = 1.0;
/// `DialogueEffect`
const SOUND: i64 = 1;
const SHAKE_TIME: f32 = 1.0;
/// The mouth moves so many times for a line: some, and one for each sign.
const MOUTH: std::ops::RangeInclusive<i64> = 6..=35;
/// The word for a red face, which goes with any other face.
const BLUSH: &str = "blush";
const FOREVER: i64 = i32::MAX as i64;
/// The game shows only the middle of a background, 64 of 100. With so much more around it, a picture is seen whole.
const SHOWN: f32 = 1.52;
/// The files of the game have this after some names, where nobody sees it.
const HIDDEN: char = '\u{200b}';

/// A hero in stories.
struct Actor {
    /// Only new ones; the names of the others are in the texts of the game.
    name: Option<Text>,
    icon: String,
    model: String,
    rest: String,
    /// Locomotion state (`*_StateEmotion_Base`) with the Walk/Run BlendTree, required for walk-in/walk-out cues.
    walk: Option<String>,
    /// The first word of its faces and of its gestures.
    face: String,
    gesture: String,
}

pub(super) fn group(story: i32) -> i32 {
    GROUPS + story
}

/// What comes after a chat before its reward: optional dialogue story followed by optional in-event epilogue chat.
pub(super) fn flows(story: Option<i32>, epilogue: Option<i32>) -> Json {
    let none = json!({"FriendshipEventFlowType": 0, "EventContentID": "0"});
    let mut list = Vec::with_capacity(5);
    if let Some(story) = story {
        list.push(json!({"FriendshipEventFlowType": DIALOGUE, "EventContentID": group(story).to_string()}));
    }
    if let Some(epilogue) = epilogue {
        list.push(json!({"FriendshipEventFlowType": CHAT, "EventContentID": epilogue.to_string()}));
    }
    list.resize(5, none);
    Json::Array(list)
}

fn line_id(story: i32, line: usize) -> String {
    match line {
        0 => "0".into(),
        line => format!("{}{line:03}", group(story)),
    }
}

impl Work<'_> {
    pub(super) fn stories(&mut self, stories: &[Story], files: &Files) -> Result<()> {
        if stories.is_empty() {
            return Ok(());
        }
        let songs = self.songs()?;
        for story in stories {
            self.story(story, files, &songs).with_context(|| format!("剧情 {} 做不出来", story.id))?;
        }
        Ok(())
    }

    fn story(&mut self, story: &Story, files: &Files, songs: &BTreeSet<String>) -> Result<()> {
        let mut actors = BTreeMap::new();
        for line in &story.lines {
            let speaker = if let Voice::Hero(hero) = line.voice { Some(hero) } else { None };
            for hero in line.stage.places.keys().copied().chain(speaker) {
                if let std::collections::btree_map::Entry::Vacant(free) = actors.entry(hero) {
                    free.insert(self.actor(hero)?);
                }
            }
        }
        let taken = self.table("Dialogue")?.matching(&one("DialogueGroup", json!(group(story.id))))?;
        ensure!(taken.is_empty(), "编号 {} 已经有剧情", story.id);
        for (i, line) in story.lines.iter().enumerate() {
            self.words(story.id, i + 1, line, &actors)?;
        }
        self.director(story, files, songs, &actors)
    }

    fn actor(&mut self, hero: i32) -> Result<Actor> {
        let table = self.table("CharSkin")?;
        let wanted = object(json!({"HeroSkinEquipID": hero, "CharSkinNumbers": super::hero::FIRST_LOOK}));
        let row = *table.matching(&wanted)?.first().with_context(|| format!("没有编号 {hero} 的护卫"))?;
        let names = table.cell(row, "SkinPrefabLoads")?.as_array().context("an unknown row")?;
        let name = |at: usize| Some(names.get(at)?.as_str()?.to_string());
        let (model, icon) = name(1).zip(name(2)).context("an unknown row")?;
        let look = model.strip_prefix("Model_Hero_").context("a model with an unknown name")?.to_string();
        let word = look.rsplit_once('_').map_or(look.as_str(), |(word, _)| word).to_string();
        let (rest, walk, class) = (format!("{look}_StateEmotion_Idle"), format!("{look}_StateEmotion_Base"), "CharacterState");
        Ok(Actor {
            name: self.heroes.get(&hero).cloned(),
            icon,
            model: self.handle(&model, "GameObject")?.with_context(|| format!("护卫 {hero} 没有模型"))?,
            rest: self.handle(&rest, class)?.with_context(|| format!("护卫 {hero} 没有站立动作"))?,
            walk: self.handle(&walk, class)?,
            face: format!("{word}_Emotion_Facial_"),
            gesture: format!("{look}_Emotion_Gesture_"),
        })
    }

    /// The game asks for things in stories only by names that look like the numbers of Unity, so this makes one.
    fn handle(&mut self, name: &str, class: &str) -> Result<Option<String>> {
        let handle = format!("{:032x}", xxh3_128(format!("story {class} {name}").as_bytes()));
        if self.writer.also(&handle, name, class) {
            return Ok(Some(handle));
        }
        let Some(place) = self.game.find(name, class) else { return Ok(None) };
        let catalog = &self.game.catalog;
        let files = catalog.files(place).iter().map(|f| self.writer.game_file(*f)).collect::<Result<Vec<_>>>()?;
        self.writer.thing(&handle, catalog.id(place), &files, place);
        Ok(Some(handle))
    }

    /// What there is with this first word, for somebody who wrote another name.
    fn acts(&self, word: &str) -> String {
        let known = self.game.catalog.keys().chain(self.writer.keys());
        let all: BTreeSet<&str> = known.filter_map(|key| key.strip_prefix(word)).collect();
        all.into_iter().collect::<Vec<_>>().join("、")
    }

    /// The names of all music and sounds that a story can play. Another name would stop it.
    fn songs(&self) -> Result<BTreeSet<String>> {
        let place = *self.game.classes.get("SoundPresetData").context("游戏里没有音乐名单")?;
        let open = self.game.read(&self.game.catalog.own_file(place).context("a list without file")?)?;
        let mut all = BTreeSet::new();
        for id in open.things.of(SCRIPT) {
            let mut list = open.things.get(id)?;
            for song in list.field("SoundReferenceDatas").and_then(Value::list).into_iter().flatten() {
                all.extend(song.get("Key").and_then(Value::text).map(str::to_string));
            }
        }
        Ok(all)
    }

    /// The name under which the game finds this picture.
    fn background(&mut self, name: &str, files: &Files) -> Result<String> {
        if let Some(file) = files.assets.get(name).filter(|_| self.format >= 2 || !self.is_picture(name)) {
            let own = format!("HorizonWalkerPS_Story_{name}");
            if !self.icons.contains(&own) {
                self.own_picture(&own, file, SHOWN)?;
            }
            return Ok(own);
        }
        let names = [name.to_string(), format!("{name}{HIDDEN}")];
        let found = names.into_iter().find(|name| self.game.find(name, "Sprite").is_some());
        let dir = if self.format >= 2 { "assets" } else { "pictures" };
        found.with_context(|| format!("没有背景「{name}」：{dir} 文件夹和游戏里都没有"))
    }

    /// A line in the table.
    fn words(&mut self, story: i32, number: usize, line: &Line, actors: &BTreeMap<i32, Actor>) -> Result<()> {
        let id = line_id(story, number);
        let hero = if let Voice::Hero(hero) = &line.voice { Some((*hero, &actors[hero])) } else { None };
        let key = |what: &str| format!("Dialogue.{what}.{id}");
        let answer = |n: usize| {
            let to = line.answers.get(n).map_or(0, |a| a.1);
            let text = key("DialogueChoices.DescriptionText");
            json!({"descriptionText": format!("{text}.{n}"), "NextDialogueID": line_id(story, to), "Icon": "UI_Dialog_Select_Icon_Talk"})
        };
        // With answers the first one is also what comes when the player skips.
        let next = line.answers.first().map_or(line.next, |a| a.1);
        let set = object(json!({
            "DialogueID": id, "DialogueGroup": group(story), "DialogueNameTagIcon": hero.map_or(NOBODY, |h| &h.1.icon),
            "NextTextIDWithoutChoice": line_id(story, next), "dialogueChoices": (0..5).map(answer).collect::<Vec<_>>(),
            "DialogEnd": next == 0,
        }));
        self.add_rows("Dialogue", &one("DialogueID", json!(LIKE_LINE)), &set)?;
        self.texts.insert(key("DialogueTextDescription"), Text::All(line.text.clone()));
        for (n, (text, _)) in line.answers.iter().enumerate() {
            self.texts.insert(format!("{}.{n}", key("DialogueChoices.DescriptionText")), Text::All(text.clone()));
        }
        let name = match (&line.voice, hero) {
            (Voice::Unseen(name), _) => Some(Text::All(name.clone())),
            (_, Some((_, actor))) => actor.name.clone(),
            _ => None,
        };
        if let Some(name) = name {
            self.texts.insert(key("DialogueNameTagSpeaker"), name);
        } else if let Some((hero, _)) = hero {
            self.copies.insert(key("DialogueNameTagSpeaker"), format!("Hero.HeroName.{hero}"));
        }
        Ok(())
    }

    /// The file that says what is seen.
    fn director(
        &mut self,
        story: &Story,
        files: &Files,
        songs: &BTreeSet<String>,
        actors: &BTreeMap<i32, Actor>,
    ) -> Result<()> {
        let like = self.game.find(&format!("{DIRECTOR}{LIKE}"), "DialogueDirector").context("找不到剧情的模板")?;
        let mut open = self.game.read(&self.game.catalog.own_file(like).context("a story without file")?)?;
        let script = open.thing(&self.game.catalog.id(like), SCRIPT)?;
        let mut director = open.things.get(script)?;
        let empty = director.field("DialogueItems")?.list()?.first().context("the template is empty")?.clone();
        let mut items = Vec::new();
        let mut before: Option<&Line> = None;
        for line in &story.lines {
            let mut item = empty.clone();
            let background = self.background(&line.stage.background, files)?;
            item.field("DialogueBackGroundImage")?.set_text(&background);
            if before.is_none_or(|b| b.stage.background != line.stage.background) {
                item.field("StartDialogueFadeEffect")?.set_whole(FADE_IN)?;
            }
            if line.next == 0 && line.answers.is_empty() {
                item.field("EndDialogueFadeEffect")?.set_whole(FADE_OUT)?;
            }
            match line.music.as_deref() {
                None => {}
                Some("") => item.field("BgmMute")?.set_whole(1)?,
                Some(song) => {
                    ensure!(songs.contains(song), "游戏里没有音乐「{song}」");
                    item.field("DialogueBgm")?.set_text(song);
                }
            }
            if let Some((color, time)) = line.cues.opens {
                fade(&mut item, "Start", FADE_IN, color, ("DialogueOverEffectFadeInTime", time))?;
            }
            if let Some((color, time)) = line.cues.closes {
                fade(&mut item, "End", FADE_OUT, color, ("DialogueOverEffectFadeOutTime", time))?;
            }
            if let Some(shake) = line.cues.shake {
                item.field("IsShake")?.set_whole(1)?;
                item.field("ShakeDuration")?.set_float(SHAKE_TIME)?;
                item.field("ShakeAmount")?.set_float(shake)?;
            }
            if let Some(sound) = &line.cues.sound {
                ensure!(songs.contains(sound), "游戏里没有声音「{sound}」");
                item.field("DialogueEffect")?.set_whole(SOUND)?;
                item.field("DialogueEffectValue")?.set_text(sound);
            }
            for (ways, moment, first) in [(&line.cues.goes, "Over", 3), (&line.cues.comes, "Entry", 12)] {
                for (hero, way) in ways {
                    if let Some(place) = line.stage.places.get(hero) {
                        walk(&mut item, *place, moment, first, *way)?;
                    }
                }
            }
            for (hero, place) in &line.stage.places {
                let actor = &actors[hero];
                let is_walking = line
                    .cues
                    .comes
                    .iter()
                    .chain(&line.cues.goes)
                    .any(|(who, way)| who == hero && *way != Way::Fade);
                let base_emotion = if is_walking { actor.walk.as_deref().unwrap_or(&actor.rest) } else { &actor.rest };
                refer(&mut item, "AssetReferencesModelPrefab", *place, &actor.model)?;
                refer(&mut item, "AssetReferencesBaseEmotion", *place, base_emotion)?;
                let speaks = line.voice == Voice::Hero(*hero);
                let acts = if speaks { &line.acts[..] } else { &[] };
                let kept = line.stage.acts.get(hero).map_or(&[][..], Vec::as_slice);
                self.act(&mut item, *place, actor, (acts, kept), speaks.then_some(&line.text))?;
            }
            items.push(item);
            before = Some(line);
        }
        *director.field("DialogueItems")? = Value::List(items);
        let name = format!("{DIRECTOR}{}", group(story.id));
        director.field("m_Name")?.set_text(&name);
        open.things.set(script, &director)?;
        self.give_copy(open, &name, &name, like)
    }

    /// The motions of one hero during a line.
    fn act(
        &mut self,
        item: &mut Value,
        place: usize,
        actor: &Actor,
        (acts, kept): (&[String], &[String]),
        says: Option<&String>,
    ) -> Result<()> {
        let (mut face, mut gesture) = (None, None);
        for act in acts.iter().filter(|act| *act != BLUSH) {
            // The same name can be a face and a gesture.
            if face.is_none() {
                face = self.face(actor, act)?;
                if face.is_some() {
                    continue;
                }
            }
            let found = self.handle(&format!("{}{act}", actor.gesture), "AnimationClip")?;
            let found = found.with_context(|| {
                let (faces, gestures) = (self.acts(&actor.face), self.acts(&actor.gesture));
                format!("没有叫「{act}」的表情或动作。表情有：{faces}。动作有：{gestures}")
            })?;
            ensure!(gesture.replace(found).is_none(), "一句话最多一个表情和一个动作：{act}");
        }
        for act in kept.iter().filter(|act| *act != BLUSH) {
            if face.is_none() {
                face = self.face(actor, act)?;
            }
        }
        let mouth = match says {
            Some(_) => self.handle(&format!("{}Talking", actor.face), "AnimationClip")?,
            None => None,
        };
        let motion = item.field("DialogueMotionInfo")?.list()?.get_mut(place).context("a place that is not there")?;
        let mut set = |name: &str, handle: Option<String>| match handle {
            Some(handle) => {
                motion.field(name)?.field("m_AssetGUID")?.set_text(&handle);
                anyhow::Ok(true)
            }
            None => Ok(false),
        };
        let has_blush = acts.iter().any(|act| act == BLUSH);
        set("AssetReferenceSpeakerAnimClip", gesture)?;
        let has_face = set("AssetReferenceSpeakerFaceAnimClip", face)?;
        let has_mouth = set("AssetReferenceSpeakerMouthAnimClip", mouth)?;
        if has_blush {
            motion.field("Isflushing")?.set_whole(1)?;
        }
        if has_face {
            motion.field("SpeakerFaceDurationTime")?.set_whole(FOREVER)?;
        }
        if let Some(says) = says.filter(|_| has_mouth) {
            let times = (says.chars().count() as i64 + MOUTH.start()).min(*MOUTH.end());
            motion.field("SpeakerMouthDurationTime")?.set_whole(times)?;
        }
        Ok(())
    }

    fn face(&mut self, actor: &Actor, act: &str) -> Result<Option<String>> {
        let exact = self.handle(&format!("{}{act}", actor.face), "AnimationClip")?;
        Ok(exact.or(self.handle(&format!("{}Loop_{act}", actor.face), "AnimationClip")?))
    }
}

/// `DialogueFadeEffect` and `DialogueFadeColor`
fn fade(item: &mut Value, side: &str, effect: i64, color: Color, (column, time): (&str, f32)) -> Result<()> {
    let color = match color {
        Color::Black => 0,
        Color::White => 1,
        Color::Red => 2,
    };
    item.field(&format!("{side}DialogueFadeEffect"))?.set_whole(effect)?;
    item.field(&format!("{side}DialogueFadeColor"))?.set_whole(color)?;
    item.field(column)?.set_float(time)
}

/// A hero comes (`Entry`) or goes (`Over`). `first` is the slow one of the `DialogueProductionEffectType`s for that;
/// the ones to walk on the left and on the right side come after it.
fn walk(item: &mut Value, place: usize, moment: &str, first: i64, way: Way) -> Result<()> {
    let column = format!("Dialogue{moment}Effect{}", PLACES[place]);
    let (number, turn) = match way {
        Way::Fade => (first, 0.0),
        Way::Left => (first + 1, -WALK_TURN),
        Way::Right => (first + 2, WALK_TURN),
    };
    // Who goes looks the other way.
    let turn = if moment == "Over" { -turn } else { turn };
    item.field(&column)?.set_whole(number)?;
    item.field(&format!("{column}WalkTime"))?.set_float(if way == Way::Fade { 1.0 } else { WALK_TIME })?;
    item.field(&format!("{column}WalkRotateY"))?.set_float(turn)?;
    if way != Way::Fade {
        let motion = item.field("DialogueMotionInfo")?.list()?.get_mut(place).context("a place that is not there")?;
        motion.field("WalkInRunSpeedTimedeley")?.set_float(STEPS_TIME)?;
    }
    Ok(())
}

/// Puts something at a place of a list of references.
fn refer(item: &mut Value, list: &str, place: usize, handle: &str) -> Result<()> {
    let one = item.field(list)?.list()?.get_mut(place).context("a place that is not there")?;
    one.field("m_AssetGUID")?.set_text(handle);
    Ok(())
}

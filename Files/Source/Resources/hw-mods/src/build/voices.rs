//! Sounds that only a new hero has: what it says, and what is heard in its moves. All of them are in one new file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use anyhow::{bail, ensure, Context, Result};
use xxhash_rust::xxh3::xxh3_128;

use super::{new_cab, Game, Open};
use crate::catalog::Place;
use crate::manifest::{EntityFiles, Hero};
use crate::sound;
use crate::things::{Things, BUNDLE, SOUND};
use crate::value::Value;

/// What the game has for the voice of a hero, one for each language.
pub(super) const VOICES: &str = "CreatureHeroVoice";
/// Where a script has the sounds it plays, and where it says that one of them is enough.
pub(super) const PLAYED: &str = "playBattleSounds";
const ANY_OF_THEM: &str = "randomPlay";
/// Only the scripts that always play the same sound have this.
const MIXER: &str = "audioMixer";
/// How many files are looked at to find one with a single sound.
const TEMPLATES: usize = 20;
/// The mouth is a curve with a point for each of these seconds, and this is how far it opens at the loudest one.
const STEP: f32 = 0.1;
const LOUDEST: f32 = 0.8;

struct Clip {
    id: i64,
    /// By which the voice of a hero refers to it.
    key: String,
    /// For a move with Japanese voices the game asks for the name of the sound with this ending, and is silent without.
    japanese: String,
    /// Its name in the file.
    path: String,
    loudness: Vec<f32>,
}

pub(super) struct Sounds {
    data: Vec<u8>,
    archive: String,
    clips: BTreeMap<String, Clip>,
    /// A sound of the game.
    pub like: Place,
}

/// The names of all sounds the hero uses.
fn used(hero: &Hero) -> BTreeSet<&String> {
    let in_moves = hero.moves.iter().flat_map(|m| m.sounds.values());
    let in_gacha = hero.gacha.iter().flat_map(|g| g.sounds.values());
    hero.voices.values().chain(hero.sounds.values()).chain(in_moves).chain(in_gacha).flatten().collect()
}

/// The smallest file of the game that has one sound and nothing else.
fn template(game: &Game) -> Result<(Open, Place, i64, String)> {
    let catalog = &game.catalog;
    // Many sounds can be found under several names and share a file.
    let mut first = BTreeMap::new();
    for place in catalog.keys().flat_map(|k| catalog.find(k)) {
        if let ([file], "AudioClip") = (catalog.files(*place), catalog.class(*place)) {
            let known = first.entry(*file).or_insert(*place);
            *known = (*known).min(*place);
        }
    }
    let size = |file: &str| Some(game.path(file).ok()?.metadata().ok()?.len());
    let all = first.into_iter().filter_map(|(file, place)| {
        let file = catalog.file_name(file)?;
        Some((size(&file)?, file, place))
    });
    let mut all: Vec<_> = all.collect();
    all.sort();
    for (_, file, place) in all.into_iter().take(TEMPLATES) {
        let Ok(open) = game.read(&file) else { continue };
        let [id] = open.things.of(SOUND)[..] else { continue };
        let store = sound::store(&open.things.get(id)?);
        if let Some(store) = store.filter(|s| open.bundle.files.iter().any(|f| f.name == *s)) {
            return Ok((open, place, id, store));
        }
    }
    anyhow::bail!("找不到可以用来做声音的游戏文件")
}

impl Sounds {
    /// Nothing if the hero has no sounds of its own.
    pub(super) fn read(game: &Game, hero: &Hero, word: &str, files: &EntityFiles) -> Result<Option<Self>> {
        let used = used(hero);
        if used.is_empty() {
            return Ok(None);
        }
        let (mut open, like, first, store) = template(game)?;
        let old = open.things.get(first)?;
        let at = open.bundle.files.iter().position(|f| f.name == store).context("a sound without content")?;
        let mut samples = Vec::new();
        let mut clips = BTreeMap::new();
        for (i, name) in used.into_iter().enumerate() {
            let what = || format!("声音「{name}」不能用");
            let file = files.sounds.get(name).with_context(|| format!("角色的文件夹里没有声音「{name}」"))?;
            let new = sound::read(&fs::read(file)?).with_context(what)?;
            let hash = xxh3_128(format!("{word}/{name}").as_bytes());
            // Two heroes may have sounds with the same name.
            let own_name = format!("{word}_{name}");
            let id = if i == 0 { first } else { hash as i64 };
            if i > 0 {
                ensure!(open.things.class(id).is_none(), "two sounds with the same number");
                open.things.add(first, id, &old)?;
            }
            open.things.change(id, |clip| {
                clip.field("m_Name")?.set_text(&own_name);
                Ok(())
            })?;
            sound::replace(&mut open.things, id, &mut samples, &new).with_context(what)?;
            let path = format!("sounds/{name}.wav");
            clips.insert(
                name.clone(),
                Clip {
                    id,
                    key: format!("{hash:032x}"),
                    japanese: own_name + "_JP",
                    path,
                    loudness: new.loudness(STEP, LOUDEST),
                },
            );
        }
        open.bundle.files[at].data = samples;
        for id in open.things.of(BUNDLE) {
            open.things.change(id, |bundle| {
                let list = bundle.field("m_Container")?.list()?;
                let entry = list.first().context("an empty file")?.clone();
                list.clear();
                for clip in clips.values() {
                    let mut entry = entry.clone();
                    entry.field("first")?.set_text(&clip.path);
                    entry.field("second")?.field("asset")?.field("m_PathID")?.set_whole(clip.id)?;
                    list.push(entry);
                }
                // The engine looks the names up in order.
                list.sort_by(|a, b| a.get("first").and_then(Value::text).cmp(&b.get("first").and_then(Value::text)));
                Ok(())
            })?;
        }
        // The game can have the file it is made from open at the same time.
        let names = open.cabs().into_iter().map(|c| (c.clone(), new_cab(&c, &format!("{word}/sounds")))).collect();
        open.detach(&names, "")?;
        let cab = open.cabs().into_iter().next().context("a file without name")?;
        let cab = format!("CAB-{}", String::from_utf8(cab)?);
        Ok(Some(Self { data: open.write()?, archive: format!("archive:/{cab}/{cab}"), clips, like }))
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.clips.contains_key(name)
    }

    pub(super) fn own_file(&self) -> Result<Open> {
        Open::read(&self.data)
    }

    /// The keys to load them with, and their names in the file.
    pub(super) fn keys(&self) -> impl Iterator<Item = (&str, &str)> {
        self.clips.values().flat_map(|c| [(c.key.as_str(), c.path.as_str()), (c.japanese.as_str(), c.path.as_str())])
    }

    fn clip(&self, name: &str) -> Result<&Clip> {
        self.clips.get(name).with_context(|| format!("角色的文件夹里没有声音「{name}」"))
    }

    /// Lets the hero say other things. `voice` has a list for each occasion, and the game takes one of it.
    pub(super) fn say(&self, voice: &mut Value, voices: &BTreeMap<String, Vec<String>>) -> Result<()> {
        let Value::Fields(fields) = &*voice else { anyhow::bail!("an unknown voice") };
        // The ones that end like this are lists of something else.
        let lists = fields.iter().filter(|(name, value)| {
            name.starts_with('_') && !name.ends_with("Voices") && matches!(value, Value::List(_))
        });
        let known: Vec<String> = lists.map(|(name, _)| name[1..].to_string()).collect();
        let like = fields.iter().find_map(|(_, value)| match value {
            Value::List(all) => all.first().filter(|v| v.get("_clipDatas").is_some()).cloned(),
            _ => None,
        });
        let like = like.context("模板角色没有语音")?;
        for (occasion, names) in voices {
            ensure!(known.contains(occasion), "voices 里没有「{occasion}」，只有 {}", known.join("、"));
            let lines = names.iter().map(|name| self.line(&like, self.clip(name)?)).collect::<Result<_>>()?;
            *voice.field(&format!("_{occasion}"))? = Value::List(lines);
        }
        Ok(())
    }

    fn line(&self, like: &Value, clip: &Clip) -> Result<Value> {
        let mut line = like.clone();
        let clips = line.field("_clipDatas")?.list()?;
        clips.truncate(1);
        let one = clips.first_mut().context("a voice without sound")?;
        one.field("audioClipRef")?.field("m_AssetGUID")?.set_text(&clip.key);
        one.field("delayTime")?.set_float(0.0)?;
        line.field("_isUseWave")?.set_whole(1)?;
        let wave = line.field("_waveData")?;
        wave.field("_muteRanges")?.list()?.clear();
        curve(wave.field("_talkWeightCurve")?, &clip.loudness)?;
        curve(wave.field("_talkSpeedCurve")?, &vec![1.0; clip.loudness.len()])?;
        Ok(line)
    }

    /// Lets a script play other sounds.
    fn play(&self, things: &mut Things, script: i64, names: &[String]) -> Result<()> {
        ensure!(!names.is_empty(), "sounds 里每一项至少要写一个声音");
        let file = things.refer_to(&self.archive);
        things.change(script, |script| {
            let list = script.field(PLAYED)?.list()?;
            let like = list.first().context("a script without sound")?.clone();
            list.clear();
            for name in names {
                let mut one = like.clone();
                let to = one.field("audioClip")?;
                to.field("m_FileID")?.set_whole(file)?;
                to.field("m_PathID")?.set_whole(self.clip(name)?.id)?;
                list.push(one);
            }
            script.field(ANY_OF_THEM)?.set_whole(1)
        })
    }

    /// The same for all scripts of `parts` that play something. Says how many there are.
    pub(super) fn play_in(
        &self,
        things: &mut Things,
        parts: impl IntoIterator<Item = i64>,
        names: &[String],
    ) -> Result<usize> {
        let mut count = 0;
        for part in parts {
            let is_player = matches!(things.get(part)?.get(PLAYED), Some(Value::List(all)) if !all.is_empty());
            if is_player {
                self.play(things, part, names)?;
                count += 1;
            } else if things.get(part)?.get(MIXER).is_some() {
                let [name] = names else { bail!("这个部件只能放一个声音") };
                let (file, id) = (things.refer_to(&self.archive), self.clip(name)?.id);
                things.change(part, |script| {
                    let to = script.field("audioClip")?;
                    to.field("m_FileID")?.set_whole(file)?;
                    to.field("m_PathID")?.set_whole(id)
                })?;
                count += 1;
            }
        }
        Ok(count)
    }
}

/// Gives a curve these points, `STEP` seconds from each other.
fn curve(curve: &mut Value, values: &[f32]) -> Result<()> {
    let points = curve.field("m_Curve")?.list()?;
    let like = points.first().context("an empty curve")?.clone();
    points.clear();
    for (i, value) in values.iter().enumerate() {
        let mut point = like.clone();
        point.field("time")?.set_float(i as f32 * STEP)?;
        point.field("value")?.set_float(*value)?;
        points.push(point);
    }
    Ok(())
}

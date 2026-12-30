//! New heroes. The game finds everything of a hero by the word for it in the names of files, and by its number.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use hw_core::table::HERO_IDS;
use rmpv::Value;
use serde_json::{json, Map, Value as Json};

use super::doubles::Doubles;
use super::model::Model;
use super::voices::Sounds;
use super::{one, read_table, Copy, Look, Wardrobe, Work, FACE, TABLES};
use crate::manifest::{Demigod, Files, Hero, Item, Reaction, Text};
use crate::table::LANGUAGES;

/// The look every hero starts with.
pub(super) const FIRST_LOOK: &str = "N01";
/// The same in the tables of movements.
const FIRST_LOOK_NUMBER: i32 = 0;
/// In the tables of what heroes say: ten times the place, plus the level of friendship.
const IN_LOBBY: i32 = 10;
/// Locations in `BodyTouch*` for the Secret Room (main room, massage, jacuzzi, bed).
const SECRET_ROOMS: [i32; 4] = [20, 30, 40, 50];
const TOUCH_PARTS: usize = 6;
/// In the names of the texts that are said then.
const TOUCHED: &str = ".BodyTouchParts.";
/// The columns with the traits that a hero is born with, in the order of the server.
const INBORN_TRAITS: [&str; 4] =
    ["HeroInbornTraitIDFate", "HeroInbornTraitIDTribe", "HeroInbornTraitIDClass", "HeroInbornTraitIDFriendship"];
/// `ItemStatType.ClassCheck` (19): identifies which class a hero shard belongs to.
const CLASS_CHECK: i64 = 19;

fn shard_name(hero_name: &Text) -> Text {
    let mut by_lang = BTreeMap::new();
    for lang in LANGUAGES {
        let name = hero_name.of(lang);
        let text = match lang {
            "ChineseSimplified" => format!("{name}的未来结晶"),
            "ChineseTraditional" => format!("{name}的未來結晶"),
            "Japanese" => format!("{name}の未来結晶"),
            "ko-KR" => format!("{name}의 미래 결정"),
            _ => format!("{name}'s Future Crystal"),
        };
        by_lang.insert(lang.to_string(), text);
    }
    Text::Each(by_lang)
}

fn shard_simple_text(hero_name: &Text) -> Text {
    let mut by_lang = BTreeMap::new();
    for lang in LANGUAGES {
        let name = hero_name.of(lang);
        let text = match lang {
            "ChineseSimplified" => format!("蕴含{name}灵魂碎片的结晶，可用于护卫的晋升材料。"),
            "ChineseTraditional" => format!("蘊含{name}靈魂碎片的結晶，可用於護衛的晉升材料。"),
            "Japanese" => format!("{name}の魂の欠片が宿った結晶。ヴァンガードの昇級素材として使用できる。"),
            "ko-KR" => format!("{name}의 영혼 파편이 담긴 결정. 뱅가드의 승급 재료로 사용할 수 있다."),
            _ => format!("A crystal containing {name}'s soul fragments. Used as promotion material for Vanguards."),
        };
        by_lang.insert(lang.to_string(), text);
    }
    Text::Each(by_lang)
}

/// Both the client table and the server must award the same dedicated crystal.
fn shard_reward(set: &mut Map<String, Json>, shard: i32, template: Option<(i32, i32)>) -> Result<Option<(i32, i32)>> {
    let Some((like, default_count)) = template else {
        ensure!(!set.contains_key("OverlapItems"), "模板没有重复角色奖励，不能指定 OverlapItems");
        return Ok(None);
    };
    let count = if let Some(item) = set.get("OverlapItems") {
        ensure!(item["TID"].as_i64() == Some(i64::from(shard)), "OverlapItems.TID 必须为专属结晶 {shard}");
        item["Count"].as_i64().and_then(|n| i32::try_from(n).ok()).filter(|&n| n > 0)
            .context("OverlapItems.Count 必须是正整数且不超过 2147483647")?
    } else {
        default_count
    };
    set.insert("OverlapItems".into(), json!({"TID": shard, "Count": count}));
    Ok(Some((like, count)))
}

fn shard_stats(class_id: i64) -> Json {
    let rows: Vec<_> = (0..10)
        .map(|i| {
            let (kind, value) = if i == 0 { (CLASS_CHECK, class_id) } else { (0, 0) };
            json!({"ItemStatType": kind, "Value": value})
        })
        .collect();
    json!(rows)
}

fn pick_shard_icon(custom_icon: String, face_icon: String, mut has_picture: impl FnMut(&str) -> bool) -> Option<String> {
    [custom_icon, face_icon].into_iter().find(|name| has_picture(name))
}

pub(super) fn columns(value: Json) -> Map<String, Json> {
    match value {
        Json::Object(columns) => columns,
        _ => Map::new(),
    }
}

fn renumber(cell: &mut Value, numbers: &BTreeMap<i64, i64>) {
    match cell {
        Value::Array(cells) => cells.iter_mut().for_each(|cell| renumber(cell, numbers)),
        number => {
            if let Some(new) = number.as_i64().and_then(|n| numbers.get(&n)) {
                *number = Value::from(*new);
            }
        }
    }
}

/// The game sends the number of a trait in two bytes.
fn check_trait(id: &Json) -> Result<()> {
    ensure!(id.as_u64().is_some_and(|id| id <= u16::MAX.into()), "特性编号 {id} 不能用，最大是 {}", u16::MAX);
    Ok(())
}

impl Work<'_> {
    pub(super) fn hero(&mut self, hero: &Hero, files: &Files, folder: &Path) -> Result<()> {
        let (id, like) = (hero.id, hero.like);
        ensure!(!HERO_IDS.contains(&like), "模板要用游戏原有的角色");
        let growth = self.game.source("growth")?;
        let grown = &growth["heroes"][like.to_string()];
        let is_guard = grown["mercenary"] == false && growth["friendship"][like.to_string()].is_array();
        ensure!(is_guard, "游戏里没有编号 {like} 的护卫，或者它不能当模板");

        let table = self.table("Hero")?;
        let row = *table.matching(&one("HeroID", json!(like)))?.first().context("模板角色不见了")?;
        let word = table.cell(row, "HeroFileName")?.as_str().context("an unknown row")?.to_string();
        let wanted = columns(json!({"HeroSkinEquipID": like, "CharSkinNumbers": FIRST_LOOK}));
        let table = self.table("CharSkin")?;
        let row = *table.matching(&wanted)?.first().context("模板角色没有基础服装")?;
        let look = table.cell(row, "HeroSkinID")?.as_i64().context("an unknown row")? as i32;
        let loads = table.cell(row, "SkinPrefabLoads")?.as_array().context("an unknown row")?;
        // The one for battles and the one for the rest of the game come first.
        let prefabs: Vec<String> = loads.iter().take(2).filter_map(|name| Some(name.as_str()?.to_string())).collect();

        let new_word = hero.file_word();
        ensure!(self.game.keys_with(&new_word).is_empty(), "文件名「{new_word}」游戏已经用了");
        if hero.secret_room {
            ensure!(growth["secret_rooms"].get(like.to_string()).is_some(), "模板角色 {like} 没有秘密房间");
        }
        let secret_prefabs: Vec<String> = if hero.secret_room {
            [
                format!("Prefab_Massage_{word}_{FIRST_LOOK}"),
                format!("Prefab_Massage_{word}_NUDE01"),
                format!("Model_Hero_{word}_NudeMassage"),
                format!("Model_Hero_{word}_NUDE01"),
                format!("Prefab_Jacuzzi_{word}_NUDE01"),
                format!("Prefab_Bed_{word}_NUDE01"),
            ]
            .into_iter()
            .filter(|name| self.game.find(name, "GameObject").is_some())
            .collect()
        } else {
            Vec::new()
        };
        let effects = hero.effects().collect();
        let model = hero
            .model
            .as_ref()
            .map(|file| Model::read(&folder.join(file), &effects).with_context(|| format!("模型「{file}」不能用")));
        let own_files = &files.heroes[&id];
        let skin_word = format!("{word}_{FIRST_LOOK}");
        let resolved_pictures =
            crate::slots::resolve_entity_pictures(&own_files.slots, &own_files.overrides, &skin_word)?;
        let sounds = Sounds::read(self.game, hero, &new_word, own_files)?;
        let look_of = Look { model: model.transpose()?, prefabs, secret_prefabs, hero, sounds };
        let is_changed = look_of.model.is_some()
            || look_of.sounds.is_some()
            || !look_of.secret_prefabs.is_empty()
            || !hero.moves.is_empty()
            || hero.gacha.is_some()
            || !hero.views.is_empty();
        let (names, own) = self.copy_things(
            &word,
            &new_word,
            &resolved_pictures,
            &own_files.sounds,
            is_changed.then_some(&look_of),
        )?;
        let doubles = match (&own.model, &look_of.model) {
            (Some(file), Some(model)) => Doubles::find(file, model)?,
            _ => None,
        };
        let wardrobe = Wardrobe {
            like: look,
            old: skin_word,
            prefabs: look_of.prefabs,
            own,
            doubles,
            pictures: resolved_pictures,
            secret_room: hero.secret_room,
            stamp: String::new(),
        };
        self.wardrobes.insert(hero.costume, Arc::new(wardrobe.stamped()?));
        let mine = Copy { old: vec![like], new: vec![id], names: Some(&names) };
        let own_look = Copy { old: vec![look], new: vec![hero.costume], names: Some(&names) };
        let both = Copy { old: vec![like, look], new: vec![id, hero.costume], names: Some(&names) };

        let item_source = self.game.source("item")?;
        let duplicate = item_source["duplicate_heroes"].get(like.to_string()).and_then(|v| {
            let like_shard = i32::try_from(v.get(0)?.as_i64()?).ok()?;
            let count = i32::try_from(v.get(1)?.as_i64()?).ok()?;
            (like_shard > 0 && count > 0).then_some((like_shard, count))
        });

        let mut set = self.skills(hero, files, &growth)?;
        set.extend(hero.set.clone());
        set.insert("HeroID".into(), json!(id));
        set.insert("HeroFileName".into(), json!(new_word));
        let duplicate = shard_reward(&mut set, hero.shard_id(), duplicate)?;
        self.copy_rows("Hero", &one("HeroID", json!(like)), &set, &mine)?;
        self.copy_rows("DescriptionHero", &one("HeroID", json!(like)), &one("HeroID", json!(id)), &mine)?;

        let set = columns(json!({"HeroSkinID": hero.costume, "HeroSkinEquipID": id, "SkinItemID": 0}));
        self.copy_rows("CharSkin", &one("HeroSkinID", json!(look)), &set, &own_look)?;
        let set = columns(json!({"GiftReactionSkinID": hero.costume, "GiftReactionHeroID": id}));
        self.copy_rows("GiftReaction", &one("GiftReactionSkinID", json!(look)), &set, &own_look)?;
        let set = columns(json!({"SkinTableID": hero.costume, "HeroID": id}));
        self.copy_rows("HeroProfile", &one("SkinTableID", json!(look)), &set, &both)?;

        // Chats, events and visits tell about the other hero.
        let mut set = columns(json!({
            "FriendshipHeroCharacterID": id,
            "heroDefaultChatIDList": [0], "heroDefaultAppBoardIDList": [0],
            "ProfileEMailID": hero.account.as_deref().unwrap_or(&new_word),
        }));
        if !hero.secret_room {
            set.insert("HeroCanCallSecretRoom".into(), json!(false));
            set.insert("HeroCanTouchBedRoom".into(), json!(false));
        }
        for (column, items) in [("heroLikeItemIdList", &hero.likes), ("heroLoveItemIdList", &hero.loves)] {
            if let Some(items) = items {
                set.insert(column.into(), if items.is_empty() { json!([0]) } else { json!(items) });
            }
        }
        self.copy_rows("Friendship", &one("FriendshipHeroCharacterID", json!(like)), &set, &mine)?;
        let mut set = columns(json!({
            "FriendshipLevelHeroCharacterID": id, "friendshipLevelUpEventIDList": [0],
        }));
        if !hero.secret_room {
            set.insert("heroSecretRoomRankOpen".into(), json!([false, false, false]));
        }
        self.copy_rows("FriendshipLevel", &one("FriendshipLevelHeroCharacterID", json!(like)), &set, &mine)?;
        self.lobby(hero, look)?;
        self.movements(id, like, &mine)?;
        self.fate(id, like)?;
        if let Some(demigod) = &hero.demigod {
            self.demigod(id, like, demigod, &growth).context("半神做不出来")?;
        }

        self.hero_texts(hero);
        self.heroes.insert(id, hero.name.clone());
        self.tell_server_of(hero, look, (&word, &new_word), &growth, duplicate, files)
    }

    /// The lobby stays black without a row for each level of friendship. Secret Room rows are copied when enabled.
    fn lobby(&mut self, hero: &Hero, look: i32) -> Result<()> {
        let table = self.in_lobby(look, hero.costume, Some(&hero.lobby), hero.secret_room)?;
        let mine = format!(".Text.{}.", hero.costume);
        let is_lobby_key = |key: &str| {
            key.split_once(&mine)
                .and_then(|(_, rest)| rest.split('.').next()?.parse::<i32>().ok())
                .is_some_and(|loc| (IN_LOBBY..IN_LOBBY + 10).contains(&loc))
        };
        if !hero.greetings.is_empty() {
            let keys = self
                .copies
                .keys()
                .filter(|key| key.starts_with(&table) && is_lobby_key(key) && !key.contains(TOUCHED));
            for (key, text) in keys.zip(hero.greetings.iter().cycle()) {
                self.texts.insert(key.clone(), text.clone());
            }
        }
        for (occasion, name) in [("enter", "EnterReactions"), ("neglect", "AFKReactions")] {
            let Some(text) = hero.lobby.get(occasion).and_then(|r| r.text.as_ref()) else { continue };
            let start = format!("{table}.{name}.Text.{}.", hero.costume);
            let keys = self.copies.keys().filter(|key| key.starts_with(&start) && is_lobby_key(key));
            self.texts.extend(keys.map(|key| (key.clone(), text.clone())));
        }
        Ok(())
    }

    /// Puts another look of the hero there, and says in which table. Being touched is the story of the other hero, so
    /// it is replaced by `touch`, unless it is the same hero.
    pub(super) fn in_lobby(
        &mut self,
        look: i32,
        new: i32,
        touch: Option<&BTreeMap<String, Reaction>>,
        secret_room: bool,
    ) -> Result<String> {
        let at_loc = |look: i32, loc: i32| {
            columns(json!({"SecretRoomHeroID": look, "SecretRoomFriendshipLevelAndLocation": loc}))
        };
        let in_lobby = |look: i32, level: i32| at_loc(look, IN_LOBBY + level);
        let tables = self.game.catalog.keys().filter_map(|key| {
            let name = key.strip_prefix(TABLES)?.strip_suffix(".bytes")?;
            name.starts_with("BodyTouch").then(|| name.to_string())
        });
        let mut table = None;
        for name in tables.collect::<BTreeSet<_>>() {
            // The look can be new, and is only in a table that is open then.
            let is_there = if let Some(open) = self.tables.get(&name) {
                !open.matching(&in_lobby(look, 0))?.is_empty()
            } else {
                let (file, id) = self.table_file(&name)?;
                !read_table(&self.game.read(&file)?, &name, &id)?.matching(&in_lobby(look, 0))?.is_empty()
            };
            if is_there {
                table = Some(name);
                break;
            }
        }
        let table = table.context("模板角色不能放在大厅，请换一个模板")?;
        let copy = Copy { old: vec![look], new: vec![new], names: None };
        let mut touched = Vec::new();
        for level in super::lobby::LEVELS {
            let mut set = one("SecretRoomHeroID", json!(new));
            if let Some(touch) = touch {
                let mut parts = vec![json!({"TouchMode": 1, "touchTags": ["None"], "reactions": []}); TOUCH_PARTS];
                for (i, (tag, text)) in super::lobby::touches(touch, level).into_iter().enumerate() {
                    let key = format!("{table}.BodyTouchParts.Reactions.Text.{new}.{}.{i}.0.0", IN_LOBBY + level);
                    parts[i] = json!({"TouchMode": 1, "touchTags": [tag], "reactions": [[[key]]]});
                    touched.push((key, text.clone()));
                }
                set.insert("bodyTouchParts".into(), json!(parts));
            }
            self.copy_rows(&table, &in_lobby(look, level), &set, &copy)?;
        }
        if secret_room {
            for room in SECRET_ROOMS {
                for level in super::lobby::LEVELS {
                    let wanted = at_loc(look, room + level);
                    let mut set = one("SecretRoomHeroID", json!(new));
                    set.insert("beforeLocationEnterDialogueID".into(), Json::Null);
                    set.insert("locationTalkDialogueIDList".into(), Json::Null);
                    if touch.is_some() {
                        // Base hero gets its own Secret Room text keys (`BodyTouch*.*.<new>.<loc>.*`).
                        self.copy_rows(&table, &wanted, &set, &copy)?;
                    } else if !self.table(&table)?.matching(&wanted)?.is_empty() {
                        // Costumes of the same hero reuse the base hero's Secret Room text keys directly.
                        self.add_rows(&table, &wanted, &set)?;
                    }
                }
            }
        }
        self.texts.extend(touched);
        Ok(table)
    }

    /// Movements have numbers of their own, by which others refer to them.
    fn movements(&mut self, id: i32, like: i32, copy: &Copy) -> Result<()> {
        let mut numbers = BTreeMap::new();
        let clip = columns(json!({"HeroAnimationClip": {"HeroID": like, "HeroSkinNumber": FIRST_LOOK_NUMBER}}));
        for (table, column, wanted, hero) in [
            ("HeroAnimation", "HeroAnimationID", clip, json!({"HeroAnimationClip": {"HeroID": id}})),
            ("HeroAnimationLink", "HeroAnimationLinkID", one("HeroLinkID", json!(like)), json!({"HeroLinkID": id})),
        ] {
            for row in self.table(table)?.matching(&wanted)? {
                let old = self.table(table)?.cell(row, column)?.as_i64().context("an unknown row")?;
                let next = i64::from(id) * 1000 + numbers.len() as i64 + 1;
                let new = *numbers.entry(old).or_insert(next);
                let mut set = columns(hero.clone());
                set.insert(column.into(), json!(new));
                let mut copy = copy.clone();
                copy.old = vec![old as i32];
                copy.new = vec![new as i32];
                self.copy_rows(table, &one(column, json!(old)), &set, &copy)?;
            }
        }
        let wanted = columns(json!({"MeleeClipHeroID": like, "MeleeClipHeroSkinNumber": FIRST_LOOK_NUMBER}));
        for new in self.copy_rows("HeroMeleeClipAni", &wanted, &one("MeleeClipHeroID", json!(id)), copy)? {
            let clips = self.table("HeroMeleeClipAni")?.cell(new, "MeleeClips")?;
            renumber(clips, &numbers);
        }
        Ok(())
    }

    /// Traits that only some heroes can have.
    fn fate(&mut self, id: i32, like: i32) -> Result<()> {
        let table = self.table("Trait")?;
        for row in 0..table.rows.len() {
            if let Value::Array(heroes) = table.cell(row, "traitAcquiredPossibleHeros")? {
                if heroes.iter().any(|h| h.as_i64() == Some(like.into())) {
                    heroes.push(id.into());
                }
            }
        }
        Ok(())
    }

    /// Not every hero can become a demigod; any of them shows how.
    fn demigod(&mut self, id: i32, like: i32, demigod: &Demigod, growth: &Json) -> Result<()> {
        let power = one("SkillListIntID", json!(demigod.power));
        ensure!(!self.table("SkillList")?.matching(&power)?.is_empty(), "技能 {} 不存在", demigod.power);
        let table = self.table("DemiGod")?;
        let mut icons = Vec::new();
        let mut others = Vec::new();
        for row in 0..table.rows.len() {
            icons.extend(table.cell(row, "DemigodIconID")?.as_i64());
            others.extend(table.cell(row, "DemigodCharacterID")?.as_i64());
        }
        let row = others.iter().find(|h| **h == i64::from(like)).or(others.first());
        let row = *row.context("游戏里没有半神")?;
        // The game finds the hero by the number of the icon.
        let icon = icons.iter().max().map_or(1, |i| i + 1);
        let mut set = columns(json!({
            "DemigodCharacterID": id, "DemigodPowerID": demigod.power, "DemigodIconID": icon,
        }));
        if let Some(stats) = demigod.stats {
            let names = ["Str", "Int", "Agi", "Con", "Dex"].map(|s| format!("DemigodStat{s}"));
            set.extend(names.into_iter().zip(stats.map(|s| json!(s))));
        }
        let copy = Copy { old: vec![row as i32], new: vec![id], names: None };
        self.copy_rows("DemiGod", &one("DemigodCharacterID", json!(row)), &set, &copy)?;
        let items = &growth["demigods"][row.to_string()];
        ensure!(items.is_array(), "启动器的数据里没有半神 {row}");
        self.tell_server("growth", json!({"demigods": {id.to_string(): items}}));
        Ok(())
    }

    fn hero_texts(&mut self, hero: &Hero) {
        let (id, look) = (hero.id, hero.costume);
        // The name is written in many places, and some of them have the costume behind it.
        let ends = |key: &str, number: String| {
            key.rsplit_once(&number).is_some_and(|(start, rest)| {
                start.to_ascii_lowercase().ends_with("heroname") && (rest.is_empty() || rest.starts_with('.'))
            })
        };
        let keys: Vec<String> = self.copies.keys().filter(|key| ends(key, format!(".{id}"))).cloned().collect();
        for key in keys {
            self.texts.insert(key, hero.name.clone());
        }
        self.texts.insert(format!("Hero.HeroName.{id}"), hero.name.clone());
        for (key, text) in [("DescriptionText1", &hero.story), ("DescriptionText2", &hero.title)] {
            if let Some(text) = text {
                self.texts.insert(format!("DescriptionHero.{key}.{id}"), text.clone());
            }
        }
        if let Some(text) = &hero.message {
            let is_message = |key: &&String| key.contains("ProfileMessage.") && key.contains(&format!(".{id}."));
            for key in self.copies.keys().filter(is_message).cloned().collect::<Vec<_>>() {
                self.texts.insert(key, text.clone());
            }
        }
        for (line, text) in &hero.profile {
            self.texts.insert(format!("HeroProfile.HeroProfileGuides.{line}.{id}.{look}"), text.clone());
        }
    }

    fn tell_server_of(
        &mut self,
        hero: &Hero,
        look: i32,
        (old, new): (&str, &str),
        growth: &Json,
        duplicate: Option<(i32, i32)>,
        files: &Files,
    ) -> Result<()> {
        let (id, like, look) = (hero.id.to_string(), hero.like.to_string(), look.to_string());
        let catalog = self.game.source("catalog")?;
        let art = |picture: &Json| {
            let picture = picture.as_str().unwrap_or_default();
            let own = super::renamed(picture, old, new);
            let own = own.filter(|a| self.pictures.contains_key(&format!("UI_Icon_Hero_{a}")));
            own.unwrap_or_else(|| picture.to_string())
        };
        let hero_art = art(&catalog["heroes"][&like][1]);
        let look_art = art(&catalog["skins"][&look][1]);
        let look_name = catalog["skins"][&look][0].clone();

        let mut tastes = growth["gift_tastes"][&like].clone();
        if !tastes.is_array() {
            tastes = json!([[], []]);
        }
        for (place, items) in [&hero.likes, &hero.loves].into_iter().enumerate() {
            if let Some(items) = items {
                tastes[place] = json!(items);
            }
        }
        let is_wide = growth["skins"][&look][2].as_bool().unwrap_or(false);
        let costume = hero.costume.to_string();
        let mut grown = growth["heroes"][&like].clone();
        // What it is born with is in its row: the server has to say the same.
        let table = self.table("Hero")?;
        let row = *table.matching(&one("HeroID", json!(hero.id)))?.first().context("新角色不见了")?;
        for (place, column) in INBORN_TRAITS.into_iter().enumerate() {
            let inborn = json!(table.cell(row, column)?.as_u64());
            check_trait(&inborn)?;
            grown["traits"][place] = inborn;
        }
        grown["start"] = json!(table.cell(row, "HeroInbornClassHold")?.as_u64().context("an unknown row")?);
        for (step, class) in grown["steps"].as_array_mut().into_iter().flatten().zip(&hero.classes) {
            step["classes"] = json!([class.id]);
            step["skills"] = json!([]);
        }
        let first_class = grown["steps"]
            .as_array()
            .and_then(|steps| steps.first())
            .and_then(|step| step["classes"].as_array())
            .and_then(|classes| classes.first())
            .and_then(Json::as_i64);
        let shard_id = duplicate.map(|_| hero.shard_id());
        if let Some(shard_id) = shard_id {
            grown["shard"] = json!(shard_id);
        }
        let mut growth_add = json!({
            "heroes": {&id: grown},
            "friendship": {&id: growth["friendship"][&like]},
            "gift_tastes": {&id: tastes},
            "skins": {&costume: [hero.id, 0, is_wide, 0]},
        });
        if let (Some(shard_id), Some(class_id)) = (shard_id, first_class) {
            growth_add["shard_classes"] = json!({shard_id.to_string(): class_id});
        }
        if hero.secret_room {
            if let Some(rooms) = growth["secret_rooms"].get(&like) {
                growth_add["secret_rooms"] = json!({&id: rooms});
            }
        }
        self.tell_server("growth", growth_add);
        self.tell_server(
            "catalog",
            json!({
                "heroes": {&id: [hero.name.of(LANGUAGES[0]), &hero_art]},
                "skins": {&costume: [look_name, look_art]},
            }),
        );
        // The mod can have changed these two.
        let (login, gacha) = (self.game.source("login")?, self.game.source("gacha")?);
        let mut row = login["heroes"].as_array().into_iter().flatten().find(|h| h["id"] == hero.like).cloned();
        let row = row.as_mut().context("模板角色不见了")?;
        row["id"] = json!(hero.id);
        if let Some(rarity) = hero.set.get("InbornRarityLevel") {
            row["rarity"] = rarity.clone();
        }
        if let Some(traits) = &hero.friendship_traits {
            let levels = row["friendship_traits"].as_array().map_or(0, Vec::len);
            ensure!(traits.len() == levels, "模板角色有 {levels} 级好感特性，friendship_traits 里也要写 {levels} 个");
            row["friendship_traits"] = json!(traits);
            row["friendship_traits"].as_array().into_iter().flatten().try_for_each(check_trait)?;
        }
        self.tell_server("login", json!({"heroes": [row]}));
        let traits = hero.set.get("heroInbornTraitIDList").unwrap_or(&gacha["guard_traits"][&like]);
        self.tell_server("gacha", json!({"guard_traits": {&id: traits}}));
        if let Some((like_shard, count)) = duplicate {
            let shard_id = hero.shard_id();
            let icon = if let Some(crystal_path) = &files.heroes[&hero.id].crystal {
                let name = format!("HorizonWalkerPS_Icon_Item_{shard_id}");
                self.icon(&name, crystal_path)?;
                Some(name)
            } else {
                pick_shard_icon(hero.shard_icon(), format!("{FACE}{hero_art}"), |name| {
                    files.assets.contains_key(name) || self.is_picture(name) || self.pictures.contains_key(name)
                })
            };
            let set = first_class.map(|c| one("itemStats", shard_stats(c))).unwrap_or_default();
            let shard_item = Item {
                id: shard_id,
                like: like_shard,
                name: shard_name(&hero.name),
                text: Some(shard_simple_text(&hero.name)),
                story: None,
                icon,
                set,
            };
            self.item(&shard_item, files).with_context(|| format!("角色 {} 的未来结晶做不出来", hero.id))?;
            self.tell_server("item", json!({"duplicate_heroes": {&id: [shard_id, count]}}));
            self.tell_server("launcher", json!({"relations": {&id: {"升阶与突破": [shard_id]}}}));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_reward_matches_both_tables() {
        let mut set = Map::new();
        let template = Some((123, 1));
        assert_eq!(shard_reward(&mut set, 909916, template).unwrap(), template);
        assert_eq!(set["OverlapItems"], json!({"TID":909916,"Count":1}));
        set.get_mut("OverlapItems").unwrap()["Count"] = json!(7);
        assert_eq!(shard_reward(&mut set, 909916, template).unwrap(), Some((123, 7)));
        assert_eq!(set["OverlapItems"]["Count"], 7);
        assert!(shard_reward(&mut set, 909917, template).is_err());
        assert!(shard_reward(&mut set, 909916, None).is_err());
        for invalid in [json!(0), json!(-1), json!(2147483648_i64), json!("7")] {
            set.get_mut("OverlapItems").unwrap()["Count"] = invalid;
            assert!(shard_reward(&mut set, 909916, template).is_err());
        }
    }

    #[test]
    fn shard_texts_and_stats_match_game_conventions() {
        let name = Text::All("井河阿莎姬".into());
        assert_eq!(shard_name(&name).of("ChineseSimplified"), "井河阿莎姬的未来结晶");
        assert_eq!(shard_name(&name).of("English"), "井河阿莎姬's Future Crystal");
        assert_eq!(
            shard_simple_text(&name).of("ChineseSimplified"),
            "蕴含井河阿莎姬灵魂碎片的结晶，可用于护卫的晋升材料。"
        );
        let stats = shard_stats(241);
        let arr = stats.as_array().unwrap();
        assert_eq!(arr.len(), 10);
        assert_eq!(arr[0], json!({"ItemStatType": 19, "Value": 241}));
        assert_eq!(arr[1], json!({"ItemStatType": 0, "Value": 0}));
    }

    #[test]
    fn shard_icon_prefers_custom_crystal_over_face_fallback() {
        let custom = "ItemIcon_RaiseMaterial_Hero_AsagiFutureCrystal";
        let face = "UI_Icon_Hero_Asagi_N01";
        assert_eq!(
            pick_shard_icon(custom.into(), face.into(), |name| name == custom || name == face).as_deref(),
            Some(custom)
        );
        assert_eq!(pick_shard_icon(custom.into(), face.into(), |name| name == face).as_deref(), Some(face));
        assert_eq!(pick_shard_icon(custom.into(), face.into(), |_| false), None);
    }
}

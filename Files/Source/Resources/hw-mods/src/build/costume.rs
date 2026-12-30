//! Costume models, wardrobe entries and the gift that unlocks each look.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use serde_json::json;

use super::{model, new_cab, one, preload, renamed, Copy, Game, Job, Names, Open, Wardrobe, Work, FACE, OWN};
use crate::manifest::{Cloth, Costume, EntityFiles, Files, Item, Text};
use crate::table::LANGUAGES;

/// The friendship that comes with a costume, as with all of the game.
const GIFT_POINTS: i32 = 100;
/// What the number of a costume is called in the table of items.
const COSTUME_NUMBER: i32 = 16;

impl Work<'_> {
    /// Another look for a new hero: the prefabs get other clothes, and everything else is shared.
    fn dressed(
        &mut self,
        wardrobe: &Arc<Wardrobe>,
        new: &str,
        costume: &Costume,
        files: &EntityFiles,
        folder: &Path,
    ) -> Result<Names> {
        let game = self.game;
        let mut done = HashSet::new();
        let mut pictures = wardrobe.pictures.clone();
        pictures.extend(crate::slots::resolve_entity_pictures(&files.slots, &files.overrides, &wardrobe.old)?);
        ensure!(files.sounds.is_empty(), "新角色的服装不能有自己的声音");
        for (name, file) in &pictures {
            let new = renamed(name, &wardrobe.old, new);
            let new = new.with_context(|| format!("图片「{name}」的名字里没有「{}」", wardrobe.old))?;
            ensure!(game.find(name, "Sprite").is_some(), "游戏里没有图片「{name}」");
            self.icon(&new, file)?;
            done.insert(new);
        }
        let mut own = wardrobe.own.clone();
        if let Some(file) = &costume.model {
            let mut users = HashSet::new();
            for name in &wardrobe.prefabs {
                let place = game.find(name, "GameObject").with_context(|| format!("游戏里没有「{name}」"))?;
                let file = game.catalog.own_file(place).context("a thing without file")?;
                ensure!(own.files.contains_key(&file), "新角色没有自己的模型，服装也不能有");
                users.insert(file);
            }
            let before = format!("{OWN}{new}/");
            let mut to = Vec::new();
            for _ in 0..1 + usize::from(wardrobe.doubles.is_some()) {
                to.push(self.new_file());
                own.more.push((to[to.len() - 1].clone(), users.clone()));
            }
            // In the order in which `clothes` returns them.
            for file in users.iter().collect::<BTreeSet<_>>() {
                let own = own.files.get_mut(file).expect("checked above");
                *own = (self.new_file(), format!("{before}{}", own.1));
                to.push(own.0.clone());
            }
            let source = folder.join(file);
            let (from_hero, cloth) = (wardrobe.clone(), costume.cloth.clone());
            let from = format!("costume {new} {} {cloth:?}", wardrobe.stamp);
            let (files, new) = (vec![source.clone()], new.to_string());
            let make = move || clothes(game, &from_hero, &new, &source, &cloth);
            self.jobs.push(Job { what: format!("模型「{file}」不能用"), from, files, to, make: Box::new(make) });
            // What stays as it is still needs the file as it was.
            for (user, file) in own.links.iter().filter(|(user, _)| !users.contains(user)) {
                if let Some((path, _)) = wardrobe.own.files.get(file).filter(|_| users.contains(file)) {
                    own.more.push((path.clone(), HashSet::from([user.clone()])));
                }
            }
        } else {
            ensure!(costume.cloth.is_empty(), "没有写 model，cloth 没有东西可以用");
        }
        self.list(&wardrobe.old, new, &own, done)
    }

    pub(super) fn costume(&mut self, costume: &Costume, files: &Files, folder: &Path) -> Result<()> {
        let like = one("HeroSkinID", json!(costume.like));
        let table = self.table("CharSkin")?;
        let row = *table.matching(&like)?.first().with_context(|| format!("游戏里没有编号 {} 的服装", costume.like))?;
        let cells = table.rows[row].as_array().context("an unknown row")?.clone();
        let (hero, number) = (cells[1].as_i64().unwrap_or(0) as i32, cells[5].as_str().unwrap_or_default());
        let loads: Vec<_> = cells[6].as_array().context("an unknown row")?.iter().map(|c| c.as_str()).collect();
        let word = loads.get(1).copied().flatten().and_then(|m| m.strip_prefix("Model_Hero_"));
        let word = word.filter(|w| w.ends_with(&format!("_{number}"))).context("这件服装不能当模板")?;
        // The game puts the names together from the hero and this. It has only names like S01.
        let new_number = format!("S{}", costume.id);
        let new = format!("{}{new_number}", &word[..word.len() - number.len()]);

        let own_files = &files.costumes[&costume.id];
        let wardrobe = self.wardrobes.remove(&costume.like);
        let names = match &wardrobe {
            Some(wardrobe) => self.dressed(wardrobe, &new, costume, own_files, folder)?,
            None => {
                ensure!(costume.model.is_none(), "只有同一个 Mod 里新角色的服装能带自己的模型");
                let resolved = crate::slots::resolve_entity_pictures(&own_files.slots, &own_files.overrides, word)?;
                self.copy_things(word, &new, &resolved, &own_files.sounds, None)?.0
            }
        };
        let names = Names { old: word.to_string(), ..names };
        let mut set = one("HeroSkinID", json!(costume.id));
        set.insert("CharSkinNumbers".into(), json!(new_number));
        // Without an item it needs no purchase.
        set.insert("SkinItemID".into(), json!(costume.gift.unwrap_or(0)));
        set.insert("SkimGiftFriendshipPoint".into(), json!(if costume.gift.is_some() { GIFT_POINTS } else { 0 }));
        let copy = Copy { old: vec![costume.like], new: vec![costume.id], names: Some(&names) };
        self.copy_rows("CharSkin", &like, &set, &copy)?;
        for (table, column) in [("GiftReaction", "GiftReactionSkinID"), ("HeroProfile", "SkinTableID")] {
            let (like, set) = (one(column, json!(costume.like)), one(column, json!(costume.id)));
            let copy = match table {
                "HeroProfile" => Copy { old: vec![hero, costume.like], new: vec![hero, costume.id], ..copy.clone() },
                _ => copy.clone(),
            };
            self.copy_rows(table, &like, &set, &copy)?;
        }
        self.texts.insert(format!("CharSkin.HeroSkinsName.{}", costume.id), costume.name.clone());
        if costume.gift.is_some() {
            // Base skins copied from vanilla `N01` lack costume-gift reaction keys, which leaves the dialogue box blank
            // before and after changing outfits unless populated here or overridden in `mod.json` `texts`.
            for (field, fallback) in [
                ("GiftReactionGetSkinText", "这件服装……是特意为我准备的吗？好吧，我这就换上。"),
                ("GiftReactionGetSkinTextAfter", "怎么样，还合身吗？……别一直盯着看啊。"),
            ] {
                let key = format!("GiftReaction.{field}.{}", costume.id);
                self.texts.entry(key).or_insert_with(|| Text::All(fallback.into()));
            }
        }
        if let Some(wardrobe) = &wardrobe {
            self.in_lobby(costume.like, costume.id, None, wardrobe.secret_room)?;
        }

        let like = wardrobe.as_ref().map_or(costume.like, |w| w.like);
        let known = self.game.source("growth")?["skins"][like.to_string()].clone();
        let picture = match &wardrobe {
            Some(_) => word.to_string(),
            None => self.game.source("catalog")?["skins"][like.to_string()][1].as_str().unwrap_or(word).to_string(),
        };
        self.wardrobes.extend(wardrobe.map(|w| (costume.like, w)));
        let art =
            renamed(&picture, word, &new).filter(|a| self.pictures.contains_key(&format!("UI_Icon_Hero_Full_{a}")));
        let points = if costume.gift.is_some() { GIFT_POINTS } else { 0 };
        let row = json!([hero, costume.gift.unwrap_or(0), known[2].as_bool().unwrap_or(false), points]);
        self.tell_server("growth", json!({"skins": {costume.id.to_string(): row}}));
        let picture = art.unwrap_or(picture);
        let row = json!([costume.name.of(LANGUAGES[0]), picture]);
        self.tell_server("catalog", json!({"skins": {costume.id.to_string(): row}}));
        match costume.gift {
            Some(gift) => self.present(costume, gift, hero, &picture, files),
            None => Ok(()),
        }
    }

    /// The item that brings a costume when somebody gives it to the hero, made like one of the game.
    fn present(&mut self, costume: &Costume, id: i32, hero: i32, picture: &str, files: &Files) -> Result<()> {
        let skins = self.game.source("growth")?;
        let items = skins["skins"].as_object().context("no costumes")?.values().filter_map(|s| s[1].as_i64());
        let like = items.filter(|i| *i > 0).min().context("no costume with an item")? as i32;
        // The game reads the costume from the first number, and has places for ten.
        let numbers = |i| if i == 0 { (COSTUME_NUMBER, costume.id) } else { (0, 0) };
        let numbers: Vec<_> =
            (0..10).map(numbers).map(|(kind, value)| json!({"ItemStatType": kind, "Value": value})).collect();
        let text = format!("赠送给护卫后可装备此服装，并获得{GIFT_POINTS}好感度。");
        let face = format!("{FACE}{picture}");
        let item = Item {
            id,
            like,
            name: costume.name.clone(),
            text: Some(Text::All(text)),
            story: Some(costume.story.clone().unwrap_or_else(|| costume.name.clone())),
            icon: Some(face).filter(|face| self.is_picture(face) || self.pictures.contains_key(face)),
            set: one("itemStats", json!(numbers)),
        };
        self.item(&item, files)?;
        let shown =
            json!({"costumes": {id.to_string(): [hero, picture]}, "relations": {hero.to_string(): {"服装": [id]}}});
        self.tell_server("launcher", shown);
        Ok(())
    }
}

/// The files of a costume: the one with the clothes, the one for doubles if the hero has some, and the changed ones.
fn clothes(game: &Game, wardrobe: &Wardrobe, new: &str, file: &Path, cloth: &[Cloth]) -> Result<Vec<Vec<u8>>> {
    let model = model::Model::read(file, &BTreeSet::new())?;
    let mut opened: BTreeMap<String, Open> = BTreeMap::new();
    for name in &wardrobe.prefabs {
        let place = game.find(name, "GameObject").with_context(|| format!("游戏里没有「{name}」"))?;
        let file = game.catalog.own_file(place).context("a thing without file")?;
        let (path, before) = wardrobe.own.files.get(&file).context("a prefab without file")?;
        let first = format!("{before}{}", game.catalog.id(place));
        if !opened.contains_key(&file) {
            opened.insert(file.clone(), Open::read(&fs::read(path)?)?);
        }
        let first = model::first_object(&opened[&file], &first)?;
        model.dress(&mut opened, &file, first, first)?;
        let open = opened.get_mut(&file).expect("just added");
        model::Model::drape(&mut open.things, first, cloth)?;
        if let Some(name) = renamed(name, &wardrobe.old, new) {
            model::call(open, first, &name)?;
        }
    }
    let mut doubles = wardrobe.doubles.as_ref().map(|d| d.dress(&model, new, &mut opened)).transpose()?;
    let mut clothes = model.own_file(false)?.context("服装的模型要带材质")?;
    model.tune_lobby_skin_materials(&mut clothes)?;
    preload::complete(opened.values_mut().chain([&mut clothes]).chain(&mut doubles))?;
    let cabs = opened.values().chain([&clothes]).flat_map(Open::cabs).map(|c| (c.clone(), new_cab(&c, new)));
    let cabs = cabs.collect();
    let all = [Some(clothes), doubles].into_iter().flatten().chain(opened.into_values());
    all.map(|mut open| {
        open.detach(&cabs, &format!("{OWN}{new}/"))?;
        open.write()
    })
    .collect()
}

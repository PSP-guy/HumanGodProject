//! Automatic pickup gacha banners (hero + exclusive weapon) and lobby rolling banners for enabled character mods.
//!
//! The client hardcodes `GachaType` 2..=16 (`PickUpGacha01..PickUpGacha15`) as pickup pools and sorts the left tab
//! list by `GachaTabID` ascending. Enabling a character mod allocates expired pickup slots, moves them to the very
//! front (`GachaTabID = 1, 2, ...`, remapping vanilla `Banner` and `RerollGachaInfo` references cleanly), injects
//! self-contained Banner/Tab/PhoneBanner prefabs via the mod catalog, and registers the server banner entries.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use image::{Rgba, RgbaImage};
use serde_json::{json, Map, Value as Json};

use super::{one, preload, Open, Work};
use crate::manifest::{EntityFiles, Files, Mod};
use crate::picture;
use crate::slots::PortraitSlot;
use crate::table::LANGUAGES;
use crate::things::{SCRIPT, SPRITE, TEXTURE};
use crate::value::Value;

const GAME_OBJECT: i32 = 1;
const TRANSFORM: i32 = 4;
const RECT_TRANSFORM: i32 = 224;

const DEFAULT_START: &str = "2026-01-01 00:00:00";
const DEFAULT_END: &str = "2035-12-31 23:59:59";
/// Vanilla EX pickup probability row (`GachaProbablilityTypeID = 6`: 1% EX = 100% pickup target).
const PICKUP_PROB_ID: i64 = 6;
const PICKUP_GOLD: i64 = 200_000;
const PICKUP_DIA: i64 = 330;
/// Vanilla EX pickup search ticket (`ItemSubCategory = 82`).
const PICKUP_TICKET: i32 = 302;

const HERO_BANNER_TEMPLATE: &str = "Assets/AssetBundleResource/UI_Prefab/Gacha/PickUpGacha07Banner.prefab";
const HERO_TAB_TEMPLATE: &str = "Assets/AssetBundleResource/UI_Prefab/Gacha/PickUpGacha07Tab.prefab";
const WEAPON_BANNER_TEMPLATE: &str = "Assets/AssetBundleResource/UI_Prefab/Gacha/PickUpGacha08Banner.prefab";
const WEAPON_TAB_TEMPLATE: &str = "Assets/AssetBundleResource/UI_Prefab/Gacha/PickUpGacha08Tab.prefab";
const PHONE_BANNER_TEMPLATE: &str = "Assets/AssetBundleResource/UI_Prefab/PhoneBanner/UI_Image_Banner_PickUpCha.prefab";

/// Preferred expired pickup `GachaGroupEnums` order: paired hero/weapon slots first, then single expired slots.
const PREFERRED_SLOTS: [i64; 9] = [8, 9, 4, 5, 12, 13, 10, 11, 14];

/// One pickup pool queued by an enabled character mod (either a hero or its exclusive weapon).
pub(super) struct PendingPickup {
    pub tag: String,
    pub hero_id: i32,
    pub weapon_id: i32,
    pub display_name: String,
    pub background: Option<PathBuf>,
    pub tab_background: Option<PathBuf>,
    pub logo: Option<PathBuf>,
    /// Full standing art (hero) or full weapon art (weapon).
    pub full_art: Option<PathBuf>,
    /// Square icon for tab / lobby banner (hero avatar or weapon full art).
    pub icon_art: Option<PathBuf>,
    pub lobby_banner: bool,
    pub start: String,
    pub end: String,
}

impl PendingPickup {
    fn is_weapon(&self) -> bool {
        self.weapon_id > 0
    }
}

/// Parses `"YYYY-MM-DD HH:MM:SS"` in KST (UTC+9), matching `Code-Generator/build_gacha_tables.py`.
pub(super) fn parse_kst_ms(text: &str) -> Result<i64> {
    let (date, time) = text.trim().split_once(' ').with_context(|| format!("日期格式不对：「{text}」"))?;
    let mut d = date.split('-');
    let mut t = time.split(':');
    let next = |it: &mut std::str::Split<'_, char>| -> Result<i64> {
        it.next().with_context(|| format!("日期格式不对：「{text}」"))?.parse().context("日期数字不对")
    };
    let (year, month, day) = (next(&mut d)?, next(&mut d)?, next(&mut d)?);
    let (hour, min, sec) = (next(&mut t)?, next(&mut t)?, next(&mut t)?);
    ensure!((1970..=9999).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day), "日期超出范围：「{text}」");
    ensure!((0..=23).contains(&hour) && (0..=59).contains(&min) && (0..=59).contains(&sec), "时间超出范围：「{text}」");
    // Howard Hinnant civil-from-days inverse (days since 1970-01-01).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs_utc = days * 86_400 + hour * 3600 + min * 60 + sec - 9 * 3600;
    Ok(secs_utc * 1000)
}

fn current_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn tiny_transparent() -> RgbaImage {
    RgbaImage::from_pixel(4, 4, Rgba([0, 0, 0, 0]))
}

/// Fits any aspect-ratio background cleanly into 16:9 and scales to 2048x2048 (pre-squeezed to match Unity's
/// full-screen `preserveAspect = 0` stretch on `PickUpGachaXXBanner/Image`).
fn prepare_banner_bg(src: &RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    if w == 2048 && h == 2048 {
        return src.clone();
    }
    let target_ratio = 16.0f32 / 9.0;
    let src_ratio = w as f32 / h as f32;
    let cropped = if (src_ratio - target_ratio).abs() < 0.08 {
        src.clone()
    } else if src_ratio > target_ratio {
        let nw = ((h as f32 * target_ratio) as u32).clamp(1, w);
        let x0 = (w - nw) / 2;
        image::imageops::crop_imm(src, x0, 0, nw, h).to_image()
    } else {
        let nh = ((w as f32 / target_ratio) as u32).clamp(1, h);
        let y0 = ((h - nh) as f32 * 0.35) as u32;
        image::imageops::crop_imm(src, 0, y0, w, nh).to_image()
    };
    picture::scale(&cropped, 2048, 2048)
}

/// Crops a 3.16:1 horizontal strip (`256x90`) from a background when no explicit tab background was supplied.
fn prepare_tab_bg(src: &RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    if w <= 512 && h <= 180 && (w as f32 / h as f32) > 2.2 {
        return src.clone();
    }
    let ratio = 256.0f32 / 90.0;
    let nh = ((w as f32 / ratio) as u32).clamp(1, h);
    let y0 = ((h - nh) as f32 * 0.32) as u32;
    let cropped = image::imageops::crop_imm(src, 0, y0, w, nh).to_image();
    picture::scale(&cropped, 256, 90)
}

/// Normalizes any mod hero's full-body transparent portrait onto a 2048x2048 canvas centered horizontally around
/// x = 1024 with crown near y = 50 so every mod hero sits in the same sweet spot as vanilla `MuYingying_N01`.
fn normalize_hero_full(src: &RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0u32, 0u32);
    for y in 0..h {
        for x in 0..w {
            if src.get_pixel(x, y).0[3] > 12 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x >= max_x || min_y >= max_y {
        return src.clone();
    }
    let (bw, bh) = (max_x - min_x + 1, max_y - min_y + 1);
    let cropped = image::imageops::crop_imm(src, min_x, min_y, bw, bh).to_image();
    // Target height ~1980px (matching MuYingying's 2028px height in 2048x2048) without exceeding 1960px width.
    let scale = (1980.0f32 / bh as f32).min(1960.0f32 / bw as f32);
    let nw = ((bw as f32 * scale) as u32).clamp(1, 2048);
    let nh = ((bh as f32 * scale) as u32).clamp(1, 2048);
    let resized = picture::scale(&cropped, nw, nh);
    let mut canvas = RgbaImage::from_pixel(2048, 2048, Rgba([0, 0, 0, 0]));
    let ox = (2048 - nw) / 2;
    let oy = 2048u32.saturating_sub(nh).min(56);
    image::imageops::overlay(&mut canvas, &resized, ox as i64, oy as i64);
    canvas
}

fn read_picture(path: &Path) -> Result<RgbaImage> {
    picture::read(&fs::read(path).with_context(|| format!("无法读取图片 {}", path.display()))?)
}

/// Builds a map from GameObject PathID -> (name, full_hierarchy_path, is_active_in_hierarchy).
fn prefab_hierarchy(open: &Open) -> Result<HashMap<i64, (String, String, bool)>> {
    let mut go_name = HashMap::<i64, String>::new();
    let mut go_active = HashMap::<i64, bool>::new();
    for id in open.things.of(GAME_OBJECT) {
        let v = open.things.get(id)?;
        let name = v.get("m_Name").and_then(Value::text).unwrap_or("").to_string();
        let act = v.get("m_IsActive").and_then(Value::whole).unwrap_or(1) != 0;
        go_name.insert(id, name);
        go_active.insert(id, act);
    }
    let mut rt_to_go = HashMap::<i64, i64>::new();
    let mut go_to_rt = HashMap::<i64, i64>::new();
    let mut parent_rt = HashMap::<i64, i64>::new();
    for class in [RECT_TRANSFORM, TRANSFORM] {
        for id in open.things.of(class) {
            let v = open.things.get(id)?;
            let Some(go_id) = v.get("m_GameObject").and_then(|g| g.get("m_PathID")).and_then(Value::whole) else {
                continue;
            };
            rt_to_go.insert(id, go_id);
            go_to_rt.insert(go_id, id);
            if let Some(Value::List(children)) = v.get("m_Children") {
                for ch in children {
                    if let Some(cid) = ch.get("m_PathID").and_then(Value::whole) {
                        parent_rt.insert(cid, id);
                    }
                }
            }
        }
    }
    let mut out = HashMap::new();
    for (&go_id, name) in &go_name {
        let mut parts = Vec::new();
        let mut active = true;
        let mut cur = go_to_rt.get(&go_id).copied();
        let mut seen = HashSet::new();
        while let Some(rt) = cur {
            if !seen.insert(rt) {
                break;
            }
            if let Some(&g) = rt_to_go.get(&rt) {
                parts.push(go_name.get(&g).cloned().unwrap_or_default());
                if !go_active.get(&g).copied().unwrap_or(true) {
                    active = false;
                }
            }
            cur = parent_rt.get(&rt).copied();
        }
        parts.reverse();
        out.insert(go_id, (name.clone(), parts.join("/"), active));
    }
    Ok(out)
}

/// Finds embedded `(Texture2D PathID, Sprite PathID)` pairs whose name contains `needle` (case-insensitive).
fn find_embedded_pairs(open: &Open, needle: &str) -> Result<BTreeMap<String, (i64, i64)>> {
    let mut tex_by_id = HashMap::<i64, String>::new();
    for tid in open.things.of(TEXTURE) {
        let name = open.things.get(tid)?.get("m_Name").and_then(Value::text).unwrap_or("").to_string();
        tex_by_id.insert(tid, name);
    }
    let mut out = BTreeMap::new();
    let needle_low = needle.to_ascii_lowercase();
    for sid in open.things.of(SPRITE) {
        let sp = open.things.get(sid)?;
        let sname = sp.get("m_Name").and_then(Value::text).unwrap_or("").to_string();
        if !sname.to_ascii_lowercase().contains(&needle_low) {
            continue;
        }
        let rd = sp.get("m_RD");
        let tfid = rd.and_then(|r| r.get("texture")).and_then(|t| t.get("m_FileID")).and_then(Value::whole);
        let tpid = rd.and_then(|r| r.get("texture")).and_then(|t| t.get("m_PathID")).and_then(Value::whole);
        if tfid == Some(0) {
            if let Some(tid) = tpid.filter(|id| tex_by_id.contains_key(id)) {
                out.insert(sname, (tid, sid));
            }
        }
    }
    Ok(out)
}

fn replace_embedded(open: &mut Open, tex_id: i64, spr_id: i64, new_name: &str, img: &RgbaImage) -> Result<()> {
    picture::replace(&mut open.things, tex_id, img)?;
    for id in [tex_id, spr_id] {
        open.things.change(id, |v| {
            v.field("m_Name")?.set_text(new_name);
            Ok(())
        })?;
    }
    Ok(())
}

fn set_pptr(pptr: &mut Value, file_id: i64, path_id: i64) -> Result<()> {
    pptr.field("m_FileID")?.set_whole(file_id)?;
    pptr.field("m_PathID")?.set_whole(path_id)?;
    Ok(())
}

/// Repoints `m_Sprite` (and optionally `_localizationImages` entries) on matching MonoBehaviours, and disables
/// `NonAdultImage`-style helper scripts (`image` + `targetImage` + `type`) on character/icon nodes.
fn patch_image_node(
    open: &mut Open,
    hier: &HashMap<i64, (String, String, bool)>,
    match_fn: impl Fn(&str, &str, bool) -> bool,
    new_sprite_id: Option<i64>,
    hide_if_none: bool,
    disable_rating_helper: bool,
) -> Result<usize> {
    let mut target_gos = HashSet::new();
    for (&go_id, (name, path, active)) in hier {
        if match_fn(name, path, *active) {
            target_gos.insert(go_id);
        }
    }
    let mut hits = 0usize;
    if new_sprite_id.is_none() && hide_if_none {
        for &go_id in &target_gos {
            open.things.change(go_id, |go| {
                go.field("m_IsActive")?.set_whole(0)?;
                Ok(())
            })?;
            hits += 1;
        }
        return Ok(hits);
    }
    let mb_ids = open.things.of(SCRIPT);
    for mb_id in mb_ids {
        let mb = open.things.get(mb_id)?;
        let Some(go_id) = mb.get("m_GameObject").and_then(|g| g.get("m_PathID")).and_then(Value::whole) else {
            continue;
        };
        if !target_gos.contains(&go_id) {
            continue;
        }
        let has_sprite = mb
            .get("m_Sprite")
            .and_then(|s| s.get("m_PathID"))
            .and_then(Value::whole)
            .unwrap_or(0)
            != 0;
        let has_loc = mb.get("_localizationImages").is_some();
        let is_rating_helper = disable_rating_helper
            && !has_sprite
            && mb.get("image").is_some()
            && mb.get("targetImage").is_some()
            && mb.get("type").is_some();
        if has_sprite || has_loc || is_rating_helper {
            open.things.change(mb_id, |v| {
                if let Some(spr_id) = new_sprite_id {
                    if v.get("m_Sprite").is_some() {
                        set_pptr(v.field("m_Sprite")?, 0, spr_id)?;
                        hits += 1;
                    }
                    if v.get("_localizationImages").is_some() {
                        let vals = v.field("_localizationImages")?.field("m_values")?.list()?;
                        for item in vals {
                            set_pptr(item, 0, spr_id)?;
                        }
                        hits += 1;
                    }
                }
                if is_rating_helper {
                    v.field("m_Enabled")?.set_whole(0)?;
                }
                Ok(())
            })?;
        }
    }
    Ok(hits)
}

struct SpriteTemplate<'a> {
    open: &'a Open,
    tex_id: i64,
    spr_id: i64,
}

/// Inserts a fresh embedded `(Texture2D, Sprite)` cloned from the single-picture template bundle into `open`.
fn embed_new_sprite(
    open: &mut Open,
    tpl: &SpriteTemplate<'_>,
    new_ids: (i64, i64),
    name: &str,
    img: &RgbaImage,
) -> Result<()> {
    let (new_tex_id, new_spr_id) = new_ids;
    let mut tex_val = tpl.open.things.get(tpl.tex_id)?;
    tex_val.field("m_Name")?.set_text(name);
    let mut spr_val = tpl.open.things.get(tpl.spr_id)?;
    spr_val.field("m_Name")?.set_text(name);
    set_pptr(spr_val.field("m_RD")?.field("texture")?, 0, new_tex_id)?;
    if spr_val.get("m_SpriteAtlas").is_some() {
        set_pptr(spr_val.field("m_SpriteAtlas")?, 0, 0)?;
    }
    open.things.add_from(&tpl.open.things, tpl.tex_id, new_tex_id, &tex_val)?;
    open.things.add_from(&tpl.open.things, tpl.spr_id, new_spr_id, &spr_val)?;
    picture::replace(&mut open.things, new_tex_id, img)?;
    Ok(())
}

/// Finds a picture file for a mod hero in `assets/` (or `pictures/` / `heroes/<id>/overrides` in format 1).
fn find_picture(name: Option<&str>, hero_files: &EntityFiles, mod_files: &Files) -> Option<PathBuf> {
    let name = name?;
    mod_files.assets.get(name).or_else(|| hero_files.overrides.get(name)).cloned()
}

fn gacha_enum_name(group_enum: i64) -> Result<String> {
    ensure!((2..=16).contains(&group_enum), "不支持的 UP 池槽位编号 {group_enum}");
    Ok(format!("PickUpGacha{:02}", group_enum - 1))
}

impl Work<'_> {
    /// Queues automatic pickup pool(s) for all heroes defined in an enabled mod.
    pub(super) fn collect_pickups(&mut self, m: &Mod) -> Result<()> {
        for hero in &m.manifest.heroes {
            let cfg = hero.pickup.clone().unwrap_or_default();
            if !cfg.enabled {
                continue;
            }
            let hero_files = &m.files.heroes[&hero.id];
            let start = cfg.start.clone().unwrap_or_else(|| DEFAULT_START.into());
            let end = cfg.end.clone().unwrap_or_else(|| DEFAULT_END.into());
            // Validate dates early so mod build errors point straight to the mod.
            let start_ms = parse_kst_ms(&start)?;
            let end_ms = parse_kst_ms(&end)?;
            ensure!(start_ms < end_ms, "角色 {} 的 UP 池结束时间必须晚于开始时间", hero.id);

            let full_art = find_picture(cfg.character.as_deref(), hero_files, &m.files)
                .or_else(|| hero_files.slot_or_legacy(PortraitSlot::Full).cloned());
            let icon_art = hero_files.slot_or_legacy(PortraitSlot::Face).cloned();
            let bg = find_picture(cfg.background.as_deref(), hero_files, &m.files);
            let tab_bg = find_picture(cfg.tab_background.as_deref(), hero_files, &m.files);
            let logo = find_picture(cfg.logo.as_deref(), hero_files, &m.files);

            self.pickups.push(PendingPickup {
                tag: format!("Hero_{}", hero.id),
                hero_id: hero.id,
                weapon_id: 0,
                display_name: hero.name.of(LANGUAGES[0]).to_string(),
                background: bg.clone(),
                tab_background: tab_bg.clone(),
                logo,
                full_art,
                icon_art,
                lobby_banner: cfg.lobby_banner,
                start: start.clone(),
                end: end.clone(),
            });

            // Automatically pair the hero's exclusive weapon if declared (explicitly or via `gear.hero == Some(hero.id)`).
            let weapon_gear = match cfg.weapon {
                Some(wid) => m.manifest.gear.iter().find(|g| g.id == wid),
                None => m.manifest.gear.iter().find(|g| g.hero == Some(hero.id)),
            };
            if let Some(gear) = weapon_gear {
                let w_full = find_picture(gear.picture.as_deref(), hero_files, &m.files)
                    .or_else(|| find_picture(gear.icon.as_deref(), hero_files, &m.files));
                let w_bg = find_picture(cfg.weapon_background.as_deref(), hero_files, &m.files).or(bg);
                let w_tab_bg = find_picture(cfg.weapon_tab_background.as_deref(), hero_files, &m.files).or(tab_bg);
                let w_logo = find_picture(cfg.weapon_logo.as_deref(), hero_files, &m.files);
                self.pickups.push(PendingPickup {
                    tag: format!("Weapon_{}", gear.id),
                    hero_id: 0,
                    weapon_id: gear.id,
                    display_name: gear.name.of(LANGUAGES[0]).to_string(),
                    background: w_bg,
                    tab_background: w_tab_bg,
                    logo: w_logo,
                    full_art: w_full.clone(),
                    icon_art: w_full,
                    lobby_banner: cfg.lobby_banner,
                    start,
                    end,
                });
            }
        }
        Ok(())
    }

    /// Allocates expired pickup slots, places every enabled character mod's pickup pool(s) at the very front of
    /// `GachaInfo` (`GachaTabID = 1..=N`) and `Banner` (`BannerID = 1..=M`), emits self-contained Banner/Tab/PhoneBanner
    /// prefabs, and writes the server `gacha.banners` overlay.
    pub(super) fn build_pickups(&mut self) -> Result<()> {
        let pickups = std::mem::take(&mut self.pickups);
        if pickups.is_empty() {
            return Ok(());
        }

        // 1. Inspect vanilla `GachaInfo` to pick available expired pickup slots (`GachaGroupEnums` in 2..=16).
        let now_ms = current_unix_ms();
        let mut expired = Vec::<i64>::new();
        let mut active_pickups = Vec::<i64>::new();
        {
            let table = self.table("GachaInfo")?;
            for row in 0..table.rows.len() {
                let group = table.cell(row, "GachaGroupEnums")?.as_i64().unwrap_or(0);
                if !(2..=16).contains(&group) {
                    continue;
                }
                let end_str = table.cell(row, "GachaExposeEnd")?.as_str().unwrap_or("");
                let is_expired = parse_kst_ms(end_str).map_or(true, |end_ms| end_ms <= now_ms);
                if is_expired {
                    expired.push(group);
                } else {
                    active_pickups.push(group);
                }
            }
        }
        let mut pool_slots = Vec::<i64>::new();
        for s in PREFERRED_SLOTS {
            if expired.contains(&s) && !pool_slots.contains(&s) {
                pool_slots.push(s);
            }
        }
        for s in expired {
            if !pool_slots.contains(&s) {
                pool_slots.push(s);
            }
        }
        // Only fall back to active vanilla slots if an extreme number of character mods (>9) are enabled simultaneously.
        for s in active_pickups {
            if !pool_slots.contains(&s) {
                pool_slots.push(s);
            }
        }

        let count = pickups.len().min(pool_slots.len());
        let allocated: Vec<(i64, i64, PendingPickup)> = pickups
            .into_iter()
            .take(count)
            .enumerate()
            .map(|(idx, p)| (pool_slots[idx], idx as i64 + 1, p))
            .collect();
        let used_groups: HashSet<i64> = allocated.iter().map(|(g, _, _)| *g).collect();
        let shift = allocated.len() as i64;

        // 2. Shift all remaining vanilla `GachaTabID`s up by `+shift` so mod pickups sit strictly at `1..=shift`.
        let mut tab_remap = HashMap::<i64, i64>::new();
        {
            let table = self.table("GachaInfo")?;
            for row in 0..table.rows.len() {
                let group = table.cell(row, "GachaGroupEnums")?.as_i64().unwrap_or(0);
                if !used_groups.contains(&group) {
                    let old_tab = table.cell(row, "GachaTabID")?.as_i64().unwrap_or(0);
                    let new_tab = old_tab + shift;
                    tab_remap.insert(old_tab, new_tab);
                    *table.cell(row, "GachaTabID")? = new_tab.into();
                }
            }
            for (group, tab_id, p) in &allocated {
                let rows = table.matching(&one("GachaGroupEnums", json!(group)))?;
                let row = *rows.first().with_context(|| format!("GachaInfo 里找不到槽位 {group}"))?;
                let mut set = Map::new();
                set.insert("GachaTabID".into(), json!(tab_id));
                set.insert("GachaBannerPrefabName".into(), json!(p.display_name));
                set.insert("GachaProbablility".into(), json!(PICKUP_PROB_ID));
                set.insert("GachaExposeStart".into(), json!(p.start));
                set.insert("GachaExposeEnd".into(), json!(p.end));
                set.insert("HeroTID".into(), json!(p.hero_id));
                set.insert("InheritanceTID".into(), json!(p.weapon_id));
                set.insert("BonusItemID".into(), json!(0));
                set.insert("ResetCountsGold".into(), json!(PICKUP_GOLD));
                set.insert("ResetCountsDia".into(), json!(PICKUP_DIA));
                table.set(row, &set)?;
            }
        }

        // 3. Remap `RerollGachaInfo.GachaTabRefId` and existing `Banner` rows so vanilla links never break.
        if let Ok(reroll) = self.table("RerollGachaInfo") {
            for row in 0..reroll.rows.len() {
                if let Some(old_ref) = reroll.cell(row, "GachaTabRefId")?.as_i64() {
                    if let Some(&new_ref) = tab_remap.get(&old_ref) {
                        *reroll.cell(row, "GachaTabRefId")? = new_ref.into();
                    }
                }
            }
        }

        // 4. Exclude pickup-only mod heroes/weapons from Normal Gacha's client probability display (`GachaBan`).
        if let Ok(gban) = self.table("GachaBan") {
            let mut next_id = 200i64;
            for i in 0..gban.rows.len() {
                if let Some(id) = gban.cell(i, "GachaBanID").ok().and_then(|v| v.as_i64()) {
                    next_id = next_id.max(id);
                }
            }
            if let Some(sample_row) = gban.rows.first().cloned() {
                for (_, _, p) in &allocated {
                    next_id += 1;
                    gban.rows.push(sample_row.clone());
                    let idx = gban.rows.len() - 1;
                    let mut set = Map::new();
                    set.insert("GachaBanID".into(), json!(next_id));
                    set.insert("GachaBanType".into(), json!(3));
                    set.insert("GachaBanHeroID".into(), json!(p.hero_id));
                    set.insert("GachaBanWeaponID".into(), json!(p.weapon_id));
                    set.insert("NormalGachaTransferDate".into(), json!(p.end));
                    gban.set(idx, &set)?;
                }
            }
        }

        // 5. Build self-contained Banner & Tab prefabs, optional Lobby PhoneBanners, and server `gacha.banners`.
        let mut lobby_entries = Vec::<(String, i64)>::new();
        let mut server_banners = Map::new();
        let vanilla_gacha = self.game.source("gacha")?;
        let vanilla_banners = vanilla_gacha["banners"].as_object();

        for (group, tab_id, p) in &allocated {
            let enum_name = gacha_enum_name(*group)?;
            let start_ms = parse_kst_ms(&p.start)?;
            let end_ms = parse_kst_ms(&p.end)?;
            let key = group.to_string();

            let mut banner_obj = json!({
                "pickup": true,
                "hero": p.hero_id,
                "weapon": p.weapon_id,
                "start": start_ms,
                "end": end_ms,
                "gold": PICKUP_GOLD,
                "crystals": PICKUP_DIA,
            });
            // `hw_core::table::add` extends JSON arrays on existing keys; vanilla pickup slots 2..=16 already carry
            // the standard pickup `odds` (sum = 10_000, 1.00% EX target) and `tickets` ([302]). Only include those
            // array fields when introducing a slot key absent from vanilla `gacha_tables.json`.
            if vanilla_banners.is_none_or(|m| !m.contains_key(&key)) {
                banner_obj["odds"] = json!([
                    ["target", 5, 100],
                    ["mercenary", 1, 4500],
                    ["hero", 2, 1500],
                    ["weapon", 2, 1500],
                    ["hero", 3, 1000],
                    ["weapon", 3, 1000],
                    ["hero", 4, 200],
                    ["weapon", 4, 200],
                ]);
                banner_obj["tickets"] = json!([PICKUP_TICKET]);
            }
            server_banners.insert(key, banner_obj);

            self.make_gacha_prefabs(&enum_name, p)
                .with_context(|| format!("制作 UP 池「{}」界面失败", p.display_name))?;

            if p.lobby_banner {
                let phone_name = format!("UI_Image_Banner_PickUpMod_{}", p.tag);
                self.make_phone_banner(&phone_name, p)
                    .with_context(|| format!("制作大厅轮播条「{}」失败", p.display_name))?;
                lobby_entries.push((phone_name, *tab_id));
            }
        }

        self.tell_server("gacha", json!({"banners": server_banners}));

        // 6. Prepend mod lobby rolling banners at `BannerID = 1..=M` and update shifted vanilla `Banner` rows.
        if !lobby_entries.is_empty() {
            let banner_shift = lobby_entries.len() as i64;
            let table = self.table("Banner")?;
            let template_row = table
                .matching(&one("BannerType", json!(1)))?
                .first()
                .and_then(|&i| table.rows.get(i).cloned())
                .or_else(|| table.rows.first().cloned())
                .context("Banner 数据表为空")?;

            for row in 0..table.rows.len() {
                if let Some(old_id) = table.cell(row, "BannerID")?.as_i64() {
                    *table.cell(row, "BannerID")? = (old_id + banner_shift).into();
                }
                if table.cell(row, "BannerType")?.as_i64() == Some(1) {
                    if let Some(old_num) = table.cell(row, "BannerTypeNumber")?.as_i64() {
                        if let Some(&new_num) = tab_remap.get(&old_num) {
                            *table.cell(row, "BannerTypeNumber")? = new_num.into();
                        }
                    }
                }
            }

            let mut new_rows = Vec::with_capacity(lobby_entries.len());
            for (idx, (res_name, tab_id)) in lobby_entries.into_iter().enumerate() {
                table.rows.push(template_row.clone());
                let at = table.rows.len() - 1;
                let mut set = Map::new();
                set.insert("BannerID".into(), json!(idx as i64 + 1));
                set.insert("ExposeStart".into(), Json::Null);
                set.insert("ExposeEnd".into(), Json::Null);
                set.insert("BannerResourceFileName".into(), json!(res_name));
                set.insert("BannerType".into(), json!(1));
                set.insert("BannerTypeNumber".into(), json!(tab_id));
                table.set(at, &set)?;
                new_rows.push(table.rows.pop().expect("just pushed"));
            }
            new_rows.extend(std::mem::take(&mut table.rows));
            table.rows = new_rows;
        }

        Ok(())
    }

    fn make_gacha_prefabs(&mut self, enum_name: &str, p: &PendingPickup) -> Result<()> {
        let is_weapon = p.is_weapon();
        let (banner_tpl_key, tab_tpl_key, logo_needle) = if is_weapon {
            (WEAPON_BANNER_TEMPLATE, WEAPON_TAB_TEMPLATE, "MuYingying_LogoType_Weapon_")
        } else {
            (HERO_BANNER_TEMPLATE, HERO_TAB_TEMPLATE, "MuYingying_Logo_")
        };

        let bg_raw = p.background.as_deref().map(read_picture).transpose()?;
        let banner_bg = bg_raw.as_ref().map(prepare_banner_bg);
        let tab_bg = match p.tab_background.as_deref() {
            Some(path) => Some(prepare_tab_bg(&read_picture(path)?)),
            None => bg_raw.as_ref().map(prepare_tab_bg),
        };
        let logo_img = p.logo.as_deref().map(read_picture).transpose()?;
        let full_img = p
            .full_art
            .as_deref()
            .map(read_picture)
            .transpose()?
            .map(|img| if is_weapon { img } else { normalize_hero_full(&img) });
        let icon_img = p.icon_art.as_deref().map(read_picture).transpose()?;

        // --- A. Main Banner Prefab ---
        let banner_place = self
            .game
            .find(banner_tpl_key, "GameObject")
            .with_context(|| format!("游戏里找不到卡池模板 {banner_tpl_key}"))?;
        let banner_file = self.game.catalog.own_file(banner_place).context("banner template without file")?;
        let mut open = self.game.read(&banner_file)?;
        let hier = prefab_hierarchy(&open)?;
        let pairs = find_embedded_pairs(&open, logo_needle)?;
        let pair_of = |suffix: &str| -> Result<(i64, i64)> {
            pairs
                .iter()
                .find(|(n, _)| n.ends_with(suffix))
                .map(|(_, &ids)| ids)
                .with_context(|| format!("模板 {banner_tpl_key} 缺少内嵌贴图 {suffix}"))
        };
        let (logo_tex, logo_spr) = pair_of("_SC")?;
        let (bg_tex, bg_spr) = pair_of("_KR")?;
        let (art_tex, art_spr) = pair_of("_EN")?;
        let (unused_tc_tex, unused_tc_spr) = pair_of("_TC")?;
        let (unused_jp_tex, unused_jp_spr) = pair_of("_JP")?;

        let tiny = tiny_transparent();
        replace_embedded(&mut open, unused_tc_tex, unused_tc_spr, &format!("Mod_{}_Unused1", p.tag), &tiny)?;
        replace_embedded(&mut open, unused_jp_tex, unused_jp_spr, &format!("Mod_{}_Unused2", p.tag), &tiny)?;

        // Logo layer
        let logo_target = if let Some(img) = &logo_img {
            replace_embedded(&mut open, logo_tex, logo_spr, &format!("Mod_{}_Logo", p.tag), img)?;
            Some(logo_spr)
        } else {
            replace_embedded(&mut open, logo_tex, logo_spr, &format!("Mod_{}_LogoEmpty", p.tag), &tiny)?;
            None
        };
        let logo_path = if is_weapon { "/Typo/Image (1)" } else { "/Typo/Image" };
        patch_image_node(&mut open, &hier, |_, path, active| active && path.ends_with(logo_path), logo_target, true, false)?;

        // Background layer
        if let Some(bg) = &banner_bg {
            replace_embedded(&mut open, bg_tex, bg_spr, &format!("Mod_{}_BG", p.tag), bg)?;
            patch_image_node(
                &mut open,
                &hier,
                |name, path, active| active && name == "Image" && path.matches('/').count() == 1,
                Some(bg_spr),
                false,
                false,
            )?;
        } else {
            replace_embedded(&mut open, bg_tex, bg_spr, &format!("Mod_{}_BGUnused", p.tag), &tiny)?;
        }

        // Foreground character / weapon art layer
        if let Some(art) = &full_img {
            replace_embedded(&mut open, art_tex, art_spr, &format!("Mod_{}_Full", p.tag), art)?;
            if is_weapon {
                patch_image_node(
                    &mut open,
                    &hier,
                    |_, path, active| {
                        active && (path.ends_with("/Character/Char") || path.ends_with("/Character/Char_Shadow"))
                    },
                    Some(art_spr),
                    false,
                    true,
                )?;
            } else {
                patch_image_node(
                    &mut open,
                    &hier,
                    |_, path, active| active && path.ends_with("/Character/Char (1)"),
                    Some(art_spr),
                    false,
                    true,
                )?;
            }
        } else {
            replace_embedded(&mut open, art_tex, art_spr, &format!("Mod_{}_ArtUnused", p.tag), &tiny)?;
        }

        preload::complete(std::iter::once(&mut open))?;
        let target_banner_key = format!("Assets/AssetBundleResource/UI_Prefab/Gacha/{enum_name}Banner.prefab");
        self.give_copy(open, &target_banner_key, &format!("Gacha_{enum_name}Banner_{}", p.tag), banner_place)?;

        // --- B. Left Tab Prefab ---
        let tab_place = self
            .game
            .find(tab_tpl_key, "GameObject")
            .with_context(|| format!("游戏里找不到页签模板 {tab_tpl_key}"))?;
        let tab_file = self.game.catalog.own_file(tab_place).context("tab template without file")?;
        let mut open = self.game.read(&tab_file)?;
        let hier = prefab_hierarchy(&open)?;
        let pairs = find_embedded_pairs(&open, logo_needle)?;
        let pair_of = |suffix: &str| -> Result<(i64, i64)> {
            pairs
                .iter()
                .find(|(n, _)| n.ends_with(suffix))
                .map(|(_, &ids)| ids)
                .with_context(|| format!("模板 {tab_tpl_key} 缺少内嵌贴图 {suffix}"))
        };
        let (logo_tex, logo_spr) = pair_of("_SC")?;
        let (bg_tex, bg_spr) = pair_of("_KR")?;
        let (ic_tex, ic_spr) = pair_of("_EN")?;
        let (unused_tc_tex, unused_tc_spr) = pair_of("_TC")?;
        let (unused_jp_tex, unused_jp_spr) = pair_of("_JP")?;

        replace_embedded(&mut open, unused_tc_tex, unused_tc_spr, &format!("Mod_{}_TabU1", p.tag), &tiny)?;
        replace_embedded(&mut open, unused_jp_tex, unused_jp_spr, &format!("Mod_{}_TabU2", p.tag), &tiny)?;

        // Tab Logo
        let logo_target = if let Some(img) = &logo_img {
            replace_embedded(&mut open, logo_tex, logo_spr, &format!("Mod_{}_TabLogo", p.tag), img)?;
            Some(logo_spr)
        } else {
            replace_embedded(&mut open, logo_tex, logo_spr, &format!("Mod_{}_TabLogoEmpty", p.tag), &tiny)?;
            None
        };
        let tab_logo_path = if is_weapon { "/Image/Image (1)" } else { "/Image/Image (2)" };
        patch_image_node(&mut open, &hier, |_, path, active| active && path.ends_with(tab_logo_path), logo_target, true, false)?;

        // Tab Background strip
        if let Some(bg) = &tab_bg {
            replace_embedded(&mut open, bg_tex, bg_spr, &format!("Mod_{}_TabBG", p.tag), bg)?;
            patch_image_node(
                &mut open,
                &hier,
                |name, path, active| active && name == "Image" && path.matches('/').count() == 1,
                Some(bg_spr),
                false,
                false,
            )?;
        } else {
            replace_embedded(&mut open, bg_tex, bg_spr, &format!("Mod_{}_TabBGUnused", p.tag), &tiny)?;
        }

        // Tab right-side Hero Avatar / Weapon Full Art
        if let Some(ic) = &icon_img {
            replace_embedded(&mut open, ic_tex, ic_spr, &format!("Mod_{}_TabIcon", p.tag), ic)?;
            patch_image_node(
                &mut open,
                &hier,
                |_, path, active| active && path.ends_with("/Image/Image"),
                Some(ic_spr),
                false,
                true,
            )?;
        } else {
            replace_embedded(&mut open, ic_tex, ic_spr, &format!("Mod_{}_TabIconUnused", p.tag), &tiny)?;
        }

        preload::complete(std::iter::once(&mut open))?;
        let target_tab_key = format!("Assets/AssetBundleResource/UI_Prefab/Gacha/{enum_name}Tab.prefab");
        self.give_copy(open, &target_tab_key, &format!("Gacha_{enum_name}Tab_{}", p.tag), tab_place)?;
        Ok(())
    }

    fn make_phone_banner(&mut self, phone_name: &str, p: &PendingPickup) -> Result<()> {
        let place = self
            .game
            .find(PHONE_BANNER_TEMPLATE, "GameObject")
            .context("游戏里找不到大厅轮播模板 UI_Image_Banner_PickUpCha")?;
        let file = self.game.catalog.own_file(place).context("phone banner template without file")?;
        let mut open = self.game.read(&file)?;
        let hier = prefab_hierarchy(&open)?;

        let (tpl_file, _, tpl_spr_place) = self.template()?;
        let tpl_open = self.game.read(&tpl_file)?;
        let tpl_tex_id = tpl_open.thing(&self.game.catalog.id(tpl_spr_place), TEXTURE)?;
        let tpl_spr_id = tpl_open.thing(&self.game.catalog.id(tpl_spr_place), SPRITE)?;

        // Pick unused positive PathIDs well outside existing IDs in PhoneBanner.
        let mut next_pid = 9_100_000_000i64;
        while open.things.class(next_pid).is_some() {
            next_pid += 10;
        }

        // 1. Background strip
        let tab_bg = match p.tab_background.as_deref() {
            Some(path) => Some(prepare_tab_bg(&read_picture(path)?)),
            None => p.background.as_deref().map(read_picture).transpose()?.as_ref().map(prepare_tab_bg),
        };
        let tpl_sprite = SpriteTemplate { open: &tpl_open, tex_id: tpl_tex_id, spr_id: tpl_spr_id };
        if let Some(bg) = &tab_bg {
            let (tex_id, spr_id) = (next_pid + 1, next_pid + 2);
            embed_new_sprite(&mut open, &tpl_sprite, (tex_id, spr_id), &format!("{phone_name}_BG"), bg)?;
            patch_image_node(&mut open, &hier, |name, _, active| active && name == "Background", Some(spr_id), false, false)?;
        }

        // 2. Right-side character icon / weapon art
        if let Some(path) = &p.icon_art {
            let ic = read_picture(path)?;
            let (tex_id, spr_id) = (next_pid + 3, next_pid + 4);
            embed_new_sprite(&mut open, &tpl_sprite, (tex_id, spr_id), &format!("{phone_name}_Icon"), &ic)?;
            patch_image_node(&mut open, &hier, |name, _, active| active && name == "CharaIcon", Some(spr_id), false, true)?;
        }

        // 3. Title text (`Title Text (TMP)`): disable static LocalizingText key 1614 and write mod display name.
        let title_gos: HashSet<i64> = hier
            .iter()
            .filter_map(|(&id, (name, _, _))| (name == "Title Text (TMP)").then_some(id))
            .collect();
        for mb_id in open.things.of(SCRIPT) {
            let mb = open.things.get(mb_id)?;
            let Some(go_id) = mb.get("m_GameObject").and_then(|g| g.get("m_PathID")).and_then(Value::whole) else {
                continue;
            };
            if !title_gos.contains(&go_id) {
                continue;
            }
            if mb.get("_localizingKey").is_some() {
                open.things.change(mb_id, |v| {
                    v.field("m_Enabled")?.set_whole(0)?;
                    Ok(())
                })?;
            } else if mb.get("m_text").is_some() {
                open.things.change(mb_id, |v| {
                    v.field("m_text")?.set_text(&p.display_name);
                    Ok(())
                })?;
            }
        }

        preload::complete(std::iter::once(&mut open))?;
        let key = format!("Assets/AssetBundleResource/UI_Prefab/PhoneBanner/{phone_name}.prefab");
        self.give_copy(open, &key, phone_name, place)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kst_timestamps_match_original_table_builder() {
        // Mu Yingying in vanilla gacha_tables.json: "2026-10-08 10:00:00" KST -> 1791421200000
        assert_eq!(parse_kst_ms("2026-10-08 10:00:00").unwrap(), 1_791_421_200_000);
        // Clara in vanilla gacha_tables.json: "2026-11-30 10:00:00" KST -> 1796000400000
        assert_eq!(parse_kst_ms("2026-11-30 10:00:00").unwrap(), 1_796_000_400_000);
        assert!(parse_kst_ms("2026-01-01 00:00:00").unwrap() < parse_kst_ms("2035-12-31 23:59:59").unwrap());
    }

    #[test]
    fn gacha_enum_names_follow_client_convention() {
        assert_eq!(gacha_enum_name(2).unwrap(), "PickUpGacha01");
        assert_eq!(gacha_enum_name(8).unwrap(), "PickUpGacha07");
        assert_eq!(gacha_enum_name(9).unwrap(), "PickUpGacha08");
        assert_eq!(gacha_enum_name(16).unwrap(), "PickUpGacha15");
        assert!(gacha_enum_name(1).is_err());
        assert!(gacha_enum_name(17).is_err());
    }

    #[test]
    fn vanilla_pickup_slots_already_hold_standard_odds_and_tickets() {
        let (_, raw) = hw_core::table::SOURCES.iter().find(|(n, _)| *n == "gacha").unwrap();
        let root: Json = serde_json::from_str(raw).unwrap();
        let banners = root["banners"].as_object().unwrap();
        for slot in PREFERRED_SLOTS {
            let b = banners.get(&slot.to_string()).unwrap();
            assert_eq!(b["pickup"], json!(true));
            assert_eq!(b["tickets"], json!([PICKUP_TICKET]));
            let sum: u64 = b["odds"].as_array().unwrap().iter().map(|o| o[2].as_u64().unwrap()).sum();
            assert_eq!(sum, 10_000, "slot {slot} odds sum mismatch");
        }
    }
}

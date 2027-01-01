//! Backend bilingual (Simplified Chinese / English) localization helpers for launcher data, catalog, roster, events, and messages.

use std::collections::{BTreeMap, HashMap};

use hw_core::catalog::{catalog, catalog_en, launcher_tables, GearEntry, ItemEntry, RoadEntry, SkillEntry};
use hw_core::growth_tables::growth_tables;
use hw_core::item_tables::{item_tables, ItemBox};
use hw_core::storage::edit_ops::MAX_AMOUNT;
use hw_core::storage::event_ops::EventChoice;
use hw_core::storage::growth_edit::{all_option_choices, grade_name, OptionChoices, Roster};
use hw_core::table::{COSTUME_IDS, GEAR_IDS, HERO_IDS};
use serde::Serialize;

use crate::checks::Check;
use crate::hwmi::HwmiStatus;
use crate::mods::{InSave, ModList};
use crate::update::{UpdateInfo, UpdateState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn from_opt(raw: Option<&str>) -> Option<Self> {
        match raw.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("en") => Some(Self::En),
            Some(s) if s.eq_ignore_ascii_case("zh") => Some(Self::Zh),
            _ => None,
        }
    }

    pub fn from_code(code: &str) -> Self {
        if code.eq_ignore_ascii_case("en") {
            Self::En
        } else {
            Self::Zh
        }
    }

    pub fn is_en(self) -> bool {
        self == Self::En
    }
}

#[derive(Serialize)]
pub struct CatalogViewOwned {
    items: Vec<ItemEntry>,
    gear: Vec<GearEntry>,
    unused_items: Vec<ItemEntry>,
    unused_gear: Vec<GearEntry>,
    skills: HashMap<i32, SkillEntry>,
    heroes: HashMap<i32, (String, String)>,
    boxes: &'static HashMap<i32, ItemBox>,
    links: serde_json::Value,
    roads: BTreeMap<u8, RoadEntry>,
    gift_points: (&'static [i64], [i64; 2]),
    kinds: HashMap<u8, String>,
    kind_icons: &'static HashMap<u8, String>,
    traits: Vec<(u16, String, String, u8, &'static str)>,
    weapon_skills: HashMap<i32, u8>,
    grades: Vec<String>,
    options: BTreeMap<i32, OptionChoices>,
    mod_ids: BTreeMap<&'static str, (i32, i32)>,
    mod_skins: bool,
    max_amount: i64,
    max_gear: i32,
    max_mail_lines: usize,
}

/// Builds the full English launcher catalog by overlaying `catalog_en()` onto the live runtime catalog (preserving mod additions).
pub fn english_catalog(max_gear: i32, max_mail_lines: usize) -> CatalogViewOwned {
    let c = catalog();
    let en = catalog_en();
    let rarity = |id: u16| growth_tables().trait_rarity(id).unwrap_or(0);

    let map_item = |row: &ItemEntry| -> ItemEntry {
        if let Some((name, groups, kind, use_txt, story)) = en.items.get(&row.0) {
            ItemEntry(row.0, name.clone(), row.2.clone(), row.3, groups.clone(), kind.clone(), use_txt.clone(), story.clone(), row.8)
        } else {
            row.clone()
        }
    };
    let map_gear = |row: &GearEntry| -> GearEntry {
        if let Some((name, of_set, effects, story)) = en.gear.get(&row.0) {
            GearEntry(row.0, name.clone(), row.2.clone(), row.3, row.4, row.5, of_set.clone(), effects.clone(), story.clone())
        } else {
            row.clone()
        }
    };

    let items = c.items.iter().map(map_item).collect();
    let unused_items = c.unused_items.iter().map(map_item).collect();
    let gear = c.gear.iter().map(map_gear).collect();
    let unused_gear = c.unused_gear.iter().map(map_gear).collect();

    let skills = c
        .skills
        .iter()
        .map(|(&id, s)| {
            let mapped = if let Some((name, texts, facts)) = en.skills.get(&id) {
                SkillEntry(name.clone(), s.1.clone(), texts.clone(), facts.clone())
            } else {
                s.clone()
            };
            (id, mapped)
        })
        .collect();

    let heroes = c
        .heroes
        .iter()
        .map(|(&id, (name, art))| (id, (en.heroes.get(&id).cloned().unwrap_or_else(|| name.clone()), art.clone())))
        .collect();

    let mut links = launcher_tables().clone();
    if let Some(obj) = links.as_object_mut() {
        if let Some(accs) = obj.get_mut("accessories").and_then(serde_json::Value::as_object_mut) {
            for (k, v) in accs.iter_mut() {
                if let Ok(id) = k.parse::<i32>() {
                    if let (Some((name, desc)), Some(arr)) = (en.accessories.get(&id), v.as_array_mut()) {
                        if arr.len() >= 3 {
                            arr[0] = serde_json::Value::String(name.clone());
                            arr[2] = serde_json::Value::String(desc.clone());
                        }
                    }
                }
            }
        }
        if let Some(origins) = obj.get_mut("origins").and_then(serde_json::Value::as_object_mut) {
            for (k, v) in origins.iter_mut() {
                if let Ok(id) = k.parse::<i32>() {
                    if let Some(en_orig) = en.origins.get(&id) {
                        *v = en_orig.clone();
                    }
                }
            }
        }
    }

    let roads = c
        .roads
        .iter()
        .map(|(&kind, r)| {
            let mapped = if let Some((name, lvs)) = en.roads.get(&kind) {
                let levels = r
                    .1
                    .iter()
                    .enumerate()
                    .map(|(idx, (zh_n, zh_e, plus))| {
                        lvs.get(idx)
                            .map(|(en_n, en_e)| (en_n.clone(), en_e.clone(), *plus))
                            .unwrap_or_else(|| (zh_n.clone(), zh_e.clone(), *plus))
                    })
                    .collect();
                RoadEntry(name.clone(), levels)
            } else {
                r.clone()
            };
            (kind, mapped)
        })
        .collect();

    let kinds = c
        .kinds
        .iter()
        .map(|(&sub, name)| (sub, en.kinds.get(&sub).cloned().unwrap_or_else(|| name.clone())))
        .collect();

    let traits = c
        .traits
        .iter()
        .map(|(&id, (name, effect, icon))| {
            let (n, e) = en
                .traits
                .get(&id)
                .map(|(n, e)| (n.clone(), e.clone()))
                .unwrap_or_else(|| (name.clone(), effect.clone()));
            (id, n, e, rarity(id), icon.as_str())
        })
        .collect();

    let mut options = all_option_choices();
    for (_, stats) in options.values_mut() {
        for (stat_id, stat_name, _, _, _) in stats.iter_mut() {
            if let Some(en_name) = en.stats.get(stat_id) {
                *stat_name = en_name.clone();
            }
        }
    }

    CatalogViewOwned {
        items,
        gear,
        unused_items,
        unused_gear,
        skills,
        heroes,
        boxes: item_tables().boxes(),
        links,
        roads,
        gift_points: growth_tables().gift_points(),
        kinds,
        kind_icons: &c.kind_icons,
        traits,
        weapon_skills: c
            .gear
            .iter()
            .chain(&c.unused_gear)
            .map(|g| (g.0, growth_tables().max_skill_of_weapon(g.0)))
            .filter(|(_, max)| *max > 1)
            .collect(),
        grades: (1..=11).map(grade_name).collect(),
        options,
        mod_ids: [("heroes", HERO_IDS), ("things", GEAR_IDS), ("skins", COSTUME_IDS)]
            .map(|(kind, ids)| (kind, (*ids.start(), *ids.end())))
            .into(),
        mod_skins: growth_tables().has_mod_skins(),
        max_amount: MAX_AMOUNT,
        max_gear,
        max_mail_lines,
    }
}

pub fn localize_roster(roster: &mut Roster) {
    let c = catalog();
    let en = catalog_en();

    let class_by_zh: HashMap<String, &str> = en
        .classes
        .iter()
        .map(|(&id, en_name)| (c.class_name(id), en_name.as_str()))
        .collect();
    let kind_by_zh: HashMap<&str, &str> = c
        .kinds
        .iter()
        .filter_map(|(k, zh)| en.kinds.get(k).map(|en_k| (zh.as_str(), en_k.as_str())))
        .collect();
    let hero_by_zh: HashMap<&str, &str> = c
        .heroes
        .iter()
        .filter_map(|(id, (zh, _))| en.heroes.get(id).map(|en_h| (zh.as_str(), en_h.as_str())))
        .collect();

    for h in &mut roster.heroes {
        if let Some(name) = en.heroes.get(&h.id) {
            h.name = name.clone();
        }
        for cls in &mut h.classes {
            if let Some(&en_cls) = class_by_zh.get(cls.as_str()) {
                *cls = en_cls.to_string();
            }
        }
        for step in &mut h.steps {
            for choice in &mut step.choices {
                if let Some(en_cls) = en.classes.get(&choice.id) {
                    choice.name = en_cls.clone();
                }
                for sk in &mut choice.skills {
                    if let Some((en_sk, _, _)) = en.skills.get(&sk.id) {
                        sk.name = en_sk.clone();
                    }
                }
            }
            for (sid, sname, _) in &mut step.skills {
                if let Some((en_sk, _, _)) = en.skills.get(sid) {
                    *sname = en_sk.clone();
                }
            }
        }
        for sk in h.skills.iter_mut().chain(&mut h.learnable).chain(&mut h.demigod_skills) {
            if let Some((en_sk, _, _)) = en.skills.get(&sk.id) {
                sk.name = en_sk.clone();
            }
        }
        for skin in &mut h.skins {
            if let Some(en_skin) = en.skins.get(&skin.id) {
                skin.name = en_skin.as_str();
            }
        }
        if let Some(own) = &mut h.own_weapon {
            if let Some((en_name, _, _, _)) = en.gear.get(&own.id) {
                own.name = en_name.clone();
            }
        }
    }

    for (id, name, _) in &mut roster.missing {
        if let Some(en_name) = en.heroes.get(id) {
            *name = en_name.clone();
        }
    }

    for g in &mut roster.gear {
        if let Some((en_name, _, _, _)) = en.gear.get(&g.id) {
            g.name = en_name.clone();
        }
        if let Some(&en_kind) = kind_by_zh.get(g.kind.as_str()) {
            g.kind = en_kind.to_string();
        }
        if let Some(&en_hero) = hero_by_zh.get(g.hero.as_str()) {
            g.hero = en_hero.to_string();
        }
    }
}

pub fn localize_events(choice: &mut EventChoice) {
    let en = catalog_en();
    for ev in &mut choice.events {
        if let Some((name, channel, part, story)) = en.events.get(&ev.id) {
            ev.name = name.as_str();
            if let (Some((_, idx)), Some(en_ch)) = (ev.channel, channel.as_deref()) {
                ev.channel = Some((en_ch, idx));
            }
            ev.part = part.as_str();
            ev.story = story.as_str();
        }
    }
}

fn translate_count_tag(tag: &str) -> String {
    const PREFIXES: [(&str, &str); 14] = [
        ("新角色 ", "New Vanguards: "),
        ("新服装 ", "New Costumes: "),
        ("新装备 ", "New Gear: "),
        ("新道具 ", "New Items: "),
        ("图片 ", "Images: "),
        ("聊天 ", "Chats: "),
        ("剧情 ", "Stories: "),
        ("帖子 ", "Posts: "),
        ("声音 ", "Audio: "),
        ("模型 ", "Models: "),
        ("角色 ", "Vanguards: "),
        ("服装 ", "Costumes: "),
        ("装备 ", "Gear: "),
        ("道具 ", "Items: "),
    ];
    for (zh, en) in PREFIXES {
        if let Some(rest) = tag.strip_prefix(zh) {
            return format!("{en}{rest}");
        }
    }
    if let Some(rest) = tag.strip_prefix("技能 ") {
        return format!("Skills: {rest}");
    }
    if let Some(rest) = tag.strip_prefix("文字 ") {
        return format!("Texts: {rest}");
    }
    if let Some(rest) = tag.strip_prefix("数据 ") {
        return format!("Data rows: {rest}");
    }
    tag.to_string()
}

pub fn localize_mod_list(list: &mut ModList) {
    if let Some(p) = &mut list.problem {
        *p = translate_message(p);
    }
    for m in &mut list.mods {
        m.content = m.content.iter().map(|t| translate_count_tag(t)).collect();
        if let Some(p) = &mut m.problem {
            *p = translate_message(p);
        }
        m.notes = m.notes.iter().map(|n| translate_message(n)).collect();
    }
}

pub fn localize_in_save(items: &mut [InSave]) {
    for item in items {
        if item.name == "找不到的 Mod" {
            item.name = "Missing Mod".into();
        } else if item.name == "安全模式已暂停全部 Mod" {
            item.name = "All Mods paused in Safe Mode".into();
        }
        item.things = item.things.iter().map(|t| translate_count_tag(t)).collect();
    }
}

pub fn localize_hwmi_status(st: &mut HwmiStatus) {
    if let Some(p) = &mut st.problem {
        *p = translate_message(p);
    }
    for m in &mut st.mods {
        if let Some(p) = &mut m.problem {
            *p = translate_message(p);
        }
    }
}

pub fn localize_update_info(info: &mut UpdateInfo) {
    info.message = match info.state {
        UpdateState::Offline => "Offline mode disables online update checks.".into(),
        UpdateState::UpToDate => format!("Already up to date (v{}).", info.current),
        UpdateState::UpdateAvailable => {
            if let Some(latest) = &info.latest {
                format!("New version v{latest} available (current v{}).", info.current)
            } else {
                translate_message(&info.message)
            }
        }
        UpdateState::Error => translate_message(&info.message),
    };
}

pub fn localize_checks(checks: &mut [Check]) {
    for c in checks {
        c.title = match c.title {
            "游戏位置" => "Game Location",
            "游戏版本" => "Game Build",
            "游戏盘空间" => "Game Disk Space",
            "启动前检查" => "Pre-Launch Check",
            "游戏补丁" => "Game Patch",
            "HWMI 换装工具" => "HWMI Costume Tool",
            "程序文件" => "Launcher Files",
            "当前存档" => "Current Save",
            "存档文件夹" => "Save Folder",
            "剩余空间" => "Free Disk Space",
            "本地服务" => "Local Server",
            "游戏连接" => "Game Connection",
            other => other,
        };
        c.text = translate_message(&c.text);
    }
}

/// Translates backend toast messages, error strings, notices, self-check texts, and save-edit previews into English.
pub fn translate_message(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed {
        "设置已保存" => return "Settings saved".into(),
        "正在启动游戏" => return "Launching game...".into(),
        "备份完成" => return "Backup created".into(),
        "已换成这份存档。之前的存档也自动备份了" => {
            return "Switched to this save. Your previous save was automatically backed up.".into();
        }
        "名字已保存" => return "Name saved".into(),
        "已移到回收站" => return "Moved to Recycle Bin".into(),
        "已移到回收站，还可以找回" => return "Moved to Recycle Bin (recoverable)".into(),
        "已放回备份列表" => return "Restored to backups".into(),
        "已从回收站找回" => return "Restored from Recycle Bin".into(),
        "已彻底删除" => return "Permanently deleted".into(),
        "回收站已经是空的" => return "Recycle Bin is already empty".into(),
        "已导入到存档列表。点“换成这份”就能使用" => {
            return "Imported into backups. Click \"Switch to This\" to use it.".into();
        }
        "新存档已建好。之前的存档也自动备份了" => {
            return "New save created. Your previous save was automatically backed up.".into();
        }
        "version.dll 与随包补丁或安装记录不符。已保留原文件，请先在其他 Mod 管理器中确认来源" => {
            return "version.dll does not match the bundled patch or install record. Existing file kept; check its source in other Mod managers first.".into();
        }
        "发现来源未确认的 version.dll.hwps_backup。已保留，请核对备份后再安装" => {
            return "Unverified version.dll.hwps_backup found and kept. Verify that backup before installing.".into();
        }
        "hw_patch.ini 来源不明或已被修改，已保留" => {
            return "hw_patch.ini is from an unknown source or was modified; existing file kept.".into();
        }
        "不能将启动器运行目录作为游戏目录" => {
            return "Cannot use the launcher's own runtime folder as the game directory.".into();
        }
        "补丁安装记录损坏，已停止操作" => {
            return "Patch install record is damaged; operation aborted.".into();
        }
        "补丁安装记录属于其他目录" => {
            return "Patch install record belongs to a different directory.".into();
        }
        "缺少启动器随包的 version.dll。请核对安装包是否完整，从原安装包重新解压后重试。不要改动系统目录中的同名文件" => {
            return "Bundled version.dll is missing. Re-extract the complete release archive and retry without touching Windows system DLLs.".into();
        }
        "Steam 正在更新游戏，或者有更新等待安装。请先在 Steam 里完成更新，再点“重新检查”。存档没有受影响" => {
            return "Steam is updating the game or has an update pending. Finish updating in Steam, then click Recheck. Your save is unaffected.".into();
        }
        "等了很久游戏也没有出现。请看看 Steam 有没有弹出窗口，然后再试一次" => {
            return "Timed out waiting for the game window. Check if Steam showed a prompt, then try again.".into();
        }
        "压缩包有密码。请先手动解压，再点「导入文件夹」导入" => {
            return "This archive is password-protected. Extract it manually first, then use \"Import Folder\".".into();
        }
        "不支持直接导入分卷 RAR 压缩包。请先手动解压，再点「导入文件夹」导入" => {
            return "Multi-volume RAR archives cannot be imported directly. Extract it manually first, then use \"Import Folder\".".into();
        }
        "不支持这个文件格式，或者压缩包已经损坏。支持 .zip、.7z、.rar 压缩包，也可以先手动解压后点「导入文件夹」" => {
            return "Unsupported file format or damaged archive. Supports .zip, .7z, .rar, or extract manually and use \"Import Folder\".".into();
        }
        "离线模式已停用在线更新检查" => return "Offline mode disables online update checks.".into(),
        "连接 GitHub 失败，请检查网络或代理设置" | "连接 GitHub 失败，请检查网络或代理设置，也可直接打开 GitHub 发布页查看" => {
            return "Failed to connect to GitHub. Check your network/proxy settings or open the GitHub Releases page directly.".into();
        }
        "等待 GitHub 响应超时或连接中断，请稍后再试" | "连接 GitHub 超时，请稍后再试" => {
            return "Connection to GitHub timed out. Please try again later.".into();
        }
        "GitHub 查询次数暂时受限，请稍后再试，或直接打开 GitHub 发布页查看" => {
            return "GitHub API rate limit reached. Try again later or open the GitHub Releases page directly.".into();
        }
        "GitHub 上还没有公开发布的版本" => return "No public GitHub releases found yet.".into(),
        "GitHub 返回的数据格式无法解析，请稍后再试" => return "Could not parse GitHub release response. Try again later.".into(),
        "已安装" => return "Installed".into(),
        "尚未安装，启动前检查通过后自动安装" => {
            return "Not installed yet; will install automatically after pre-launch check passes.".into();
        }
        "可以安装或更新补丁" => return "Ready to install or update patch".into(),
        "将复用相同的 version.dll，无需替换" => return "Reusing identical version.dll (no replacement needed)".into(),
        "完好" => return "Healthy".into(),
        "有权限创建文件" => return "Writable".into(),
        "正常运行" => return "Running normally".into(),
        "常用端口被别的程序占用，已自动换了一个，不影响使用" => {
            return "Default port was busy; automatically switched to a free port.".into();
        }
        "已经连上" => return "Connected".into(),
        "游戏开着，但还没有连上本地服务。刚打开时是正常的" => {
            return "Game is open, waiting to connect to local server (normal right after launch).".into();
        }
        "退出游戏后可检查补丁是否能更新" => return "Close the game to check patch updates.".into(),
        "未找到 Steam 清单，无法核对版本号" => return "Steam manifest not found; unable to verify build number.".into(),
        "请先设置游戏目录" => return "Please select the game folder first.".into(),
        "正在准备 Mod，请稍等" => return "Preparing Mods, please wait...".into(),
        "上一个操作还没有完成，请稍等" => return "Another operation is still running, please wait.".into(),
        "游戏正在启动，请稍等" => return "Game is launching, please wait...".into(),
        "游戏正在运行，请先退出游戏再操作" => return "Game is running. Please close the game first.".into(),
        "游戏正在运行。请先退出游戏，再改存档" => return "Game is running. Please close it before editing saves.".into(),
        "游戏正在启动。请等它打开并退出后再改存档" => {
            return "Game is launching. Please wait for it to open and exit before editing saves.".into();
        }
        "游戏正在运行，请退出后再修改游戏位置或端口" => {
            return "Game is running. Close it before changing game folder or port.".into();
        }
        "游戏正在启动，请稍后再修改游戏位置或端口" => {
            return "Game is launching. Wait before changing game folder or port.".into();
        }
        "离线模式已停用在线链接，请手动复制网址在浏览器打开" => {
            return "Offline mode disables external links. Please copy the URL and open it manually.".into();
        }
        "离线模式已停用在线公告" => return "Offline mode disables online announcements.".into(),
        "安全模式仅使用临时副本，请返回正常模式管理存档" => {
            return "Safe Mode uses a temporary copy. Return to normal mode to manage saves.".into();
        }
        "安全模式已暂停 Mod，请返回正常模式" => {
            return "Mods are paused in Safe Mode. Return to normal mode first.".into();
        }
        "安全模式不导入 Mod，请返回正常模式" => {
            return "Cannot import Mods in Safe Mode. Return to normal mode first.".into();
        }
        "安全模式不更改 HWMI 启用列表，请返回正常模式" => {
            return "Cannot change HWMI mods in Safe Mode. Return to normal mode first.".into();
        }
        "安全模式不删除 HWMI Mod，请返回正常模式" => {
            return "Cannot delete HWMI mods in Safe Mode. Return to normal mode first.".into();
        }
        "启动器已内置客制版 HWMI 换装工具，无需导入原版工具包；请直接导入角色换装 Mod 压缩包或文件夹" => {
            return "Custom HWMI runtime is already built in—no need to import the original tool pack. Import character costume Mod archives or folders directly.".into();
        }
        "启动器已内置客制版 HWMI 换装工具，无需再导入原版工具包" => {
            return "Custom HWMI runtime is already built in; no need to import an external tool pack.".into();
        }
        "启动器已内置客制版 HWMI 换装工具，无需手动移除，可在页面直接关闭总开关" => {
            return "Custom HWMI runtime is built in and cannot be removed; use the master switch to pause it.".into();
        }
        "没有找到 mod.json，也没有找到有效的 HWMI 换装配置（.ini）。如果里面还有嵌套压缩包，请先解压出来" => {
            return "No mod.json or valid HWMI costume config (.ini) found. If there is a nested archive inside, extract it first.".into();
        }
        "文件夹里没有找到有效的 .ini 配置文件" => return "No active .ini config files found in this folder.".into(),
        "没有在 Steam 里找到地平线行者。请手动选择游戏所在的文件夹" => {
            return "Could not find Horizon Walker in Steam libraries. Please select the game folder manually.".into();
        }
        "当前是全新存档，还没有进度，不需要备份" => {
            return "Current save is brand new with no progress yet—no backup needed.".into();
        }
        "名字不能为空" => return "Name cannot be empty.".into(),
        "请填写邮件标题" => return "Please enter a mail subject.".into(),
        "请至少选一样东西" => return "Please select at least one item or currency.".into(),
        "已切换回按日期自动安排活动" => return "Switched back to automatic event calendar.".into(),
        "补丁已移除，游戏目录已还原" => return "Patch removed and game directory restored.".into(),
        "已移除补丁，游戏目录已还原" => return "Patch removed and game directory restored.".into(),
        "没有打开文件夹" => return "Failed to open folder.".into(),
        "没有打开浏览器" => return "Failed to open browser.".into(),
        "没有打开选择窗口" => return "Failed to open file dialog.".into(),
        "内置 HWMI 组件缺失，请从完整发布包重新解压" => {
            return "Built-in HWMI files are missing. Please re-extract the full release package.".into();
        }
        "缺少 assets.pak，启动器的图片显示不出来，不影响游戏。从安装包重新解压就能恢复" => {
            return "Missing assets.pak: launcher icons/art cannot display (gameplay is unaffected). Re-extract the release package to restore.".into();
        }
        "跳过新手教程：前 5 关算作通关，教程角色加入队伍" => {
            return "Skip Tutorial: first 5 stages cleared and tutorial Vanguards recruited.".into();
        }
        "装备背包和护卫名额扩充到最大" => {
            return "Gear inventory and Vanguard roster capacity expanded to maximum.".into();
        }
        "今日愿望入场券与愿望关卡状态已重置" => {
            return "Today's Wish entry tickets and daily Wish stage completions have been reset.".into();
        }
        "今日讨伐入场券与购买次数已重置" => {
            return "Today's Bounty entry tickets and daily purchase count have been reset.".into();
        }
        _ => {}
    }

    // Pattern-based translations for dynamic backend strings
    if let Some(count) = trimmed.strip_suffix(" 名已拥有角色的技能已升至满级") {
        return format!("Maxed learned skills for {count} owned Vanguard(s).");
    }
    if let Some(count) = trimmed.strip_suffix(" 名已拥有角色的服装已全部解锁") {
        return format!("Unlocked all regular costumes for {count} owned Vanguard(s).");
    }
    if let Some(rest) = trimmed.strip_prefix("为 ") {
        if let Some((unlocked, tail)) = rest.split_once(" 名角色解锁半神化（默认「西风的神威」Lv.5）") {
            if let Some(raised) = tail.strip_prefix("，其中 ").and_then(|s| s.strip_suffix(" 名同步提升至 EX 品级")) {
                return format!(
                    "Unlocked Demigod Awakening (Might of the West Wind Lv.5) for {unlocked} Vanguard(s) ({raised} promoted to EX)."
                );
            }
            return format!("Unlocked Demigod Awakening (Might of the West Wind Lv.5) for {unlocked} Vanguard(s).");
        }
    }
    if let Some(rest) = trimmed.strip_prefix("解锁 ") {
        if let Some(count) = rest.strip_suffix(" 个圣所") {
            return format!("Unlocked {count} Sanctuary background(s).");
        }
    }
    if let Some((count, tail)) = trimmed.split_once(" 种饰品各增加 ") {
        if let Some((step, cap)) = tail.split_once(" 件（单种上限 ") {
            if let Some(cap) = cap.strip_suffix(" 件）") {
                return format!("Added +{step} to {count} accessory type(s) (cap {cap} each).");
            }
        }
    }
    if trimmed.contains("好感度升至满级") || trimmed.contains("标记为已完成") {
        const KINDS: [(&str, &str); 4] = [
            (" 名角色好感度升至满级", "Vanguard(s) raised to max affection"),
            (" 段轻语聊标记为已完成", "Whisper chat(s) completed"),
            (" 条轻语Plus 标记为已完成", "Whisper Plus post(s) completed"),
            (" 个好感事件的首次奖励照发", "affection event(s) paid first-time rewards"),
        ];
        let part = |seg: &str| KINDS.iter().find_map(|(zh, en)| seg.strip_suffix(zh).map(|n| format!("{n} {en}")));
        if let Some(parts) = trimmed.split('，').map(part).collect::<Option<Vec<_>>>() {
            return format!("{}.", parts.join("; "));
        }
    }
    if trimmed.contains("普通裂缝") || trimmed.contains("深层裂缝") {
        let mut parts = Vec::new();
        for seg in trimmed.split('，') {
            if let Some(n) = seg.strip_suffix(" 个普通裂缝的本周奖励进度已重置（保留历史最高层数）") {
                parts.push(format!("Reset weekly rewards for {n} normal Rift(s) (highest floor kept)"));
            } else if let Some(n) = seg.strip_suffix(" 个深层裂缝的本周层数与奖励进度已清空") {
                parts.push(format!("Reset weekly progress for {n} Deep Rift(s)"));
            }
        }
        if !parts.is_empty() {
            return format!("{}.", parts.join("; "));
        }
    }
    if let Some(rest) = trimmed.strip_prefix("剩余 ") {
        return format!("{rest} free");
    }
    if let Some(rest) = trimmed.strip_prefix("支持当前版本 ") {
        return format!("Supported build {rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("已导出，文件只保存在这台电脑上：") {
        return format!("Exported locally to: {rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("已内置") {
        return translate_hwmi_check("Built-in", rest);
    }
    if let Some(rest) = trimmed.strip_prefix("已就绪") {
        return translate_hwmi_check("Ready", rest);
    }
    if let Some(rest) = trimmed.strip_prefix("补丁已安装（端口 ") {
        if let Some(port) = rest.strip_suffix('）') {
            return format!("Patch installed (port {port})");
        }
    }
    if let Some(rest) = trimmed.strip_prefix("已删除 HWMI 换装 Mod「") {
        if let Some(id) = rest.strip_suffix('」') {
            return format!("Deleted HWMI costume Mod \"{id}\"");
        }
    }
    if let Some(rest) = trimmed.strip_prefix("HWMI 换装 Mod「") {
        if let Some((id, tail)) = rest.split_once('」') {
            let mut out = format!("HWMI costume Mod \"{id}\" imported and enabled");
            if tail.contains("hwmi_mods_replaced") {
                out.push_str(". Previous version moved to hwmi_mods_replaced");
            }
            return out;
        }
    }
    if let Some(rest) = trimmed.strip_prefix("邮件已发送，请在游戏的邮箱里领取，") {
        let days = rest.split_whitespace().next().unwrap_or("30");
        let backup = if rest.contains("自动备份") { " (save backed up first)" } else { "" };
        return format!("Mail sent! Claim it in-game within {days} days{backup}.");
    }
    if let Some(rest) = trimmed.strip_prefix("已导出到 ") {
        return format!("Exported to {rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("游戏版本号为 ") {
        if let Some((build, tail)) = rest.split_once("，本程序支持 ") {
            let expected = tail.split('。').next().unwrap_or(tail);
            return format!("Game build is {build}, while this launcher supports {expected}. Please use a matching launcher release.");
        }
    }
    if let Some(rest) = trimmed.strip_prefix("已删除「") {
        if let Some(name) = rest.strip_suffix("」，但剩余 Mod 暂时无法生效，请查看页面提示") {
            return format!("Deleted \"{name}\", but remaining Mods failed to load—check the notice on this page.");
        }
        if let Some(name) = rest.strip_suffix('」') {
            return format!("Deleted \"{name}\"");
        }
    }
    if let Some(rest) = trimmed.strip_prefix("已将 ") {
        if let Some(count) = rest
            .strip_suffix(" 份备份移到回收站，还可以找回")
            .or_else(|| rest.strip_suffix(" 份备份移到回收站"))
        {
            return format!("Moved {count} backup(s) to Recycle Bin (recoverable).");
        }
    }
    if let Some(rest) = trimmed.strip_prefix("已清空回收站，") {
        if let Some(count) = rest
            .strip_prefix("共彻底删除 ")
            .and_then(|s| s.strip_suffix(" 份存档"))
            .or_else(|| rest.strip_prefix("彻底删除了 ").and_then(|s| s.strip_suffix(" 份备份")))
        {
            return format!("Emptied Recycle Bin ({count} save(s) permanently deleted).");
        }
    }

    // Fallback: replace common Chinese edit/system phrases cleanly so save-edit previews & error chains stay readable in English.
    let mut s = trimmed.to_string();
    for (zh, en) in [
        ("启动游戏失败：", "Failed to launch game: "),
        ("安装补丁失败：", "Failed to install patch: "),
        ("移除补丁失败：", "Failed to remove patch: "),
        ("修复补丁失败：", "Failed to repair patch: "),
        ("邮件没有发送：", "Mail not sent: "),
        ("光辉币", "Gold"),
        ("星辉结晶", "Extersium"),
        ("信仰等级", "Faith Lv."),
        ("主线关卡", "Main Stages"),
        ("支线关卡", "Side Stages"),
        ("全部通关", "all cleared"),
        ("改为 ", "set to "),
        ("变成 ", "set to "),
        ("增加 ", "add "),
        ("减少 ", "remove "),
        ("清空", "cleared"),
        ("解锁", "unlocked"),
        ("锁定", "locked"),
        ("删除", "deleted"),
        ("突破", "Limit Break"),
        ("好感度", "Affection"),
        ("半神觉醒", "Demigod Awakening"),
        ("神王之路", "God's Path"),
        ("专属武器", "Exclusive Weapon"),
        ("外观槽", "Weapon Skin Slot"),
        ("特性", "Trait"),
        ("技能", "Skill"),
        ("服装", "Costume"),
        ("职业", "Class"),
        ("等级", "Level"),
        ("稀有度", "Rarity"),
        ("已导入并打开", "imported and enabled"),
        ("已删除", "deleted"),
        ("（版本 ", " (v"),
        ("，", ", "),
        ("。", "."),
        ("：", ": "),
        ("「", "\""),
        ("」", "\""),
    ] {
        if s.contains(zh) {
            s = s.replace(zh, en);
        }
    }
    s
}

fn translate_hwmi_check(prefix: &str, rest: &str) -> String {
    let (ver, tail) = if let Some(after_open) = rest.strip_prefix("（版本 ") {
        if let Some((v, t)) = after_open.split_once('）') {
            (format!(" (v{v})"), t)
        } else {
            (String::new(), rest)
        }
    } else {
        (String::new(), rest)
    };
    if tail.contains("在启动器中关闭") {
        format!("{prefix}{ver}, currently paused in launcher.")
    } else if tail.contains("未启用任何换装 Mod") {
        format!("{prefix}{ver}, no costume Mods enabled (will not inject on launch).")
    } else if let Some(after) = tail.split("已启用 ").nth(1) {
        let count = after.split_whitespace().next().unwrap_or("0");
        format!("{prefix}{ver}, {count} costume Mod(s) enabled (auto-arms on launch).")
    } else {
        format!("{prefix}{ver}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_catalog_loads_and_translates_core_entries() {
        let cat = english_catalog(100, 20);
        assert_eq!(cat.heroes.get(&1).map(|h| h.0.as_str()), Some("Human God"));
        assert_eq!(cat.heroes.get(&17).map(|h| h.0.as_str()), Some("Bella"));
        assert!(!cat.items.is_empty() && !cat.gear.is_empty());
        assert!(cat.items.iter().all(|i| !i.1.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))));
    }

    #[test]
    fn translate_message_handles_checks_and_toasts() {
        assert_eq!(translate_message("设置已保存"), "Settings saved");
        assert_eq!(translate_message("剩余 42.3 GiB"), "42.3 GiB free");
        assert_eq!(
            translate_message("已内置（版本 1.0.1-HWPS），已启用 2 个换装 Mod，开始游戏时自动启动"),
            "Built-in (v1.0.1-HWPS), 2 costume Mod(s) enabled (auto-arms on launch)."
        );
        assert_eq!(translate_count_tag("新角色 1"), "New Vanguards: 1");
        assert!(translate_message("version.dll 与随包补丁或安装记录不符。已保留原文件，请先在其他 Mod 管理器中确认来源")
            .starts_with("version.dll does not match"));
        assert_eq!(
            translate_message("已清空回收站，共彻底删除 3 份存档"),
            "Emptied Recycle Bin (3 save(s) permanently deleted)."
        );
        assert_eq!(
            translate_message("为 4 名角色解锁半神化（默认「西风的神威」Lv.5），其中 2 名同步提升至 EX 品级"),
            "Unlocked Demigod Awakening (Might of the West Wind Lv.5) for 4 Vanguard(s) (2 promoted to EX)."
        );
        assert_eq!(
            translate_message("53 名角色好感度升至满级，700 段轻语聊标记为已完成，271 个好感事件的首次奖励照发"),
            "53 Vanguard(s) raised to max affection; 700 Whisper chat(s) completed; 271 affection event(s) paid first-time rewards."
        );
        assert_eq!(
            translate_message("75 种饰品各增加 3 件（单种上限 999 件）"),
            "Added +3 to 75 accessory type(s) (cap 999 each)."
        );
        assert_eq!(
            translate_message("1 个普通裂缝的本周奖励进度已重置（保留历史最高层数），1 个深层裂缝的本周层数与奖励进度已清空"),
            "Reset weekly rewards for 1 normal Rift(s) (highest floor kept); Reset weekly progress for 1 Deep Rift(s)."
        );
    }
}

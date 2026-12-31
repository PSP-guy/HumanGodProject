//! `/api/launcher/*`: the management API used by the launcher window.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use anyhow::{bail, ensure, Context, Result};
use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hw_core::catalog::{catalog, launcher_tables, GearEntry, ItemEntry, RoadEntry, SkillEntry};
use hw_core::game_error::GameError;
use hw_core::growth_tables::growth_tables;
use hw_core::item_tables::{item_tables, ItemBox};
use hw_core::storage::backup::{BackupKind, SaveInfo};
use hw_core::storage::edit_ops::{SaveEdit, MAX_AMOUNT};
use hw_core::storage::event_ops::EventChoice;
use hw_core::storage::growth_edit::{all_option_choices, checked_options, grade_name, OptionChoices, Roster};
use hw_core::storage::ledger::Good;
use hw_core::storage::live_edit::LiveEdit;
use hw_core::table::{COSTUME_IDS, GEAR_IDS, HERO_IDS};
use hw_server::{SharedState, DEFAULT_ACCOUNT};
use serde::{Deserialize, Serialize};

use crate::config::{detect_game_dir, save_config, LauncherConfig};
use crate::desktop::{self, Pick};
use crate::hwmi::{HwmiStatus, ZipKind};
use crate::mods::{InSave, ModList, Mods};
use crate::news::News;
use crate::pipe_diag::DiagLogBuffer;
use crate::process::{lock, Launch};
use crate::update::{UpdateChecker, UpdateInfo};
use crate::{checks, hwmi, i18n, mods, news, process, report, saves};
use hw_mods::Progress;

const INDEX_HTML: &str = include_str!("ui/index.html");
const APP_CSS: &str = include_str!("ui/app.css");
const I18N_JS: &str = include_str!("ui/i18n.js");
const APP_JS: &str = include_str!("ui/app.js");
const THINGS_JS: &str = include_str!("ui/things.js");
const APP_ICON: &[u8] = include_bytes!("../app_icon.ico");
const MAILBOX: i32 = 100;
const MAIL_DAYS: u32 = 30;
const MAX_MAIL_LINES: usize = 20;
/// Every weapon and stigma takes a place of its own in the bag.
const MAX_GEAR: i32 = 100;
const LOG_LINES: usize = 300;

/// Optional link from API handlers back to the desktop window (no-op in `--headless` mode).
#[derive(Clone, Default)]
pub struct WindowControl {
    sink: Arc<OnceLock<Box<dyn Fn(bool) + Send + Sync>>>,
}

impl WindowControl {
    pub fn bind(&self, sink: impl Fn(bool) + Send + Sync + 'static) {
        let _ = self.sink.set(Box::new(sink));
    }

    /// Minimizes the launcher window before arming HWMI so its fullscreen surface yields to the game.
    pub fn minimize(&self) -> bool {
        let Some(sink) = self.sink.get() else {
            return false;
        };
        sink(false);
        true
    }

    /// Restores the launcher window when a launch fails right after minimizing.
    pub fn restore(&self) {
        if let Some(sink) = self.sink.get() {
            sink(true);
        }
    }
}

#[derive(Clone)]
pub struct LauncherState {
    /// Where the patch, the pictures and the saves are.
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub active_port: u16,
    pub server_state: SharedState,
    pub cfg: Arc<Mutex<LauncherConfig>>,
    pub diag: DiagLogBuffer,
    /// Things that went wrong at start-up and were handled; shown once in the window.
    pub notices: Arc<Vec<String>>,
    pub launch: Arc<Mutex<Launch>>,
    /// Held while something changes, so a double click runs once.
    pub busy: Arc<tokio::sync::Mutex<()>>,
    pub live_edit: Arc<Mutex<LiveEdit>>,
    pub news: Arc<News>,
    pub update: Arc<UpdateChecker>,
    pub offline: bool,
    pub mods: Arc<Mods>,
    pub safe: Option<Arc<crate::safe_mode::Session>>,
    pub window: WindowControl,
}

impl LauncherState {
    pub fn config(&self) -> LauncherConfig {
        self.cfg.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn lang(&self) -> i18n::Lang {
        i18n::Lang::from_code(&self.config().language)
    }

    pub fn patch_config(&self) -> LauncherConfig {
        let mut cfg = self.config();
        if self.safe.is_some() {
            cfg.hwmi_enabled = false;
        }
        cfg
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn is_game_running(&self) -> bool {
        // When Windows does not answer, better believe that it runs.
        process::game_running(&self.config()).unwrap_or(true)
    }

    /// From now on hiding the launcher needs no explanation.
    pub fn remember_tray(&self) {
        let mut cfg = self.cfg.lock().unwrap_or_else(PoisonError::into_inner);
        if !std::mem::replace(&mut cfg.knows_tray, true) {
            if let Err(e) = save_config(&self.data_dir.join("launcher_config.json"), &cfg) {
                tracing::warn!("{e:#}");
            }
        }
    }

    /// Whether the game asked for something since it was started.
    pub fn game_connected(&self) -> bool {
        let last = hw_server::guard::last_game_request_ms();
        last > 0 && last >= lock(&self.launch).started_ms
    }

    /// Only one thing changes at a time.
    pub(crate) fn begin(&self) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        ensure!(self.mods.is_ready(), "正在准备 Mod，请稍等");
        let Ok(busy) = self.busy.clone().try_lock_owned() else { bail!("上一个操作还没有完成，请稍等") };
        Ok(busy)
    }

    /// The game keeps its own copy of the save, so nothing may change under it.
    pub(crate) fn ensure_save_is_free(&self) -> Result<()> {
        ensure!(lock(&self.launch).waiting_since_ms == 0, "游戏正在启动。请等它打开并退出后再改存档");
        ensure!(!self.is_game_running(), "游戏正在运行。请先退出游戏，再改存档");
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum GameState {
    Missing,
    Blocked,
    Damaged,
    /// The files of the mods are being made.
    Preparing,
    Ready,
    Starting,
    Running,
}

#[derive(Serialize)]
struct Status {
    safe_mode: bool,
    offline: bool,
    version: String,
    port: u16,
    pak_entries: usize,
    config: LauncherConfig,
    game: GameState,
    /// Explains `Blocked` and `Damaged`, or why the last start failed.
    problem: Option<String>,
    /// What is being made for the mods.
    progress: Option<Progress>,
    connected: bool,
    patch_installed: bool,
    save: Option<SaveInfo>,
    /// `None` if the save cannot be read.
    events: Option<EventChoice>,
    diag_lines: Vec<String>,
    notices: Vec<String>,
}

fn read_status(ls: &LauncherState) -> Status {
    let cfg = ls.config();
    let launch = lock(&ls.launch).clone();
    let dir = process::game_dir(&cfg).map_err(process::preflight::explain);
    let (patch_installed, patch) =
        dir.as_ref().map_or((false, Ok(())), |d| process::patch_status(&ls.home, d, &ls.patch_config()));
    let build = dir
        .as_ref()
        .map_or(Ok(None), |d| process::ensure_supported_build(d))
        .map_err(|e| format!("{:#}", process::preflight::explain(e)));
    let progress = ls.mods.progress();
    let broken = checks::missing_files(ls).into_iter().find(|m| m.0 == checks::Level::Bad);
    let (game, problem) = match () {
        _ if ls.is_game_running() => (GameState::Running, launch.problem),
        _ if launch.waiting_since_ms > 0 => (GameState::Starting, None),
        _ if dir.is_err() => (GameState::Missing, dir.err().map(|e| format!("{e:#}"))),
        _ if broken.is_some() => (GameState::Damaged, broken.map(|m| m.1.into())),
        _ if build.is_err() => (GameState::Blocked, build.err()),
        _ if patch.is_err() => {
            (GameState::Blocked, patch.err().map(|e| format!("{:#}", process::preflight::explain(e))))
        }
        _ if progress.is_some() => (GameState::Preparing, None),
        _ => (GameState::Ready, launch.problem),
    };
    let lang = i18n::Lang::from_code(&cfg.language);
    let mut events = ls.server_state.store.event_choice(DEFAULT_ACCOUNT).ok();
    let problem = problem.map(|p| if lang.is_en() { i18n::translate_message(&p) } else { p });
    let notices = ls
        .notices
        .iter()
        .map(|n| if lang.is_en() { i18n::translate_message(n) } else { n.clone() })
        .collect();
    if lang.is_en() {
        if let Some(ev) = &mut events {
            i18n::localize_events(ev);
        }
    }
    Status {
        safe_mode: ls.safe.is_some(),
        offline: ls.offline,
        version: env!("CARGO_PKG_VERSION").into(),
        port: ls.active_port,
        pak_entries: ls.server_state.vfs.pak_entry_count(),
        patch_installed,
        connected: ls.game_connected(),
        save: saves::current(&ls.server_state.store).ok(),
        events,
        diag_lines: ls.diag.snapshot(),
        notices,
        config: cfg,
        game,
        problem,
        progress,
    }
}

#[derive(Serialize)]
struct ApiMsg {
    ok: bool,
    message: String,
}

type Refusal = (StatusCode, String);
type ActionResult = Result<Json<ApiMsg>, Refusal>;

/// Runs blocking work off the async threads.
async fn read<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<Json<T>, Refusal> {
    let result = tokio::task::spawn_blocking(work).await.unwrap_or_else(|e| Err(anyhow::anyhow!("内部错误：{e}")));
    result.map(Json).map_err(|e| {
        let msg = format!("{e:#}");
        (StatusCode::BAD_REQUEST, if desktop::is_english() { i18n::translate_message(&msg) } else { msg })
    })
}

/// Runs one change at a time and turns its result into a message for the player.
async fn run(
    name: &'static str,
    ls: LauncherState,
    action: impl FnOnce(&LauncherState) -> Result<String> + Send + 'static,
) -> ActionResult {
    read(move || {
        let _busy = ls.begin()?;
        let result = action(&ls);
        match &result {
            Ok(message) => tracing::info!("{name}: {message}"),
            Err(e) => tracing::warn!("{name} failed: {e:#}"),
        }
        let message = result?;
        let message = if ls.lang().is_en() { i18n::translate_message(&message) } else { message };
        Ok(ApiMsg { ok: true, message })
    })
    .await
}

/// A change of the save, which the game must not be using.
async fn change(
    name: &'static str,
    ls: LauncherState,
    action: impl FnOnce(&LauncherState) -> Result<String> + Send + 'static,
) -> ActionResult {
    run(name, ls, move |ls| {
        ls.ensure_save_is_free()?;
        action(ls)
    })
    .await
}

async fn status(State(ls): State<LauncherState>) -> Result<Json<Status>, Refusal> {
    read(move || Ok(read_status(&ls))).await
}

// ---- settings and game ----

async fn set_config(State(ls): State<LauncherState>, Json(new): Json<LauncherConfig>) -> ActionResult {
    run("save config", ls, move |ls| {
        let old = ls.config();
        if new.game_dir() != old.game_dir() || new.port != old.port {
            // Check the original location before the monitor can be pointed at a different game.
            ensure!(lock(&ls.launch).waiting_since_ms == 0, "游戏正在启动，请稍后再修改游戏位置或端口");
            ensure!(!ls.is_game_running(), "游戏正在运行，请退出后再修改游戏位置或端口");
        }
        new.check()?;
        let mut current = ls.cfg.lock().unwrap_or_else(PoisonError::into_inner);
        let mut new = new;
        new.knows_tray |= current.knows_tray;
        if ls.safe.is_some() {
            new.hwmi_enabled = current.hwmi_enabled;
            new.hwmi_require_admin = current.hwmi_require_admin;
        }
        save_config(&ls.data_dir.join("launcher_config.json"), &new)?;
        if ls.safe.is_none() && new.hwmi_require_admin != old.hwmi_require_admin {
            if let Err(e) = hwmi::sync_d3dx_ini(&ls.home, new.hwmi_require_admin) {
                tracing::warn!("hwmi sync_d3dx_ini: {e:#}");
            }
        }
        ls.server_state.set_game_dir(new.game_dir());
        ls.server_state.set_ex_rate(new.ex_rate);
        desktop::set_english(new.is_english());
        *current = new;
        Ok("设置已保存".into())
    })
    .await
}

#[derive(Deserialize)]
struct SetLangReq {
    lang: String,
}

async fn set_language(State(ls): State<LauncherState>, Json(req): Json<SetLangReq>) -> ActionResult {
    read(move || {
        let target = i18n::Lang::from_opt(Some(&req.lang)).context("不支持的语言设置")?;
        let code = if target.is_en() { "en" } else { "zh" };
        let mut current = ls.cfg.lock().unwrap_or_else(PoisonError::into_inner);
        current.language = code.into();
        save_config(&ls.data_dir.join("launcher_config.json"), &current)?;
        desktop::set_english(target.is_en());
        Ok(ApiMsg { ok: true, message: String::new() })
    })
    .await
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LangQuery {
    lang: Option<String>,
}

#[derive(Serialize)]
struct Picked {
    path: Option<String>,
}

fn picked(what: Pick) -> Result<Option<PathBuf>> {
    desktop::pick(what).context("没有打开选择窗口")
}

/// The folder is only checked and returned; the page saves it with the other settings.
async fn pick_game(State(_): State<LauncherState>) -> Result<Json<Picked>, Refusal> {
    read(|| Ok(Picked { path: picked(Pick::Folder)?.map(|p| p.to_string_lossy().into_owned()) })).await
}

async fn find_game(State(_): State<LauncherState>) -> Result<Json<Picked>, Refusal> {
    read(|| {
        let found = detect_game_dir().context("没有在 Steam 里找到地平线行者。请手动选择游戏所在的文件夹")?;
        Ok(Picked { path: Some(found.to_string_lossy().into_owned()) })
    })
    .await
}

async fn patch_action(
    name: &'static str,
    label: &'static str,
    ls: LauncherState,
    action: impl FnOnce(&LauncherState) -> Result<String> + Send + 'static,
) -> ActionResult {
    run(name, ls, move |ls| {
        ensure!(lock(&ls.launch).waiting_since_ms == 0, "游戏正在启动，请稍等");
        action(ls).map_err(|e| process::preflight::explain(e).context(label))
    })
    .await
}

async fn repair_plan(State(ls): State<LauncherState>) -> Result<Json<Vec<process::RepairFile>>, Refusal> {
    read(move || {
        let _busy = ls.begin()?;
        ensure!(lock(&ls.launch).waiting_since_ms == 0, "游戏正在启动，请稍等");
        process::repair_plan(&ls.home, &ls.patch_config(), ls.active_port).map_err(process::preflight::explain)
    })
    .await
}

async fn repair(State(ls): State<LauncherState>, Json(files): Json<Vec<process::RepairFile>>) -> ActionResult {
    patch_action("repair", "修复补丁失败", ls, move |ls| {
        process::deploy_checked(&ls.home, &ls.patch_config(), ls.active_port, Some(&files))
    })
    .await
}

async fn deploy(State(ls): State<LauncherState>) -> ActionResult {
    patch_action("deploy", "安装补丁失败", ls, |ls| {
        process::deploy_patch(&ls.home, &ls.patch_config(), ls.active_port)
    })
    .await
}

async fn uninstall(State(ls): State<LauncherState>) -> ActionResult {
    patch_action("uninstall", "移除补丁失败", ls, |ls| process::uninstall_patch(&ls.home, &ls.config())).await
}

async fn launch(State(ls): State<LauncherState>) -> ActionResult {
    patch_action("launch", "启动游戏失败", ls, |ls| {
        let cfg = ls.patch_config();
        checks::launch(ls, &cfg)?;
        mods::apply(ls)?;
        // Revalidate after Mod preparation, immediately before committing the patch.
        process::launch_game(&ls.home, &cfg, ls.active_port, &ls.launch, &ls.window)
    })
    .await
}

#[derive(Deserialize)]
struct EventReq {
    /// `None` follows the original calendar.
    event: Option<u16>,
    /// Which of its challenges, counted from 1.
    round: Option<u8>,
    #[serde(default)]
    restart: bool,
}

async fn choose_event(State(ls): State<LauncherState>, Json(req): Json<EventReq>) -> ActionResult {
    let work = move |ls: &LauncherState| {
        saves::choose_event(&ls.server_state.store, req.event, req.round.unwrap_or(1), req.restart)
    };
    change("choose event", ls, work).await
}

// ---- saves ----

#[derive(Serialize)]
struct SaveLists {
    save_path: PathBuf,
    backup_dir: PathBuf,
    backups: Vec<saves::Entry>,
    trash: Vec<saves::Entry>,
}

async fn list_saves(State(ls): State<LauncherState>) -> Result<Json<SaveLists>, Refusal> {
    read(move || {
        let store = &ls.server_state.store;
        let backup_dir = store.backup_dir();
        if backup_dir.try_exists()? {
            std::fs::read_dir(&backup_dir)
                .with_context(|| format!("无法读取备份目录 {}", backup_dir.display()))
                .map_err(process::preflight::explain)?;
        }
        Ok(SaveLists {
            save_path: store.db_path().to_owned(),
            backup_dir,
            backups: saves::backups(store),
            trash: saves::trash(store),
        })
    })
    .await
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SaveReq {
    /// File of a backup; without it the current save is meant.
    file: Option<String>,
    /// Files of backups for batch operations.
    files: Vec<String>,
    name: String,
    /// Last modification time and size shown by the repair page.
    selected: Option<(u64, u64)>,
    /// Used instead of the file dialog, for tests.
    path: Option<PathBuf>,
}

impl SaveReq {
    fn file(&self) -> Result<&str> {
        self.file.as_deref().context("没有选择存档")
    }
}

async fn backup(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("backup", ls, move |ls| saves::backup_now(&ls.server_state.store, &req.name)).await
}

async fn restore(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    change("restore", ls, move |ls| {
        let store = &ls.server_state.store;
        let file = req.file()?;
        if let Some(selected) = req.selected {
            ensure!(
                saves::backups(store)
                    .iter()
                    .any(|b| b.file == file && b.info.is_some() && (b.time_ms, b.size) == selected),
                "所选备份已变化或无法读取，请重新检查后再选择"
            );
        }
        let done = saves::restore(store, file)?;
        mods::settle(ls).context("存档已恢复，原进度已备份，但 Mod 整理失败。请重启启动器后检查存档")?;
        Ok(done)
    })
    .await
}

/// The mods a save has things of, to be told before it is used.
async fn mods_in_save(
    State(ls): State<LauncherState>,
    Query(req): Query<SaveReq>,
) -> Result<Json<Vec<InSave>>, Refusal> {
    read(move || {
        let mut found = mods::in_save(&ls, saves::mod_things(&ls.server_state.store, req.file.as_deref())?);
        if ls.lang().is_en() {
            i18n::localize_in_save(&mut found);
        }
        Ok(found)
    })
    .await
}

async fn new_game(State(ls): State<LauncherState>) -> ActionResult {
    change("new game", ls, |ls| saves::new_game(&ls.server_state.store)).await
}

async fn rename(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("rename", ls, move |ls| saves::rename(&ls.server_state.store, req.file()?, &req.name)).await
}

async fn throw_away(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("throw away", ls, move |ls| saves::throw_away(&ls.server_state.store, req.file()?)).await
}

async fn throw_away_many(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("throw away many", ls, move |ls| saves::throw_away_many(&ls.server_state.store, &req.files)).await
}

async fn take_back(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("take back", ls, move |ls| saves::take_back(&ls.server_state.store, req.file()?)).await
}

async fn delete(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("delete", ls, move |ls| saves::delete(&ls.server_state.store, req.file()?)).await
}

async fn empty_trash(State(ls): State<LauncherState>) -> ActionResult {
    run("empty trash", ls, |ls| saves::empty_trash(&ls.server_state.store)).await
}

async fn import(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("import", ls, move |ls| match req.path.map_or_else(|| picked(Pick::OpenSave), |p| Ok(Some(p)))? {
        Some(from) => saves::import(&ls.server_state.store, &from),
        None => Ok(String::new()),
    })
    .await
}

async fn export(State(ls): State<LauncherState>, Json(req): Json<SaveReq>) -> ActionResult {
    run("export", ls, move |ls| {
        let to = req.path.map_or_else(|| picked(Pick::StoreSave("地平线行者存档.db")), |p| Ok(Some(p)))?;
        match to {
            Some(to) => saves::export(&ls.server_state.store, req.file.as_deref(), &to),
            None => Ok(String::new()),
        }
    })
    .await
}

// ---- editing and mail ----

#[derive(Serialize)]
struct CatalogView {
    items: &'static [ItemEntry],
    gear: &'static [GearEntry],
    unused_items: &'static [ItemEntry],
    unused_gear: &'static [GearEntry],
    skills: &'static HashMap<i32, SkillEntry>,
    /// Name and picture.
    heroes: &'static HashMap<i32, (String, String)>,
    boxes: &'static HashMap<i32, ItemBox>,
    /// What belongs together, see `Code-Generator/build_launcher_tables.py`.
    links: &'static serde_json::Value,
    /// The god roads of the protagonist by their kind.
    roads: &'static BTreeMap<u8, RoadEntry>,
    /// Friendship for a present of rarity 1, 2, ..., and on top for a liked and for a loved one.
    gift_points: (&'static [i64], [i64; 2]),
    /// Kinds of weapons and stigmata.
    kinds: &'static HashMap<u8, String>,
    kind_icons: &'static HashMap<u8, String>,
    /// Id, name, effect, rarity and icon.
    traits: Vec<(u16, &'static str, &'static str, u8, &'static str)>,
    /// The highest level of the skill, for weapons that have one.
    weapon_skills: HashMap<i32, u8>,
    /// Names of the rarities of heroes, from 1 on.
    grades: Vec<String>,
    /// What the options of every stigma can be.
    options: BTreeMap<i32, OptionChoices>,
    /// The numbers of what mods bring, from and to. Items have the same as gear.
    mod_ids: BTreeMap<&'static str, (i32, i32)>,
    mod_skins: bool,
    max_amount: i64,
    max_gear: i32,
    max_mail_lines: usize,
}

async fn show_catalog(State(ls): State<LauncherState>, Query(q): Query<LangQuery>) -> Response {
    let lang = i18n::Lang::from_opt(q.lang.as_deref()).unwrap_or_else(|| ls.lang());
    if lang.is_en() {
        return Json(i18n::english_catalog(MAX_GEAR, MAX_MAIL_LINES)).into_response();
    }
    let c = catalog();
    let rarity = |id: u16| growth_tables().trait_rarity(id).unwrap_or(0);
    Json(CatalogView {
        items: &c.items,
        gear: &c.gear,
        unused_items: &c.unused_items,
        unused_gear: &c.unused_gear,
        skills: &c.skills,
        heroes: &c.heroes,
        boxes: item_tables().boxes(),
        links: launcher_tables(),
        roads: &c.roads,
        gift_points: growth_tables().gift_points(),
        kinds: &c.kinds,
        kind_icons: &c.kind_icons,
        traits: c
            .traits
            .iter()
            .map(|(id, (name, effect, icon))| (*id, &**name, &**effect, rarity(*id), &**icon))
            .collect(),
        weapon_skills: c
            .gear
            .iter()
            .chain(&c.unused_gear)
            .map(|g| (g.0, growth_tables().max_skill_of_weapon(g.0)))
            .filter(|(_, max)| *max > 1)
            .collect(),
        grades: (1..=11).map(grade_name).collect(),
        options: all_option_choices(),
        mod_ids: [("heroes", HERO_IDS), ("things", GEAR_IDS), ("skins", COSTUME_IDS)]
            .map(|(kind, ids)| (kind, (*ids.start(), *ids.end())))
            .into(),
        mod_skins: growth_tables().has_mod_skins(),
        max_amount: MAX_AMOUNT,
        max_gear: MAX_GEAR,
        max_mail_lines: MAX_MAIL_LINES,
    })
    .into_response()
}

async fn bag(State(ls): State<LauncherState>, Query(req): Query<SaveReq>) -> Result<Json<saves::Bag>, Refusal> {
    read(move || saves::bag(&ls.server_state.store, req.file.as_deref())).await
}

async fn roster(State(ls): State<LauncherState>, Query(req): Query<SaveReq>) -> Result<Json<Roster>, Refusal> {
    read(move || {
        let mut r = saves::roster(&ls.server_state.store, req.file.as_deref())?;
        if ls.lang().is_en() {
            i18n::localize_roster(&mut r);
        }
        Ok(r)
    })
    .await
}

#[derive(Deserialize)]
struct ChangeReq {
    edit: SaveEdit,
}

#[derive(Serialize)]
struct Changed {
    /// What changed, one line for each thing.
    lines: Vec<String>,
}

/// Changes the current save without a question before; see `LiveEdit`.
async fn change_now(State(ls): State<LauncherState>, Json(req): Json<ChangeReq>) -> Result<Json<Changed>, Refusal> {
    read(move || {
        let _busy = ls.begin()?;
        ls.ensure_save_is_free()?;
        let mut live = ls.live_edit.lock().unwrap_or_else(PoisonError::into_inner);
        let mut lines = live
            .edit(&ls.server_state.store, DEFAULT_ACCOUNT, &req.edit)
            .inspect_err(|e| tracing::warn!("change failed: {e:#}"))?;
        tracing::info!("change: {}", lines.join("; "));
        if ls.lang().is_en() {
            lines = lines.into_iter().map(|l| i18n::translate_message(&l)).collect();
        }
        Ok(Changed { lines })
    })
    .await
}

#[derive(Deserialize)]
struct EditReq {
    #[serde(default)]
    file: Option<String>,
    edit: SaveEdit,
}

async fn preview(State(ls): State<LauncherState>, Json(req): Json<EditReq>) -> Result<Json<Vec<String>>, Refusal> {
    read(move || {
        let mut lines = saves::preview(&ls.server_state.store, req.file.as_deref(), &req.edit)?;
        if ls.lang().is_en() {
            lines = lines.into_iter().map(|l| i18n::translate_message(&l)).collect();
        }
        Ok(lines)
    })
    .await
}

async fn edit(State(ls): State<LauncherState>, Json(req): Json<EditReq>) -> ActionResult {
    let is_backup = req.file.is_some();
    let work = move |ls: &LauncherState| saves::edit(&ls.server_state.store, req.file.as_deref(), &req.edit);
    if is_backup {
        run("edit backup", ls, work).await
    } else {
        change("edit", ls, work).await
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct MailReq {
    title: String,
    body: String,
    gold: i64,
    cash_free: i32,
    /// Id and amount.
    items: Vec<(i32, i32)>,
    gear: Vec<GearWish>,
}

/// Weapons or stigmata of one kind.
#[derive(Deserialize)]
struct GearWish {
    id: i32,
    count: i32,
    /// 1 for what has no skill.
    skill_lv: u8,
    /// Of a stigma. They are left to chance when they are missing.
    #[serde(default)]
    options: Vec<(u16, u16)>,
}

impl Default for MailReq {
    fn default() -> Self {
        let (title, body) = ("启动器的礼物".into(), "由启动器发送。".into());
        Self { title, body, gold: 0, cash_free: 0, items: Vec::new(), gear: Vec::new() }
    }
}

fn mail_goods(req: &MailReq) -> Result<Vec<Good>> {
    ensure!((0..=MAX_AMOUNT).contains(&req.gold), "光辉币最多 {MAX_AMOUNT}");
    ensure!((0..=MAX_AMOUNT).contains(&req.cash_free.into()), "星辉结晶最多 {MAX_AMOUNT}");
    ensure!(req.items.len() + req.gear.len() <= MAX_MAIL_LINES, "一封邮件最多附带 {MAX_MAIL_LINES} 种物品");
    let mut goods = Vec::new();
    if req.gold > 0 {
        goods.push(Good::Gold(req.gold));
    }
    if req.cash_free > 0 {
        goods.push(Good::CashFree(req.cash_free));
    }
    for &(id, count) in &req.items {
        let item = catalog().item(id).with_context(|| format!("编号 {id} 不是游戏里可用的道具"))?;
        ensure!((1..=item.8).contains(&count), "「{}」的数量必须在 1 到 {} 之间", item.1, item.8);
        goods.push(Good::Item { id, count });
    }
    for &GearWish { id, count, skill_lv, ref options } in &req.gear {
        let gear = catalog().gear(id).with_context(|| format!("编号 {id} 不是游戏里可用的武器或圣痕"))?;
        let max = growth_tables().max_skill_of_weapon(id);
        ensure!((1..=max).contains(&skill_lv), "「{}」的突破必须在 +1 到 +{max} 之间", gear.1);
        goods.push(if !options.is_empty() {
            let options = checked_options(id, options).with_context(|| format!("「{}」的副属性不对", gear.1))?;
            Good::ChosenStigma { id, count, options }
        } else if skill_lv > 1 {
            Good::RaisedWeapon { id, count, skill_lv }
        } else {
            Good::Weapon { id, count }
        });
    }
    ensure!(req.gear.iter().all(|g| g.count > 0), "武器和圣痕的数量必须大于 0");
    ensure!(
        req.gear.iter().map(|g| i64::from(g.count)).sum::<i64>() <= MAX_GEAR.into(),
        "一封邮件最多附带 {MAX_GEAR} 件武器和圣痕"
    );
    ensure!(!goods.is_empty(), "请至少选一样东西");
    Ok(goods)
}

fn why_no_room(e: anyhow::Error) -> anyhow::Error {
    let why = match e.downcast_ref() {
        Some(GameError::TooMuchGold) => "领取后光辉币会超过游戏的上限",
        Some(GameError::TooMuchFreeCash) => "领取后星辉结晶会超过游戏的上限",
        Some(GameError::TooManyItems) => "领取后有道具会超过游戏的上限",
        Some(GameError::InvalidValues) => "一次发送的数量太多",
        _ => return e.context("邮件没有发送"),
    };
    anyhow::anyhow!("邮件没有发送：{why}。请减少数量")
}

/// Works while the game runs: the mailbox is read again every time it opens.
async fn mail(State(ls): State<LauncherState>, Json(req): Json<MailReq>) -> ActionResult {
    run("mail", ls, move |ls| {
        let store = &ls.server_state.store;
        let (title, body) = (req.title.trim(), req.body.trim());
        ensure!(!title.is_empty(), "请填写邮件标题");
        ensure!(title.chars().count() <= 30 && body.chars().count() <= 300, "标题最多 30 个字，内容最多 300 个字");
        let goods = mail_goods(&req)?;
        store.check_room(DEFAULT_ACCOUNT, &goods).map_err(why_no_room)?;
        ensure!(store.mail_count(DEFAULT_ACCOUNT)? < MAILBOX, "邮箱满了（{MAILBOX} 封）。请先在游戏里领取一些");
        let is_risky = req.items.iter().any(|i| catalog().is_unused_item(i.0))
            || req.gear.iter().any(|g| catalog().is_unused_gear(g.id));
        if is_risky {
            store.create_backup(BackupKind::BeforeEdit).context("存档没有备份成功，所以邮件没有发送")?;
        }
        store.send_mail(DEFAULT_ACCOUNT, title, body, &goods, MAIL_DAYS).map_err(why_no_room)?;
        let backed_up = if is_risky { "。存档已先自动备份" } else { "" };
        Ok(format!("邮件已发送，请在游戏的邮箱里领取，{MAIL_DAYS} 天内有效{backed_up}"))
    })
    .await
}

// ---- mods ----

async fn list_mods(State(ls): State<LauncherState>) -> Result<Json<ModList>, Refusal> {
    read(move || {
        let mut list = mods::list(&ls);
        if ls.lang().is_en() {
            i18n::localize_mod_list(&mut list);
        }
        Ok(list)
    })
    .await
}

#[derive(Deserialize)]
struct ModsReq {
    enabled: Vec<String>,
}

async fn enable_mods(State(ls): State<LauncherState>, Json(req): Json<ModsReq>) -> ActionResult {
    change("mods", ls, move |ls| mods::enable(ls, &req.enabled).map(|()| String::new())).await
}

/// Only chooses the file: importing shows that it is busy, and an open dialog is not.
async fn pick_mod(State(_): State<LauncherState>) -> Result<Json<Picked>, Refusal> {
    read(|| Ok(Picked { path: picked(Pick::OpenMod)?.map(|p| p.to_string_lossy().into_owned()) })).await
}

async fn pick_mod_folder(State(_): State<LauncherState>) -> Result<Json<Picked>, Refusal> {
    read(|| Ok(Picked { path: picked(Pick::OpenModFolder)?.map(|p| p.to_string_lossy().into_owned()) })).await
}

#[derive(Deserialize)]
struct ModZipReq {
    path: PathBuf,
}

async fn import_mod(State(ls): State<LauncherState>, Json(req): Json<ModZipReq>) -> ActionResult {
    change("import mod", ls, move |ls| {
        ensure!(ls.safe.is_none(), "安全模式不导入 Mod，请返回正常模式");
        let admin = ls.config().hwmi_require_admin;
        match hwmi::classify_zip(&req.path)? {
            ZipKind::NativeMod => mods::import(ls, &req.path),
            ZipKind::HwmiRuntime => {
                ensure!(
                    !hwmi::has_builtin(&ls.home),
                    "启动器已内置客制版 HWMI 换装工具，无需导入原版工具包；请直接导入角色换装 Mod 压缩包或文件夹"
                );
                hwmi::import_runtime(&ls.home, &req.path, admin).map_err(process::preflight::explain)
            }
            ZipKind::HwmiMod => hwmi::import_mod(&ls.home, &req.path, admin).map_err(process::preflight::explain),
            ZipKind::Unknown => {
                bail!("没有找到 mod.json，也没有找到有效的 HWMI 换装配置（.ini）。如果里面还有嵌套压缩包，请先解压出来")
            }
        }
    })
    .await
}

#[derive(Deserialize)]
struct ModIdReq {
    id: String,
}

async fn delete_mod(State(ls): State<LauncherState>, Json(req): Json<ModIdReq>) -> ActionResult {
    change("delete mod", ls, move |ls| mods::delete(ls, &req.id)).await
}

// ---- hwmi ----

async fn hwmi_status(State(ls): State<LauncherState>) -> Result<Json<HwmiStatus>, Refusal> {
    read(move || {
        let mut st = hwmi::status(&ls.home, &ls.config(), ls.safe.is_some());
        if ls.lang().is_en() {
            i18n::localize_hwmi_status(&mut st);
        }
        Ok(st)
    })
    .await
}

async fn enable_hwmi(State(ls): State<LauncherState>, Json(req): Json<ModsReq>) -> ActionResult {
    change("hwmi mods", ls, move |ls| {
        ensure!(ls.safe.is_none(), "安全模式不更改 HWMI 启用列表，请返回正常模式");
        hwmi::enable_mods(&ls.home, &req.enabled, ls.config().hwmi_require_admin)
            .map(|()| String::new())
            .map_err(process::preflight::explain)
    })
    .await
}

async fn pick_hwmi_runtime(State(_): State<LauncherState>) -> Result<Json<Picked>, Refusal> {
    read(|| Ok(Picked { path: picked(Pick::OpenHwmiRuntime)?.map(|p| p.to_string_lossy().into_owned()) })).await
}

async fn import_hwmi_runtime(State(ls): State<LauncherState>, Json(req): Json<ModZipReq>) -> ActionResult {
    change("import hwmi runtime", ls, move |ls| {
        ensure!(ls.safe.is_none(), "安全模式不导入 HWMI 工具，请返回正常模式");
        ensure!(
            !hwmi::has_builtin(&ls.home),
            "启动器已内置客制版 HWMI 换装工具，无需再导入原版工具包"
        );
        hwmi::import_runtime(&ls.home, &req.path, ls.config().hwmi_require_admin).map_err(process::preflight::explain)
    })
    .await
}

async fn remove_hwmi_runtime(State(ls): State<LauncherState>) -> ActionResult {
    change("remove hwmi runtime", ls, move |ls| {
        ensure!(ls.safe.is_none(), "安全模式不移除 HWMI 工具，请返回正常模式");
        ensure!(!hwmi::has_builtin(&ls.home), "启动器已内置客制版 HWMI 换装工具，无需手动移除，可在页面直接关闭总开关");
        hwmi::remove_runtime(&ls.home).map_err(process::preflight::explain)
    })
    .await
}

async fn import_hwmi_mod(State(ls): State<LauncherState>, Json(req): Json<ModZipReq>) -> ActionResult {
    change("import hwmi mod", ls, move |ls| {
        ensure!(ls.safe.is_none(), "安全模式不导入 HWMI Mod，请返回正常模式");
        hwmi::import_mod(&ls.home, &req.path, ls.config().hwmi_require_admin).map_err(process::preflight::explain)
    })
    .await
}

async fn delete_hwmi_mod(State(ls): State<LauncherState>, Json(req): Json<ModIdReq>) -> ActionResult {
    change("delete hwmi mod", ls, move |ls| {
        ensure!(ls.safe.is_none(), "安全模式不删除 HWMI Mod，请返回正常模式");
        hwmi::delete_mod(&ls.home, &req.id, ls.config().hwmi_require_admin).map_err(process::preflight::explain)
    })
    .await
}

async fn hwmi_cover(State(ls): State<LauncherState>, Query(req): Query<CoverReq>) -> Response {
    if ls.safe.is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let home = ls.home.clone();
    let picture = tokio::task::spawn_blocking(move || {
        let (path, mime) = hwmi::cover(&home, &req.id)?;
        Some((std::fs::read(path).ok()?, mime))
    })
    .await;
    match picture.ok().flatten() {
        Some((bytes, mime)) => {
            ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache")], bytes).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HwmiPageReq {
    target: Option<String>,
}

async fn open_hwmi_page(State(ls): State<LauncherState>, Json(req): Json<HwmiPageReq>) -> ActionResult {
    run("open hwmi page", ls, move |ls| {
        ensure!(!ls.offline, "离线模式已停用在线链接，请手动复制网址在浏览器打开");
        let url = hwmi::external_url(req.target.as_deref())?;
        desktop::open_address(url).context("没有打开浏览器")?;
        Ok(String::new())
    })
    .await
}

async fn open_hwmi_mods(State(ls): State<LauncherState>) -> ActionResult {
    run("open hwmi mods", ls, |ls| {
        let folder = ls.home.join(hwmi::MODS_DIR);
        std::fs::create_dir_all(&folder).with_context(|| format!("无法创建 {}", folder.display()))?;
        desktop::show_in_explorer(&folder).context("没有打开文件夹")?;
        Ok(String::new())
    })
    .await
}

#[derive(Deserialize)]
struct CoverReq {
    id: String,
}

async fn mod_cover(State(ls): State<LauncherState>, Query(req): Query<CoverReq>) -> Response {
    let picture = tokio::task::spawn_blocking(move || std::fs::read(mods::cover(&ls, &req.id)?).ok()).await;
    match picture.ok().flatten() {
        Some(bytes) => {
            ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-cache")], bytes).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn open_mods(State(ls): State<LauncherState>) -> ActionResult {
    run("open mods", ls, |ls| {
        let folder = &ls.mods.library.folder;
        std::fs::create_dir_all(folder).with_context(|| format!("无法创建 {}", folder.display()))?;
        desktop::show_in_explorer(folder).context("没有打开文件夹")?;
        Ok(String::new())
    })
    .await
}

// ---- help ----

async fn self_test(State(ls): State<LauncherState>) -> Result<Json<Vec<checks::Check>>, Refusal> {
    read(move || {
        let mut all = checks::run(&ls);
        if ls.lang().is_en() {
            i18n::localize_checks(&mut all);
        }
        Ok(all)
    })
    .await
}

async fn show_log(State(ls): State<LauncherState>) -> Result<Json<Vec<String>>, Refusal> {
    read(move || report::recent(&ls, LOG_LINES)).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReportReq {
    /// For tests, which want no window.
    quiet: bool,
    #[serde(flatten)]
    wish: report::Wish,
}

async fn write_report(State(ls): State<LauncherState>, Json(req): Json<ReportReq>) -> ActionResult {
    run("report", ls, move |ls| {
        let path = report::write(ls, &req.wish)?;
        if !req.quiet {
            if let Err(e) = desktop::show_in_explorer(&path) {
                tracing::warn!("show_in_explorer({}) failed: {e}", path.display());
            }
        }
        Ok(format!("已导出，文件只保存在这台电脑上：{}", path.display()))
    })
    .await
}

async fn open_saves(State(ls): State<LauncherState>) -> ActionResult {
    run("open folder", ls, |ls| {
        desktop::show_in_explorer(&ls.data_dir).context("没有打开文件夹")?;
        Ok(String::new())
    })
    .await
}

async fn show_news(State(ls): State<LauncherState>) -> Result<Json<Option<String>>, Refusal> {
    if ls.offline {
        return Ok(Json(None));
    }
    read(move || Ok(ls.news.read(&ls.data_dir))).await
}

#[derive(Deserialize)]
struct NewsReq {
    /// The number of one notice; without it, the page with all of them.
    id: Option<String>,
}

async fn open_news(State(ls): State<LauncherState>, Json(req): Json<NewsReq>) -> ActionResult {
    run("open news", ls, move |ls| {
        ensure!(!ls.offline, "离线模式已停用在线公告");
        desktop::open_address(&news::address(req.id.as_deref())?).context("没有打开浏览器")?;
        Ok(String::new())
    })
    .await
}

async fn show_update(State(ls): State<LauncherState>) -> Result<Json<UpdateInfo>, Refusal> {
    read(move || {
        let mut info = ls.update.check(ls.offline, false);
        if ls.lang().is_en() {
            i18n::localize_update_info(&mut info);
        }
        Ok(info)
    })
    .await
}

async fn check_update(State(ls): State<LauncherState>) -> Result<Json<UpdateInfo>, Refusal> {
    read(move || {
        let mut info = ls.update.check(ls.offline, true);
        if ls.lang().is_en() {
            i18n::localize_update_info(&mut info);
        }
        Ok(info)
    })
    .await
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ProjectPageReq {
    target: Option<String>,
}

async fn open_project_page(State(ls): State<LauncherState>, Json(req): Json<ProjectPageReq>) -> ActionResult {
    run("open project page", ls, move |ls| {
        ensure!(!ls.offline, "离线模式已停用在线链接，请手动复制网址在浏览器打开");
        let url = ls.update.project_url(req.target.as_deref())?;
        desktop::open_address(&url).context("没有打开浏览器")?;
        Ok(String::new())
    })
    .await
}

/// An answer before the whole question has arrived would cut the connection, and the page would see no answer at all.
async fn read_whole_request(State(safe): State<bool>, req: Request, next: Next) -> Response {
    match buffered(req).await {
        Ok(req)
            if safe
                && req.method() == axum::http::Method::POST
                && matches!(
                    req.uri().path(),
                    "/backup"
                        | "/restore"
                        | "/new-game"
                        | "/rename"
                        | "/throw-away"
                        | "/throw-away-many"
                        | "/take-back"
                        | "/delete"
                        | "/empty-trash"
                        | "/import"
                        | "/export"
                ) =>
        {
            (StatusCode::BAD_REQUEST, "安全模式仅使用临时副本，请返回正常模式管理存档").into_response()
        }
        Ok(req)
            if safe
                && matches!(
                    req.uri().path(),
                    "/pick-mod"
                        | "/pick-mod-folder"
                        | "/open-mods"
                        | "/pick-hwmi-runtime"
                        | "/open-hwmi-mods"
                        | "/import-hwmi-runtime"
                        | "/remove-hwmi-runtime"
                        | "/import-hwmi-mod"
                        | "/delete-hwmi-mod"
                ) =>
        {
            (StatusCode::BAD_REQUEST, "安全模式已暂停 Mod，请返回正常模式").into_response()
        }
        Ok(req) => next.run(req).await,
        Err(e) => e.into_response(),
    }
}

async fn buffered(req: Request) -> Result<Request, Refusal> {
    let (parts, body) = req.into_parts();
    let bytes =
        axum::body::to_bytes(body, 1 << 20).await.map_err(|e| (StatusCode::BAD_REQUEST, format!("请求不完整：{e}")))?;
    Ok(Request::from_parts(parts, bytes.into()))
}

/// GM writes share the same save as the launcher. Read the body before acquiring the lock.
async fn guard_gm(State(ls): State<LauncherState>, req: Request, next: Next) -> Result<Response, Refusal> {
    if req.method() != axum::http::Method::POST || !req.uri().path().starts_with("/api/gm/") {
        return Ok(next.run(req).await);
    }
    let req = buffered(req).await?;
    let Json(_busy) = read(move || {
        let guard = ls.begin()?;
        ls.ensure_save_is_free()?;
        Ok(guard)
    })
    .await?;
    Ok(next.run(req).await)
}

/// Whoever needs the tables gets the answer when the mods are in them. The pictures of the launcher come from the server
/// of the game too, and need no tables.
async fn when_ready(State(mods): State<Arc<Mods>>, req: Request, next: Next) -> Response {
    if !req.uri().path().starts_with("/assets/") {
        mods.wait().await;
    }
    next.run(req).await
}

pub fn router(ls: LauncherState, bound: std::net::SocketAddr) -> Router {
    let when_ready = middleware::from_fn_with_state(ls.mods.clone(), when_ready);
    let game = hw_server::routes::router(ls.server_state.clone())
        .layer(when_ready.clone())
        .layer(middleware::from_fn_with_state(ls.clone(), guard_gm));
    let text =
        |mime: &'static str, body: &'static str| get(move || async move { ([(header::CONTENT_TYPE, mime)], body) });
    let with_tables = Router::new()
        .route("/catalog", get(show_catalog))
        .route("/bag", get(bag))
        .route("/roster", get(roster))
        .route("/preview", post(preview))
        .route("/mods", get(list_mods).post(enable_mods))
        .layer(when_ready);
    let api = Router::new()
        .route("/status", get(status))
        .route("/config", post(set_config))
        .route("/language", post(set_language))
        .route("/pick-game", post(pick_game))
        .route("/find-game", post(find_game))
        .route("/deploy-patch", post(deploy))
        .route("/uninstall-patch", post(uninstall))
        .route("/launch", post(launch))
        .route("/choose-event", post(choose_event))
        .route("/saves", get(list_saves))
        .route("/backup", post(backup))
        .route("/restore", post(restore))
        .route("/new-game", post(new_game))
        .route("/rename", post(rename))
        .route("/throw-away", post(throw_away))
        .route("/throw-away-many", post(throw_away_many))
        .route("/take-back", post(take_back))
        .route("/delete", post(delete))
        .route("/empty-trash", post(empty_trash))
        .route("/import", post(import))
        .route("/export", post(export))
        .route("/mods-in-save", get(mods_in_save))
        .route("/edit", post(edit))
        .route("/change", post(change_now))
        .route("/mail", post(mail))
        .route("/mod-cover", get(mod_cover))
        .route("/open-mods", post(open_mods))
        .route("/pick-mod", post(pick_mod))
        .route("/pick-mod-folder", post(pick_mod_folder))
        .route("/import-mod", post(import_mod))
        .route("/delete-mod", post(delete_mod))
        .route("/hwmi", get(hwmi_status).post(enable_hwmi))
        .route("/pick-hwmi-runtime", post(pick_hwmi_runtime))
        .route("/import-hwmi-runtime", post(import_hwmi_runtime))
        .route("/remove-hwmi-runtime", post(remove_hwmi_runtime))
        .route("/import-hwmi-mod", post(import_hwmi_mod))
        .route("/delete-hwmi-mod", post(delete_hwmi_mod))
        .route("/hwmi-cover", get(hwmi_cover))
        .route("/open-hwmi-mods", post(open_hwmi_mods))
        .route("/open-hwmi-page", post(open_hwmi_page))
        .route("/checks", get(self_test))
        .route("/repair-plan", get(repair_plan))
        .route("/repair-patch", post(repair))
        .route("/log", get(show_log))
        .route("/report", post(write_report))
        .route("/open-saves", post(open_saves))
        .route("/news", get(show_news))
        .route("/open-news", post(open_news))
        .route("/update", get(show_update))
        .route("/check-update", post(check_update))
        .route("/open-project-page", post(open_project_page))
        .merge(with_tables)
        .layer(middleware::from_fn_with_state(ls.safe.is_some(), read_whole_request))
        .with_state(ls);
    let ui = Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/ui/app.css", text("text/css; charset=utf-8", APP_CSS))
        .route("/ui/i18n.js", text("text/javascript; charset=utf-8", I18N_JS))
        .route("/ui/app.js", text("text/javascript; charset=utf-8", APP_JS))
        .route("/ui/things.js", text("text/javascript; charset=utf-8", THINGS_JS))
        .route("/ui/icon.ico", get(|| async { ([(header::CONTENT_TYPE, "image/x-icon")], APP_ICON) }))
        .nest("/api/launcher", api);
    hw_server::with_guards(game.merge(ui), bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mail_is_checked_line_by_line() {
        let (item, gear) = (
            catalog().items[0].0,
            catalog().gear.iter().find(|g| g.4 && item_tables().option_choices(g.0).0 > 0).unwrap().0,
        );
        let blade = catalog().gear.iter().find(|g| growth_tables().max_skill_of_weapon(g.0) == 5).unwrap().0;
        let goods = |req: MailReq| mail_goods(&req);
        let wish = |id, count, skill_lv| GearWish { id, count, skill_lv, options: Vec::new() };
        let chosen = |id, options: &[(u16, u16)]| MailReq {
            gear: vec![GearWish { options: options.to_vec(), ..wish(id, 1, 1) }],
            ..Default::default()
        };
        let (count, _) = item_tables().option_choices(gear);
        let full = MailReq {
            gold: 5,
            items: vec![(item, 2)],
            gear: vec![wish(gear, 1, 1), wish(blade, 1, 5)],
            ..Default::default()
        };
        assert_eq!(goods(full).unwrap().len(), 4);
        assert!(matches!(goods(chosen(gear, &vec![(52, 10); count])).unwrap()[..], [Good::ChosenStigma { .. }]));
        for wrong in [
            MailReq::default(),
            MailReq { gold: -1, ..Default::default() },
            MailReq { cash_free: i32::MAX, ..Default::default() },
            MailReq { items: vec![(item, 0)], ..Default::default() },
            MailReq { items: vec![(item, catalog().items[0].8 + 1)], ..Default::default() },
            MailReq { items: vec![(987_654, 1)], ..Default::default() },
            MailReq { items: vec![(item, 1); MAX_MAIL_LINES + 1], ..Default::default() },
            MailReq { gear: vec![wish(gear, MAX_GEAR, 1), wish(gear, 1, 1)], ..Default::default() },
            MailReq { gear: vec![wish(gear, i32::MIN, 1), wish(gear, 1, 1)], ..Default::default() },
            MailReq { gear: vec![wish(1, 1, 1)], ..Default::default() },
            MailReq { gear: vec![wish(blade, 1, 6)], ..Default::default() },
            MailReq { gear: vec![wish(blade, 1, 0)], ..Default::default() },
            MailReq { gear: vec![wish(gear, 1, 2)], ..Default::default() },
            chosen(gear, &vec![(52, 10); count + 1]),
            chosen(gear, &vec![(52, 11); count]),
            chosen(blade, &[(52, 10)]),
        ] {
            assert!(goods(wrong).is_err());
        }
    }
}

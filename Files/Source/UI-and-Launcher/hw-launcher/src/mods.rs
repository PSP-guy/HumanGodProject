//! The mods the player turned on: makes their files, tells the server and the patch, and fits the save to them.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::{ensure, Context, Result};
use hw_core::storage::mod_ops::ModThings;
use hw_core::table::set_additions;
use hw_mods::{Built, Library, Progress};
use hw_server::DEFAULT_ACCOUNT;
use serde::Serialize;
use tokio::sync::watch;

use crate::api::LauncherState;
use crate::mod_zip;

pub struct Mods {
    pub library: Library,
    /// What is in use, or why nothing is.
    now: Mutex<Result<Built, String>>,
    /// False until the mods of the start are in use. Before that the tables lack what they add, so nothing may read a
    /// save with them.
    ready: watch::Sender<bool>,
    /// What is being made right now.
    progress: Mutex<Option<Progress>>,
}

impl Mods {
    pub fn new(home: &std::path::Path) -> Self {
        let library = Library::new(home.join("mods"), home.join("mods_cache"));
        let ready = watch::Sender::new(true);
        Self { library, now: Mutex::new(Ok(Built::default())), ready, progress: Mutex::default() }
    }

    pub fn is_ready(&self) -> bool {
        *self.ready.borrow()
    }

    pub async fn wait(&self) {
        // It cannot fail, because the sender is here.
        let _ = self.ready.subscribe().wait_for(|ready| *ready).await;
    }

    /// `None` when nothing is being made. At the start that can be unknown for a moment.
    pub fn progress(&self) -> Option<Progress> {
        let now = self.progress.lock().unwrap_or_else(PoisonError::into_inner).clone();
        now.or_else(|| (!self.is_ready()).then(Progress::default))
    }

    fn tell(&self, progress: Option<Progress>) {
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = progress;
    }
}

/// Runs its work when it goes away, also after a crash.
struct AtEnd<F: Fn()>(F);

impl<F: Fn()> Drop for AtEnd<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Prepares the mods while the window opens already.
pub fn start(ls: &LauncherState) -> Result<()> {
    ls.mods.ready.send_replace(false);
    let own = ls.clone();
    let work = move || {
        let _ready = AtEnd(|| _ = own.mods.ready.send_replace(true));
        // The page shows it with the mods.
        if let Err(e) = apply(&own) {
            tracing::warn!("{e:#}");
        }
    };
    let thread = std::thread::Builder::new().name("hw-mods".into()).spawn(work);
    thread.map(|_| ()).inspect_err(|_| _ = ls.mods.ready.send_replace(true)).context("Mod 没有准备好")
}

/// Puts the chosen mods to use. Without the game's files there are none, which is no mistake.
pub fn apply(ls: &LauncherState) -> Result<()> {
    let _done = AtEnd(|| ls.mods.tell(None));
    if ls.safe.is_some() {
        return publish(ls, Ok(Built::default()));
    }
    let made = match crate::process::game_dir(&ls.config()).ok() {
        Some(game) => ls.mods.library.prepare(&game, !ls.is_game_running(), &|progress| ls.mods.tell(Some(progress))),
        None => Ok(Built::default()),
    };
    publish(ls, made)
}

fn publish(ls: &LauncherState, made: Result<Built>) -> Result<()> {
    let (built, failed) = match made {
        Ok(built) => (built, None),
        Err(e) => (Built::default(), Some(e)),
    };
    set_additions(built.additions.clone());
    ls.server_state.set_mods(built.lines.clone(), built.pictures.clone());
    let kept = failed.as_ref().map_or(Ok(built), |e| Err(format!("{e:#}")));
    *ls.mods.now.lock().unwrap_or_else(PoisonError::into_inner) = kept;
    settle(ls)?;
    failed.map_or(Ok(()), |e| Err(e.context("Mod 没有准备好")))
}

/// Things of mods that are off leave the save, and those of mods that are on come back.
pub fn settle(ls: &LauncherState) -> Result<()> {
    let (away, back) = ls.server_state.store.settle_mods(DEFAULT_ACCOUNT).context("存档没有为 Mod 整理好")?;
    if away + back > 0 {
        tracing::info!("mods: {away} things put away, {back} rows brought back");
    }
    Ok(())
}

#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    On,
    Off,
    /// Nobody knows which one it was.
    Missing,
}

/// A mod that a save has things of.
#[derive(Serialize)]
pub struct InSave {
    name: String,
    presence: Presence,
    /// Such as "服装 1".
    things: Vec<String>,
}

/// Which mods a save has things of, those that are on first.
pub fn in_save(ls: &LauncherState, mut found: ModThings) -> Vec<InSave> {
    if ls.safe.is_some() {
        return if found.is_empty() {
            Vec::new()
        } else {
            vec![InSave {
                name: "安全模式已暂停全部 Mod".into(), presence: Presence::Off, things: found.counts()
            }]
        };
    }
    let mut all = Vec::new();
    for entry in ls.mods.library.list() {
        let Ok(m) = entry.content.map(|m| m.manifest) else { continue };
        // The first look of a hero comes with the hero.
        m.heroes.iter().for_each(|h| _ = found.costumes.remove(&h.costume));
        // Of two with the same numbers the first one counts, because only one of them can be on.
        let things = found.take(&ModThings {
            heroes: m.heroes.iter().map(|h| h.id).collect(),
            costumes: m.costumes.iter().map(|c| c.id).collect(),
            gear: m.gear.iter().map(|g| g.id).collect(),
            items: m
                .items
                .iter()
                .map(|i| i.id)
                .chain(m.costumes.iter().filter_map(|c| c.gift))
                .chain(m.heroes.iter().map(|h| h.shard_id()))
                .collect(),
            skills: m.heroes.iter().flat_map(|h| h.skills.iter().map(|s| s.id)).collect(),
        });
        all.push((m.name, if entry.is_on { Presence::On } else { Presence::Off }, things));
    }
    all.push(("找不到的 Mod".into(), Presence::Missing, found));
    all.into_iter()
        .filter(|(_, _, things)| !things.is_empty())
        .map(|(name, presence, things)| InSave { name, presence, things: things.counts() })
        .collect()
}

#[derive(Serialize)]
pub struct ModView {
    id: String,
    name: String,
    version: String,
    author: String,
    description: String,
    is_on: bool,
    /// Why it cannot be used.
    problem: Option<String>,
    notes: Vec<String>,
    /// What it brings, such as "服装 1".
    content: Vec<String>,
    has_cover: bool,
}

#[derive(Serialize)]
pub struct ModList {
    mods: Vec<ModView>,
    /// Why none of them can be used.
    problem: Option<String>,
}

impl ModList {
    /// Only the troubleshooting fields. Author names and free-form descriptions stay local.
    pub fn diagnostics(&self) -> serde_json::Value {
        let mods: Vec<_> = self
            .mods
            .iter()
            .filter(|m| m.is_on || m.problem.is_some())
            .map(|m| serde_json::json!({"id": m.id, "version": m.version, "is_on": m.is_on, "problem": m.problem}))
            .collect();
        serde_json::json!({"mods": mods, "problem": self.problem})
    }
}

pub fn list(ls: &LauncherState) -> ModList {
    if ls.safe.is_some() {
        return ModList { mods: Vec::new(), problem: None };
    }
    let now = ls.mods.now.lock().unwrap_or_else(PoisonError::into_inner);
    let (built, problem) = match &*now {
        Ok(built) => (built.clone(), None),
        Err(e) => (Built::default(), Some(e.clone())),
    };
    let view = |entry: hw_mods::Entry| {
        let has_cover = cover(ls, &entry.id).is_some();
        let problem = built.problems.get(&entry.id).filter(|_| entry.is_on).cloned();
        let notes = built.notes.get(&entry.id).filter(|_| entry.is_on).cloned().unwrap_or_default();
        match entry.content {
            Ok(m) => ModView {
                content: m.content(),
                name: m.manifest.name,
                version: m.manifest.version,
                author: m.manifest.author,
                description: m.manifest.description,
                id: entry.id,
                is_on: entry.is_on,
                problem,
                notes,
                has_cover,
            },
            Err(why) => ModView {
                name: entry.id.clone(),
                id: entry.id,
                is_on: entry.is_on,
                problem: Some(why),
                has_cover,
                version: String::new(),
                author: String::new(),
                description: String::new(),
                notes: Vec::new(),
                content: Vec::new(),
            },
        }
    };
    ModList { mods: ls.mods.library.list().into_iter().map(view).collect(), problem }
}

/// Turns on exactly these, in this order: a later one wins.
pub fn enable(ls: &LauncherState, ids: &[String]) -> Result<()> {
    ensure!(ls.safe.is_none(), "安全模式不更改 Mod 启用列表，请返回正常模式");
    let known = ls.mods.library.list();
    for id in ids {
        ensure!(known.iter().any(|m| m.id == *id), "这个 Mod 已经不在文件夹里了");
    }
    ls.mods.library.enable(ids)?;
    apply(ls)
}

/// Puts the mods of a zip into the library and turns them on. Those that were on already stay where they were.
pub fn import(ls: &LauncherState, zip: &Path) -> Result<String> {
    ensure!(ls.safe.is_none(), "安全模式不导入 Mod，请返回正常模式");
    let _done = AtEnd(|| ls.mods.tell(None));
    let mut published = false;
    let mut cache = None;
    let result = mod_zip::import(&ls.mods.library, zip, |new| {
        let (built, prepared) = match crate::process::game_dir(&ls.config()).ok() {
            Some(game) => ls.mods.library.prepare_import(&game, &|progress| ls.mods.tell(Some(progress)))?,
            None => (Built::default(), None),
        };
        cache = prepared;
        let list = ls.mods.library.list();
        ensure!(
            new.iter().all(|m| list.iter().any(|e| e.id == m.id && e.is_on && e.content.is_ok())),
            "未能完整读取新 Mod，请检查文件后重试"
        );
        published = true;
        publish(ls, Ok(built))
    });
    if result.is_err() && published {
        apply(ls).context("请重启启动器，重新加载还原的 Mod")?;
    }
    let new = result?;
    if let Some(path) = cache {
        if let Ok(_pin) = crate::process::location::directory_handle(&ls.home.join("mods_cache")) {
            ls.mods.library.finish_import(&path);
        }
    }
    let names = new.iter().map(|m| format!("「{}」", m.name)).collect::<String>();
    let what = "已经导入并打开";
    let old = if new.iter().any(|m| m.replaced.is_some()) {
        "。原来的版本移到了 mods_replaced 文件夹"
    } else {
        ""
    };
    Ok(format!("{names}{what}{old}"))
}

/// Only folders of the library have one, so a name cannot lead anywhere else.
pub fn cover(ls: &LauncherState, id: &str) -> Option<PathBuf> {
    if ls.safe.is_some() {
        return None;
    }
    let is_plain = !id.is_empty() && !id.contains(['/', '\\', ':']) && id != "." && id != "..";
    Some(ls.mods.library.folder.join(id).join("cover.png")).filter(|path| is_plain && path.is_file())
}

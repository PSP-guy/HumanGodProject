//! The mods the player turned on: makes their files, tells the server and the patch, and fits the save to them.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use anyhow::{ensure, Context, Result};
use hw_core::storage::mod_ops::ModThings;
use hw_core::table::set_additions;
use hw_mods::{Built, Library, Progress};
use hw_server::DEFAULT_ACCOUNT;
use serde::Serialize;
use tokio::sync::watch;
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES,
};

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
    match publish_inner(ls, made)? {
        None => Ok(()),
        Some(e) => Err(e.context("Mod 没有准备好")),
    }
}

/// Updates active mod tables and settles the save. Returns `Err` only if settling the save failed;
/// `Ok(Some(e))` means preparing the mods failed (already recorded in `ls.mods.now`) while the save settled cleanly.
fn publish_inner(ls: &LauncherState, made: Result<Built>) -> Result<Option<anyhow::Error>> {
    let (built, failed) = match made {
        Ok(built) => (built, None),
        Err(e) => (Built::default(), Some(e)),
    };
    set_additions(built.additions.clone());
    ls.server_state.set_mods(built.lines.clone(), built.pictures.clone());
    let kept = failed.as_ref().map_or(Ok(built), |e| Err(format!("{e:#}")));
    *ls.mods.now.lock().unwrap_or_else(PoisonError::into_inner) = kept;
    settle(ls)?;
    Ok(failed)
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) id: Option<String>,
    pub(crate) name: String,
    pub(crate) presence: Presence,
    /// Such as "服装 1".
    pub(crate) things: Vec<String>,
}

/// Which mods a save has things of, those that are on first.
pub fn in_save(ls: &LauncherState, mut found: ModThings) -> Vec<InSave> {
    if ls.safe.is_some() {
        return if found.is_empty() {
            Vec::new()
        } else {
            vec![InSave {
                id: None,
                name: "安全模式已暂停全部 Mod".into(),
                presence: Presence::Off,
                things: found.counts(),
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
        all.push((Some(entry.id), m.name, if entry.is_on { Presence::On } else { Presence::Off }, things));
    }
    all.push((None, "找不到的 Mod".into(), Presence::Missing, found));
    all.into_iter()
        .filter(|(_, _, _, things)| !things.is_empty())
        .map(|(id, name, presence, things)| InSave { id, name, presence, things: things.counts() })
        .collect()
}

#[derive(Serialize)]
pub struct ModView {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) author: String,
    pub(crate) description: String,
    pub(crate) is_on: bool,
    /// Why it cannot be used.
    pub(crate) problem: Option<String>,
    pub(crate) notes: Vec<String>,
    /// What it brings, such as "服装 1".
    pub(crate) content: Vec<String>,
    pub(crate) has_cover: bool,
}

#[derive(Serialize)]
pub struct ModList {
    pub(crate) mods: Vec<ModView>,
    /// Why none of them can be used.
    pub(crate) problem: Option<String>,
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

/// Removes a mod folder from the library. If it was enabled, updates `enabled.json`, rebuilds remaining mods and settles
/// the save before permanently erasing the files.
pub fn delete(ls: &LauncherState, id: &str) -> Result<String> {
    ensure!(ls.safe.is_none(), "安全模式不删除 Mod，请返回正常模式");
    let _done = AtEnd(|| ls.mods.tell(None));
    let mut published = false;
    let result = delete_from_library(&ls.mods.library, id, |was_on| {
        if !was_on {
            return Ok(None);
        }
        let made = match crate::process::game_dir(&ls.config()).ok() {
            Some(game) => {
                ls.mods.library.prepare(&game, !ls.is_game_running(), &|progress| ls.mods.tell(Some(progress)))
            }
            None => Ok(Built::default()),
        };
        published = true;
        publish_inner(ls, made)
    });
    if result.is_err() && published {
        if let Err(e) = apply(ls) {
            tracing::warn!("restore mods after failed delete: {e:#}");
        }
    }
    let (name, prepare_err) = result.map_err(crate::process::preflight::explain)?;
    Ok(if prepare_err.is_some() {
        format!("已删除「{name}」，但剩余 Mod 暂时无法生效，请查看页面提示")
    } else {
        format!("已删除「{name}」")
    })
}

fn plain_mod_id(id: &str) -> Result<()> {
    let mut parts = Path::new(id).components();
    let single = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();
    let safe = !id.is_empty()
        && !id.contains(['/', '\\', ':', '\0'])
        && !id.eq_ignore_ascii_case("enabled.json")
        && !id.eq_ignore_ascii_case("enabled.json.new");
    ensure!(single && safe, "无效的 Mod 文件夹名");
    Ok(())
}

/// Preflight every file and folder inside a mod before moving or removing anything, so a redirect, read-only attribute
/// or open handle refuses cleanly without leaving half-deleted files.
pub(crate) fn check_deletable(path: &Path, depth: usize) -> Result<()> {
    ensure!(depth <= 64, "{} 目录层级过深，已停止删除，请手动检查", path.display());
    let meta = fs::symlink_metadata(path).with_context(|| format!("无法检查 {}", path.display()))?;
    ensure!(
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "{} 存在路径重定向，已停止删除，请手动检查",
        path.display()
    );
    if meta.is_dir() {
        let handle = OpenOptions::new()
            .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
            .with_context(|| format!("无法删除目录 {}，请关闭占用它的程序", path.display()))?;
        ensure!(
            handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "{} 存在路径重定向，已停止删除，请手动检查",
            path.display()
        );
        drop(handle);
        for entry in fs::read_dir(path).with_context(|| format!("无法读取目录 {}", path.display()))? {
            let entry = entry?;
            check_deletable(&entry.path(), depth + 1)?;
        }
    } else if meta.is_file() {
        ensure!(
            !meta.permissions().readonly(),
            "{} 是只读文件。请核对文件来源和属性，确认允许更改后取消只读，再重试。无需强删文件",
            path.display()
        );
        OpenOptions::new()
            .access_mode(DELETE.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
            .with_context(|| format!("无法删除 {}，请关闭占用它的程序", path.display()))?;
    }
    Ok(())
}

fn read_choice(choice_path: &Path) -> Result<Option<(Vec<u8>, Vec<String>)>> {
    let Some(mut file) = crate::process::location::plain_file(choice_path)? else {
        return Ok(None);
    };
    let mut raw = Vec::new();
    file.read_to_end(&mut raw).with_context(|| format!("无法读取 {}", choice_path.display()))?;
    let value: serde_json::Value = serde_json::from_slice(&raw).context("请检查原有的 enabled.json")?;
    let enabled = value
        .get("enabled")
        .and_then(|a| a.as_array())
        .filter(|ids| ids.iter().all(|i| i.is_string()))
        .map(|ids| ids.iter().filter_map(|i| i.as_str().map(String::from)).collect::<Vec<_>>())
        .context("请检查原有的 enabled.json")?;
    Ok(Some((raw, enabled)))
}

fn delete_from_library<T>(
    library: &Library,
    id: &str,
    after_stage: impl FnOnce(bool) -> Result<T>,
) -> Result<(String, T)> {
    plain_mod_id(id)?;
    let home = library.folder.parent().context("the library has no parent")?;
    mod_zip::recover(home)?;
    ensure!(library.folder.try_exists()?, "这个 Mod 已经不在文件夹里了");
    let _mods_dir = crate::process::location::directory_handle(&library.folder)?;
    let entry = library.list().into_iter().find(|m| m.id == id).context("这个 Mod 已经不在文件夹里了")?;
    let name = match entry.content {
        Ok(m) => m.manifest.name,
        Err(_) => entry.id.clone(),
    };
    let target = library.folder.join(id);
    check_deletable(&target, 0)?;

    let choice_path = library.folder.join("enabled.json");
    let old_choice = if entry.is_on {
        let (raw, enabled) = read_choice(&choice_path)?.context("请检查原有的 enabled.json")?;
        let next: Vec<String> = enabled.into_iter().filter(|x| !x.eq_ignore_ascii_case(id)).collect();
        let next_bytes = serde_json::to_vec_pretty(&serde_json::json!({ "enabled": next }))?;
        Some((raw, next_bytes))
    } else if let Ok(Some((raw, enabled))) = read_choice(&choice_path) {
        if enabled.iter().any(|x| x.eq_ignore_ascii_case(id)) {
            let next: Vec<String> = enabled.into_iter().filter(|x| !x.eq_ignore_ascii_case(id)).collect();
            let next_bytes = serde_json::to_vec_pretty(&serde_json::json!({ "enabled": next }))?;
            Some((raw, next_bytes))
        } else {
            None
        }
    } else {
        None
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let staging = home.join(format!(".mods_deleting_{}_{}", std::process::id(), seq));
    fs::create_dir(&staging).with_context(|| format!("无法创建临时目录 {}", staging.display()))?;
    let staged = staging.join(id);
    if let Err(e) = crate::config::move_new(&target, &staged) {
        let _ = fs::remove_dir(&staging);
        return Err(e.context(format!("无法删除「{name}」，请关闭占用它的程序")));
    }

    let rollback = |restore_choice: Option<&[u8]>, cause: anyhow::Error| -> anyhow::Error {
        let mut undo_err = None;
        if let Some(old) = restore_choice {
            if let Err(e) = crate::config::write_atomic(&choice_path, old) {
                undo_err.get_or_insert(e);
            }
        }
        if let Err(e) = crate::config::move_new(&staged, &target) {
            undo_err.get_or_insert(e);
        } else {
            let _ = fs::remove_dir(&staging);
        }
        match undo_err {
            Some(e) => cause.context(format!("还原未完成（{e:#}），请检查 {} 并重启启动器", staging.display())),
            None => cause.context(format!("没有删除「{name}」，已还原原状态")),
        }
    };

    let updated_choice = if let Some((ref old_bytes, ref new_bytes)) = old_choice {
        if let Err(e) = crate::config::write_atomic(&choice_path, new_bytes) {
            return Err(rollback(None, e.context("无法更新 Mod 启用列表")));
        }
        Some(old_bytes.as_slice())
    } else {
        None
    };

    let outcome = match after_stage(entry.is_on || old_choice.is_some()) {
        Ok(outcome) => outcome,
        Err(e) => return Err(rollback(updated_choice, e)),
    };

    if let Err(e) = fs::remove_dir_all(&staging) {
        tracing::warn!("Mod 临时删除目录未清理完毕：{e:#}");
    }
    if library.list().iter().all(|e| !e.is_on) {
        if let Ok(_pin) = crate::process::location::directory_handle(&home.join("mods_cache")) {
            library.clear_cache();
        }
    }
    Ok((name, outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(name: &str) -> (Self, Library) {
            let dir = std::env::temp_dir().join(format!("hw-mods-del-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("mods")).unwrap();
            let library = Library::new(dir.join("mods"), dir.join("mods_cache"));
            (Self(dir), library)
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_mod(library: &Library, id: &str, name: &str) {
        let dir = library.folder.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mod.json"), format!(r#"{{"format": 1, "name": "{name}"}}"#)).unwrap();
        fs::write(dir.join("data.txt"), "payload").unwrap();
    }

    #[test]
    fn delete_disabled_and_broken_mods_leaves_enabled_list_intact() {
        let (_home, library) = TempHome::new("disabled");
        write_mod(&library, "a", "甲");
        write_mod(&library, "b", "乙");
        fs::create_dir_all(library.folder.join("broken")).unwrap();
        fs::write(library.folder.join("broken/mod.json"), "{").unwrap();
        library.enable(&["a".into()]).unwrap();
        let before_choice = fs::read(library.folder.join("enabled.json")).unwrap();

        let (name, was_on) = delete_from_library(&library, "b", Ok).unwrap();
        assert_eq!((name.as_str(), was_on), ("乙", false));
        assert!(!library.folder.join("b").exists());
        assert_eq!(fs::read(library.folder.join("enabled.json")).unwrap(), before_choice);

        let (broken_name, broken_on) = delete_from_library(&library, "broken", Ok).unwrap();
        assert_eq!((broken_name.as_str(), broken_on), ("broken", false));
        assert!(!library.folder.join("broken").exists());
        assert_eq!(fs::read(library.folder.join("enabled.json")).unwrap(), before_choice);
    }

    #[test]
    fn delete_enabled_mod_preserves_order_and_clears_cache_when_empty() {
        let (home, library) = TempHome::new("enabled");
        write_mod(&library, "a", "甲");
        write_mod(&library, "b", "乙");
        write_mod(&library, "c", "丙");
        library.enable(&["a".into(), "b".into(), "c".into()]).unwrap();
        let cache = home.0.join("mods_cache/0123456789abcdef0123456789abcdef");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("made.json"), "{}").unwrap();

        let (name, was_on) = delete_from_library(&library, "b", Ok).unwrap();
        assert_eq!((name.as_str(), was_on), ("乙", true));
        let enabled: Vec<_> = library.list().into_iter().filter(|e| e.is_on).map(|e| e.id).collect();
        assert_eq!(enabled, ["a", "c"]);
        assert!(cache.is_dir(), "cache stays while other mods are still enabled");

        delete_from_library(&library, "a", Ok).unwrap();
        delete_from_library(&library, "c", Ok).unwrap();
        assert!(library.list().is_empty());
        assert!(!cache.exists(), "generated cache is cleared once no mods remain enabled");
    }

    #[test]
    fn delete_rejects_bad_ids_readonly_locked_and_rolls_back_on_error() {
        let (home, library) = TempHome::new("guards");
        write_mod(&library, "a", "甲");
        library.enable(&["a".into()]).unwrap();
        let choice = library.folder.join("enabled.json");
        let before_choice = fs::read(&choice).unwrap();

        for bad in ["", ".", "..", "../mods", "a/b", "a\\b", "C:a", "enabled.json", "missing"] {
            assert!(delete_from_library(&library, bad, Ok).is_err(), "{bad:?}");
        }

        // Read-only file inside mod refuses before touching any file.
        let payload = library.folder.join("a/data.txt");
        let mut perms = fs::metadata(&payload).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&payload, perms).unwrap();
        let err = delete_from_library(&library, "a", Ok).unwrap_err();
        assert!(format!("{err:#}").contains("只读"), "{err:#}");
        assert!(library.folder.join("a/mod.json").is_file() && payload.is_file());
        let mut perms = fs::metadata(&payload).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&payload, perms).unwrap();

        // File held open without FILE_SHARE_DELETE refuses before touching any file.
        let held = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&payload).unwrap();
        assert!(delete_from_library(&library, "a", Ok).is_err());
        drop(held);
        assert!(library.folder.join("a/mod.json").is_file() && payload.is_file());

        // Locked enabled.json rolls back the staged folder.
        let held_choice = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&choice).unwrap();
        assert!(delete_from_library(&library, "a", Ok).is_err());
        drop(held_choice);
        assert!(library.folder.join("a/mod.json").is_file() && fs::read(&choice).unwrap() == before_choice);

        // Failure in settle/after_stage restores both the folder and enabled.json.
        assert!(delete_from_library::<()>(&library, "a", |_| anyhow::bail!("settle failed")).is_err());
        assert!(library.folder.join("a/mod.json").is_file() && fs::read(&choice).unwrap() == before_choice);
        assert!(!fs::read_dir(&home.0)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".mods_deleting_")));
    }

    #[test]
    fn delete_refuses_junctions_without_touching_target() {
        let (home, library) = TempHome::new("junction");
        let outside = home.0.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "safe").unwrap();

        // Top-level junction inside mods/
        let link = library.folder.join("linked");
        let status =
            std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&outside).output().unwrap();
        assert!(status.status.success(), "{status:?}");
        let err = delete_from_library(&library, "linked", Ok).unwrap_err();
        assert!(format!("{err:#}").contains("路径重定向"), "{err:#}");
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"safe");
        fs::remove_dir(&link).unwrap();

        // Nested junction inside a real mod directory
        write_mod(&library, "nested", "嵌套");
        let sub = library.folder.join("nested").join("sub");
        let status =
            std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&sub).arg(&outside).output().unwrap();
        assert!(status.status.success(), "{status:?}");
        let err = delete_from_library(&library, "nested", Ok).unwrap_err();
        assert!(format!("{err:#}").contains("路径重定向"), "{err:#}");
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"safe");
        assert!(library.folder.join("nested/mod.json").is_file());
        fs::remove_dir(&sub).unwrap();
    }
}

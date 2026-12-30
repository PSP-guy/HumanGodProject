//! Hook 13: the mods the player turned on in the launcher.
//! - The launcher keeps changed copies of files of the game. When the game opens such a file, it gets the copy.
//! - Things in files of their own have a second catalog. It is asked before the one of the game, so it can also put
//!   something else in the place of a thing the game has.
//! - The game takes most of its icons out of large sheets. An icon of a mod is given instead of the one in the sheet.
//!
//! The game's files are not touched. Without mods, or if anything fails, the game opens its own files.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo, Il2CppString};
use crate::logger;

use super::event_dates::ask;

const PATH: &str = "/patch/mods";
/// The game keeps its own icons under their names from the start, so those of the mods need others.
const OWN_ICON: &str = "HorizonWalkerPS/Icon/";
const MAX_TEXT: usize = 1024;
/// Where a boxed value starts.
const BOXED: usize = 0x10;
const OPEN: &str = "UnityEngine.AssetBundle::LoadFromFileAsync_Internal(System.String,System.UInt32,System.UInt64)";
const ICON: &str = "UnityEngine.U2D.SpriteAtlas::GetSprite(System.String)";

/// Functions of the engine have no `method` at the end.
type OpenFn = unsafe extern "system-unwind" fn(*mut Il2CppString, u32, u64) -> *mut c_void;
type IconFn = unsafe extern "system-unwind" fn(*mut c_void, *mut Il2CppString) -> *mut c_void;
/// `Sprite AssetManager.GetSprite(string key)`
type SpriteFn =
    unsafe extern "system-unwind" fn(*mut c_void, *mut Il2CppString, *const Il2CppMethodInfo) -> *mut c_void;
/// `UniTask AssetManager.GetSprite(string key, Action<Sprite> onLoadComplete)`. The place for the answer comes first.
type LaterFn = unsafe extern "system-unwind" fn(
    *mut c_void,
    *mut c_void,
    *mut Il2CppString,
    *mut c_void,
    *const Il2CppMethodInfo,
) -> *mut c_void;
/// `UniTask DataManager.InitTables(string[] labels)` and the like. The place for the answer comes first.
type TablesFn =
    unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *mut c_void, *const Il2CppMethodInfo) -> *mut c_void;

#[derive(Debug, Default, PartialEq, Eq)]
struct Mods {
    /// Name of a file of the game and the copy to open.
    copies: HashMap<String, String>,
    catalogs: Vec<String>,
    icons: HashSet<String>,
}

struct Context {
    api: Il2CppApi,
    mods: Mods,
    /// `LoadContentCatalogAsync(string path, bool releases, string suffix)`
    add_catalog: *const Il2CppMethodInfo,
    /// `AddressablesImpl Addressables.Instance` and the list of catalogs it has.
    files: *const Il2CppMethodInfo,
    catalogs: usize,
    /// `AssetManager.Instance`
    assets: *const Il2CppMethodInfo,
}

/// The classes of the game stay where they are.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_OPEN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_ICON: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_SPRITE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_LATER: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_TITLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_TABLES: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static HAS_CATALOGS: OnceLock<bool> = OnceLock::new();
static FUSE: Fuse = Fuse::new("mods");

/// `None` if any line is not understood: half of the mods would be worse than none.
fn parse(text: &str) -> Option<Mods> {
    let mut mods = Mods::default();
    for line in text.lines() {
        match line.split('\t').collect::<Vec<_>>()[..] {
            ["file", name, copy] => _ = mods.copies.insert(name.to_ascii_lowercase(), copy.to_string()),
            ["catalog", path] => mods.catalogs.push(path.to_string()),
            ["icon", name] => _ = mods.icons.insert(name.to_string()),
            _ => return None,
        }
    }
    Some(mods)
}

fn copy_of<'a>(mods: &'a Mods, path: &str) -> Option<&'a str> {
    let name = path.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    mods.copies.get(&name).map(String::as_str)
}

unsafe fn number(c: &Context, list: *mut c_void) -> Option<i32> {
    Some(c.api.invoke(list, "get_Count", &mut [])?.byte_add(BOXED).cast::<i32>().read())
}

/// Adds a catalog and moves it before all others.
unsafe fn add_catalog(c: &Context, path: &str) -> Option<()> {
    let files = c.api.run(c.files, null_mut(), &mut [])?;
    let list = files.byte_add(c.catalogs).cast::<*mut c_void>().read();
    let before = number(c, list)?;
    let mut releases = false;
    let args = &mut [c.api.new_string(path).cast(), (&raw mut releases).cast(), null_mut()];
    let loading = c.api.run(c.add_catalog, null_mut(), args)?;
    let (wait, _) = c.api.find_method(*loading.cast(), "WaitForCompletion", 0)?;
    c.api.run(wait, loading.byte_add(BOXED), &mut [])?;
    let count = number(c, list)?;
    if count <= before {
        return None;
    }
    let item = |mut at: i32| c.api.invoke(list, "get_Item", &mut [(&raw mut at).cast()]);
    let all = (0..count).map(item).collect::<Option<Vec<_>>>()?;
    let (old, new) = all.split_at(before as usize);
    for (at, one) in new.iter().chain(old).enumerate() {
        let mut at = at as i32;
        // It returns nothing, so the check below tells if it worked.
        c.api.invoke(list, "set_Item", &mut [(&raw mut at).cast(), *one]);
    }
    let is_first = item(0) == new.first().copied();
    if !is_first {
        logger::log_line("mods", "WARN: nothing of the game can be replaced, the catalog could not be moved");
    }
    Some(())
}

unsafe fn add_catalogs(c: &Context) -> bool {
    let added = |path: &String| {
        let is_added = add_catalog(c, path).is_some();
        logger::log_line("mods", &format!("{} {path}", if is_added { "OK: added" } else { "cannot add" }));
        is_added
    };
    c.mods.catalogs.iter().map(added).filter(|is_added| !is_added).count() == 0
}

/// The game reads its tables: its own catalog is there, and nothing of a mod was asked for yet.
unsafe fn before_tables(
    original: &AtomicPtr<c_void>,
    answer: *mut c_void,
    this: *mut c_void,
    labels: *mut c_void,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    if let Some(c) = CONTEXT.get() {
        guarded(&FUSE, (), || _ = HAS_CATALOGS.get_or_init(|| add_catalogs(c)));
    }
    let original: TablesFn = std::mem::transmute(original.load(Ordering::Acquire));
    original(answer, this, labels, method)
}

unsafe extern "system-unwind" fn detour_title(
    answer: *mut c_void,
    this: *mut c_void,
    labels: *mut c_void,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    before_tables(&ORIG_TITLE, answer, this, labels, method)
}

unsafe extern "system-unwind" fn detour_tables(
    answer: *mut c_void,
    this: *mut c_void,
    labels: *mut c_void,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    before_tables(&ORIG_TABLES, answer, this, labels, method)
}

/// The unwinding ABI lets an exception of the game pass through.
unsafe extern "system-unwind" fn detour_open(path: *mut Il2CppString, crc: u32, offset: u64) -> *mut c_void {
    let _guard = HookGuard::enter();
    let original: OpenFn = std::mem::transmute(ORIG_OPEN.load(Ordering::Acquire));
    let copy = CONTEXT.get().and_then(|c| {
        guarded(&FUSE, None, || {
            let copy = copy_of(&c.mods, &Il2CppApi::read_string(path, MAX_TEXT)?)?;
            if !Path::new(copy).is_file() {
                logger::log_line("mods", &format!("missing, the original is used: {copy}"));
                return None;
            }
            logger::log_line("mods", &format!("opened {copy}"));
            Some(c.api.new_string(copy)).filter(|s| !s.is_null())
        })
    });
    // The checksum the game knows is that of its own file.
    match copy {
        Some(copy) => original(copy, 0, 0),
        None => original(path, crc, offset),
    }
}

/// The name under which the catalog has the icon of a mod; `None` if no mod has this one.
unsafe fn own_icon(name: *mut Il2CppString) -> Option<*mut Il2CppString> {
    let c = CONTEXT.get().filter(|_| HAS_CATALOGS.get() == Some(&true))?;
    guarded(&FUSE, None, || {
        let name = c.mods.icons.get(&Il2CppApi::read_string(name, MAX_TEXT)?)?;
        Some(c.api.new_string(&format!("{OWN_ICON}{name}"))).filter(|s| !s.is_null())
    })
}

/// An icon in a sheet.
unsafe extern "system-unwind" fn detour_icon(sheet: *mut c_void, name: *mut Il2CppString) -> *mut c_void {
    let _guard = HookGuard::enter();
    let own = own_icon(name).zip(CONTEXT.get()).and_then(|(own, c)| {
        guarded(&FUSE, None, || {
            let assets = c.api.run(c.assets, null_mut(), &mut [])?;
            c.api.invoke(assets, "GetSprite", &mut [own.cast()])
        })
    });
    own.unwrap_or_else(|| {
        let original: IconFn = std::mem::transmute(ORIG_ICON.load(Ordering::Acquire));
        original(sheet, name)
    })
}

unsafe extern "system-unwind" fn detour_sprite(
    this: *mut c_void,
    name: *mut Il2CppString,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    let original: SpriteFn = std::mem::transmute(ORIG_SPRITE.load(Ordering::Acquire));
    let own = own_icon(name).map(|own| original(this, own, method)).filter(|icon| !icon.is_null());
    own.unwrap_or_else(|| original(this, name, method))
}

unsafe extern "system-unwind" fn detour_later(
    answer: *mut c_void,
    this: *mut c_void,
    name: *mut Il2CppString,
    done: *mut c_void,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    let original: LaterFn = std::mem::transmute(ORIG_LATER.load(Ordering::Acquire));
    original(answer, this, own_icon(name).unwrap_or(name), done, method)
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain, server: &str) -> bool {
    let images = ["Assembly-CSharp.dll", "Unity.Addressables.dll"];
    if images.iter().any(|image| api.find_image(dom, image).is_none()) || api.engine_function(OPEN).is_none() {
        return false;
    }
    if let Err(missing) = try_install(api, dom, server) {
        logger::log_line("mods", &format!("skip, the game runs without mods: {missing}"));
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain, server: &str) -> Result<(), String> {
    let answer = ask(server, PATH).or_else(|_| ask(server, PATH))?;
    let mods = parse(&answer).ok_or("cannot understand the answer")?;
    if mods == Mods::default() {
        logger::log_line("mods", "none is turned on");
        return Ok(());
    }
    let summary = format!(
        "OK: {} changed files, {} catalogs, {} icons",
        mods.copies.len(),
        mods.catalogs.len(),
        mods.icons.len()
    );
    let class = |image: &str, space: &str, name: &str| {
        api.find_class(dom, image, space, name).ok_or(format!("{name} not found"))
    };
    let method = |class: *mut Il2CppClass, name: &str, arity| {
        api.find_method(class, name, arity).ok_or(format!("{name} not found"))
    };
    let addressables = class("Unity.Addressables.dll", "UnityEngine.AddressableAssets", "Addressables")?;
    let files = class("Unity.Addressables.dll", "UnityEngine.AddressableAssets", "AddressablesImpl")?;
    let assets = class("Assembly-CSharp.dll", "GentleManiac", "AssetManager")?;
    let tables = class("Assembly-CSharp.dll", "", "DataManager")?;
    let context = Context {
        api: *api,
        mods,
        add_catalog: api
            .find_overload(addressables, "LoadContentCatalogAsync", &["String", "Boolean", "String"])
            .ok_or("LoadContentCatalogAsync not found")?,
        files: method(addressables, "get_Instance", 0)?.0,
        catalogs: api.find_field_offset(files, "m_ResourceLocators").ok_or("m_ResourceLocators not found")?,
        assets: method((api.class_get_parent)(assets), "get_Instance", 0)?.0,
    };
    let hooks = [
        (method(tables, "InitTableByTitle", 1)?.1, detour_title as *mut c_void, &ORIG_TITLE),
        (method(tables, "InitTables", 1)?.1, detour_tables as *mut c_void, &ORIG_TABLES),
        (method(assets, "GetSprite", 1)?.1, detour_sprite as *mut c_void, &ORIG_SPRITE),
        (method(assets, "GetSprite", 2)?.1, detour_later as *mut c_void, &ORIG_LATER),
        (api.engine_function(ICON).ok_or("GetSprite not found")?, detour_icon as *mut c_void, &ORIG_ICON),
        (api.engine_function(OPEN).ok_or("LoadFromFileAsync not found")?, detour_open as *mut c_void, &ORIG_OPEN),
    ];
    for (target, detour, original) in &hooks {
        let trampoline = MinHook::create_hook(*target, *detour).map_err(|e| format!("{e:?}"))?;
        original.store(trampoline, Ordering::Release);
    }
    // Nothing is changed before all hooks are there: without a context each of them only passes the call on.
    for (target, ..) in &hooks {
        MinHook::enable_hook(*target).map_err(|e| format!("{e:?}"))?;
    }
    let _ = CONTEXT.set(context);
    logger::log_line("mods", &summary);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_found_by_the_name_of_the_file() {
        let text = "file\tAb.bundle\tC:\\Mods\\新 1.bundle\ncatalog\tC:\\Mods\\catalog.json\nicon\tItem 1\n";
        let mods = parse(text).unwrap();
        assert_eq!(copy_of(&mods, "D:/Game/aa\\Windows/aB.bundle"), Some("C:\\Mods\\新 1.bundle"));
        assert_eq!(copy_of(&mods, "D:/Game/xaB.bundle"), None);
        assert_eq!(mods.catalogs, ["C:\\Mods\\catalog.json"]);
        assert!(mods.icons.contains("Item 1"));
        assert_eq!(parse(""), Some(Mods::default()));
        assert_eq!(parse("file\tonly"), None);
    }
}

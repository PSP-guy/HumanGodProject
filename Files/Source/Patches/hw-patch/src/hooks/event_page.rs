//! Hook 8: the page of a past live event.
//! - The page that the events share still has the button of the pass, but this version of the game hides it, because none
//!   of its newest events has a pass. It is shown again for an event with one.
//! - The game no longer has the pages of most past events. If the original ones are at hand, a second catalog makes the
//!   game find them, and everything is where it was. Otherwise the event borrows the page of another one.
//! - The stages of some past events have moved to the back stories. The button to the map then leads there. If an event
//!   has no stages at all, the button is hidden, because the game would stay black.
//! - A few events have stages but no map, and get the map of another one (`borrowed_map`).
//! - An event that borrows the page of another one gets its own name and picture there. The game still has the picture,
//!   because the map of the event uses it.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo, Il2CppString};
use crate::logger;

use super::{borrowed_map, event_dates};

type AwakeFn = unsafe extern "system-unwind" fn(*mut c_void, *const Il2CppMethodInfo);
/// `string GetLiveEventPrefabPath()`
type PathFn = unsafe extern "system-unwind" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut Il2CppString;
/// `List<StoryLinePageGroupSOWrapper> GetLiveEventList(int event)`
type MapsFn = unsafe extern "system-unwind" fn(*mut c_void, i32, *const Il2CppMethodInfo) -> *mut c_void;
/// `void Initialize(bool)`
type InitializeFn = unsafe extern "system-unwind" fn(*mut c_void, bool, *const Il2CppMethodInfo);

struct Context {
    api: Il2CppApi,
    /// `InstantiateAsync(object key, Transform parent, bool instantiateInWorldSpace, bool trackHandle)`
    add_file: *const Il2CppMethodInfo,
    /// `Object.Instantiate(Object original, Transform parent, bool instantiateInWorldSpace)`
    copy: *const Il2CppMethodInfo,
    /// `Object.DestroyImmediate(Object)`
    destroy: *const Il2CppMethodInfo,
    /// `LoadContentCatalogAsync(string path, bool releases, string suffix)`
    add_catalog: *const Il2CppMethodInfo,
    /// `AddressablesRuntimeProperties.SetPropertyValue(string name, string value)`
    set_property: *const Il2CppMethodInfo,
    attendance_view: *mut Il2CppClass,
    text: *mut Il2CppClass,
    /// It writes a text of the game into the component above.
    translation: *mut Il2CppClass,
    /// `Dictionary<int, BackStoryPageGroupWrapper>`
    back_stories: usize,
    event_id: usize,
    button: usize,
    stage: usize,
    daily: usize,
    attendance: usize,
    /// The button of the challenge.
    challenge: usize,
    event: usize,
    pass: usize,
}

/// The classes of the game stay where they are.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
/// Whether the original pages can be used.
static HAS_ORIGINALS: OnceLock<bool> = OnceLock::new();
static ORIG_PATH: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_MAPS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_AWAKE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_INITIALIZE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("event_page");

unsafe fn show_button(c: &Context, page: *mut c_void) {
    let button = page.byte_add(c.button).cast::<*mut c_void>().read();
    let event = page.byte_add(c.event).cast::<*mut c_void>().read();
    if button.is_null() || event.is_null() || event.byte_add(c.pass).cast::<i32>().read() == 0 {
        return;
    }
    c.api.show(button, true);
}

/// Where a boxed value starts.
const BOXED: usize = 0x10;
/// Where the two pages show the logo of their own event.
const LOGOS: [&str; 8] = [
    "Background/TypeLogo",
    "Popup_Attendance_30day/Panel/Background/TypeLogo",
    "Popup_Attendance_30day/Panel/Texture/TypeLogo",
    "Popup_Attendance_7day/UI_Banner_Attendance/Texture/TypeLogo",
    "Popup_EventMission/Panel/Background/TypeLogo",
    "LiveEvent_Shop_Christmas_2026/Header/TypeLogo",
    "LiveEvent_Shop_Lalina/Header/TypeLogo",
    "LiveEvent_Shop_Lalina/Background/TypeLogo",
];
const OLD_LOGOS: [&str; 2] = ["Prefab_TypoLogo_LiveEvent41", "Image"];
/// The parts of a background that are made for the map: the logo where this page has a button, and what makes it dark.
const MAP_LOGOS: [&str; 3] = ["Background (1)/TypeLogo", "Background/TypeLogo", "TypeLogo"];
const MAP_SHADES: [&str; 2] = ["Background (1)/Vignettee (2)", "Vignettee (1)"];
const FILES: &str = "Assets/AssetBundleResource/UI_Prefab/LiveEvent";
/// Stands for the folder of the original pages in their catalog.
const FOLDER_NAME: &str = "HorizonWalkerPS.EventPages";
const MAX_PATH: usize = 260;
/// The first pages are only in Korean and lack parts that the game of today needs for the missions. The third event of
/// the same story has the same page in every language.
const KOREAN_PAGES: [&str; 2] = ["Prefab_LiveEvent05", "Prefab_LiveEvent06"];
const TRANSLATED_PAGE: &str = "Prefab_LiveEvent10";
/// Events without daily missions, with a page that has a button for them.
const WITHOUT_DAILY: [i32; 2] = [5, 6];
/// The hard version of a back story has the same number and this.
const HARD: i32 = 1000;
/// The days that the small list of the attendance has room for.
const SHORT_ATTENDANCE: i32 = 7;

/// The object at a path below another one.
unsafe fn find(c: &Context, root: *mut c_void, path: &str) -> Option<*mut c_void> {
    c.api.invoke(root, "Find", &mut [c.api.new_string(path).cast()])
}

/// Puts one of the files into an object of the page.
unsafe fn add(c: &Context, file: &str, parent: *mut c_void) -> Option<*mut c_void> {
    let (key, mut keeps_place, mut is_tracked) = (format!("{FILES}/{file}.prefab"), false, true);
    let options = [(&raw mut keeps_place).cast(), (&raw mut is_tracked).cast()];
    let key = c.api.new_string(&key).cast();
    let loading = c.api.run(c.add_file, null_mut(), &mut [key, parent, options[0], options[1]])?;
    c.api.invoke(result(c, loading)?, "get_transform", &mut [])
}

/// Waits for something that is being loaded.
unsafe fn result(c: &Context, loading: *mut c_void) -> Option<*mut c_void> {
    let (wait, _) = c.api.find_method(*loading.cast(), "WaitForCompletion", 0)?;
    c.api.run(wait, loading.byte_add(BOXED), &mut [])
}

unsafe fn add_originals(c: &Context, folder: &str) -> Option<()> {
    let text = |text: &str| c.api.new_string(text).cast::<c_void>();
    c.api.run(c.set_property, null_mut(), &mut [text(FOLDER_NAME), text(folder)]);
    let mut releases = false;
    let path = text(&format!("{folder}\\catalog.json"));
    let loading = c.api.run(c.add_catalog, null_mut(), &mut [path, (&raw mut releases).cast(), null_mut()])?;
    result(c, loading).map(|_| ())
}

unsafe fn has_originals(c: &Context) -> bool {
    let Some(folder) = event_dates::page_files() else { return false };
    *HAS_ORIGINALS.get_or_init(|| {
        let is_there = add_originals(c, folder).is_some();
        let result = if is_there { "OK: original pages from" } else { "borrowed pages, cannot load" };
        logger::log_line("event_page", &format!("{result} {folder}"));
        is_there
    })
}

/// The path to use in place of the one the game asks for.
unsafe fn other_path(c: &Context, path: *const Il2CppString) -> Option<*mut Il2CppString> {
    let path = Il2CppApi::read_string(path, MAX_PATH)?;
    let page = path.strip_prefix(FILES)?.strip_prefix('/')?.strip_suffix(".prefab")?;
    let borrowed = event_dates::borrowed_page(page)?;
    let other = match has_originals(c) {
        true if KOREAN_PAGES.contains(&page) => TRANSLATED_PAGE,
        true => return None,
        false => borrowed,
    };
    Some(c.api.new_string(&format!("{FILES}/{other}.prefab")))
}

unsafe fn copy(c: &Context, original: *mut c_void, parent: *mut c_void) -> Option<*mut c_void> {
    let mut keeps_place = false;
    c.api.run(c.copy, null_mut(), &mut [original, parent, (&raw mut keeps_place).cast()])
}

unsafe fn vector(c: &Context, transform: *mut c_void, getter: &str) -> Option<[f32; 3]> {
    Some(c.api.invoke(transform, getter, &mut [])?.byte_add(BOXED).cast::<[f32; 3]>().read())
}

/// Left, bottom, width and height around the pivot.
unsafe fn rect(c: &Context, transform: *mut c_void) -> Option<[f32; 4]> {
    let rect = c.api.invoke(transform, "get_rect", &mut [])?.byte_add(BOXED).cast::<[f32; 4]>().read();
    (rect.iter().all(|n| n.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0).then_some(rect)
}

/// The scale and the place at which something shows its picture in the middle of another place and fits into it.
/// `picture` lies in what is moved, at `inside`; `target` is the other place, `at` there and with its own scale.
fn fit(picture: [f32; 4], inside: [f32; 3], target: [f32; 4], at: [f32; 3], target_scale: f32) -> (f32, [f32; 3]) {
    let middle = |rect: [f32; 4], axis: usize| rect[axis] + rect[axis + 2] / 2.0;
    let scale = (target[2] / picture[2]).min(target[3] / picture[3]) * target_scale;
    let place = |axis| at[axis] + middle(target, axis) * target_scale - (inside[axis] + middle(picture, axis)) * scale;
    (scale, [place(0), place(1), at[2]])
}

/// Shows `new` where `old` was. A logo of a map is one picture in a larger frame.
unsafe fn replace(c: &Context, old: *mut c_void, new: *mut c_void) -> Option<()> {
    let (picture, inside) = match find(c, new, "Image") {
        Some(picture) => (picture, vector(c, picture, "get_localPosition")?),
        None => (new, [0.0; 3]),
    };
    let (at, [target_scale, ..]) = (vector(c, old, "get_localPosition")?, vector(c, old, "get_localScale")?);
    let (scale, mut place) = fit(rect(c, picture)?, inside, rect(c, old)?, at, target_scale);
    c.api.invoke(new, "set_localScale", &mut [[scale; 3].as_mut_ptr().cast()]);
    c.api.invoke(new, "set_localPosition", &mut [place.as_mut_ptr().cast()]);
    Some(())
}

/// Whether the chosen event has its own page.
fn is_original() -> bool {
    HAS_ORIGINALS.get() == Some(&true)
}

/// The page of the channel has a list for seven days and one for a month, but always shows the first.
unsafe fn choose_attendance(c: &Context, page: *mut c_void) -> Option<()> {
    if is_original() || event_dates::attendance_days() <= SHORT_ATTENDANCE {
        return None;
    }
    let shown = page.byte_add(c.attendance).cast::<*mut c_void>();
    let root = c.api.invoke(page, "get_transform", &mut [])?;
    let long = c.api.sibling(find(c, root, "Popup_Attendance_30day")?, c.attendance_view)?;
    if shown.read() != long {
        c.api.show(shown.read(), false);
        shown.write(long);
    }
    Some(())
}

/// Removes the buttons of an original page that lead nowhere: without stages the game would stay black. The opening
/// animation would show them again if they were only hidden.
unsafe fn remove_buttons(c: &Context, page: *mut c_void) {
    let event = page.byte_add(c.event).cast::<*mut c_void>().read();
    if !is_original() || event.is_null() {
        return;
    }
    let id = event.byte_add(c.event_id).cast::<i32>().read();
    let is_gone = [
        (c.stage, event_dates::back_story(id) == Some(0)),
        (c.daily, event_dates::without_page() == Some(id) && WITHOUT_DAILY.contains(&id)),
    ];
    for (field, _) in is_gone.into_iter().filter(|(_, is_gone)| *is_gone) {
        let button = page.byte_add(field).cast::<*mut c_void>().read();
        if button.is_null() {
            continue;
        }
        if let Some(object) = c.api.invoke(button, "get_gameObject", &mut []) {
            c.api.run(c.destroy, null_mut(), &mut [object]);
        }
    }
}

/// Fills the empty list of maps of an event with its back story.
unsafe fn add_back_story(c: &Context, stories: *mut c_void, event: i32, maps: *mut c_void) -> Option<()> {
    let id = event_dates::back_story(event).filter(|id| *id > 0)?;
    let known = stories.byte_add(c.back_stories).cast::<*mut c_void>().read();
    if maps.is_null() || known.is_null() {
        return None;
    }
    for mut id in [id, id + HARD] {
        let key = (&raw mut id).cast();
        if c.api.invoke(known, "ContainsKey", &mut [key])?.byte_add(BOXED).cast::<bool>().read() {
            let map = c.api.invoke(known, "get_Item", &mut [key])?;
            c.api.invoke(maps, "Add", &mut [map]);
        }
    }
    Some(())
}

unsafe fn dress(c: &Context, page: *mut c_void) -> Option<()> {
    let event = page.byte_add(c.event).cast::<*mut c_void>().read();
    if event.is_null() {
        return None;
    }
    let id = event.byte_add(c.event_id).cast::<i32>().read();
    let look = event_dates::own_look(id).filter(|_| !is_original())?;
    let root = c.api.invoke(page, "get_transform", &mut [])?;
    if !event_dates::has_challenge(id) {
        c.api.show(page.byte_add(c.challenge).cast::<*mut c_void>().read(), false);
        // On the page of the channel the large button is the one of the challenge.
        if find(c, root, "LiveEvent_Shop_Lalina").is_some() {
            c.api.show(page.byte_add(c.stage).cast::<*mut c_void>().read(), false);
        }
    }

    // The texts of the game would put the name of the other event back. The same page is prepared more than once, so
    // this also tells whether everything here is done already.
    let title = find(c, root, "Frame_Top_2/Title")?;
    let mut translation = Some(c.api.sibling(title, c.translation)?);
    for _ in 0..4 {
        let Some(one) = translation else { break };
        c.api.run(c.destroy, null_mut(), &mut [one]);
        translation = c.api.sibling(title, c.translation);
    }
    let text = c.api.sibling(title, c.text)?;
    c.api.invoke(text, "set_text", &mut [c.api.new_string(&look.name).cast()]);

    if look.background == 0 {
        return None; // an event of the channel itself
    }
    let parent = find(c, root, "Background")?;
    let picture = add(c, &format!("StageBackground/Background_{}", look.background), parent)?;
    let map_logo = MAP_LOGOS.iter().find_map(|path| find(c, picture, path));
    for path in LOGOS {
        let Some(place) = find(c, root, path) else { continue };
        let Some(old) = OLD_LOGOS.iter().find_map(|name| find(c, place, name)) else { continue };
        let new = match look.logo {
            0 => map_logo.and_then(|logo| copy(c, logo, place)),
            logo => add(c, &format!("EventTypoLogo/Prefab_TypoLogo_LiveEvent{logo}"), place),
        };
        if let Some(new) = new {
            replace(c, old, new);
            c.api.show(old, false);
        }
    }
    for part in MAP_SHADES.iter().filter_map(|path| find(c, picture, path)).chain(map_logo) {
        c.api.show(part, false);
    }
    c.api.invoke(find(c, root, "Background/TypeLogo")?, "SetAsLastSibling", &mut []);
    Some(())
}

/// The unwinding ABI lets an exception of the game pass through.
unsafe extern "system-unwind" fn detour_initialize(page: *mut c_void, defer: bool, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let original: InitializeFn = std::mem::transmute(ORIG_INITIALIZE.load(Ordering::Acquire));
    original(page, defer, method);
    if let (Some(c), false) = (CONTEXT.get(), page.is_null()) {
        guarded(&FUSE, (), || {
            show_button(c, page);
            remove_buttons(c, page);
            dress(c, page);
        });
    }
}

/// Asked right before a page is opened.
unsafe extern "system-unwind" fn detour_path(this: *mut c_void, method: *const Il2CppMethodInfo) -> *mut Il2CppString {
    let _guard = HookGuard::enter();
    let original: PathFn = std::mem::transmute(ORIG_PATH.load(Ordering::Acquire));
    let path = original(this, method);
    let Some(c) = CONTEXT.get() else { return path };
    guarded(&FUSE, None, || other_path(c, path)).unwrap_or(path)
}

/// The maps of an event, the normal one and the hard one.
unsafe extern "system-unwind" fn detour_maps(
    this: *mut c_void,
    event: i32,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    if let (Some(c), false) = (CONTEXT.get(), this.is_null()) {
        borrowed_map::prepare(&c.api, this, event);
    }
    let original: MapsFn = std::mem::transmute(ORIG_MAPS.load(Ordering::Acquire));
    let maps = original(this, event, method);
    if let (Some(c), false) = (CONTEXT.get(), this.is_null()) {
        guarded(&FUSE, (), || {
            add_back_story(c, this, event, maps);
        });
    }
    maps
}

/// The page connects its list of the attendance here.
unsafe extern "system-unwind" fn detour_awake(page: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if let (Some(c), false) = (CONTEXT.get(), page.is_null()) {
        guarded(&FUSE, (), || {
            choose_attendance(c, page);
        });
    }
    let original: AwakeFn = std::mem::transmute(ORIG_AWAKE.load(Ordering::Acquire));
    original(page, method);
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    let images = ["Assembly-CSharp.dll", "GentleManiac.GameData.dll", "UnityEngine.UI.dll", "Unity.Addressables.dll"];
    if images.iter().any(|image| api.find_image(dom, image).is_none()) {
        return false;
    }
    if let Err(missing) = try_install(api, dom) {
        logger::log_line("event_page", &format!("skip, the page stays as it is: {missing}"));
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = |image: &str, space: &str, name: &str| {
        api.find_class(dom, image, space, name).ok_or(format!("{name} not found"))
    };
    let page = class("Assembly-CSharp.dll", "GentleManiac", "Panel_LiveEvent")?;
    let files = class("Unity.Addressables.dll", "UnityEngine.AddressableAssets", "Addressables")?;
    let space = "UnityEngine.AddressableAssets.Initialization";
    let properties = class("Unity.Addressables.dll", space, "AddressablesRuntimeProperties")?;
    let events = class("Assembly-CSharp.dll", "GentleManiac", "LiveEventDataModel")?;
    let stories = class("Assembly-CSharp.dll", "GentleManiac", "StoryLineDataManager")?;
    let object = class("UnityEngine.CoreModule.dll", "UnityEngine", "Object")?;
    let event = class("GentleManiac.GameData.dll", "GentleManiac.DataTable", "LiveEvent")?;
    let offset = |class, field| api.find_field_offset(class, field).ok_or(format!("{field} not found"));
    let _ = CONTEXT.set(Context {
        api: *api,
        add_file: api
            .find_overload(files, "InstantiateAsync", &["Object", "Transform", "Boolean"])
            .ok_or("InstantiateAsync not found")?,
        copy: api
            .find_overload(object, "Instantiate", &["Object", "Transform", "Boolean"])
            .ok_or("Instantiate not found")?,
        destroy: api.find_method(object, "DestroyImmediate", 1).ok_or("DestroyImmediate not found")?.0,
        add_catalog: api
            .find_overload(files, "LoadContentCatalogAsync", &["String", "Boolean", "String"])
            .ok_or("LoadContentCatalogAsync not found")?,
        set_property: api.find_method(properties, "SetPropertyValue", 2).ok_or("SetPropertyValue not found")?.0,
        attendance_view: class("Assembly-CSharp.dll", "GentleManiac", "AttendanceView")?,
        text: class("UnityEngine.UI.dll", "UnityEngine.UI", "Text")?,
        translation: class("Assembly-CSharp.dll", "GentleManiac", "LocalizingTextController")?,
        back_stories: offset(stories, "_dicBackStoryData")?,
        event_id: offset(event, "<LiveEventID>k__BackingField")?,
        button: offset(page, "_btnSeasonPass")?,
        stage: offset(page, "_btnStage")?,
        daily: offset(page, "_btnDailyMission")?,
        attendance: offset(page, "_attendanceView")?,
        challenge: offset(page, "_btnSpecialStage")?,
        event: offset(page, "_tableLiveEventTableData")?,
        pass: offset(event, "<LiveEventFreeSeasonPassID>k__BackingField")?,
    });
    let hooks: [(_, &str, i32, *mut c_void, &AtomicPtr<c_void>); 4] = [
        (stories, "GetLiveEventList", 1, detour_maps as *mut c_void, &ORIG_MAPS),
        (events, "GetLiveEventPrefabPath", 0, detour_path as *mut c_void, &ORIG_PATH),
        (page, "Awake", 0, detour_awake as *mut c_void, &ORIG_AWAKE),
        (page, "Initialize", 1, detour_initialize as *mut c_void, &ORIG_INITIALIZE),
    ];
    for (class, name, count, detour, original) in hooks {
        let (_, target) = api.find_method(class, name, count).ok_or(format!("{name} not found"))?;
        let trampoline = MinHook::create_hook(target, detour).map_err(|e| format!("cannot hook {name}: {e:?}"))?;
        original.store(trampoline, Ordering::Release);
        MinHook::enable_hook(target).map_err(|e| format!("cannot hook {name}: {e:?}"))?;
    }
    logger::log_line(
        "event_page",
        "OK: hooked the path and the maps of the page, Panel_LiveEvent.Awake and Initialize",
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn a_logo_is_centred_and_keeps_its_shape() {
        // Half as wide and as high as the place, off the middle of its frame, and turned around another corner.
        let (scale, place) =
            fit([-50.0, 0.0, 100.0, 50.0], [30.0, 10.0, 0.0], [0.0, 0.0, 200.0, 400.0], [7.0, 9.0, 1.0], 0.5);
        assert_eq!((scale, place), (1.0, [7.0 + 50.0 - 30.0, 9.0 + 100.0 - 35.0, 1.0]));
    }
}

//! Hook 10: the picture behind the story map of a live event.
//!
//! The game looks for a picture with the number of the event. A few events repeat an older one and the game only has
//! the picture of that. Their maps get it; all others stay as they are.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use super::event_dates;
use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

/// `void SetStoryLineBoardStyle(StoryLineBoardStyle boardStyle)`
type SetStyleFn = unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *const Il2CppMethodInfo);

const SET_STYLE: &str = "SetStoryLineBoardStyle";
const PREFIX: &str = "Assets/AssetBundleResource/UI_Prefab/LiveEvent/StageBackground/Background_";
const SUFFIX: &str = ".prefab";
const MAX_PATH: usize = 260;
/// Far more than any map has.
const MAX_PICTURES: usize = 100;

/// `string[]` of the game in memory.
#[repr(C)]
struct Texts {
    header: [usize; 3],
    length: usize,
    first: *mut c_void,
}

struct Context {
    api: Il2CppApi,
    /// The paths of the pictures in the style of a map.
    pictures: usize,
    /// `Array.SetValue(object, int)`: unlike a plain write it tells the garbage collector.
    set_value: *const Il2CppMethodInfo,
}

/// The methods of the game stay where they are.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_SET_STYLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("map_background");

/// The path to use instead, if the event has the picture of another one. `background` gives its number, 0 for none.
fn other_picture(path: &str, background: impl Fn(i32) -> Option<u16>) -> Option<String> {
    let event: i32 = path.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?.parse().ok()?;
    let number = background(event).filter(|n| *n != 0 && i32::from(*n) != event)?;
    Some(format!("{PREFIX}{number}{SUFFIX}"))
}

unsafe fn replace(c: &Context, style: *mut c_void) {
    let array = style.byte_add(c.pictures).cast::<*mut c_void>().read();
    let Some(texts) = array.cast::<Texts>().as_ref() else { return };
    let first = &raw const texts.first;
    for i in 0..texts.length.min(MAX_PICTURES) {
        let path = Il2CppApi::read_string(first.add(i).read().cast(), MAX_PATH);
        let look = |event| event_dates::own_look(event).map(|look| look.background);
        let Some(new) = path.and_then(|p| other_picture(&p, look)) else { continue };
        let text = c.api.new_string(&new);
        if !text.is_null() {
            let mut index = i as i32;
            c.api.run(c.set_value, array, &mut [text.cast(), (&raw mut index).cast()]);
        }
    }
}

/// The unwinding ABI lets an exception of the game pass through.
unsafe extern "system-unwind" fn detour_set_style(
    this: *mut c_void,
    style: *mut c_void,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    if let (Some(c), false) = (CONTEXT.get(), style.is_null()) {
        guarded(&FUSE, (), || replace(c, style));
    }
    let original: SetStyleFn = std::mem::transmute(ORIG_SET_STYLE.load(Ordering::Acquire));
    original(this, style, method);
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
        return false;
    }
    match try_install(api, dom) {
        Ok(()) => logger::log_line("map_background", "OK: maps can have the picture of another event"),
        Err(missing) => logger::log_line("map_background", &format!("skip, the pictures stay as they are: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = |image: &str, space: &str, name: &str| {
        api.find_class(dom, image, space, name).ok_or(format!("{name} not found"))
    };
    let style = class("Assembly-CSharp.dll", "GentleManiac", "StoryLineBoardStyle")?;
    let data = class("Assembly-CSharp.dll", "GentleManiac", "StoryLineDataModel")?;
    let array = class("mscorlib.dll", "System", "Array")?;
    let _ = CONTEXT.set(Context {
        api: *api,
        pictures: api
            .find_field_offset(style, "<ArrayBackGroundPrefabName>k__BackingField")
            .ok_or("ArrayBackGroundPrefabName not found")?,
        set_value: api.find_overload(array, "SetValue", &["Object", "Int32"]).ok_or("Array.SetValue not found")?,
    });
    let (_, target) = api.find_method(data, SET_STYLE, 1).ok_or(format!("{SET_STYLE} not found"))?;
    let trampoline =
        MinHook::create_hook(target, detour_set_style as *mut c_void).map_err(|e| format!("cannot hook: {e:?}"))?;
    ORIG_SET_STYLE.store(trampoline, Ordering::Release);
    MinHook::enable_hook(target).map_err(|e| format!("cannot hook: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_events_with_the_picture_of_another_one_change() {
        let path = |n: &str| format!("{PREFIX}{n}{SUFFIX}");
        let looks = |event| match event {
            10 => Some(6),
            9 => Some(9),
            8 => Some(0),
            _ => None,
        };
        assert_eq!(other_picture(&path("10"), looks), Some(path("6")));
        for same in ["6", "8", "9", "21", "", "10x"] {
            assert_eq!(other_picture(&path(same), looks), None, "{same}");
        }
        assert_eq!(other_picture("Background_10", looks), None);
    }

    #[test]
    fn texts_of_the_game_have_this_layout() {
        assert_eq!(std::mem::offset_of!(Texts, length), 0x18);
        assert_eq!(std::mem::offset_of!(Texts, first), 0x20);
    }
}

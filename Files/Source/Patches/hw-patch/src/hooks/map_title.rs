//! Hook 9: the title above a story map.
//!
//! Every map shows the title of the first one that was opened. After a battle of a back story the game opens the map of
//! the main story and the one of the back story on top of it, so the back story had the title of a main chapter. Each
//! map now shows its own title. Maps that bring their own line for the title stay as they are.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

/// `void <Initialize>b__1_0(StoryLineDataModel root)`: connects the title to a map.
type ConnectFn = unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *const Il2CppMethodInfo);

const CONNECT: &str = "<Initialize>b__1_0";

struct Context {
    api: Il2CppApi,
    panel: *mut Il2CppClass,
    /// The title that belongs to a map, and the data of the map.
    title: usize,
    data: usize,
    style: usize,
    own_line: usize,
    names: usize,
}

/// The classes of the game stay where they are.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_CONNECT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("map_title");

unsafe fn field(object: *mut c_void, offset: usize) -> Option<*mut c_void> {
    let value = object.byte_add(offset).cast::<*mut c_void>().read();
    (!value.is_null()).then_some(value)
}

/// The data of the map that the title belongs to, if it can be shown.
unsafe fn own_map(c: &Context, presenter: *mut c_void) -> Option<*mut c_void> {
    let title = c.api.invoke(presenter, "get_View", &mut [])?;
    let panel = c.api.parent(title, c.panel)?;
    if field(panel, c.title)? != title {
        return None;
    }
    let data = field(panel, c.data)?;
    let style = c.api.invoke(field(data, c.style)?, "get_Value", &mut [])?;
    let has_own_line =
        field(style, c.own_line).is_some_and(|key| Il2CppApi::read_string(key.cast(), usize::MAX).is_some());
    (!has_own_line && field(style, c.names).is_some()).then_some(data)
}

/// The unwinding ABI lets an exception of the game pass through.
unsafe extern "system-unwind" fn detour_connect(
    presenter: *mut c_void,
    root: *mut c_void,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    let map = match CONTEXT.get() {
        // Without a map the title is hidden.
        Some(c) if !presenter.is_null() && !root.is_null() => guarded(&FUSE, None, || own_map(c, presenter)),
        _ => None,
    };
    let original: ConnectFn = std::mem::transmute(ORIG_CONNECT.load(Ordering::Acquire));
    original(presenter, map.unwrap_or(root), method);
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
        return false;
    }
    match try_install(api, dom) {
        Ok(()) => logger::log_line("map_title", "OK: each story map has its own title"),
        Err(missing) => logger::log_line("map_title", &format!("skip, the titles stay as they are: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = |name: &str| {
        api.find_class(dom, "Assembly-CSharp.dll", "GentleManiac", name).ok_or(format!("{name} not found"))
    };
    let offset = |class, field| api.find_field_offset(class, field).ok_or(format!("{field} not found"));
    let (panel, data) = (class("Panel_StoryLine")?, class("StoryLineDataModel")?);
    let (style, presenter) = (class("StoryLineBoardStyle")?, class("UIStoryLinePageSOInfoViewRootPresenter")?);
    let _ = CONTEXT.set(Context {
        api: *api,
        panel,
        title: offset(panel, "_uiStoryLinePageSOInfoRootPageView")?,
        data: offset(panel, "_storyLineDataModel")?,
        style: offset(data, "_rxStageLineBoardStyle")?,
        own_line: offset(style, "<AddressableSubTitleKey>k__BackingField")?,
        names: offset(style, "<ArrayTitleName>k__BackingField")?,
    });
    let (_, target) = api.find_method(presenter, CONNECT, 1).ok_or(format!("{CONNECT} not found"))?;
    let trampoline =
        MinHook::create_hook(target, detour_connect as *mut c_void).map_err(|e| format!("cannot hook: {e:?}"))?;
    ORIG_CONNECT.store(trampoline, Ordering::Release);
    MinHook::enable_hook(target).map_err(|e| format!("cannot hook: {e:?}"))
}

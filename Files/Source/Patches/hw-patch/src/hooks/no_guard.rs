//! Bypasses client-side Uncheater/AppGuard initialization (`error 176051` on Win11 26H2 / AV / offline PCs)
//! by switching `AppGuardWrapper` to the game's own `AppGuardWrapper.NoGuardBridge` and skipping
//! `UncheaterService.Initialize()`.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppFieldInfo, Il2CppMethodInfo};
use crate::logger;

type AppGuardInitFn = unsafe extern "system-unwind" fn(*const Il2CppMethodInfo) -> u8;

struct Context {
    api: Il2CppApi,
    no_guard_class: *mut Il2CppClass,
    no_guard_ctor: *const Il2CppMethodInfo,
    field_initialized: *mut Il2CppFieldInfo,
    field_initializing: *mut Il2CppFieldInfo,
    field_bridge: *mut Il2CppFieldInfo,
}

// Pointers belong to IL2CPP metadata for the lifetime of the game process.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_INITIALIZE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_UNCHEATER_INIT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static LOGGED_INIT: AtomicBool = AtomicBool::new(false);
static LOGGED_UNCHEATER: AtomicBool = AtomicBool::new(false);
static FUSE: Fuse = Fuse::new("no_guard");

const NO_GUARD_CLASS_NAME: &str = "NoGuardBridge";

fn needs_bridge_swap(current_class: Option<&str>) -> bool {
    current_class != Some(NO_GUARD_CLASS_NAME)
}

unsafe fn ensure_no_guard_bridge(c: &Context) -> bool {
    let mut current: *mut c_void = null_mut();
    (c.api.field_static_get_value)(c.field_bridge, (&raw mut current).cast());
    let current_name = c.api.class_name(current);
    let mut target = current;

    if needs_bridge_swap(current_name.as_deref()) {
        let bridge = (c.api.object_new)(c.no_guard_class);
        if bridge.is_null() || !c.api.call(c.no_guard_ctor, bridge, &mut []) {
            return false;
        }
        // Reference-type static fields take the object pointer itself (not &mut ptr) in IL2CPP Field::StaticSetValue.
        (c.api.field_static_set_value)(c.field_bridge, bridge);
        target = bridge;
    }

    let mut is_init: u8 = 1;
    let mut is_initializing: u8 = 0;
    (c.api.field_static_set_value)(c.field_initialized, (&raw mut is_init).cast());
    (c.api.field_static_set_value)(c.field_initializing, (&raw mut is_initializing).cast());

    let mut readback: *mut c_void = null_mut();
    (c.api.field_static_get_value)(c.field_bridge, (&raw mut readback).cast());
    readback == target && !readback.is_null()
}

unsafe extern "system-unwind" fn detour_initialize(method: *const Il2CppMethodInfo) -> u8 {
    let _guard = HookGuard::enter();
    if let Some(c) = CONTEXT.get() {
        let ok = guarded(&FUSE, false, || ensure_no_guard_bridge(c));
        if ok {
            if !LOGGED_INIT.swap(true, Ordering::AcqRel) {
                logger::log_line("no_guard", "AppGuardWrapper.Initialize -> NoGuardBridge (Uncheater bypassed)");
            }
            return 1;
        }
    }
    let original = ORIG_INITIALIZE.load(Ordering::Acquire);
    if !original.is_null() {
        return std::mem::transmute::<*mut c_void, AppGuardInitFn>(original)(method);
    }
    0
}

unsafe extern "system-unwind" fn detour_uncheater_init(_method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if !LOGGED_UNCHEATER.swap(true, Ordering::AcqRel) {
        logger::log_line("no_guard", "UncheaterService.Initialize skipped");
    }
}

unsafe fn find(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Option<(Context, *mut c_void, Option<*mut c_void>)> {
    const GAME: &str = "Assembly-CSharp.dll";
    let wrapper = api.find_class(dom, GAME, "GentleManiac", "AppGuardWrapper")?;
    let no_guard_class = api.find_nested_class(dom, GAME, "AppGuardWrapper", NO_GUARD_CLASS_NAME)?;
    let (_, init_fn) = api.find_method(wrapper, "Initialize", 0)?;
    let (no_guard_ctor, _) = api.find_method(no_guard_class, ".ctor", 0)?;
    let field_initialized = api.find_static_field(wrapper, "_isInitialized")?;
    let field_initializing = api.find_static_field(wrapper, "_isInitializing")?;
    let field_bridge = api.find_static_field(wrapper, "_guardBridge")?;

    let uncheater_init_fn = api
        .find_class(dom, GAME, "GentleManiac", "UncheaterService")
        .and_then(|cls| api.find_method(cls, "Initialize", 0))
        .map(|(_, fp)| fp);

    Some((
        Context {
            api: *api,
            no_guard_class,
            no_guard_ctor,
            field_initialized,
            field_initializing,
            field_bridge,
        },
        init_fn,
        uncheater_init_fn,
    ))
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    let Some((context, init_fn, uncheater_init_fn)) = find(api, dom) else {
        logger::log_line("no_guard", "skip: AppGuardWrapper / NoGuardBridge not found");
        return false;
    };
    let _ = CONTEXT.set(context);

    let Ok(orig_init) = MinHook::create_hook(init_fn, detour_initialize as *mut c_void) else {
        return false;
    };
    ORIG_INITIALIZE.store(orig_init, Ordering::Release);
    if MinHook::enable_hook(init_fn).is_err() {
        logger::log_line("no_guard", "AppGuardWrapper.Initialize hook not enabled");
        return false;
    }

    let mut uncheater_hooked = false;
    if let Some(fp) = uncheater_init_fn {
        if let Ok(orig_uc) = MinHook::create_hook(fp, detour_uncheater_init as *mut c_void) {
            ORIG_UNCHEATER_INIT.store(orig_uc, Ordering::Release);
            uncheater_hooked = MinHook::enable_hook(fp).is_ok();
        }
    }

    // Also swap immediately in case AppGuardWrapper.Initialize already ran before Stage B.
    let pre_swapped = CONTEXT.get().is_some_and(|c| guarded(&FUSE, false, || ensure_no_guard_bridge(c)));
    logger::log_line(
        "no_guard",
        &format!(
            "OK: AppGuardWrapper -> NoGuardBridge (uncheater_hooked={uncheater_hooked} pre_swapped={pre_swapped})"
        ),
    );
    true
}

#[cfg(test)]
mod tests {
    use super::needs_bridge_swap;

    #[test]
    fn swaps_null_or_uncheater_but_keeps_no_guard() {
        assert!(needs_bridge_swap(None));
        assert!(needs_bridge_swap(Some("UncheaterBridge")));
        assert!(needs_bridge_swap(Some("LiappBridge")));
        assert!(!needs_bridge_swap(Some("NoGuardBridge")));
    }
}

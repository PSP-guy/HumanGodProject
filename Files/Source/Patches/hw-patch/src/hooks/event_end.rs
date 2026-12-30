//! Hook 11: the end of a permanent event.
//!
//! The pages of the live events write the day on which everything ends. A permanent event has none, although the game
//! needs some date in its tables. Its pages say so in place of that date.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use super::event_dates;
use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

/// `void TimeCheck()`
type CheckFn = unsafe extern "system-unwind" fn(*mut c_void, *const Il2CppMethodInfo);
/// `void OnChangeLiveEventID(int liveEventID)`, `void SetRemainTime(int currentEventTableId)` and
/// `void SetTextEndDateByUnixTime(UnixTime endUnixTime)`. The argument fits into one register and is only passed on.
type ShowFn = unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *const Il2CppMethodInfo);

const NO_END: &str = "永久开放";

struct Context {
    api: Il2CppApi,
    /// The labels of the main page: the end of the event and what is left for the shop.
    end: usize,
    shop_end: usize,
    /// The label of the shop itself.
    goods_end: usize,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_CHANGE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_CHECK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_SHOP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_CHALLENGE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_DEFENCE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("event_end");

/// Runs `change` for the page of a permanent event.
unsafe fn after(page: *mut c_void, change: impl FnOnce(&Context)) {
    if let (Some(c), false, true) = (CONTEXT.get(), page.is_null(), event_dates::is_permanent()) {
        guarded(&FUSE, (), || change(c));
    }
}

unsafe fn write(c: &Context, page: *mut c_void, label: usize) {
    let label = page.byte_add(label).cast::<*mut c_void>().read();
    let text = c.api.new_string(NO_END);
    if !label.is_null() && !text.is_null() {
        c.api.invoke(label, "set_text", &mut [text.cast()]);
    }
}

unsafe extern "system-unwind" fn detour_check(page: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let original: CheckFn = std::mem::transmute(ORIG_CHECK.load(Ordering::Acquire));
    original(page, method);
    after(page, |c| write(c, page, c.shop_end));
}

/// Lets the game write its date and then replaces it. The unwinding ABI lets an exception of the game pass through.
macro_rules! detour {
    ($name:ident, $original:ident, $replace:expr) => {
        unsafe extern "system-unwind" fn $name(page: *mut c_void, end: *mut c_void, method: *const Il2CppMethodInfo) {
            let _guard = HookGuard::enter();
            let original: ShowFn = std::mem::transmute($original.load(Ordering::Acquire));
            original(page, end, method);
            let replace: unsafe fn(&Context, *mut c_void) = $replace;
            after(page, |c| replace(c, page));
        }
    };
}

/// The pages of the challenge and of the defence battles have a method for a text of their own.
unsafe fn write_round(c: &Context, page: *mut c_void) {
    let text = c.api.new_string(NO_END);
    if !text.is_null() {
        c.api.invoke(page, "SetTextEndDate", &mut [text.cast()]);
    }
}

detour!(detour_change, ORIG_CHANGE, |c, page| write(c, page, c.end));
detour!(detour_shop, ORIG_SHOP, |c, page| write(c, page, c.goods_end));
detour!(detour_challenge, ORIG_CHALLENGE, write_round);
detour!(detour_defence, ORIG_DEFENCE, write_round);

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
        return false;
    }
    match try_install(api, dom) {
        Ok(()) => logger::log_line("event_end", "OK: permanent events show no end"),
        Err(missing) => logger::log_line("event_end", &format!("skip, the pages show a date: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = |name: &str| {
        api.find_class(dom, "Assembly-CSharp.dll", "GentleManiac", name).ok_or(format!("{name} not found"))
    };
    let page = class("Panel_LiveEvent")?;
    let shop = class("Popup_LiveEvent_Shop")?;
    let offset = |class, field| api.find_field_offset(class, field).ok_or(format!("{field} not found"));
    let _ = CONTEXT.set(Context {
        api: *api,
        end: offset(page, "_tmpEventDateTime")?,
        shop_end: offset(page, "_txtShopRemainTime")?,
        goods_end: offset(shop, "_txtRemainTime")?,
    });
    let by_time = "SetTextEndDateByUnixTime";
    let hooks: [(*mut Il2CppClass, &str, i32, *mut c_void, &AtomicPtr<c_void>); 5] = [
        (page, "OnChangeLiveEventID", 1, detour_change as *mut c_void, &ORIG_CHANGE),
        (shop, "SetRemainTime", 1, detour_shop as *mut c_void, &ORIG_SHOP),
        (page, "TimeCheck", 0, detour_check as *mut c_void, &ORIG_CHECK),
        (class("Panel_LiveEvent_SpecialStage")?, by_time, 1, detour_challenge as *mut c_void, &ORIG_CHALLENGE),
        (class("Panel_LiveEvent_DefensiveWar")?, by_time, 1, detour_defence as *mut c_void, &ORIG_DEFENCE),
    ];
    // Each label stands for itself, so one that is missing does not matter to the others.
    let mut missing = Vec::new();
    for (class, name, arguments, detour, original) in hooks {
        let hooked = api.find_method(class, name, arguments).is_some_and(|(_, target)| {
            let Ok(trampoline) = MinHook::create_hook(target, detour) else { return false };
            original.store(trampoline, Ordering::Release);
            MinHook::enable_hook(target).is_ok()
        });
        if !hooked {
            missing.push(name);
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(missing.join(", "))
    }
}

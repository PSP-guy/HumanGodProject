//! Hook 12: the texts of the rewards of a joined round.
//!
//! In a permanent event the rewards of the second round follow those of the first one and need more points. Their
//! texts come from the language files and name the points of their own round, so the number is corrected here.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use super::event_dates;
use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo, Il2CppString};
use crate::logger;

/// `string get_Name()` and `string get_Explain()`
type TextFn = unsafe extern "system-unwind" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut Il2CppString;

const DATA_IMAGE: &str = "GentleManiac.GameData.dll";
const MAX_TEXT: usize = 500;

struct Context {
    api: Il2CppApi,
    goal: usize,
    /// The keys of the two texts in the language files.
    name: usize,
    explain: usize,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_NAME: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_EXPLAIN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("prize_text");

/// Replaces the first number that is `old`, but no part of a longer one.
fn with_number(text: &str, old: i32, new: i32) -> Option<String> {
    let old = old.to_string();
    let is_digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let (at, _) = text.match_indices(&old).find(|(at, found)| {
        !is_digit(text[..*at].chars().next_back()) && !is_digit(text[at + found.len()..].chars().next())
    })?;
    Some(format!("{}{new}{}", &text[..at], &text[at + old.len()..]))
}

unsafe fn corrected(c: &Context, ware: *mut c_void, key: usize, text: *mut Il2CppString) -> Option<*mut Il2CppString> {
    let key = Il2CppApi::read_string(ware.byte_add(key).cast::<*mut Il2CppString>().read(), MAX_TEXT)?;
    let points = event_dates::moved_points(&key)?;
    let goal = ware.byte_add(c.goal).cast::<i32>().read();
    let new = with_number(&Il2CppApi::read_string(text, MAX_TEXT)?, goal - points, goal)?;
    Some(c.api.new_string(&new)).filter(|new| !new.is_null())
}

/// The unwinding ABI lets an exception of the game pass through.
macro_rules! detour {
    ($name:ident, $original:ident, $key:ident) => {
        unsafe extern "system-unwind" fn $name(
            ware: *mut c_void,
            method: *const Il2CppMethodInfo,
        ) -> *mut Il2CppString {
            let _guard = HookGuard::enter();
            let original: TextFn = std::mem::transmute($original.load(Ordering::Acquire));
            let text = original(ware, method);
            let (Some(c), false, false) = (CONTEXT.get(), ware.is_null(), text.is_null()) else { return text };
            guarded(&FUSE, None, || corrected(c, ware, c.$key, text)).unwrap_or(text)
        }
    };
}

detour!(detour_name, ORIG_NAME, name);
detour!(detour_explain, ORIG_EXPLAIN, explain);

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, DATA_IMAGE).is_none() {
        return false;
    }
    match try_install(api, dom) {
        Ok(()) => logger::log_line("prize_text", "OK: rewards name the right points"),
        Err(missing) => logger::log_line("prize_text", &format!("skip, the texts stay as they are: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let ware = api
        .find_class(dom, DATA_IMAGE, "GentleManiac.DataTable", "SpeciaBattleTrainingReward")
        .ok_or("SpeciaBattleTrainingReward not found")?;
    let offset = |field| api.find_field_offset(ware, field).ok_or(format!("{field} not found"));
    let _ = CONTEXT.set(Context {
        api: *api,
        goal: offset("<Goal>k__BackingField")?,
        name: offset("_name")?,
        explain: offset("_explain")?,
    });
    for (name, detour, original) in [
        ("get_Name", detour_name as *mut c_void, &ORIG_NAME),
        ("get_Explain", detour_explain as *mut c_void, &ORIG_EXPLAIN),
    ] {
        let (_, target) = api.find_method(ware, name, 0).ok_or(format!("{name} not found"))?;
        let trampoline = MinHook::create_hook(target, detour).map_err(|e| format!("cannot hook {name}: {e:?}"))?;
        original.store(trampoline, Ordering::Release);
        MinHook::enable_hook(target).map_err(|e| format!("cannot hook {name}: {e:?}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_number_changes() {
        assert_eq!(with_number("4分奖励", 4, 64).as_deref(), Some("64分奖励"));
        assert_eq!(with_number("总共达成40个，4个目标", 4, 64).as_deref(), Some("总共达成40个，64个目标"));
        assert_eq!(with_number("Reward 14", 14, 42).as_deref(), Some("Reward 42"));
        for (text, old) in [("14分", 4), ("41分", 4), ("奖励", 4), ("", 1)] {
            assert_eq!(with_number(text, old, 9), None, "{text}");
        }
    }
}

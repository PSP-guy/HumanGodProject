//! Hook 16: a skill that takes its user to a place never takes them off the map.
//!
//! The game can move such a place back to where one can walk, but does so for one kind of jump only. With every other
//! skill for a place somebody who looks at the edge of the map and presses "use" lands behind the rocks, as far away as
//! the skill reaches, and stays there. Here teleports to a place are asked for like that jump. The mark on the ground
//! comes from the same function, so it shows where they really land.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};

use minhook::MinHook;

use crate::crash_guard::HookGuard;
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

/// `SkillMoveType.Teleport`
const TELEPORT: u8 = 2;
/// `SkillMoveEndPointType.SkillMovingPos`
const PLACE: u8 = 6;
/// `SkillMoveEndPointType.JumpSkillMovingNmNoRotate`, the one the game keeps on the map.
const PLACE_ON_MAP: u8 = 11;

/// `Vector3 UtilityEx.GetNavArrivalpoint(Vector3 targetPos, Vector3 start, Vector3 vDir, float DistanceValuePer,
/// float HeightOfMovingPathPer, out bool moveFail, SkillMoveEndPointType endPoint, SkillMoveType moveType)`.
/// The place for the answer comes first.
type ArrivalFn = unsafe extern "system-unwind" fn(
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    f32,
    f32,
    *mut u8,
    u8,
    u8,
    *const Il2CppMethodInfo,
) -> *mut c_void;

static ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

fn end_point(asked: u8, moves: u8) -> u8 {
    if (asked, moves) == (PLACE, TELEPORT) {
        PLACE_ON_MAP
    } else {
        asked
    }
}

unsafe extern "system-unwind" fn detour(
    answer: *mut c_void,
    target: *mut c_void,
    start: *mut c_void,
    direction: *mut c_void,
    distance: f32,
    height: f32,
    fails: *mut u8,
    asked: u8,
    moves: u8,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    let original: ArrivalFn = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let asked = end_point(asked, moves);
    original(answer, target, start, direction, distance, height, fails, asked, moves, method)
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
        return false;
    }
    match try_install(api, dom) {
        Ok(()) => logger::log_line("landing", "OK: no teleport ends off the map"),
        Err(missing) => logger::log_line("landing", &format!("skip, a teleport can end off the map: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = ["", "GentleManiac"].iter().find_map(|s| api.find_class(dom, "Assembly-CSharp.dll", s, "UtilityEx"));
    let method = api.find_method(class.ok_or("UtilityEx not found")?, "GetNavArrivalpoint", 8);
    let target = method.ok_or("GetNavArrivalpoint not found")?.1;
    let old = MinHook::create_hook(target, detour as *mut c_void).map_err(|e| format!("cannot hook: {e:?}"))?;
    ORIGINAL.store(old, Ordering::Release);
    MinHook::enable_hook(target).map_err(|e| format!("cannot hook: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_teleports_to_a_place_are_kept_on_the_map() {
        assert_eq!(end_point(PLACE, TELEPORT), PLACE_ON_MAP);
        for (asked, moves) in [(PLACE, 4), (PLACE, 1), (1, TELEPORT), (7, TELEPORT), (0, 0), (PLACE_ON_MAP, 4)] {
            assert_eq!(end_point(asked, moves), asked);
        }
    }
}

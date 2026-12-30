//! Hook 5: Lobby adjutant fallback.
//!   - The game remembers the lobby hero on this PC, not in the save. If that hero is not owned it
//!     falls back to `GameAdjutantGroup.DefaultAdjutantHeroTableId`, and if that one is missing too
//!     the lobby stays black forever.
//!   - Before the lobby hero is spawned, point that built-in fallback at a hero the player owns.
//!     Neither the save nor the player's own choice is touched.
//!   - Lobbies for several heroes keep their own list on this PC and hide the place of every hero
//!     that is not owned, which can leave the lobby empty. The answer of that list is reduced to
//!     owned heroes, with the fallback as the last resort.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppFieldInfo, Il2CppMethodInfo};
use crate::logger;

const PROTAGONIST: i32 = 1;
/// Hero table ids of the original game lie in 1..=1000.
const HERO_IDS: std::ops::RangeInclusive<i32> = 1..=1000;

/// `UniTask SpawnAdjutants(GameHero)`: the 16-byte result is returned through a hidden first argument.
type SpawnFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
/// `List<int> GetCurrentHeroTableIDs()`: every call returns a new list.
type HeroIdsFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut IntList;
type GetInstanceFn = unsafe extern "system" fn(*const Il2CppMethodInfo) -> *mut c_void;
type GetHeroFn = unsafe extern "system" fn(*mut c_void, i32, *const Il2CppMethodInfo) -> *mut c_void;
type StaticFieldFn = unsafe extern "C" fn(*mut Il2CppFieldInfo, *mut c_void);

/// `List<int>` in memory (dump.cs of 1.61.1; checked against `GetCurrentHeroTableIDs`).
#[repr(C)]
struct IntList {
    header: [usize; 2],
    items: *mut IntArray,
    size: i32,
    version: i32,
}

#[repr(C)]
struct IntArray {
    header: [usize; 3],
    capacity: usize,
    first: i32,
}

static ORIG_SPAWN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_HERO_IDS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_INSTANCE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_INSTANCE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_HERO: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_HERO: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FIELD_DEFAULT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_STATIC_GET: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_STATIC_SET: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("lobby_adjutant");

/// The current default if it is owned, else the first owned hero, the protagonist last.
/// `None` when nothing is owned.
pub fn choose_fallback(current: i32, owned: impl Fn(i32) -> bool) -> Option<i32> {
    if owned(current) {
        return Some(current);
    }
    HERO_IDS.filter(|&id| id != PROTAGONIST).find(|&id| owned(id)).or_else(|| owned(PROTAGONIST).then_some(PROTAGONIST))
}

/// Moves the owned heroes to the front and returns how many there are. When there is none, the
/// fallback takes the first place. An empty list stays empty: the game then uses its default.
pub fn keep_owned(ids: &mut [i32], fallback: Option<i32>, owned: impl Fn(i32) -> bool) -> usize {
    let mut kept = 0;
    for i in 0..ids.len() {
        if owned(ids[i]) {
            ids[kept] = ids[i];
            kept += 1;
        }
    }
    match (fallback, ids.first_mut()) {
        (Some(id), Some(first)) if kept == 0 => {
            *first = id;
            1
        }
        _ => kept,
    }
}

/// Makes the built-in default an owned hero and reduces `ids` to owned heroes. Returns how many remain.
unsafe fn repair(ids: &mut [i32]) -> usize {
    let instance: GetInstanceFn = std::mem::transmute(FN_INSTANCE.load(Ordering::Acquire));
    let heroes = instance(MI_INSTANCE.load(Ordering::Acquire));
    if heroes.is_null() {
        return ids.len();
    }
    let get_hero: GetHeroFn = std::mem::transmute(FN_GET_HERO.load(Ordering::Acquire));
    let get_static: StaticFieldFn = std::mem::transmute(FN_STATIC_GET.load(Ordering::Acquire));
    let set_static: StaticFieldFn = std::mem::transmute(FN_STATIC_SET.load(Ordering::Acquire));
    let field = FIELD_DEFAULT.load(Ordering::Acquire);
    let method = MI_GET_HERO.load(Ordering::Acquire);

    let mut current = 0i32;
    get_static(field, (&raw mut current).cast());
    let owned = |id| !get_hero(heroes, id, method).is_null();
    let fallback = choose_fallback(current, owned);
    match fallback {
        Some(id) if id != current => {
            let mut value = id;
            set_static(field, (&raw mut value).cast());
            logger::log_line(
                "lobby_adjutant",
                &format!("the game's default lobby hero {current} is not owned: using {id}"),
            );
        }
        Some(_) => {}
        None => logger::log_line("lobby_adjutant", "no owned hero found, leaving the game's default"),
    }
    keep_owned(ids, fallback, owned)
}

unsafe fn repair_list(list: *mut IntList) {
    let Some(list) = list.as_mut() else { return };
    let ids = match list.items.as_mut() {
        Some(items) if list.size > 0 && list.size as usize <= items.capacity => {
            std::slice::from_raw_parts_mut(&raw mut items.first, list.size as usize)
        }
        _ => &mut [],
    };
    let before = ids.to_vec();
    let kept = repair(ids);
    if ids[..kept] != before[..] {
        logger::log_line("lobby_adjutant", &format!("lobby heroes {before:?}: showing {:?}", &ids[..kept]));
        list.size = kept as i32;
    }
}

unsafe extern "system" fn detour_spawn(
    result: *mut c_void,
    this_ptr: *mut c_void,
    hero: *mut c_void,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    if hero.is_null() {
        guarded(&FUSE, (), || {
            repair(&mut []);
        });
    }
    let orig: SpawnFn = std::mem::transmute(ORIG_SPAWN.load(Ordering::Acquire));
    orig(result, this_ptr, hero, method)
}

unsafe extern "system" fn detour_hero_ids(this_ptr: *mut c_void, method: *const Il2CppMethodInfo) -> *mut IntList {
    let _guard = HookGuard::enter();
    let orig: HeroIdsFn = std::mem::transmute(ORIG_HERO_IDS.load(Ordering::Acquire));
    let list = orig(this_ptr, method);
    guarded(&FUSE, (), || repair_list(list));
    list
}

unsafe fn hook(target: *mut c_void, detour: *mut c_void, original: &AtomicPtr<c_void>, name: &str) -> bool {
    let Ok(tramp) = MinHook::create_hook(target, detour) else { return false };
    original.store(tramp, Ordering::Release);
    let ok = MinHook::enable_hook(target).is_ok();
    if ok {
        logger::log_line("lobby_adjutant", &format!("OK: hooked {name}"));
    }
    ok
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    const IMAGE: &str = "Assembly-CSharp.dll";
    let Some(lobby) = api.find_class(dom, IMAGE, "", "Scene_Lobby") else { return false };
    let Some(heroes) = api.find_class(dom, IMAGE, "GentleManiac", "MyGameHeroManager") else { return false };
    let Some(group) = api.find_class(dom, IMAGE, "GentleManiac", "GameAdjutantGroup") else { return false };

    let Some(multi) = api.find_class(dom, IMAGE, "GentleManiac", "GameMultiAdjutantGroup") else { return false };

    let Some((_, fp_hero_ids)) = api.find_method(multi, "GetCurrentHeroTableIDs", 0) else { return false };
    let Some((_, fp_spawn)) = api.find_method(lobby, "SpawnAdjutants", 1) else { return false };
    let Some((mi_instance, fp_instance)) = api.find_method(heroes, "get_Instance", 0) else { return false };
    let Some((mi_hero, fp_hero)) = api.find_method(heroes, "GetHeroAtTableID", 1) else { return false };
    let Some(field) = api.find_static_field(group, "DefaultAdjutantHeroTableId") else { return false };

    FN_INSTANCE.store(fp_instance, Ordering::Release);
    MI_INSTANCE.store(mi_instance as *mut c_void, Ordering::Release);
    FN_GET_HERO.store(fp_hero, Ordering::Release);
    MI_GET_HERO.store(mi_hero as *mut c_void, Ordering::Release);
    FIELD_DEFAULT.store(field, Ordering::Release);
    FN_STATIC_GET.store(api.field_static_get_value as *mut c_void, Ordering::Release);
    FN_STATIC_SET.store(api.field_static_set_value as *mut c_void, Ordering::Release);

    hook(fp_spawn, detour_spawn as *mut c_void, &ORIG_SPAWN, "Scene_Lobby.SpawnAdjutants")
        && hook(
            fp_hero_ids,
            detour_hero_ids as *mut c_void,
            &ORIG_HERO_IDS,
            "GameMultiAdjutantGroup.GetCurrentHeroTableIDs",
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choose(current: i32, owned: &[i32]) -> Option<i32> {
        choose_fallback(current, |id| owned.contains(&id))
    }

    #[test]
    fn keeps_an_owned_default_and_otherwise_prefers_a_companion() {
        assert_eq!(choose(7, &[1, 7, 10]), Some(7));
        assert_eq!(choose(7, &[1, 10, 12, 17]), Some(10));
        assert_eq!(choose(7, &[1]), Some(1));
        assert_eq!(choose(7, &[1000]), Some(1000));
        assert_eq!(choose(7, &[]), None);
    }

    fn shown(ids: &[i32], owned: &[i32]) -> Vec<i32> {
        let mut ids = ids.to_vec();
        let kept = keep_owned(&mut ids, choose(7, owned), |id| owned.contains(&id));
        ids.truncate(kept);
        ids
    }

    #[test]
    fn a_lobby_for_several_shows_only_owned_heroes() {
        assert_eq!(shown(&[7, 30, 10], &[1, 10, 12]), [10]);
        assert_eq!(shown(&[25, 9101, 33], &[1, 25, 33]), [25, 33]);
        assert_eq!(shown(&[9101], &[1, 10, 12]), [10]);
        assert_eq!(shown(&[12, 10], &[1, 10, 12]), [12, 10]);
        assert_eq!(shown(&[], &[1, 10]), [0; 0]);
        assert_eq!(shown(&[9101], &[]), [0; 0]);
    }

    #[test]
    fn the_list_of_the_game_is_read_and_shortened_in_place() {
        assert_eq!(std::mem::offset_of!(IntList, items), 0x10);
        assert_eq!(std::mem::offset_of!(IntList, size), 0x18);
        assert_eq!(std::mem::offset_of!(IntArray, capacity), 0x18);
        assert_eq!(std::mem::offset_of!(IntArray, first), 0x20);
    }
}

//! Full-screen hero-obtain cutscenes need the native gacha stage out of the way.
//! For Asagi's 14-second Action Taimanin cutscene the Horizon Walker result badge,
//! the summon backdrop (sky sphere / helicopter) and the native stage props are
//! hidden while the custom scene plays. When the show ends the hero switches to her
//! breathing idle (native `stateClip`); the show prefab itself is protected from the
//! timeline's tear-down so the night scene and calligraphy stay up while the player
//! takes their time to tap the full-screen GET button. The native stage and camera
//! are only restored after the reward screen closed and the opaque result page is
//! covering the 3D scene, or when the gacha scene is left.

use std::ffi::{c_char, c_void, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicPtr, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

/// Mod heroes whose hero-obtain cutscene replaces the native gacha stage with a full-screen
/// Action Taimanin timeline. Each entry pairs the hero's `HeroID` with its spawned show prefab.
const CUSTOM_GACHA_STAGES: &[(i32, &str)] = &[
    (9916, "Asagi_Show_Gacha [Timeline]"),
    (9917, "Shiranui_Show_Gacha [Timeline]"),
];
const HERO_CONTRACT_TYPE: u8 = 0;
const NO_OFFSET: usize = usize::MAX;
const MAX_LIST_ITEMS: usize = 32;
/// The native summons stage starts after the door / transition part. Do not mistake the
/// gacha room that is visible before that for the stage.
const STAGE_SETTLE_MS: u64 = 2000;
/// Fallback in case the stage object never becomes visible to our poll.
const STAGE_FALLBACK_MS: u64 = 6000;
/// If no Action Taimanin show ever appears (e.g. something skipped the custom scene), give the
/// native stage back instead of hiding it indefinitely.
const NO_EFFECT_GIVE_UP_MS: u64 = 9_000;
/// If the protected show prefab ever vanishes before the reward screen opens (its protection failed
/// for some reason), restore the native stage instead of holding an empty scene forever.
const EFFECT_LOST_MS: u64 = 2000;
/// Once the reward panel (`Panel_Loot_Get`) closes, the opaque result page fades in within a few
/// frames. Restore the stage this long after the close so the swap happens behind the result page.
const RESTORE_AFTER_REWARD_MS: u64 = 350;
/// Index into `CUSTOM_GACHA_STAGES` for the cutscene currently being watched (`-1` when none).
static ACTIVE_STAGE_INDEX: AtomicI32 = AtomicI32::new(-1);

fn stage_index_for(table_id: i32) -> Option<usize> {
    CUSTOM_GACHA_STAGES.iter().position(|&(id, _)| id == table_id)
}

fn active_effect_name() -> Option<&'static str> {
    let idx = ACTIVE_STAGE_INDEX.load(Ordering::Acquire);
    usize::try_from(idx).ok().and_then(|i| CUSTOM_GACHA_STAGES.get(i).map(|&(_, name)| name))
}
/// The camera of the summon scene culls the layer the Action Taimanin prefab sits on and clips its
/// sky dome at 1000. Both are widened while the custom scene plays and restored afterwards.
const AT_LAYER: i32 = 1; // layer 0
const AT_FAR_CLIP: f32 = 5000.0;

type PrepareFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const Il2CppMethodInfo);
type SetActiveFn = unsafe extern "system" fn(*mut c_void, u8, *const Il2CppMethodInfo);
type GetTransformFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type GetGameObjectFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type ChildCountFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> i32;
type GetChildFn = unsafe extern "system" fn(*mut c_void, i32, *const Il2CppMethodInfo) -> *mut c_void;
type GetActiveSelfFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> u8;
type GetNameFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type FindFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type StringNewFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type VoidCallFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo);
type GetIntFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> i32;
type SetIntFn = unsafe extern "system" fn(*mut c_void, i32, *const Il2CppMethodInfo);
type GetFloatFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> f32;
type SetFloatFn = unsafe extern "system" fn(*mut c_void, f32, *const Il2CppMethodInfo);
type ComponentTransformFn =
    unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type GetPosFn =
    unsafe extern "system" fn(*mut Vec3, *mut c_void, *const Il2CppMethodInfo) -> *mut Vec3;
type SetPosFn = unsafe extern "system" fn(*mut c_void, *const Vec3, *const Il2CppMethodInfo);
type GetRotFn =
    unsafe extern "system" fn(*mut Quat, *mut c_void, *const Il2CppMethodInfo) -> *mut Quat;
type SetRotFn = unsafe extern "system" fn(*mut c_void, *const Quat, *const Il2CppMethodInfo);
type DestroyFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo);

/// Unity `Vector3`, returned through a hidden pointer (sret) and passed by pointer on x64.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

/// Unity `Quaternion`, same calling convention as `Vector3`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Quat {
    x: f32,
    y: f32,
    z: f32,
    w: f32,
}

/// IL2CPP `List<T>` (64-bit): object header, array, count, version.
#[repr(C)]
struct ManagedList {
    header: [usize; 2],
    items: *mut ManagedArray,
    size: i32,
    version: i32,
}

/// IL2CPP `T[]`: object header, bounds, max length, then the first element.
#[repr(C)]
struct ManagedArray {
    header: [usize; 3],
    capacity: usize,
    first: *mut c_void,
}

static ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_LATE_UPDATE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_GET_GACHA: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_ON_DISABLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_HERO_GET_CLICK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_DESTROY: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_SET_ACTIVE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_LOOT_ENABLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_LOOT_DISABLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_SET_ACTIVE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_SET_ACTIVE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_DESTROY: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_DESTROY: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_TRANSFORM: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_TRANSFORM: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_GAME_OBJECT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_GAME_OBJECT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_CHILD_COUNT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_CHILD_COUNT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_CHILD: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_CHILD: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_ACTIVE_SELF: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_ACTIVE_SELF: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_NAME: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_NAME: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_FIND: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_FIND: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_GACHA: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_GACHA: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_STRING_NEW: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_MASK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_MASK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_SET_MASK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_SET_MASK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_FAR: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_FAR: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_SET_FAR: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_SET_FAR: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_COMPONENT_TRANSFORM: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_COMPONENT_TRANSFORM: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_POS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_POS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_SET_POS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_SET_POS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_ROT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_ROT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_SET_ROT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_SET_ROT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

static OFF_TYPE: AtomicIsize = AtomicIsize::new(-1);
static OFF_TABLE_ID: AtomicIsize = AtomicIsize::new(-1);
static OFF_BLACK_BG: AtomicIsize = AtomicIsize::new(-1);
static OFF_REWARD: AtomicIsize = AtomicIsize::new(-1);
static OFF_SKIP: AtomicIsize = AtomicIsize::new(-1);
static OFF_ITEM_SKIP: AtomicIsize = AtomicIsize::new(-1);
static OFF_HERO_SKIP: AtomicIsize = AtomicIsize::new(-1);
static OFF_PARTICLE: AtomicIsize = AtomicIsize::new(-1);
static OFF_POPUP_HIDES: AtomicIsize = AtomicIsize::new(-1);
static OFF_POPUP_SHOWS: AtomicIsize = AtomicIsize::new(-1);
static OFF_TMP_RALINA: AtomicIsize = AtomicIsize::new(-1);
static OFF_TIMELINE_RALINA: AtomicIsize = AtomicIsize::new(-1);
static OFF_BUTTON: AtomicIsize = AtomicIsize::new(-1);
/// `CameraController._cam`; resolved through the field name at install.
static OFF_CAMERA: AtomicIsize = AtomicIsize::new(-1);

static FUSE: Fuse = Fuse::new("gacha_stage");

/// The scene of the Asagi cutscene that is being watched.
static SCENE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// First entry of `_goPopupShows` (the native summon sky sphere). Its activation marks the summon stage.
static INVERTED: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static SURION: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static SURION_LOOKAT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// The camera that was widened for the custom scene and what it looked like before.
static WATCHED_CAM: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIGINAL_MASK: AtomicI32 = AtomicI32::new(0);
static ORIGINAL_FAR: AtomicU32 = AtomicU32::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static PHASE2: AtomicBool = AtomicBool::new(false);
static SAW_EFFECT: AtomicBool = AtomicBool::new(false);
/// The Action Taimanin show prefab we keep alive after its timeline ends.
static EFFECT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// While set, the show prefab is exempt from the native teardown (`Destroy` / `SetActive(false)`).
static PROTECT_EFFECT: AtomicBool = AtomicBool::new(false);
/// The player tapped the full-screen GET button; the native reward flow is on its way.
static GET_PRESSED: AtomicBool = AtomicBool::new(false);
/// The native reward panel (`Panel_Loot_Get`) has been shown while our watch is active.
static REWARD_SHOWN: AtomicBool = AtomicBool::new(false);
/// One-shot log latches for the teardown protections.
static DESTROY_BLOCKED_LOGGED: AtomicBool = AtomicBool::new(false);
static HIDE_BLOCKED_LOGGED: AtomicBool = AtomicBool::new(false);
static SHOW_END_LOGGED: AtomicBool = AtomicBool::new(false);
/// The hero timeline has reached its last frame and tried to tear the show prefab down. While this
/// is set the show camera is no longer read (the timeline resets its motor); the last pose seen
/// before the teardown is used instead.
static SHOW_ENDED: AtomicBool = AtomicBool::new(false);
/// The third kunai's `white` particle (`mat_fx_whitescreen_k01add`) has been switched off.
/// That one-second full-screen flash is the big white area at show 7.95-8.6 s.
static KUNAI_WHITE_HIDDEN: AtomicBool = AtomicBool::new(false);
static START: Mutex<Option<Instant>> = Mutex::new(None);
/// When the Action Taimanin effect prefab was first seen (the start of its 14.05 s show).
static EFFECT_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// When the reward panel closed again (the opaque result page starts fading in right after).
static REWARD_CLOSED_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// When the held show prefab was first missed by `GameObject.Find` before any reward screen appeared.
static EFFECT_GONE_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// The last camera pose of the show, remembered before the timeline resets its camera motor.
static FINAL_POSE: Mutex<Option<(Vec3, Quat)>> = Mutex::new(None);

unsafe fn field<T>(object: *mut c_void, offset: isize) -> *mut T {
    if object.is_null() || offset < 0 {
        return null_mut();
    }
    object.cast::<u8>().add(offset as usize).cast::<T>()
}

unsafe fn object_field(object: *mut c_void, offset: isize) -> *mut c_void {
    let slot = field::<*mut c_void>(object, offset);
    if slot.is_null() { null_mut() } else { *slot }
}

unsafe fn hide(go: *mut c_void) {
    if go.is_null() {
        return;
    }
    let set_active: SetActiveFn = std::mem::transmute(FN_SET_ACTIVE.load(Ordering::Acquire));
    set_active(go, 0, MI_SET_ACTIVE.load(Ordering::Acquire));
}

unsafe fn hide_go_field(this: *mut c_void, offset: isize) {
    hide(object_field(this, offset));
}

unsafe fn is_active(go: *mut c_void) -> bool {
    if go.is_null() {
        return false;
    }
    let fp = FN_GET_ACTIVE_SELF.load(Ordering::Acquire);
    if fp.is_null() {
        return false;
    }
    let get_active_self: GetActiveSelfFn = std::mem::transmute(fp);
    get_active_self(go, MI_GET_ACTIVE_SELF.load(Ordering::Acquire)) != 0
}

unsafe fn list_items(list: *mut c_void) -> Option<(*mut c_void, usize)> {
    if list.is_null() {
        return None;
    }
    let list = &*(list as *const ManagedList);
    let items = list.items;
    if items.is_null() {
        return None;
    }
    let items = &mut *items;
    let count = list.size.clamp(0, MAX_LIST_ITEMS as i32) as usize;
    if count > items.capacity {
        return None;
    }
    Some(((&raw mut items.first).cast::<c_void>(), count))
}

unsafe fn hide_list(list: *mut c_void) {
    let Some((base, count)) = list_items(list) else { return };
    let values = std::slice::from_raw_parts(base.cast::<*mut c_void>(), count);
    for value in values {
        hide(*value);
    }
}

unsafe fn hide_list_field(this: *mut c_void, offset: isize) {
    hide_list(object_field(this, offset));
}

unsafe fn first_of_list(list: *mut c_void) -> *mut c_void {
    let Some((base, count)) = list_items(list) else { return null_mut() };
    if count == 0 {
        return null_mut();
    }
    *(base.cast::<*mut c_void>())
}

unsafe fn hide_hero_get_visuals(this: *mut c_void) {
    let reward = object_field(this, OFF_REWARD.load(Ordering::Acquire));
    let button = object_field(this, OFF_BUTTON.load(Ordering::Acquire));
    if reward.is_null() || button.is_null() {
        return;
    }

    let get_transform: GetTransformFn = std::mem::transmute(FN_GET_TRANSFORM.load(Ordering::Acquire));
    let get_game_object: GetGameObjectFn = std::mem::transmute(FN_GET_GAME_OBJECT.load(Ordering::Acquire));
    let child_count: ChildCountFn = std::mem::transmute(FN_CHILD_COUNT.load(Ordering::Acquire));
    let get_child: GetChildFn = std::mem::transmute(FN_GET_CHILD.load(Ordering::Acquire));
    let mi_get_object = MI_GET_GAME_OBJECT.load(Ordering::Acquire);
    let root = get_transform(reward, MI_GET_TRANSFORM.load(Ordering::Acquire));
    let button_go = get_game_object(button, mi_get_object);
    if root.is_null() || button_go.is_null() {
        return;
    }
    let count = child_count(root, MI_CHILD_COUNT.load(Ordering::Acquire)).clamp(0, 16);
    for index in 0..count {
        let child = get_child(root, index, MI_GET_CHILD.load(Ordering::Acquire));
        if child.is_null() {
            continue;
        }
        let child_go = get_game_object(child, mi_get_object);
        if !child_go.is_null() && child_go != button_go {
            hide(child_go);
        }
    }
}

/// During the door / transition part: only keep the native result badge out of the way.
unsafe fn hide_result_only(this: *mut c_void) {
    hide_go_field(this, OFF_BLACK_BG.load(Ordering::Acquire));
    hide_go_field(this, OFF_ITEM_SKIP.load(Ordering::Acquire));
    hide_go_field(this, OFF_PARTICLE.load(Ordering::Acquire));
    hide_go_field(this, OFF_TMP_RALINA.load(Ordering::Acquire));
    hide_go_field(this, OFF_TIMELINE_RALINA.load(Ordering::Acquire));
    hide_hero_get_visuals(this);
}

unsafe fn find_named(name: &str) -> *mut c_void {
    let string_new = FN_STRING_NEW.load(Ordering::Acquire);
    let find = FN_FIND.load(Ordering::Acquire);
    if string_new.is_null() || find.is_null() {
        return null_mut();
    }
    let Ok(cname) = CString::new(name) else { return null_mut() };
    let string_new: StringNewFn = std::mem::transmute(string_new);
    let text = string_new(cname.as_ptr());
    if text.is_null() {
        return null_mut();
    }
    let find: FindFn = std::mem::transmute(find);
    find(text, MI_FIND.load(Ordering::Acquire))
}

/// The native helicopter belongs to the Horizon Walker summon scene; the Action Taimanin
/// scene brings its own aircraft as part of the effect prefab.
unsafe fn hide_surion() {
    let mut surion = SURION.load(Ordering::Acquire);
    if surion.is_null() {
        surion = find_named("Surion_Avi");
        if !surion.is_null() {
            SURION.store(surion, Ordering::Release);
        }
    }
    hide(surion);
    let mut look = SURION_LOOKAT.load(Ordering::Acquire);
    if look.is_null() {
        look = find_named("Surion_Avi_LookAtTemp");
        if !look.is_null() {
            SURION_LOOKAT.store(look, Ordering::Release);
        }
    }
    hide(look);
}

/// During the summon stage: hide the Horizon Walker sky sphere, helicopter, stage props and
/// badge while the Action Taimanin effect prefab draws its own night city and backdrop.
unsafe fn hide_native_summon_stage(this: *mut c_void) {
    hide_list_field(this, OFF_POPUP_HIDES.load(Ordering::Acquire));
    hide_list_field(this, OFF_POPUP_SHOWS.load(Ordering::Acquire));
    hide_go_field(this, OFF_BLACK_BG.load(Ordering::Acquire));
    hide_go_field(this, OFF_ITEM_SKIP.load(Ordering::Acquire));
    hide_go_field(this, OFF_PARTICLE.load(Ordering::Acquire));
    hide_go_field(this, OFF_TMP_RALINA.load(Ordering::Acquire));
    hide_go_field(this, OFF_TIMELINE_RALINA.load(Ordering::Acquire));
    hide_hero_get_visuals(this);
    hide_surion();
}

fn elapsed_ms() -> u64 {
    START.lock().ok().and_then(|s| *s).map_or(0, |t| t.elapsed().as_millis() as u64)
}

/// The active camera is the one driven by the CameraController whose LateUpdate is ticking.
unsafe fn camera_of(controller: *mut c_void) -> *mut c_void {
    object_field(controller, OFF_CAMERA.load(Ordering::Acquire))
}

/// The summon camera culls layer 0 and clips at 1000. The Action Taimanin prefab draws its night
/// city, sky dome, effects and three ninjas on layer 0 with a dome about 900 m across, so widen
/// the camera while the custom scene plays. The overrides are re-applied every frame and restored
/// when the watch ends.
unsafe fn widen_camera(cam: *mut c_void) {
    if cam.is_null() {
        return;
    }
    let get_mask = FN_GET_MASK.load(Ordering::Acquire);
    let set_mask = FN_SET_MASK.load(Ordering::Acquire);
    let get_far = FN_GET_FAR.load(Ordering::Acquire);
    let set_far = FN_SET_FAR.load(Ordering::Acquire);
    if get_mask.is_null() || set_mask.is_null() || get_far.is_null() || set_far.is_null() {
        return;
    }
    if WATCHED_CAM.load(Ordering::Acquire) != cam {
        let get_mask: GetIntFn = std::mem::transmute(get_mask);
        let get_far: GetFloatFn = std::mem::transmute(get_far);
        ORIGINAL_MASK.store(get_mask(cam, MI_GET_MASK.load(Ordering::Acquire)), Ordering::Release);
        ORIGINAL_FAR.store(
            get_far(cam, MI_GET_FAR.load(Ordering::Acquire)).to_bits(),
            Ordering::Release,
        );
        WATCHED_CAM.store(cam, Ordering::Release);
        logger::log_line(
            "gacha_stage",
            &format!(
                "camera widened for the AT scene: mask={:#x} far={}",
                ORIGINAL_MASK.load(Ordering::Acquire),
                f32::from_bits(ORIGINAL_FAR.load(Ordering::Acquire))
            ),
        );
    }
    let set_mask: SetIntFn = std::mem::transmute(set_mask);
    set_mask(
        cam,
        ORIGINAL_MASK.load(Ordering::Acquire) | AT_LAYER,
        MI_SET_MASK.load(Ordering::Acquire),
    );
    if f32::from_bits(ORIGINAL_FAR.load(Ordering::Acquire)) < AT_FAR_CLIP {
        let set_far: SetFloatFn = std::mem::transmute(set_far);
        set_far(cam, AT_FAR_CLIP, MI_SET_FAR.load(Ordering::Acquire));
    }
}

unsafe fn restore_camera() {
    let cam = WATCHED_CAM.swap(null_mut(), Ordering::AcqRel);
    if cam.is_null() {
        return;
    }
    let set_mask = FN_SET_MASK.load(Ordering::Acquire);
    if !set_mask.is_null() {
        let set_mask: SetIntFn = std::mem::transmute(set_mask);
        set_mask(cam, ORIGINAL_MASK.load(Ordering::Acquire), MI_SET_MASK.load(Ordering::Acquire));
    }
    let set_far = FN_SET_FAR.load(Ordering::Acquire);
    if !set_far.is_null() {
        let set_far: SetFloatFn = std::mem::transmute(set_far);
        set_far(
            cam,
            f32::from_bits(ORIGINAL_FAR.load(Ordering::Acquire)),
            MI_SET_FAR.load(Ordering::Acquire),
        );
    }
}

/// The Action Taimanin show prefab carries its own camera proxy as its first child (`Camera`),
/// animated with the full Action Taimanin camera pose, roll included. The Horizon Walker camera
/// controller follows the camera motor's position and yaw/pitch but drops the roll; the calligraphy
/// is a child of that proxy, so without the roll it lands rotated ~20 degrees and its top glyph is
/// cut off by the top of the screen. Copy the proxy's pose onto the rendering camera. Returns the
/// applied pose so the caller can remember the final shot.
unsafe fn apply_at_camera(cam: *mut c_void, effect: *mut c_void) -> Option<(Vec3, Quat)> {
    if cam.is_null() || effect.is_null() {
        return None;
    }
    let (fn_component_transform, mi_component_transform) = (
        FN_COMPONENT_TRANSFORM.load(Ordering::Acquire),
        MI_COMPONENT_TRANSFORM.load(Ordering::Acquire),
    );
    let (fn_get_transform, mi_get_transform) = (
        FN_GET_TRANSFORM.load(Ordering::Acquire),
        MI_GET_TRANSFORM.load(Ordering::Acquire),
    );
    let (fn_child_count, mi_child_count) = (
        FN_CHILD_COUNT.load(Ordering::Acquire),
        MI_CHILD_COUNT.load(Ordering::Acquire),
    );
    let (fn_get_child, mi_get_child) = (
        FN_GET_CHILD.load(Ordering::Acquire),
        MI_GET_CHILD.load(Ordering::Acquire),
    );
    let (fn_get_pos, mi_get_pos) = (FN_GET_POS.load(Ordering::Acquire), MI_GET_POS.load(Ordering::Acquire));
    let (fn_set_pos, mi_set_pos) = (FN_SET_POS.load(Ordering::Acquire), MI_SET_POS.load(Ordering::Acquire));
    let (fn_get_rot, mi_get_rot) = (FN_GET_ROT.load(Ordering::Acquire), MI_GET_ROT.load(Ordering::Acquire));
    let (fn_set_rot, mi_set_rot) = (FN_SET_ROT.load(Ordering::Acquire), MI_SET_ROT.load(Ordering::Acquire));
    if [
        fn_component_transform,
        fn_get_transform,
        fn_child_count,
        fn_get_child,
        fn_get_pos,
        fn_set_pos,
        fn_get_rot,
        fn_set_rot,
    ]
    .iter()
    .any(|pointer| pointer.is_null())
    {
        return None;
    }
    let component_transform: ComponentTransformFn = std::mem::transmute(fn_component_transform);
    let camera_transform = component_transform(cam, mi_component_transform);
    let get_transform: GetTransformFn = std::mem::transmute(fn_get_transform);
    let effect_transform = get_transform(effect, mi_get_transform);
    if camera_transform.is_null() || effect_transform.is_null() {
        return None;
    }
    let child_count: ChildCountFn = std::mem::transmute(fn_child_count);
    if child_count(effect_transform, mi_child_count) < 1 {
        return None;
    }
    let get_child: GetChildFn = std::mem::transmute(fn_get_child);
    let proxy = get_child(effect_transform, 0, mi_get_child);
    if proxy.is_null() {
        return None;
    }
    let get_pos: GetPosFn = std::mem::transmute(fn_get_pos);
    let get_rot: GetRotFn = std::mem::transmute(fn_get_rot);
    let mut at_pos = Vec3::default();
    let mut cam_pos = Vec3::default();
    get_pos(&mut at_pos, proxy, mi_get_pos);
    get_pos(&mut cam_pos, camera_transform, mi_get_pos);
    // The proxy follows the rendering camera exactly once the show is running; anything far away is
    // not the camera proxy and the camera is left alone.
    let (dx, dy, dz) = (at_pos.x - cam_pos.x, at_pos.y - cam_pos.y, at_pos.z - cam_pos.z);
    if dx * dx + dy * dy + dz * dz > 25.0 {
        return None;
    }
    let mut rotation = Quat::default();
    get_rot(&mut rotation, proxy, mi_get_rot);
    let set_pos: SetPosFn = std::mem::transmute(fn_set_pos);
    let set_rot: SetRotFn = std::mem::transmute(fn_set_rot);
    set_pos(camera_transform, &at_pos, mi_set_pos);
    set_rot(camera_transform, &rotation, mi_set_rot);
    Some((at_pos, rotation))
}

/// Puts the rendering camera on a remembered Action Taimanin camera pose.
unsafe fn apply_camera_pose(cam: *mut c_void, pose: (Vec3, Quat)) {
    if cam.is_null() {
        return;
    }
    let (fn_component_transform, mi_component_transform) = (
        FN_COMPONENT_TRANSFORM.load(Ordering::Acquire),
        MI_COMPONENT_TRANSFORM.load(Ordering::Acquire),
    );
    let (fn_set_pos, mi_set_pos) = (FN_SET_POS.load(Ordering::Acquire), MI_SET_POS.load(Ordering::Acquire));
    let (fn_set_rot, mi_set_rot) = (FN_SET_ROT.load(Ordering::Acquire), MI_SET_ROT.load(Ordering::Acquire));
    if fn_component_transform.is_null() || fn_set_pos.is_null() || fn_set_rot.is_null() {
        return;
    }
    let component_transform: ComponentTransformFn = std::mem::transmute(fn_component_transform);
    let camera_transform = component_transform(cam, mi_component_transform);
    if camera_transform.is_null() {
        return;
    }
    let set_pos: SetPosFn = std::mem::transmute(fn_set_pos);
    let set_rot: SetRotFn = std::mem::transmute(fn_set_rot);
    set_pos(camera_transform, &pose.0, mi_set_pos);
    set_rot(camera_transform, &pose.1, mi_set_rot);
}

/// True for the blue kunai-energy children of the Action Taimanin show. The third kunai is active
/// until the very end of the cutscene; while the show prefab is held its looping particles would
/// keep spinning next to the hero, so they are stopped when the timeline ends.
fn is_kunai_effect(name: &str) -> bool {
    name.contains("fx_kunai")
}

/// The direct show child that carries the third (7.95 s) kunai.
fn is_third_kunai_track(name: &str) -> bool {
    name.contains("fx_kunai_03")
}

/// The full-screen flash particle under each kunai effect.
fn is_whitescreen_child(name: &str) -> bool {
    name == "white"
}

/// Finds the third kunai's `white` child and switches it off before show 7.95 s. The kunai track
/// root is still inactive when the show is first seen, but its children are active; hiding this
/// child persists when the track activates because the show's Animator only keys the track root.
unsafe fn hide_third_kunai_whitescreen(effect: *mut c_void) -> bool {
    if effect.is_null() {
        return false;
    }
    let (fn_get_name, mi_get_name) = (FN_GET_NAME.load(Ordering::Acquire), MI_GET_NAME.load(Ordering::Acquire));
    let (fn_get_transform, mi_get_transform) =
        (FN_GET_TRANSFORM.load(Ordering::Acquire), MI_GET_TRANSFORM.load(Ordering::Acquire));
    let (fn_child_count, mi_child_count) =
        (FN_CHILD_COUNT.load(Ordering::Acquire), MI_CHILD_COUNT.load(Ordering::Acquire));
    let (fn_get_child, mi_get_child) = (FN_GET_CHILD.load(Ordering::Acquire), MI_GET_CHILD.load(Ordering::Acquire));
    let (fn_get_object, mi_get_object) =
        (FN_GET_GAME_OBJECT.load(Ordering::Acquire), MI_GET_GAME_OBJECT.load(Ordering::Acquire));
    if [
        fn_get_name,
        fn_get_transform,
        fn_child_count,
        fn_get_child,
        fn_get_object,
    ]
    .iter()
    .any(|pointer| pointer.is_null())
    {
        return false;
    }
    let get_transform: GetTransformFn = std::mem::transmute(fn_get_transform);
    let show_transform = get_transform(effect, mi_get_transform);
    if show_transform.is_null() {
        return false;
    }
    let child_count: ChildCountFn = std::mem::transmute(fn_child_count);
    let count = child_count(show_transform, mi_child_count);
    if count <= 0 {
        return false;
    }
    let get_child: GetChildFn = std::mem::transmute(fn_get_child);
    let get_object: GetGameObjectFn = std::mem::transmute(fn_get_object);
    let get_name: GetNameFn = std::mem::transmute(fn_get_name);
    for index in 0..count.min(MAX_LIST_ITEMS as i32) {
        let child_transform = get_child(show_transform, index, mi_get_child);
        if child_transform.is_null() {
            continue;
        }
        let child = get_object(child_transform, mi_get_object);
        if child.is_null() {
            continue;
        }
        let name = get_name(child, mi_get_name);
        let Some(name) = Il2CppApi::read_string(name.cast(), 256) else { continue };
        if is_third_kunai_track(&name) {
            return hide_whitescreen_descendant(child, 0);
        }
    }
    false
}

/// Recursively hides the `white` GameObject under the third kunai effect (track root -> effect
/// object -> `white`). Returns true once it has been switched off.
unsafe fn hide_whitescreen_descendant(go: *mut c_void, depth: i32) -> bool {
    if go.is_null() || depth > 4 {
        return false;
    }
    let (fn_get_name, mi_get_name) = (FN_GET_NAME.load(Ordering::Acquire), MI_GET_NAME.load(Ordering::Acquire));
    let (fn_get_transform, mi_get_transform) =
        (FN_GET_TRANSFORM.load(Ordering::Acquire), MI_GET_TRANSFORM.load(Ordering::Acquire));
    let (fn_child_count, mi_child_count) =
        (FN_CHILD_COUNT.load(Ordering::Acquire), MI_CHILD_COUNT.load(Ordering::Acquire));
    let (fn_get_child, mi_get_child) = (FN_GET_CHILD.load(Ordering::Acquire), MI_GET_CHILD.load(Ordering::Acquire));
    let (fn_get_object, mi_get_object) =
        (FN_GET_GAME_OBJECT.load(Ordering::Acquire), MI_GET_GAME_OBJECT.load(Ordering::Acquire));
    let (mi_set_active, fn_set_active) =
        (MI_SET_ACTIVE.load(Ordering::Acquire), ORIG_SET_ACTIVE.load(Ordering::Acquire));
    if [
        fn_get_name,
        fn_get_transform,
        fn_child_count,
        fn_get_child,
        fn_get_object,
        mi_set_active,
        fn_set_active,
    ]
    .iter()
    .any(|pointer| pointer.is_null())
    {
        return false;
    }
    let get_name: GetNameFn = std::mem::transmute(fn_get_name);
    let name = get_name(go, mi_get_name);
    if let Some(name) = Il2CppApi::read_string(name.cast(), 256) {
        if is_whitescreen_child(&name) {
            let set_active: SetActiveFn = std::mem::transmute(fn_set_active);
            set_active(go, 0, mi_set_active);
            return true;
        }
    }
    let get_transform: GetTransformFn = std::mem::transmute(fn_get_transform);
    let transform = get_transform(go, mi_get_transform);
    if transform.is_null() {
        return false;
    }
    let child_count: ChildCountFn = std::mem::transmute(fn_child_count);
    let count = child_count(transform, mi_child_count);
    if count <= 0 {
        return false;
    }
    let get_child: GetChildFn = std::mem::transmute(fn_get_child);
    let get_object: GetGameObjectFn = std::mem::transmute(fn_get_object);
    let mut found = false;
    for index in 0..count.min(MAX_LIST_ITEMS as i32) {
        let child_transform = get_child(transform, index, mi_get_child);
        if child_transform.is_null() {
            continue;
        }
        let child = get_object(child_transform, mi_get_object);
        if hide_whitescreen_descendant(child, depth + 1) {
            found = true;
        }
    }
    found
}

/// Stops the looping kunai energy when the cutscene timeline reaches its last frame. Called from the
/// teardown hooks before the show prefab is kept alive.
unsafe fn on_show_ended() {
    if SHOW_ENDED.swap(true, Ordering::AcqRel) {
        return;
    }
    hide_kunai_effects(EFFECT.load(Ordering::Acquire));
    if !SHOW_END_LOGGED.swap(true, Ordering::AcqRel) {
        logger::log_line(
            "gacha_stage",
            "AT timeline ended; holding the final pose and stopping the looping kunai effect",
        );
    }
}

/// Hides one object and everything below it. The show's own Animator keeps writing the direct
/// track children's `m_IsActive` at its last frame, so the effect object below the track root has
/// to be hidden as well; that child is not animated active and stays off.
unsafe fn hide_game_object_tree(go: *mut c_void, depth: i32) {
    if go.is_null() || depth > 4 {
        return;
    }
    let (mi_set_active, fn_original_set_active) =
        (MI_SET_ACTIVE.load(Ordering::Acquire), ORIG_SET_ACTIVE.load(Ordering::Acquire));
    let (fn_get_transform, mi_get_transform) =
        (FN_GET_TRANSFORM.load(Ordering::Acquire), MI_GET_TRANSFORM.load(Ordering::Acquire));
    let (fn_child_count, mi_child_count) =
        (FN_CHILD_COUNT.load(Ordering::Acquire), MI_CHILD_COUNT.load(Ordering::Acquire));
    let (fn_get_child, mi_get_child) = (FN_GET_CHILD.load(Ordering::Acquire), MI_GET_CHILD.load(Ordering::Acquire));
    let (fn_get_object, mi_get_object) =
        (FN_GET_GAME_OBJECT.load(Ordering::Acquire), MI_GET_GAME_OBJECT.load(Ordering::Acquire));
    if [
        mi_set_active,
        fn_original_set_active,
        fn_get_transform,
        fn_child_count,
        fn_get_child,
        fn_get_object,
    ]
    .iter()
    .any(|pointer| pointer.is_null())
    {
        return;
    }
    let set_active: SetActiveFn = std::mem::transmute(fn_original_set_active);
    set_active(go, 0, mi_set_active);
    let get_transform: GetTransformFn = std::mem::transmute(fn_get_transform);
    let transform = get_transform(go, mi_get_transform);
    if transform.is_null() {
        return;
    }
    let child_count: ChildCountFn = std::mem::transmute(fn_child_count);
    let count = child_count(transform, mi_child_count);
    if count <= 0 {
        return;
    }
    let get_child: GetChildFn = std::mem::transmute(fn_get_child);
    let get_object: GetGameObjectFn = std::mem::transmute(fn_get_object);
    for index in 0..count.min(MAX_LIST_ITEMS as i32) {
        let child_transform = get_child(transform, index, mi_get_child);
        if child_transform.is_null() {
            continue;
        }
        let child = get_object(child_transform, mi_get_object);
        hide_game_object_tree(child, depth + 1);
    }
}

/// Hides the show's direct children whose names contain `fx_kunai` (tracks 3m/4m/5m) and all of
/// their descendants. They are transient attack effects; the background, calligraphy and other
/// scenery are left untouched.
unsafe fn hide_kunai_effects(effect: *mut c_void) {
    if effect.is_null() {
        return;
    }
    let (fn_get_name, mi_get_name) = (FN_GET_NAME.load(Ordering::Acquire), MI_GET_NAME.load(Ordering::Acquire));
    let (fn_get_transform, mi_get_transform) =
        (FN_GET_TRANSFORM.load(Ordering::Acquire), MI_GET_TRANSFORM.load(Ordering::Acquire));
    let (fn_child_count, mi_child_count) =
        (FN_CHILD_COUNT.load(Ordering::Acquire), MI_CHILD_COUNT.load(Ordering::Acquire));
    let (fn_get_child, mi_get_child) = (FN_GET_CHILD.load(Ordering::Acquire), MI_GET_CHILD.load(Ordering::Acquire));
    let (fn_get_object, mi_get_object) =
        (FN_GET_GAME_OBJECT.load(Ordering::Acquire), MI_GET_GAME_OBJECT.load(Ordering::Acquire));
    if [
        fn_get_name,
        fn_get_transform,
        fn_child_count,
        fn_get_child,
        fn_get_object,
    ]
    .iter()
    .any(|pointer| pointer.is_null())
    {
        logger::log_line("gacha_stage", "kunai cleanup skipped: a required GameObject/Transform method is missing");
        return;
    }
    let get_transform: GetTransformFn = std::mem::transmute(fn_get_transform);
    let effect_transform = get_transform(effect, mi_get_transform);
    if effect_transform.is_null() {
        return;
    }
    let child_count: ChildCountFn = std::mem::transmute(fn_child_count);
    let count = child_count(effect_transform, mi_child_count);
    if count <= 0 {
        return;
    }
    let get_child: GetChildFn = std::mem::transmute(fn_get_child);
    let get_object: GetGameObjectFn = std::mem::transmute(fn_get_object);
    let get_name: GetNameFn = std::mem::transmute(fn_get_name);
    let mut hidden = 0usize;
    for index in 0..count.min(MAX_LIST_ITEMS as i32) {
        let child_transform = get_child(effect_transform, index, mi_get_child);
        if child_transform.is_null() {
            continue;
        }
        let child = get_object(child_transform, mi_get_object);
        if child.is_null() {
            continue;
        }
        let name = get_name(child, mi_get_name);
        let Some(name) = Il2CppApi::read_string(name.cast(), 256) else { continue };
        if is_kunai_effect(&name) {
            hide_game_object_tree(child, 0);
            hidden += 1;
        }
    }
    logger::log_line(
        "gacha_stage",
        &format!("stopped {hidden} looping kunai effect root(s) at the end of the cutscene"),
    );
}

/// Keeps the rendering camera on the Action Taimanin show shot. While the timeline plays the pose
/// comes from its `Camera` proxy, and the latest pose is remembered every frame. The timeline resets
/// its camera motor (and the game resets the director) when it ends, so from then on the last pose
/// seen before the teardown is kept until the reward page is closed.
unsafe fn hold_at_camera(cam: *mut c_void, effect: *mut c_void) {
    if cam.is_null() {
        return;
    }
    if !SHOW_ENDED.load(Ordering::Acquire) && !effect.is_null() {
        if let Some(pose) = apply_at_camera(cam, effect) {
            if let Ok(mut slot) = FINAL_POSE.lock() {
                *slot = Some(pose);
            }
            return;
        }
    }
    if let Some(pose) = FINAL_POSE.lock().ok().and_then(|pose| *pose) {
        apply_camera_pose(cam, pose);
    }
}

/// Ends the watch and gives the native stage back. The held show prefab is destroyed first; callers
/// only do this while an opaque screen (the result page) or a scene transition hides the 3D scene.
unsafe fn release_hold(destroy_effect: bool) {
    PROTECT_EFFECT.store(false, Ordering::Release);
    let scene = SCENE.load(Ordering::Acquire);
    if !scene.is_null() {
        // `_goPopupHides` is the native pool room (background, door, computer, props, keyboard). It
        // was hidden while the AT summon scene played; bring it back while the result page / scene
        // transition covers the 3D scene, so the pool is whole when the player returns to it.
        let list = object_field(scene, OFF_POPUP_HIDES.load(Ordering::Acquire));
        if let Some((base, count)) = list_items(list) {
            let set_active_p = FN_SET_ACTIVE.load(Ordering::Acquire);
            if !set_active_p.is_null() {
                let set_active: SetActiveFn = std::mem::transmute(set_active_p);
                let method = MI_SET_ACTIVE.load(Ordering::Acquire);
                let values = std::slice::from_raw_parts(base.cast::<*mut c_void>(), count);
                for value in values {
                    if !value.is_null() {
                        set_active(*value, 1, method);
                    }
                }
            }
        }
    }
    let held = EFFECT.swap(null_mut(), Ordering::AcqRel);
    if destroy_effect && !held.is_null() {
        let destroy = FN_DESTROY.load(Ordering::Acquire);
        if !destroy.is_null() {
            let destroy: DestroyFn = std::mem::transmute(destroy);
            destroy(held, MI_DESTROY.load(Ordering::Acquire));
        }
    }
    stop_watch();
}

unsafe fn stop_watch() {
    restore_camera();
    ACTIVE.store(false, Ordering::Release);
    ACTIVE_STAGE_INDEX.store(-1, Ordering::Release);
    PHASE2.store(false, Ordering::Release);
    PROTECT_EFFECT.store(false, Ordering::Release);
    GET_PRESSED.store(false, Ordering::Release);
    REWARD_SHOWN.store(false, Ordering::Release);
    DESTROY_BLOCKED_LOGGED.store(false, Ordering::Release);
    HIDE_BLOCKED_LOGGED.store(false, Ordering::Release);
    SHOW_END_LOGGED.store(false, Ordering::Release);
    SHOW_ENDED.store(false, Ordering::Release);
    KUNAI_WHITE_HIDDEN.store(false, Ordering::Release);
    if let Ok(mut seen) = EFFECT_AT.lock() {
        *seen = None;
    }
    if let Ok(mut closed) = REWARD_CLOSED_AT.lock() {
        *closed = None;
    }
    if let Ok(mut pose) = FINAL_POSE.lock() {
        *pose = None;
    }
    if let Ok(mut gone) = EFFECT_GONE_AT.lock() {
        *gone = None;
    }
}

unsafe fn begin_cutscene(this: *mut c_void) {
    if !EFFECT.load(Ordering::Acquire).is_null() {
        // A previous show was still held; drop it before starting the next contract.
        release_hold(true);
    } else {
        stop_watch();
    }
    SCENE.store(this, Ordering::Release);
    ACTIVE.store(true, Ordering::Release);
    PHASE2.store(false, Ordering::Release);
    SAW_EFFECT.store(false, Ordering::Release);
    PROTECT_EFFECT.store(false, Ordering::Release);
    GET_PRESSED.store(false, Ordering::Release);
    REWARD_SHOWN.store(false, Ordering::Release);
    DESTROY_BLOCKED_LOGGED.store(false, Ordering::Release);
    HIDE_BLOCKED_LOGGED.store(false, Ordering::Release);
    SHOW_END_LOGGED.store(false, Ordering::Release);
    SHOW_ENDED.store(false, Ordering::Release);
    KUNAI_WHITE_HIDDEN.store(false, Ordering::Release);
    EFFECT.store(null_mut(), Ordering::Release);
    if let Ok(mut start) = START.lock() {
        *start = Some(Instant::now());
    }
    if let Ok(mut seen) = EFFECT_AT.lock() {
        *seen = None;
    }
    if let Ok(mut closed) = REWARD_CLOSED_AT.lock() {
        *closed = None;
    }
    if let Ok(mut pose) = FINAL_POSE.lock() {
        *pose = None;
    }
    if let Ok(mut gone) = EFFECT_GONE_AT.lock() {
        *gone = None;
    }
    SURION.store(null_mut(), Ordering::Release);
    SURION_LOOKAT.store(null_mut(), Ordering::Release);
    let inverted = first_of_list(object_field(this, OFF_POPUP_SHOWS.load(Ordering::Acquire)));
    INVERTED.store(inverted, Ordering::Release);
}

// Keep this guard local. release_hold() calls stop_watch(), which locks the same timer.
fn effect_loss_expired(timer: &Mutex<Option<Instant>>, now: Instant) -> bool {
    let Ok(mut gone) = timer.lock() else { return false };
    now.saturating_duration_since(*gone.get_or_insert(now)) >= Duration::from_millis(EFFECT_LOST_MS)
}

unsafe fn tick(controller: *mut c_void) {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let scene = SCENE.load(Ordering::Acquire);
    if scene.is_null() {
        release_hold(true);
        return;
    }
    let elapsed = elapsed_ms();

    // The Action Taimanin show prefab lives under the hero model. Once seen it is protected from the
    // timeline's teardown (PrefabControlPlayable disables and destroys its instance when its clip
    // ends) so the night scene and calligraphy can hold the final shot while the player decides.
    let Some(effect_name) = active_effect_name() else {
        release_hold(true);
        return;
    };
    let effect = find_named(effect_name);
    if !effect.is_null() {
        EFFECT.store(effect, Ordering::Release);
        PROTECT_EFFECT.store(true, Ordering::Release);
        if !SAW_EFFECT.swap(true, Ordering::AcqRel) {
            if let Ok(mut seen) = EFFECT_AT.lock() {
                *seen = Some(Instant::now());
            }
            logger::log_line(
                "gacha_stage",
                "Action Taimanin show present; holding its night scene and breathing idle until the player claims the reward",
            );
        }
        // The third kunai emits a one-second full-screen `mat_fx_whitescreen_k01add` flash when it
        // appears at show 7.95 s. That is the big white area in the 7-8 s window; switch off only
        // that particle and keep the kunai's mesh, blue energy, trails and the show's slash glow.
        if !KUNAI_WHITE_HIDDEN.load(Ordering::Acquire) && hide_third_kunai_whitescreen(effect) {
            KUNAI_WHITE_HIDDEN.store(true, Ordering::Release);
            logger::log_line(
                "gacha_stage",
                "hid fbx_fx_kunai_03/white (mat_fx_whitescreen_k01add); the 7-8s white screen flash is removed",
            );
        }
    }

    // The show prefab is shielded from the timeline's teardown, so it should stay present until the
    // reward flow ends. If it somehow disappears before the reward screen exists, don't hold an empty
    // stage forever; give the native stage back after a short grace period. Once the reward screen is
    // up the game itself removes the cutscene objects; the reward-close path below handles that.
    if effect.is_null() && SAW_EFFECT.load(Ordering::Acquire) && !REWARD_SHOWN.load(Ordering::Acquire) {
        if effect_loss_expired(&EFFECT_GONE_AT, Instant::now()) {
            logger::log_line("gacha_stage", "held AT show vanished unexpectedly; restoring the native stage");
            release_hold(false);
            return;
        }
    } else if let Ok(mut gone) = EFFECT_GONE_AT.lock() {
        *gone = None;
    }

    // The summon stage replaces the gacha room when the sky sphere (`_goPopupShows[0]`) comes
    // up. From then on the Horizon Walker stage must stay hidden so the Action Taimanin
    // night city and its backdrop can be seen.
    if !PHASE2.load(Ordering::Acquire) && elapsed >= STAGE_SETTLE_MS {
        let sphere = INVERTED.load(Ordering::Acquire);
        let came_up = !sphere.is_null() && is_active(sphere);
        let fallback = elapsed >= STAGE_FALLBACK_MS;
        if came_up || fallback {
            PHASE2.store(true, Ordering::Release);
            if came_up {
                logger::log_line("gacha_stage", "native summon stage came up; hiding it for the Asagi cutscene");
            } else {
                logger::log_line("gacha_stage", "summon stage not observed; hiding it by time as a fallback");
            }
        }
    }

    if PHASE2.load(Ordering::Acquire) {
        let camera = camera_of(controller);
        widen_camera(camera);
        hide_native_summon_stage(scene);
        hold_at_camera(camera, effect);
    } else {
        hide_result_only(scene);
    }

    // If the custom show never appeared (for example something skipped it), hand the native stage
    // back instead of hiding it forever.
    if elapsed >= NO_EFFECT_GIVE_UP_MS && !SAW_EFFECT.load(Ordering::Acquire) {
        logger::log_line("gacha_stage", "no Action Taimanin show appeared; restoring the native stage");
        release_hold(false);
        return;
    }

    // Reward flow: the player taps the full-screen GET button (the click hook only records that tap;
    // this hook never presses it). While the reward panel (`Panel_Loot_Get`) is up, the AT scene and
    // the hero's breathing idle stay behind its blurred backdrop. When the reward panel closes, the
    // opaque result page fades in within a few frames; restore the camera and the native stage after
    // that short settle, so the swap is hidden behind the result page.
    let reward_closed_at = REWARD_CLOSED_AT.lock().ok().and_then(|closed| *closed);
    if let Some(closed_at) = reward_closed_at {
        if closed_at.elapsed() >= Duration::from_millis(RESTORE_AFTER_REWARD_MS) {
            logger::log_line(
                "gacha_stage",
                "result page covers the 3D scene; restoring the native stage and camera behind it",
            );
            release_hold(true);
        }
    }
}

unsafe extern "system" fn detour_prepare(
    this_ptr: *mut c_void,
    target: *mut c_void,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    let original_p = ORIGINAL.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: PrepareFn = std::mem::transmute(original_p);
        original(this_ptr, target, method);
    }
    guarded(&FUSE, (), || {
        if this_ptr.is_null() || target.is_null() {
            return;
        }
        let contract_type = *(field::<u8>(target, OFF_TYPE.load(Ordering::Acquire)) as *const u8);
        let table_id = *(field::<i32>(target, OFF_TABLE_ID.load(Ordering::Acquire)) as *const i32);
        let stage_idx = if contract_type == HERO_CONTRACT_TYPE {
            stage_index_for(table_id)
        } else {
            None
        };
        let Some(stage_idx) = stage_idx else {
            if ACTIVE.load(Ordering::Acquire) && SCENE.load(Ordering::Acquire) == this_ptr {
                release_hold(true);
            }
            return;
        };
        begin_cutscene(this_ptr);
        ACTIVE_STAGE_INDEX.store(stage_idx as i32, Ordering::Release);
        hide_result_only(this_ptr);
        logger::log_line(
            "gacha_stage",
            &format!("custom gacha cutscene (hero {table_id}): hiding the native result badge; watching for the summon stage"),
        );
    });
}

unsafe extern "system" fn detour_late_update(this_ptr: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let original_p = ORIG_LATE_UPDATE.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: VoidCallFn = std::mem::transmute(original_p);
        original(this_ptr, method);
    }
    if ACTIVE.load(Ordering::Acquire) {
        guarded(&FUSE, (), || unsafe { tick(this_ptr) });
    }
}

unsafe extern "system" fn detour_get_gacha(this_ptr: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if ACTIVE.load(Ordering::Acquire) && SCENE.load(Ordering::Acquire) == this_ptr {
        if REWARD_SHOWN.load(Ordering::Acquire) || GET_PRESSED.load(Ordering::Acquire) {
            // The reward screen's continue/exit handler: the opaque result page is about to show.
            if let Ok(mut closed) = REWARD_CLOSED_AT.lock() {
                closed.get_or_insert_with(Instant::now);
            }
            logger::log_line(
                "gacha_stage",
                "reward screen closed; waiting for the result page to cover the scene before restoring",
            );
        } else {
            GET_PRESSED.store(true, Ordering::Release);
            logger::log_line(
                "gacha_stage",
                "native reward flow requested; keeping the AT scene alive while the reward screen opens",
            );
        }
    }
    let original_p = ORIG_GET_GACHA.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: VoidCallFn = std::mem::transmute(original_p);
        original(this_ptr, method);
    }
}

unsafe extern "system" fn detour_on_disable(this_ptr: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if ACTIVE.load(Ordering::Acquire) && SCENE.load(Ordering::Acquire) == this_ptr {
        guarded(&FUSE, (), || {
            release_hold(true);
        });
        SCENE.store(null_mut(), Ordering::Release);
        logger::log_line("gacha_stage", "gacha scene left the stage; native stage restored");
    }
    let original_p = ORIG_ON_DISABLE.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: VoidCallFn = std::mem::transmute(original_p);
        original(this_ptr, method);
    }
}

/// The listener the game puts on the full-screen GET button for a hero contract. Only the player's
/// tap reaches this (the hook never presses the button itself). Record it and let the native reward
/// flow run; the AT scene, camera and breathing idle stay up behind the reward screen and are only
/// restored once the reward screen closed and the opaque result page is covering the 3D scene.
unsafe extern "system" fn detour_hero_get_click(closure: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if ACTIVE.load(Ordering::Acquire) {
        GET_PRESSED.store(true, Ordering::Release);
        logger::log_line(
            "gacha_stage",
            "player tapped GET; keeping the AT camera, scene and idle alive while the reward screen opens",
        );
    }
    let original_p = ORIG_HERO_GET_CLICK.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: VoidCallFn = std::mem::transmute(original_p);
        original(closure, method);
    }
}

/// `Panel_Loot_Get` is the native "new hero joined" reward panel. When it comes up (after the
/// player's GET tap) the AT scene, camera and the hero's breathing idle stay alive behind its
/// blurred backdrop.
unsafe extern "system" fn detour_loot_enable(this: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if ACTIVE.load(Ordering::Acquire) && !REWARD_SHOWN.swap(true, Ordering::AcqRel) {
        logger::log_line(
            "gacha_stage",
            "reward screen is up; keeping the AT camera, scene and breathing idle behind it",
        );
    }
    let original_p = ORIG_LOOT_ENABLE.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: VoidCallFn = std::mem::transmute(original_p);
        original(this, method);
    }
}

/// When the reward panel closes, the result page fades in. Remember the moment; the tick restores
/// the stage a few frames later, when the opaque result page covers the 3D scene.
unsafe extern "system" fn detour_loot_disable(this: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if ACTIVE.load(Ordering::Acquire) && REWARD_SHOWN.load(Ordering::Acquire) {
        if let Ok(mut closed) = REWARD_CLOSED_AT.lock() {
            closed.get_or_insert_with(Instant::now);
        }
        logger::log_line(
            "gacha_stage",
            "reward screen closed; waiting for the result page to cover the scene before restoring",
        );
    }
    let original_p = ORIG_LOOT_DISABLE.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: VoidCallFn = std::mem::transmute(original_p);
        original(this, method);
    }
}

/// The Action Taimanin show prefab is normally destroyed by `PrefabControlPlayable.OnPlayableDestroy`
/// when the hero timeline ends. While it is being held (until the reward page is closed) that one
/// destroy call is skipped; every other `Object.Destroy` passes straight through.
unsafe extern "system" fn detour_object_destroy(obj: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if PROTECT_EFFECT.load(Ordering::Acquire) && !obj.is_null() && obj == EFFECT.load(Ordering::Acquire) {
        on_show_ended();
        if !DESTROY_BLOCKED_LOGGED.swap(true, Ordering::AcqRel) {
            logger::log_line(
                "gacha_stage",
                "protected the AT show prefab from the timeline's Destroy; holding its final scene",
            );
        }
        return;
    }
    let original_p = ORIG_DESTROY.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: DestroyFn = std::mem::transmute(original_p);
        original(obj, method);
    }
}

/// `PrefabControlPlayable.OnBehaviourPause` hides its instance when its clip ends; keep the held
/// Action Taimanin show prefab active. Every other `SetActive` passes straight through.
unsafe extern "system" fn detour_set_active(
    this: *mut c_void,
    value: u8,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    if value == 0
        && PROTECT_EFFECT.load(Ordering::Acquire)
        && !this.is_null()
        && this == EFFECT.load(Ordering::Acquire)
    {
        on_show_ended();
        if !HIDE_BLOCKED_LOGGED.swap(true, Ordering::AcqRel) {
            logger::log_line(
                "gacha_stage",
                "protected the AT show prefab from being hidden at the end of its timeline",
            );
        }
        return;
    }
    let original_p = ORIG_SET_ACTIVE.load(Ordering::Acquire);
    if !original_p.is_null() {
        let original: SetActiveFn = std::mem::transmute(original_p);
        original(this, value, method);
    }
}

unsafe fn remember(atom: &AtomicIsize, value: Option<usize>) {
    atom.store(value.map_or(NO_OFFSET as isize, |v| v as isize), Ordering::Release);
}

unsafe fn offset(api: &Il2CppApi, class: *mut c_void, name: &str) -> Option<usize> {
    api.find_field_offset(class, name)
}

unsafe fn hook(
    name: &str,
    target: *mut c_void,
    detour: *mut c_void,
    original: &AtomicPtr<c_void>,
) -> bool {
    let Ok(trampoline) = MinHook::create_hook(target, detour) else {
        logger::log_line("gacha_stage", &format!("FAILED: could not create hook {name}"));
        return false;
    };
    original.store(trampoline, Ordering::Release);
    if MinHook::enable_hook(target).is_err() {
        logger::log_line("gacha_stage", &format!("FAILED: could not enable hook {name}"));
        return false;
    }
    logger::log_line("gacha_stage", &format!("OK: hooked {name}"));
    true
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    const IMAGE: &str = "Assembly-CSharp.dll";
    logger::log_line("gacha_stage", "install: start");
    let Some(scene) = api.find_class(dom, IMAGE, "GentleManiac", "Scene_Gacha") else { return false };
    logger::log_line("gacha_stage", "install: Scene_Gacha found");
    let Some(contract) =
        api.find_class(dom, IMAGE, "GentleManiac.Messages.Msg", "EventGachaContract")
    else {
        return false;
    };
    logger::log_line("gacha_stage", "install: EventGachaContract found");
    let Some(loot_panel) = api.find_class(dom, IMAGE, "GentleManiac", "Panel_Loot_Get") else {
        logger::log_line("gacha_stage", "install: Panel_Loot_Get not found");
        return false;
    };
    logger::log_line("gacha_stage", "install: Panel_Loot_Get found");
    let Some(go_cls) = api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "GameObject")
    else {
        return false;
    };
    let Some(object_cls) =
        api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "Object")
    else {
        logger::log_line("gacha_stage", "install: UnityEngine.Object not found");
        return false;
    };
    let Some(component_cls) =
        api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "Component")
    else {
        return false;
    };
    let Some(transform_cls) =
        api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "Transform")
    else {
        return false;
    };
    let Some(camera_cls) = api.find_class(dom, IMAGE, "GameCreator.Camera", "CameraController") else {
        logger::log_line("gacha_stage", "install: CameraController not found");
        return false;
    };
    logger::log_line("gacha_stage", "install: CameraController found");
    let Some(unity_camera) =
        api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "Camera")
    else {
        logger::log_line("gacha_stage", "install: UnityEngine.Camera not found");
        return false;
    };
    let Some((_, fp_prepare)) = api.find_method(scene, "PrepareHeroContractView", 1) else {
        return false;
    };
    let Some((mi_set_active, fp_set_active)) = api.find_method(go_cls, "SetActive", 1) else {
        return false;
    };
    let Some((mi_get_transform, fp_get_transform)) = api.find_method(go_cls, "get_transform", 0)
    else {
        return false;
    };
    let Some((mi_get_object, fp_get_object)) = api.find_method(component_cls, "get_gameObject", 0)
    else {
        return false;
    };
    let Some((mi_child_count, fp_child_count)) = api.find_method(transform_cls, "get_childCount", 0)
    else {
        return false;
    };
    let Some((mi_get_child, fp_get_child)) = api.find_method(transform_cls, "GetChild", 1) else {
        return false;
    };
    let Some((mi_component_transform, fp_component_transform)) =
        api.find_method(component_cls, "get_transform", 0)
    else {
        logger::log_line("gacha_stage", "install: Component.get_transform not found");
        return false;
    };
    let Some((mi_get_pos, fp_get_pos)) = api.find_method(transform_cls, "get_position", 0) else {
        logger::log_line("gacha_stage", "install: Transform.get_position not found");
        return false;
    };
    let Some((mi_set_pos, fp_set_pos)) = api.find_method(transform_cls, "set_position", 1) else {
        logger::log_line("gacha_stage", "install: Transform.set_position not found");
        return false;
    };
    let Some((mi_get_rot, fp_get_rot)) = api.find_method(transform_cls, "get_rotation", 0) else {
        logger::log_line("gacha_stage", "install: Transform.get_rotation not found");
        return false;
    };
    let Some((mi_set_rot, fp_set_rot)) = api.find_method(transform_cls, "set_rotation", 1) else {
        logger::log_line("gacha_stage", "install: Transform.set_rotation not found");
        return false;
    };
    let Some((mi_get_active, fp_get_active)) = api.find_method(go_cls, "get_activeSelf", 0) else {
        logger::log_line("gacha_stage", "install: GameObject.get_activeSelf not found");
        return false;
    };
    let get_name = api.find_method(object_cls, "get_name", 0);
    if get_name.is_none() {
        logger::log_line("gacha_stage", "install: UnityEngine.Object.get_name not found; kunai cleanup disabled");
    }
    let Some((mi_find, fp_find)) = api.find_method(go_cls, "Find", 1) else {
        logger::log_line("gacha_stage", "install: GameObject.Find not found");
        return false;
    };
    let Some((mi_get_gacha, fp_get_gacha)) = api.find_method(scene, "OnClickGetGacha", 0) else {
        logger::log_line("gacha_stage", "install: Scene_Gacha.OnClickGetGacha not found");
        return false;
    };
    let Some((_mi_on_disable, fp_on_disable)) = api.find_method(scene, "OnDisable", 0) else {
        logger::log_line("gacha_stage", "install: Scene_Gacha.OnDisable not found");
        return false;
    };
    let Some((mi_destroy, fp_destroy)) = api.find_method(object_cls, "Destroy", 1) else {
        logger::log_line("gacha_stage", "install: Object.Destroy not found");
        return false;
    };
    let Some((_, fp_loot_enable)) = api.find_method(loot_panel, "OnEnable", 0) else {
        logger::log_line("gacha_stage", "install: Panel_Loot_Get.OnEnable not found");
        return false;
    };
    let Some((_, fp_loot_disable)) = api.find_method(loot_panel, "OnDisable", 0) else {
        logger::log_line("gacha_stage", "install: Panel_Loot_Get.OnDisable not found");
        return false;
    };
    let Some((_, fp_late_update)) = api.find_method(camera_cls, "LateUpdate", 0) else {
        logger::log_line("gacha_stage", "install: CameraController.LateUpdate not found");
        return false;
    };
    let Some(click_class) =
        api.find_nested_class(dom, IMAGE, "Scene_Gacha", "<>c__DisplayClass105_0")
    else {
        logger::log_line("gacha_stage", "install: hero GET click closure class not found");
        return false;
    };
    let Some((_, fp_hero_click)) =
        api.find_method(click_class, "<PrepareHeroContractView>b__0", 0)
    else {
        logger::log_line("gacha_stage", "install: hero GET click closure not found");
        return false;
    };
    let Some((mi_get_mask, fp_get_mask)) = api.find_method(unity_camera, "get_cullingMask", 0)
    else {
        logger::log_line("gacha_stage", "install: Camera.get_cullingMask not found");
        return false;
    };
    let Some((mi_set_mask, fp_set_mask)) = api.find_method(unity_camera, "set_cullingMask", 1)
    else {
        logger::log_line("gacha_stage", "install: Camera.set_cullingMask not found");
        return false;
    };
    let Some((mi_get_far, fp_get_far)) = api.find_method(unity_camera, "get_farClipPlane", 0)
    else {
        logger::log_line("gacha_stage", "install: Camera.get_farClipPlane not found");
        return false;
    };
    let Some((mi_set_far, fp_set_far)) = api.find_method(unity_camera, "set_farClipPlane", 1)
    else {
        logger::log_line("gacha_stage", "install: Camera.set_farClipPlane not found");
        return false;
    };
    logger::log_line("gacha_stage", "install: methods resolved");
    remember(&OFF_TYPE, offset(api, contract, "Type"));
    remember(&OFF_TABLE_ID, offset(api, contract, "TableID"));
    remember(&OFF_BLACK_BG, offset(api, scene, "_goBlackBG"));
    remember(&OFF_REWARD, offset(api, scene, "_goReward"));
    remember(&OFF_SKIP, offset(api, scene, "_goSkip"));
    remember(&OFF_ITEM_SKIP, offset(api, scene, "_goItemSkip"));
    remember(&OFF_HERO_SKIP, offset(api, scene, "_goHeroSkip"));
    remember(&OFF_PARTICLE, offset(api, scene, "_goParticle"));
    remember(&OFF_POPUP_HIDES, offset(api, scene, "_goPopupHides"));
    remember(&OFF_POPUP_SHOWS, offset(api, scene, "_goPopupShows"));
    remember(&OFF_TMP_RALINA, offset(api, scene, "_goTmpRhasadina"));
    remember(&OFF_TIMELINE_RALINA, offset(api, scene, "_goTimelineRhasadina"));
    // The Button's GameObject lives at the same field offset as any other component pointer.
    remember(&OFF_BUTTON, offset(api, scene, "_getButton"));
    remember(&OFF_CAMERA, offset(api, camera_cls, "_cam"));
    if OFF_TYPE.load(Ordering::Acquire) == NO_OFFSET as isize
        || OFF_TABLE_ID.load(Ordering::Acquire) == NO_OFFSET as isize
        || OFF_BLACK_BG.load(Ordering::Acquire) == NO_OFFSET as isize
        || OFF_REWARD.load(Ordering::Acquire) == NO_OFFSET as isize
        || OFF_POPUP_HIDES.load(Ordering::Acquire) == NO_OFFSET as isize
        || OFF_POPUP_SHOWS.load(Ordering::Acquire) == NO_OFFSET as isize
        || OFF_BUTTON.load(Ordering::Acquire) == NO_OFFSET as isize
        || OFF_CAMERA.load(Ordering::Acquire) == NO_OFFSET as isize
    {
        logger::log_line("gacha_stage", "install: a required Scene_Gacha field is missing");
        return false;
    }

    FN_SET_ACTIVE.store(fp_set_active, Ordering::Release);
    MI_SET_ACTIVE.store(mi_set_active as *mut c_void, Ordering::Release);
    FN_DESTROY.store(fp_destroy, Ordering::Release);
    MI_DESTROY.store(mi_destroy as *mut c_void, Ordering::Release);
    FN_GET_TRANSFORM.store(fp_get_transform, Ordering::Release);
    MI_GET_TRANSFORM.store(mi_get_transform as *mut c_void, Ordering::Release);
    FN_GET_GAME_OBJECT.store(fp_get_object, Ordering::Release);
    MI_GET_GAME_OBJECT.store(mi_get_object as *mut c_void, Ordering::Release);
    FN_CHILD_COUNT.store(fp_child_count, Ordering::Release);
    MI_CHILD_COUNT.store(mi_child_count as *mut c_void, Ordering::Release);
    FN_GET_CHILD.store(fp_get_child, Ordering::Release);
    MI_GET_CHILD.store(mi_get_child as *mut c_void, Ordering::Release);
    FN_GET_ACTIVE_SELF.store(fp_get_active, Ordering::Release);
    MI_GET_ACTIVE_SELF.store(mi_get_active as *mut c_void, Ordering::Release);
    if let Some((mi_get_name, fp_get_name)) = get_name {
        FN_GET_NAME.store(fp_get_name, Ordering::Release);
        MI_GET_NAME.store(mi_get_name as *mut c_void, Ordering::Release);
    }
    FN_FIND.store(fp_find, Ordering::Release);
    MI_FIND.store(mi_find as *mut c_void, Ordering::Release);
    FN_GET_GACHA.store(fp_get_gacha, Ordering::Release);
    MI_GET_GACHA.store(mi_get_gacha as *mut c_void, Ordering::Release);
    FN_STRING_NEW.store(api.string_new as *mut c_void, Ordering::Release);
    FN_GET_MASK.store(fp_get_mask, Ordering::Release);
    MI_GET_MASK.store(mi_get_mask as *mut c_void, Ordering::Release);
    FN_SET_MASK.store(fp_set_mask, Ordering::Release);
    MI_SET_MASK.store(mi_set_mask as *mut c_void, Ordering::Release);
    FN_GET_FAR.store(fp_get_far, Ordering::Release);
    MI_GET_FAR.store(mi_get_far as *mut c_void, Ordering::Release);
    FN_SET_FAR.store(fp_set_far, Ordering::Release);
    MI_SET_FAR.store(mi_set_far as *mut c_void, Ordering::Release);
    FN_COMPONENT_TRANSFORM.store(fp_component_transform, Ordering::Release);
    MI_COMPONENT_TRANSFORM.store(mi_component_transform as *mut c_void, Ordering::Release);
    FN_GET_POS.store(fp_get_pos, Ordering::Release);
    MI_GET_POS.store(mi_get_pos as *mut c_void, Ordering::Release);
    FN_SET_POS.store(fp_set_pos, Ordering::Release);
    MI_SET_POS.store(mi_set_pos as *mut c_void, Ordering::Release);
    FN_GET_ROT.store(fp_get_rot, Ordering::Release);
    MI_GET_ROT.store(mi_get_rot as *mut c_void, Ordering::Release);
    FN_SET_ROT.store(fp_set_rot, Ordering::Release);
    MI_SET_ROT.store(mi_set_rot as *mut c_void, Ordering::Release);
    logger::log_line("gacha_stage", "install: fields resolved");

    let mut ok = true;
    ok &= hook(
        "Scene_Gacha.PrepareHeroContractView",
        fp_prepare,
        detour_prepare as *mut c_void,
        &ORIGINAL,
    );
    ok &= hook(
        "GameCreator.Camera.CameraController.LateUpdate",
        fp_late_update,
        detour_late_update as *mut c_void,
        &ORIG_LATE_UPDATE,
    );
    ok &= hook(
        "Scene_Gacha.OnClickGetGacha",
        fp_get_gacha,
        detour_get_gacha as *mut c_void,
        &ORIG_GET_GACHA,
    );
    ok &= hook("Scene_Gacha.OnDisable", fp_on_disable, detour_on_disable as *mut c_void, &ORIG_ON_DISABLE);
    ok &= hook(
        "Scene_Gacha.<>c__DisplayClass105_0.<PrepareHeroContractView>b__0",
        fp_hero_click,
        detour_hero_get_click as *mut c_void,
        &ORIG_HERO_GET_CLICK,
    );
    ok &= hook(
        "UnityEngine.GameObject.SetActive (AT show hold)",
        fp_set_active,
        detour_set_active as *mut c_void,
        &ORIG_SET_ACTIVE,
    );
    ok &= hook(
        "UnityEngine.Object.Destroy (AT show hold)",
        fp_destroy,
        detour_object_destroy as *mut c_void,
        &ORIG_DESTROY,
    );
    ok &= hook(
        "Panel_Loot_Get.OnEnable",
        fp_loot_enable,
        detour_loot_enable as *mut c_void,
        &ORIG_LOOT_ENABLE,
    );
    ok &= hook(
        "Panel_Loot_Get.OnDisable",
        fp_loot_disable,
        detour_loot_disable as *mut c_void,
        &ORIG_LOOT_DISABLE,
    );
    logger::log_line(
        "gacha_stage",
        if ok { "install: complete" } else { "install: incomplete; some hooks failed" },
    );
    ok
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[test]
    fn lost_show_releases_timer_before_stage_cleanup() {
        let timer = Mutex::new(None);
        let start = Instant::now();
        let deadline = start + Duration::from_millis(super::EFFECT_LOST_MS);
        assert!(!super::effect_loss_expired(&timer, start));
        assert!(!super::effect_loss_expired(&timer, deadline - Duration::from_millis(1)));
        assert!(super::effect_loss_expired(&timer, deadline));
        *timer.try_lock().expect("stop_watch must be able to reset the timer") = None;
        assert!(!super::effect_loss_expired(&timer, deadline));
    }

    use super::{
        is_kunai_effect, is_third_kunai_track, is_whitescreen_child, stage_index_for,
        CUSTOM_GACHA_STAGES, Quat, Vec3,
    };

    #[test]
    fn custom_gacha_stages_match_asagi_and_shiranui_only() {
        let asagi = stage_index_for(9916).expect("asagi stage registered");
        assert_eq!(CUSTOM_GACHA_STAGES[asagi].1, "Asagi_Show_Gacha [Timeline]");
        let shiranui = stage_index_for(9917).expect("shiranui stage registered");
        assert_eq!(CUSTOM_GACHA_STAGES[shiranui].1, "Shiranui_Show_Gacha [Timeline]");
        assert_eq!(stage_index_for(16), None);
        assert_eq!(stage_index_for(9918), None);
    }

    /// `Transform.get_position` / `get_rotation` return these through a hidden pointer on x64;
    /// the calling convention only works if the layout matches Unity's (three / four floats).
    #[test]
    fn camera_value_types_match_unity_layout() {
        assert_eq!(std::mem::size_of::<Vec3>(), 12);
        assert_eq!(std::mem::size_of::<Quat>(), 16);
        assert_eq!(std::mem::align_of::<Vec3>(), 4);
        assert_eq!(std::mem::align_of::<Quat>(), 4);
    }

    /// Only the looping enemy-kunai tracks are stopped at the end of the cutscene; the night
    /// backdrop, calligraphy and the other effects must stay visible while the hero idles.
    #[test]
    fn only_the_looping_kunai_tracks_are_stopped_at_the_end() {
        assert!(is_kunai_effect(
            "5m|director|drt_character_open_asagi_aos|effect\\fbx_fx_kunai_03"
        ));
        assert!(is_kunai_effect("fbx_fx_kunai_01"));
        assert!(!is_kunai_effect("b|director|drt_character_open_asagi_aos|prf_asagi_bg"));
        assert!(!is_kunai_effect(
            "14m|director|drt_character_open_asagi_aos|CM vcam1\\prf_fx_ui_character_open_base"
        ));
    }

    /// The white-screen flash belongs to the third kunai's `white` child, not to the whole kunai.
    #[test]
    fn only_the_third_kunais_whitescreen_particle_is_switched_off() {
        assert!(is_third_kunai_track(
            "5m|director|drt_character_open_asagi_aos|effect\\fbx_fx_kunai_03"
        ));
        assert!(!is_third_kunai_track(
            "4m|director|drt_character_open_asagi_aos|effect\\fbx_fx_kunai_02"
        ));
        assert!(is_whitescreen_child("white"));
        assert!(!is_whitescreen_child("flow_energy"));
        assert!(!is_whitescreen_child("white (1)"));
    }
}

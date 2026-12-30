//! Hook 16: a hero of a mod can support a friend against everybody the friend hit.
//!
//! In the game a support goes to one of those the friend hit, and a skill with an area hits whoever is near. A hero of a
//! mod with a part named `SupportRunner` in the move hits those the friend hit, all of them and nobody else. The skill
//! needs an area that is wide enough. When the timeline comes to the part, its effect runs from the hero to each of them,
//! however far away that is. The red circle that shows how far she reaches would paint the whole map and is not drawn.
//! For the same reason the camera would show everybody on the map with her as a dot between them. It shows her, and when
//! the effect runs, those it runs to.
//! No hero of the game has a part of this name, so nothing changes for them.

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use minhook::MinHook;

use super::damage_effect;
use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

/// Numbers and yes or no are handed on as they come.
type ChooseFn = unsafe extern "system-unwind" fn(
    *mut c_void,
    usize,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    usize,
    *const Il2CppMethodInfo,
) -> *mut c_void;
type FindFn = unsafe extern "system-unwind" fn(
    *mut c_void,
    *mut c_void,
    *const Point,
    *mut c_void,
    f32,
    usize,
    usize,
    *const Il2CppMethodInfo,
) -> *mut c_void;
type ActionFn =
    unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *mut c_void, i32, *const Il2CppMethodInfo) -> bool;
type FrameFn = unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *const Il2CppMethodInfo);
type UpdateFn = unsafe extern "system-unwind" fn(*mut c_void, *const Il2CppMethodInfo);
type Point = [f32; 3];
type Turn = [f32; 4];

const RUNNER: &str = "SupportRunner";
/// It goes a little through the enemy.
const FARTHER: f32 = 0.5;
/// When the effect is gone, in seconds.
const OVER: f32 = 3.0;
/// In metres. A circle on the ground from here on shows nothing: it is wider than any map.
const ENDLESS: f32 = 500.0;
/// In metres. The camera shows the enemy next to her and who stands this near to that one.
const TOGETHER: f32 = 4.0;
/// How much of the room the game leaves around those in the picture is left, so that they are larger.
const ROOM: f32 = 0.55;
/// How long the camera takes to the enemies, in seconds. The game lets it jump.
const GLIDE: f32 = 0.12;
/// How long the camera stays with the enemies. Without this, everybody who is hit gets into the picture.
const STAYS: Duration = Duration::from_millis(2500);
/// `eCreatureType`: monsters, heroes, things that were cast and summoned ones.
const SIDES: [u8; 4] = [1, 2, 4, 8];
/// Where a boxed value starts.
const BOXED: usize = 0x10;

struct Context {
    api: Il2CppApi,
    hero: *mut Il2CppClass,
    battle: *const Il2CppMethodInfo,
    copy: *const Il2CppMethodInfo,
    destroy: *const Il2CppMethodInfo,
    creatures: *const Il2CppMethodInfo,
}

// The pointers belong to the metadata of the game, which stays until it ends.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

/// The last support. The pointers are only compared.
struct Support {
    hero: usize,
    /// What the skill is called. The game makes new objects for the same skill.
    skill: String,
    targets: HashSet<usize>,
    camera_stays: Option<Instant>,
}

/// Where the game keeps what the camera needs.
struct Camera {
    of_battle: usize,
    skill_of_hero: usize,
    room: [usize; 4],
    glide: usize,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_CHOOSE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_FIND: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_HIT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_CIRCLE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_ADD: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_FRAME: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static RADIUS: OnceLock<usize> = OnceLock::new();
static CAMERA: OnceLock<Camera> = OnceLock::new();
static LAST: Mutex<Option<Support>> = Mutex::new(None);
static FUSE: Fuse = Fuse::new("support");

fn last() -> MutexGuard<'static, Option<Support>> {
    LAST.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe fn unboxed<T>(value: *mut c_void) -> T {
    value.byte_add(BOXED).cast::<T>().read()
}

unsafe fn items(api: &Il2CppApi, list: *mut c_void) -> Option<Vec<*mut c_void>> {
    let count: i32 = unboxed(api.invoke(list, "get_Count", &mut [])?);
    (0..count).map(|mut at| api.invoke(list, "get_Item", &mut [(&raw mut at).cast()])).collect()
}

unsafe fn key(c: &Context, skill: *mut c_void) -> Option<String> {
    Il2CppApi::read_string(c.api.invoke(skill, "GetSkillKeyString", &mut [])?.cast(), 128)
}

/// The game chose whom the support is for.
unsafe fn begins(c: &Context, hero: *mut c_void, skill: *mut c_void, list: *mut c_void) -> Option<()> {
    if hero.is_null() || skill.is_null() || list.is_null() || !damage_effect::has(hero, &[RUNNER]) {
        return None;
    }
    let targets: HashSet<_> = items(&c.api, list)?.iter().map(|t| *t as usize).collect();
    let skill = key(c, skill)?;
    logger::log_line("support", &format!("{skill} against {}", targets.len()));
    *last() = Some(Support { hero: hero as usize, skill, targets, camera_stays: None });
    Some(())
}

/// Takes those off the list whom the friend did not hit.
unsafe fn only_those(c: &Context, hero: *mut c_void, skill: *mut c_void, list: *mut c_void) -> Option<()> {
    let last = last();
    let last = last.as_ref().filter(|l| l.hero == hero as usize)?;
    if list.is_null() || skill.is_null() || key(c, skill)? != last.skill {
        return None;
    }
    for (at, found) in items(&c.api, list)?.iter().enumerate().rev() {
        if !last.targets.contains(&(*found as usize)) {
            let mut at = at as i32;
            c.api.invoke(list, "RemoveAt", &mut [(&raw mut at).cast()]);
        }
    }
    Some(())
}

/// How something at `from` has to turn to look at `to`: only to the side, and with up and down.
fn turns(from: Point, to: Point) -> (Turn, Turn) {
    let [x, y, z] = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let (side, side_w) = (x.atan2(z) / 2.0).sin_cos();
    let (down, down_w) = (-y.atan2(x.hypot(z)) / 2.0).sin_cos();
    ([0.0, side, 0.0, side_w], [side_w * down, side * down_w, -side * down, side_w * down_w])
}

fn distance(a: Point, b: Point) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

/// Which of the enemies fit into a picture that is still near: the one next to her and those around that one.
fn near_the_first(her: Point, enemies: &[Point]) -> Vec<usize> {
    let first = enemies.iter().min_by(|a, b| distance(her, **a).total_cmp(&distance(her, **b)));
    let is_near = |i: &usize| first.is_some_and(|f| distance(*f, enemies[*i]) <= TOGETHER);
    (0..enemies.len()).filter(is_near).collect()
}

unsafe fn camera_of(battle: *mut c_void) -> Option<(&'static Camera, *mut c_void)> {
    let known = CAMERA.get()?;
    let camera = battle.byte_add(known.of_battle).cast::<*mut c_void>().read();
    (!camera.is_null()).then_some((known, camera))
}

/// The camera of the battle shows these and nobody else.
unsafe fn show(c: &Context, camera: *mut c_void, who: &[*mut c_void]) -> Option<()> {
    let who: Option<Vec<_>> = who.iter().map(|one| c.api.invoke(*one, "get_gameObject", &mut [])).collect();
    let who = who.filter(|w| !w.is_empty())?;
    c.api.invoke(camera, "AllRemoveTarget", &mut []);
    for one in who {
        c.api.invoke(camera, "AddTarget", &mut [one]);
    }
    Some(())
}

/// The game has chosen for a skill whom the camera shows, and with how much room around them.
unsafe fn frames(c: &Context, battle: *mut c_void, hero: *mut c_void) -> Option<()> {
    let (known, camera) = camera_of(battle)?;
    let skill = hero.byte_add(known.skill_of_hero).cast::<*mut c_void>().read();
    let last = last();
    let last = last.as_ref().filter(|l| l.hero == hero as usize && !skill.is_null())?;
    if key(c, skill)? != last.skill {
        return None;
    }
    show(c, camera, &[hero])?;
    for side in known.room {
        let room = camera.byte_add(side).cast::<f32>();
        room.write(room.read() * ROOM);
    }
    Some(())
}

/// The camera goes to those who are hit.
unsafe fn follows(c: &Context, battle: *mut c_void, hit: &[*mut c_void]) -> Option<()> {
    let (known, camera) = camera_of(battle)?;
    show(c, camera, hit)?;
    // The game takes it back when it puts the next one into the picture.
    camera.byte_add(known.glide).cast::<f32>().write(GLIDE);
    Some(())
}

unsafe fn run_to(c: &Context, effect: *mut c_void, mut from: Point, to: Point) -> Option<()> {
    let (mut side, mut turn) = turns(from, to);
    let far = distance(from, to) + FARTHER;
    let place = [(&raw mut from).cast(), (&raw mut turn).cast()];
    let new = c.api.run(c.copy, null_mut(), &mut [effect, place[0], place[1], null_mut()])?;
    let mut over = OVER;
    c.api.call(c.destroy, null_mut(), &mut [new, (&raw mut over).cast()]);
    let root = c.api.invoke(new, "get_transform", &mut [])?;
    let part = |name: &str| c.api.invoke(root, "Find", &mut [c.api.new_string(name).cast()]).filter(|p| !p.is_null());
    // The way is as long as it has to be, and who runs on it is not.
    let (mut long, mut short) = ([1.0, 1.0, far], [1.0, 1.0, 1.0 / far]);
    c.api.invoke(part("Way")?, "set_localScale", &mut [(&raw mut long).cast()]);
    c.api.invoke(part("Way/Runner/Body")?, "set_localScale", &mut [(&raw mut short).cast()]);
    c.api.invoke(part("Way/Runner/Body/Upright")?, "set_rotation", &mut [(&raw mut side).cast()]);
    Some(())
}

/// The timeline of the support came to the part with the effect that runs.
unsafe fn runs(c: &Context, part: *mut c_void) -> Option<()> {
    let hero = c.api.parent(part, c.hero).filter(|h| !h.is_null())?;
    let effect = damage_effect::effect_of(part)?;
    let mut last = last();
    let last = last.as_mut().filter(|l| l.hero == hero as usize)?;
    let position = |who| {
        let place = c.api.invoke(who, "get_transform", &mut [])?;
        Some(unboxed::<Point>(c.api.invoke(place, "get_position", &mut [])?))
    };
    let battle = c.api.run(c.battle, null_mut(), &mut [])?;
    let mut wanted = last.targets.clone();
    let her = position(hero)?;
    let (mut hit, mut places) = (Vec::new(), Vec::new());
    // Only those who are still there. The game does not say which side they are on.
    for mut side in SIDES {
        let there = c.api.run(c.creatures, battle, &mut [(&raw mut side).cast()]);
        for target in there.and_then(|t| items(&c.api, t)).unwrap_or_default() {
            if wanted.remove(&(target as usize)) {
                let place = position(target)?;
                if run_to(c, effect, her, place).is_some() {
                    hit.push(target);
                    places.push(place);
                }
            }
        }
    }
    logger::log_line("support", &format!("{} run", hit.len()));
    let shown: Vec<_> = near_the_first(her, &places).into_iter().map(|i| hit[i]).collect();
    last.camera_stays = follows(c, battle, &shown).and(Instant::now().checked_add(STAYS));
    Some(())
}

unsafe extern "system-unwind" fn detour_choose(
    battle: *mut c_void,
    side: usize,
    hero: *mut c_void,
    skill: *mut c_void,
    list: *mut c_void,
    rule: usize,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    let original: ChooseFn = std::mem::transmute(ORIG_CHOOSE.load(Ordering::Acquire));
    let chosen = original(battle, side, hero, skill, list, rule, method);
    if let (Some(c), false) = (CONTEXT.get(), chosen.is_null()) {
        guarded(&FUSE, None, || begins(c, hero, skill, list));
    }
    chosen
}

unsafe extern "system-unwind" fn detour_find(
    battle: *mut c_void,
    hero: *mut c_void,
    place: *const Point,
    skill: *mut c_void,
    distance: f32,
    kind: usize,
    is_own_radius: usize,
    method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    let original: FindFn = std::mem::transmute(ORIG_FIND.load(Ordering::Acquire));
    let found = original(battle, hero, place, skill, distance, kind, is_own_radius, method);
    if let Some(c) = CONTEXT.get() {
        guarded(&FUSE, None, || only_those(c, hero, skill, found));
    }
    found
}

unsafe extern "system-unwind" fn detour_hit(
    part: *mut c_void,
    target: *mut c_void,
    actions: *mut c_void,
    at: i32,
    method: *const Il2CppMethodInfo,
) -> bool {
    let _guard = HookGuard::enter();
    let is_runner = |c: &Context| {
        let name = c.api.invoke(part, "get_name", &mut []);
        name.and_then(|n| Il2CppApi::read_string(n.cast(), 32)).as_deref() == Some(RUNNER)
    };
    if let Some(c) = CONTEXT.get().filter(|c| guarded(&FUSE, false, || is_runner(c))) {
        if guarded(&FUSE, None, || runs(c, part)).is_none() {
            logger::log_line("support", "nobody runs");
        }
        return true;
    }
    let original: ActionFn = std::mem::transmute(ORIG_HIT.load(Ordering::Acquire));
    original(part, target, actions, at, method)
}

unsafe extern "system-unwind" fn detour_frame(battle: *mut c_void, hero: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let original: FrameFn = std::mem::transmute(ORIG_FRAME.load(Ordering::Acquire));
    original(battle, hero, method);
    if let (Some(c), false) = (CONTEXT.get(), battle.is_null() || hero.is_null()) {
        guarded(&FUSE, None, || frames(c, battle, hero));
    }
}

/// The game puts everybody who is hit into the picture.
unsafe extern "system-unwind" fn detour_add(battle: *mut c_void, who: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let stays = || last().as_ref().and_then(|l| l.camera_stays).is_some_and(|until| Instant::now() < until);
    if !guarded(&FUSE, false, stays) {
        let original: FrameFn = std::mem::transmute(ORIG_ADD.load(Ordering::Acquire));
        original(battle, who, method);
    }
}

/// Runs for every circle on the ground in every picture, so it looks at the number first.
unsafe extern "system-unwind" fn detour_circle(circle: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let original: UpdateFn = std::mem::transmute(ORIG_CIRCLE.load(Ordering::Acquire));
    let (Some(c), Some(radius)) = (CONTEXT.get(), RADIUS.get()) else {
        return original(circle, method);
    };
    let radius = circle.byte_add(*radius).cast::<f32>();
    let wide = radius.read();
    let is_hers = || c.api.parent(circle, c.hero).is_some_and(|h| damage_effect::has(h, &[RUNNER]));
    if wide < ENDLESS || !guarded(&FUSE, false, is_hers) {
        return original(circle, method);
    }
    radius.write(0.0);
    original(circle, method);
    radius.write(wide);
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
        return false;
    }
    let installed = try_install(api, dom);
    if let (Ok(()), Err(missing)) = (&installed, hide_circle(api, dom)) {
        logger::log_line("support", &format!("the red circle stays: {missing}"));
    }
    if let (Ok(()), Err(missing)) = (&installed, frame_her(api, dom)) {
        logger::log_line("support", &format!("the camera shows everybody: {missing}"));
    }
    match installed {
        Ok(()) => logger::log_line("support", "OK: heroes of mods can support against everybody a friend hit"),
        Err(missing) => logger::log_line("support", &format!("skip, a support has one target: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = |name: &str| {
        let spaces = ["", "GentleManiac", "GameCreator.Core"];
        let found = spaces.iter().find_map(|s| api.find_class(dom, "Assembly-CSharp.dll", s, name));
        found.ok_or(format!("{name} not found"))
    };
    let method = |class: *mut Il2CppClass, name: &str, count| {
        api.find_method(class, name, count).ok_or(format!("{name} not found"))
    };
    let object =
        api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "Object").ok_or("Object not found")?;
    let one_of = |class: *mut Il2CppClass, name: &str, takes: &[&str]| {
        api.find_overload(class, name, takes).ok_or(format!("{name} not found"))
    };
    let battle = class("BattleManager")?;
    let context = Context {
        api: *api,
        hero: class("CharacterManager")?,
        battle: method(battle, "get_Instance", 0)?.0,
        copy: one_of(object, "Instantiate", &["Object", "Vector3", "Quaternion", "Transform"])?,
        destroy: one_of(object, "Destroy", &["Object", "Single"])?,
        creatures: one_of(battle, "GetCreature", &["eCreatureType"])?,
    };
    let hooks = [
        // The first one: a support without it would hit everybody around.
        (method(battle, "FindEnemyDistNotfy", 6)?.1, detour_find as *mut c_void, &ORIG_FIND),
        (
            method(class("ActionBattleTargetGhostHitAnim")?, "InstantExecute", 3)?.1,
            detour_hit as *mut c_void,
            &ORIG_HIT,
        ),
        (method(battle, "GetAiWieght", 5)?.1, detour_choose as *mut c_void, &ORIG_CHOOSE),
    ];
    let _ = CONTEXT.set(context);
    for (target, detour, original) in hooks {
        let old = MinHook::create_hook(target, detour).map_err(|e| format!("cannot hook: {e:?}"))?;
        original.store(old, Ordering::Release);
    }
    for (target, ..) in hooks {
        MinHook::enable_hook(target).map_err(|e| format!("cannot hook: {e:?}"))?;
    }
    Ok(())
}

unsafe fn hide_circle(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = api
        .find_class(dom, "DTT.AreaOfEffectRegions.Runtime.dll", "DTT.AreaOfEffectRegions", "CircleRegion")
        .ok_or("CircleRegion not found")?;
    let _ = RADIUS.set(api.find_field_offset(class, "_radius").ok_or("_radius not found")?);
    let update = api.find_method(class, "Update", 0).ok_or("Update not found")?.1;
    let failed = |e| format!("cannot hook: {e:?}");
    let old = MinHook::create_hook(update, detour_circle as *mut c_void).map_err(failed)?;
    ORIG_CIRCLE.store(old, Ordering::Release);
    MinHook::enable_hook(update).map_err(failed)
}

unsafe fn frame_her(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let find = |name: &str| api.find_class(dom, "Assembly-CSharp.dll", "", name).ok_or(format!("{name} not found"));
    let class = find("BattleManager")?;
    let field = |class, name: &str| api.find_field_offset(class, name).ok_or(format!("{name} not found"));
    let camera = api
        .find_class(dom, "Assembly-CSharp.dll", "GameCreator.Camera", "CameraMotorTypeTargetGroup")
        .ok_or("CameraMotorTypeTargetGroup not found")?;
    let _ = CAMERA.set(Camera {
        of_battle: field(class, "_groupCamDefaultSkill")?,
        skill_of_hero: field(find("CharacterManager")?, "_currentUseSkill")?,
        room: [
            field(camera, "PaddingLeft")?,
            field(camera, "PaddingRight")?,
            field(camera, "PaddingUp")?,
            field(camera, "PaddingDown")?,
        ],
        glide: field(camera, "MoveSmoothTime")?,
    });
    let hooks = [
        ("SetDefaulSkillGroupCamPadding", detour_frame as *mut c_void, &ORIG_FRAME),
        ("AddGroup", detour_add as *mut c_void, &ORIG_ADD),
    ];
    for (name, detour, original) in hooks {
        let target = api.find_method(class, name, 1).ok_or(format!("{name} not found"))?.1;
        let failed = |e| format!("cannot hook {name}: {e:?}");
        original.store(MinHook::create_hook(target, detour).map_err(failed)?, Ordering::Release);
        MinHook::enable_hook(target).map_err(failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_shows_those_who_stand_together() {
        let her = [0.0; 3];
        assert!(near_the_first(her, &[]).is_empty());
        let enemies = [[20.0, 0.0, 0.0], [6.0, 0.0, 0.0], [8.0, 0.0, 3.0], [-9.0, 0.0, 0.0]];
        assert_eq!(near_the_first(her, &enemies), [1, 2]);
    }

    /// Where the turn takes what is in front.
    fn ahead([x, y, z, w]: Turn) -> Point {
        [2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)]
    }

    #[test]
    fn the_runner_looks_at_the_enemy_and_stays_upright() {
        for to in [[3.0, 0.0, 4.0], [-2.0, 1.0, -5.0], [0.0, -3.0, 0.5], [7.0, 2.0, 0.0]] {
            let from = [1.0, 0.5, -1.0];
            let way: Vec<f32> = (0..3).map(|i| to[i] - from[i]).collect();
            let long = way.iter().map(|w| w * w).sum::<f32>().sqrt();
            let (side, turn) = turns(from, to);
            assert!((0..3).all(|i| (ahead(turn)[i] - way[i] / long).abs() < 1e-5));
            assert!(ahead(side)[1].abs() < 1e-6);
        }
    }
}

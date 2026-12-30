//! Hook 14: heroes of a mod can have an entrance.
//!
//! In the game only monsters have one, and nothing waits for it: when a battle starts, the first in turn says a line and
//! the camera goes there. A hero whose list of moves has one at the place `ENTRANCE` plays it first, and the battle starts
//! when it is over. What the hero says is part of it, so the line at the start does not come again. No hero of the game
//! has that many moves, so nothing changes for them.
//!
//! Most maps have a list of actions for the start: black picture, heroes, picture, a wait, "BATTLE START", battle. There
//! the entrance comes with the picture and the wait is as long as it, so nobody sees the hero stand there before. On the
//! other maps it comes when the battle would start.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

type PlainFn = unsafe extern "system-unwind" fn(*mut c_void, *const Il2CppMethodInfo);
type ActionFn =
    unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, *mut c_void, i32, *const Il2CppMethodInfo) -> bool;
type VoiceFn = unsafe extern "system-unwind" fn(*mut c_void, u8, *const Il2CppMethodInfo);

const ENTRANCE: i32 = 63;
/// `CharacterVoice.BattleStart`
const FIRST_LINE: u8 = 1;
/// `PlayState.Playing`
const PLAYING: i32 = 1;
/// The game can start the same battle twice in a row.
const PAUSE: Duration = Duration::from_secs(10);
/// An entrance that has not begun by then does not come, and one that takes longer is not waited for.
const SOON: Duration = Duration::from_secs(1);
const TOO_LONG: Duration = Duration::from_secs(30);
/// Where a boxed value starts.
const BOXED: usize = 0x10;
/// What the actions of a map are called that make the heroes, wait and start the battle.
const HEROES: &str = "ActionBattleStartReady";
const WAIT: &str = "ActionWait";
const BATTLE: &str = "ActionBattleStart";

/// What an array of the game starts with.
#[repr(C)]
struct Array {
    object: [usize; 3],
    count: usize,
}

struct Context {
    api: Il2CppApi,
    moves: usize,
    director: *mut Il2CppClass,
    battle: *const Il2CppMethodInfo,
    wait: usize,
}

// The pointers belong to the metadata of the game, which stays until it ends.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

/// The start of a battle. Pointers are only used while the game calls with the same `battle`.
struct Start {
    battle: usize,
    /// The method with which the game wanted to start the battle, once it did.
    method: Option<usize>,
    /// Who still has an entrance; the first one is at it since `since`.
    heroes: Vec<usize>,
    since: Instant,
    /// Whose entrance came.
    came: Vec<usize>,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_PICTURE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_START: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_UPDATE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_VOICE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static START: Mutex<Option<Start>> = Mutex::new(None);
static FUSE: Fuse = Fuse::new("entrance");

fn start() -> MutexGuard<'static, Option<Start>> {
    START.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe fn unboxed<T>(value: *mut c_void) -> T {
    value.byte_add(BOXED).cast::<T>().read()
}

unsafe fn item(c: &Context, list: *mut c_void, mut at: i32) -> Option<*mut c_void> {
    c.api.invoke(list, "get_Item", &mut [(&raw mut at).cast()])
}

unsafe fn count(c: &Context, list: *mut c_void) -> Option<i32> {
    Some(unboxed(c.api.invoke(list, "get_Count", &mut [])?))
}

unsafe fn entrance(c: &Context, hero: *mut c_void) -> Option<*mut c_void> {
    let moves = hero.byte_add(c.moves).cast::<*mut c_void>().read();
    (count(c, moves)? > ENTRANCE).then(|| item(c, moves, ENTRANCE))?
}

/// Lets the next hero come in. False if there is nobody left.
unsafe fn next(c: &Context, start: &mut Start) -> bool {
    while let Some(hero) = start.heroes.first().copied() {
        if let Some(entrance) = entrance(c, hero as *mut c_void) {
            c.api.invoke(entrance, "Execute", &mut []);
            start.since = Instant::now();
            start.came.push(hero);
            logger::log_line("entrance", "a hero comes in");
            return true;
        }
        start.heroes.remove(0);
    }
    false
}

/// Whether the battle has to wait.
unsafe fn waits(c: &Context, battle: *mut c_void, method: *const Il2CppMethodInfo) -> Option<bool> {
    let mut last = start();
    if let Some(last) = last.as_mut().filter(|l| l.battle == battle as usize) {
        if !last.heroes.is_empty() {
            last.method = Some(method as usize);
            return Some(true);
        }
        if last.since.elapsed() < PAUSE {
            return Some(false);
        }
    }
    *last = begin(c, battle, Some(method as usize));
    Some(last.as_ref().is_some_and(|l| !l.heroes.is_empty()))
}

/// Lets the first hero come in.
unsafe fn begin(c: &Context, battle: *mut c_void, method: Option<usize>) -> Option<Start> {
    let all = c.api.invoke(battle, "GetHeroList", &mut [])?;
    let mut heroes = Vec::new();
    for at in 0..count(c, all)? {
        heroes.extend(item(c, all, at).filter(|h| entrance(c, *h).is_some()).map(|h| h as usize));
    }
    let mut new = Start { battle: battle as usize, method, heroes, since: Instant::now(), came: Vec::new() };
    next(c, &mut new);
    Some(new)
}

/// The map shows its picture. If the heroes are there and the battle comes later, the entrance comes now.
unsafe fn with_picture(c: &Context, actions: *mut c_void, at: i32) -> Option<()> {
    let array = actions.cast::<Array>();
    if array.is_null() {
        return None;
    }
    let actions = std::slice::from_raw_parts(array.add(1).cast::<*mut c_void>(), (*array).count);
    let (before, after) = actions.split_at_checked(usize::try_from(at).ok()? + 1)?;
    let is = |action: &*mut c_void, name: &str| !action.is_null() && c.api.class_name(*action).as_deref() == Some(name);
    let wait = *after.first().filter(|a| is(a, WAIT))?;
    if !before.iter().any(|a| is(a, HEROES)) || !after.iter().any(|a| is(a, BATTLE)) {
        return None;
    }
    let battle = c.api.run(c.battle, null_mut(), &mut []).filter(|b| !b.is_null())?;
    let new = begin(c, battle, None)?;
    let mut length = 0.0;
    for hero in &new.heroes {
        let timeline = timeline(c, *hero as *mut c_void)?;
        length += unboxed::<f64>(c.api.invoke(timeline, "get_duration", &mut [])?);
    }
    if !new.heroes.is_empty() {
        // It belongs to the map, which is loaded anew for the next battle.
        let wait = wait.byte_add(c.wait).cast::<f32>();
        wait.write(wait.read().max(length.clamp(0.0, TOO_LONG.as_secs_f64()) as f32));
        *start() = Some(new);
    }
    Some(())
}

/// The timeline of a move is next to what starts it, or a little higher up.
unsafe fn timeline(c: &Context, hero: *mut c_void) -> Option<*mut c_void> {
    let mut place = c.api.invoke(entrance(c, hero)?, "get_transform", &mut [])?;
    for _ in 0..4 {
        if let Some(found) = c.api.child(place, c.director) {
            return Some(found);
        }
        place = c.api.invoke(place, "get_parent", &mut [])?;
    }
    None
}

unsafe fn is_over(c: &Context, hero: *mut c_void, since: Instant) -> bool {
    let state = timeline(c, hero).and_then(|t| c.api.invoke(t, "get_state", &mut []));
    let is_playing = state.is_some_and(|s| unboxed::<i32>(s) == PLAYING);
    since.elapsed() > if is_playing { TOO_LONG } else { SOON }
}

/// The method with which the battle starts now, if the last entrance is over and the game wanted to start it.
unsafe fn goes_on(c: &Context, battle: *mut c_void) -> Option<usize> {
    let mut now = start();
    let now = now.as_mut().filter(|n| n.battle == battle as usize)?;
    let hero = *now.heroes.first()?;
    if !is_over(c, hero as *mut c_void, now.since) {
        return None;
    }
    now.heroes.remove(0);
    if next(c, now) {
        return None;
    }
    now.since = Instant::now();
    logger::log_line("entrance", "the entrances are over");
    now.method
}

unsafe fn original(of: &AtomicPtr<c_void>) -> PlainFn {
    std::mem::transmute(of.load(Ordering::Acquire))
}

unsafe extern "system-unwind" fn detour_start(battle: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let context = CONTEXT.get().filter(|_| !battle.is_null());
    let is_waiting = context.and_then(|c| guarded(&FUSE, None, || waits(c, battle, method)));
    if is_waiting != Some(true) {
        original(&ORIG_START)(battle, method);
    }
}

unsafe extern "system-unwind" fn detour_picture(
    action: *mut c_void,
    target: *mut c_void,
    actions: *mut c_void,
    at: i32,
    method: *const Il2CppMethodInfo,
) -> bool {
    let _guard = HookGuard::enter();
    if let Some(c) = CONTEXT.get() {
        guarded(&FUSE, None, || with_picture(c, actions, at));
    }
    let original: ActionFn = std::mem::transmute(ORIG_PICTURE.load(Ordering::Acquire));
    original(action, target, actions, at, method)
}

unsafe extern "system-unwind" fn detour_update(battle: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    original(&ORIG_UPDATE)(battle, method);
    let Some(c) = CONTEXT.get() else { return };
    // If it fails, the battle must not wait forever.
    let failed =
        || start().take().filter(|s| s.battle == battle as usize && !s.heroes.is_empty()).and_then(|s| s.method);
    let method = match guarded(&FUSE, None, || Some(goes_on(c, battle))) {
        Some(method) => method,
        None => failed(),
    };
    if let Some(method) = method {
        original(&ORIG_START)(battle, method as *const Il2CppMethodInfo);
    }
}

unsafe extern "system-unwind" fn detour_voice(hero: *mut c_void, line: u8, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    if line == FIRST_LINE && start().as_ref().is_some_and(|s| s.came.contains(&(hero as usize))) {
        return;
    }
    let original: VoiceFn = std::mem::transmute(ORIG_VOICE.load(Ordering::Acquire));
    original(hero, line, method);
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
        return false;
    }
    match try_install(api, dom) {
        Ok(()) => logger::log_line("entrance", "OK: heroes of mods can have an entrance"),
        Err(missing) => logger::log_line("entrance", &format!("skip, no entrances: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    let class = |name: &str| {
        let found = ["", "GentleManiac"].iter().find_map(|s| api.find_class(dom, "Assembly-CSharp.dll", s, name));
        found.ok_or(format!("{name} not found"))
    };
    let method = |class: *mut Il2CppClass, name: &str, count| {
        Ok::<_, String>(api.find_method(class, name, count).ok_or(format!("{name} not found"))?.1)
    };
    let (hero, battle) = (class("CharacterManager")?, class("BattleManager")?);
    let moves = api.find_field_offset(hero, "_actionDirecting").ok_or("_actionDirecting not found")?;
    let director = api.find_class(dom, "UnityEngine.DirectorModule.dll", "UnityEngine.Playables", "PlayableDirector");
    let director = director.ok_or("PlayableDirector not found")?;
    let action = |name: &str| {
        let found = ["GameCreator.Core", "GameCreator.UIComponents"]
            .iter()
            .find_map(|s| api.find_class(dom, "Assembly-CSharp.dll", s, name));
        found.ok_or(format!("{name} not found"))
    };
    let wait = api.find_field_offset(action(WAIT)?, "waitTime").ok_or("waitTime not found")?;
    let instance = api.find_method(battle, "get_Instance", 0).ok_or("get_Instance not found")?.0;
    let hooks = [
        (method(action("ActionCrossFadeImage")?, "InstantExecute", 3)?, detour_picture as *mut c_void, &ORIG_PICTURE),
        (method(hero, "PlayVoice", 1)?, detour_voice as *mut c_void, &ORIG_VOICE),
        (method(battle, "Update", 0)?, detour_update as *mut c_void, &ORIG_UPDATE),
        // The last one: from here on battles can wait.
        (method(battle, "BattleStart", 0)?, detour_start as *mut c_void, &ORIG_START),
    ];
    let _ = CONTEXT.set(Context { api: *api, moves, director, battle: instance, wait });
    for (target, detour, original) in hooks {
        let old = MinHook::create_hook(target, detour).map_err(|e| format!("cannot hook: {e:?}"))?;
        original.store(old, Ordering::Release);
    }
    for (target, ..) in hooks {
        MinHook::enable_hook(target).map_err(|e| format!("cannot hook: {e:?}"))?;
    }
    Ok(())
}

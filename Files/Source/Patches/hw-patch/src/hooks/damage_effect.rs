//! Hook 15: heroes of a mod can have effects of their own at those they hurt.
//!
//! In the game a skill or a weapon decides that, the same for every hit. A hero of a mod can have a part named
//! `DamageEffect` and one named `CriticalEffect` that no timeline starts, each with an effect and a place of the body.
//! They are seen the moment somebody loses life. No hero of the game has parts of these names, so nothing changes for
//! them.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

type DamageFn = unsafe extern "system-unwind" fn(*mut c_void, i32, i32, *mut c_void, u8, *const Il2CppMethodInfo);

/// `eHitResult.ONCRITICALHIT`
const CRITICAL: i32 = 16;
const NAMES: [&str; 2] = ["CriticalEffect", "DamageEffect"];

/// What an array of the game starts with.
#[repr(C)]
struct Parts {
    object: [usize; 3],
    count: usize,
}

struct Context {
    api: Il2CppApi,
    part: *mut Il2CppClass,
    parts: *const Il2CppMethodInfo,
    battle: *const Il2CppMethodInfo,
    show: *const Il2CppMethodInfo,
    effect: usize,
    body: usize,
}

// The pointers belong to the metadata of the game, which stays until it ends.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("damage_effect");

/// The hidden part of a hero with the first of these names it has.
unsafe fn part(c: &Context, hero: *mut c_void, names: &[&str]) -> Option<*mut c_void> {
    let hero = c.api.invoke(hero, "get_gameObject", &mut [])?;
    let kind = (c.api.type_get_object)((c.api.class_get_type)(c.part));
    let mut hidden_too = true;
    let parts = c.api.run(c.parts, hero, &mut [kind, (&raw mut hidden_too).cast()])?.cast::<Parts>();
    let parts = std::slice::from_raw_parts(parts.add(1).cast::<*mut c_void>(), (*parts).count);
    let named = |wanted: &str| {
        parts.iter().copied().filter(|p| !p.is_null()).find(|p| {
            let name = c.api.invoke(*p, "get_name", &mut []);
            name.and_then(|n| Il2CppApi::read_string(n.cast(), 32)).as_deref() == Some(wanted)
        })
    };
    names.iter().find_map(|n| named(n))
}

unsafe fn show(c: &Context, target: *mut c_void, hero: *mut c_void, names: &[&str]) -> Option<()> {
    let part = part(c, hero, names)?;
    let effect = part.byte_add(c.effect).cast::<*mut c_void>().read();
    if effect.is_null() {
        return None;
    }
    let battle = c.api.run(c.battle, null_mut(), &mut [])?;
    let mut body = part.byte_add(c.body).cast::<i32>().read();
    let (mut turns, mut grows) = (false, false);
    let more = [(&raw mut body).cast(), (&raw mut turns).cast(), (&raw mut grows).cast()];
    c.api.call(c.show, battle, &mut [target, effect, more[0], more[1], more[2]]);
    Some(())
}

/// Whether a hero of a mod has a part with one of these names.
pub unsafe fn has(hero: *mut c_void, names: &[&str]) -> bool {
    CONTEXT.get().is_some_and(|c| part(c, hero, names).is_some())
}

/// The effect of such a part.
pub unsafe fn effect_of(part: *mut c_void) -> Option<*mut c_void> {
    let effect = part.byte_add(CONTEXT.get()?.effect).cast::<*mut c_void>().read();
    (!effect.is_null()).then_some(effect)
}

/// `is_formula` is for what costs life without a hit, such as bleeding.
unsafe extern "system-unwind" fn detour(
    target: *mut c_void,
    damage: i32,
    result: i32,
    attacker: *mut c_void,
    is_formula: u8,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    let original: DamageFn = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    original(target, damage, result, attacker, is_formula, method);
    if damage == 0 || is_formula != 0 || target.is_null() || attacker.is_null() {
        return;
    }
    if let Some(c) = CONTEXT.get() {
        // Without one for critical hits they look like the others.
        let names = &NAMES[usize::from(result & CRITICAL == 0)..];
        guarded(&FUSE, None, || show(c, target, attacker, names));
    }
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, "Assembly-CSharp.dll").is_none() {
        return false;
    }
    match try_install(api, dom) {
        Ok(()) => logger::log_line("damage_effect", "OK: heroes of mods can have effects at those they hurt"),
        Err(missing) => logger::log_line("damage_effect", &format!("skip, no effects at those they hurt: {missing}")),
    }
    true
}

unsafe fn try_install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Result<(), String> {
    const PART: &str = "ActionBattleTargetGhostHitAnim";
    let class = |name: &str| {
        let found = ["", "GentleManiac"].iter().find_map(|s| api.find_class(dom, "Assembly-CSharp.dll", s, name));
        found.ok_or(format!("{name} not found"))
    };
    let (battle, hero) = (class("BattleManager")?, class("CharacterManager")?);
    let part = api.find_class(dom, "Assembly-CSharp.dll", "GameCreator.Core", PART).ok_or("the part not found")?;
    // A component only finds the ones that are not hidden.
    let object = api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "GameObject");
    let object = object.ok_or("GameObject not found")?;
    let field = |name: &str| api.find_field_offset(part, name).ok_or(format!("{name} not found"));
    let parts = api.find_overload(object, "GetComponentsInChildren", &["Type", "Boolean"]);
    let context = Context {
        api: *api,
        part,
        parts: parts.ok_or("GetComponentsInChildren not found")?,
        battle: api.find_method(battle, "get_Instance", 0).ok_or("get_Instance not found")?.0,
        show: api.find_method(battle, "PlayHitEffect", 5).ok_or("PlayHitEffect not found")?.0,
        effect: field("hitPrefab")?,
        body: field("targetHitNode")?,
    };
    let target = api.find_method(hero, "SetRealReciveDamage", 4).ok_or("SetRealReciveDamage not found")?.1;
    let _ = CONTEXT.set(context);
    let old = MinHook::create_hook(target, detour as *mut c_void).map_err(|e| format!("cannot hook: {e:?}"))?;
    ORIGINAL.store(old, Ordering::Release);
    MinHook::enable_hook(target).map_err(|e| format!("cannot hook: {e:?}"))
}

//! Hook 4: messages of a chat hidden behind the panel with the answers.
//! The game moves the lower edge of the messages by fixed amounts, and not at all for the panel with the keywords, so
//! a panel that is higher covers the latest messages. Here the edge follows the measured top of the panel, and a chat
//! that showed its latest message keeps showing it. Whoever has scrolled up to read stays there.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

type LateUpdateFn = unsafe extern "system-unwind" fn(*mut c_void, *const Il2CppMethodInfo);

/// A value of the game in an object starts here.
const BOXED: usize = 0x10;
/// Smaller differences are rounding.
const SAME: f32 = 0.5;
/// This close to the end counts as showing the latest message.
const AT_END: f32 = 20.0;
/// Breathing room above the active answer/keyword/event panel so the last bubble's edge never touches the divider.
const PANEL_GAP: f32 = 12.0;

struct Context {
    api: Il2CppApi,
    chat: *mut Il2CppClass,
    /// `EnhancedScroller._delegate`: who fills the list. Many lists of the game use this class.
    owner: usize,
    message_info: usize,
    panel: usize,
}

// The pointers belong to the metadata of the game, which stays until it ends.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_LATE_UPDATE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("chat_scroll");

/// Previous-frame edge and scroll state for the active chat list.
#[derive(Clone, Copy)]
struct State {
    list: *mut c_void,
    /// Original game `offsetMin.y` before we shifted the bottom edge; `None` when not shifted by us.
    moved_from: Option<f32>,
    moved_to: f32,
    last_pos: f32,
    last_size: f32,
    at_end: bool,
}

thread_local! {
    static STATE: Cell<Option<State>> = const { Cell::new(None) };
}

/// Where the lower edge of the messages belongs. `None` if it is there already.
fn edge(now: f32, messages_bottom: f32, panel_top: f32) -> Option<f32> {
    let to = now + panel_top - messages_bottom;
    (to.is_finite() && (to.max(0.0) - now).abs() > SAME).then_some(to.max(0.0))
}

/// Whether the chat should stay pinned to the latest message after a viewport resize or new bubble.
/// Handles the case where the game already called `SetScrollerHeight` (growing `ScrollSize` while leaving
/// `ScrollPosition` at the previous bottom) before `LateUpdate` runs.
fn should_follow_bottom(pos: f32, size: f32, prev: Option<(f32, f32, bool)>) -> bool {
    if !pos.is_finite() || !size.is_finite() {
        return false;
    }
    if pos >= size - AT_END {
        return true;
    }
    let Some((prev_pos, prev_size, prev_at_end)) = prev else {
        return false;
    };
    prev_at_end && size > prev_size + SAME && pos >= prev_pos - SAME
}

unsafe fn value<T: Copy>(c: &Context, object: *mut c_void, getter: &str) -> Option<T> {
    Some(c.api.invoke(object, getter, &mut [])?.byte_add(BOXED).cast::<T>().read())
}

/// The height of a point of `transform` as `place` sees it.
unsafe fn height_in(c: &Context, place: *mut c_void, transform: *mut c_void, y: f32) -> Option<f32> {
    let mut point = [0.0, y, 0.0];
    let world = c.api.invoke(transform, "TransformPoint", &mut [point.as_mut_ptr().cast()])?.byte_add(BOXED);
    let mut world = world.cast::<[f32; 3]>().read();
    let seen = c.api.invoke(place, "InverseTransformPoint", &mut [world.as_mut_ptr().cast()])?.byte_add(BOXED);
    Some(seen.cast::<[f32; 3]>().read()[1])
}

/// Moves the lower edge if needed, scrolls to the latest message when following the bottom, and saves settled state.
unsafe fn apply_scroll(
    c: &Context,
    scroller: *mut c_void,
    list: *mut c_void,
    x: f32,
    new_y: Option<f32>,
    moved_from: Option<f32>,
    moved_to: f32,
    prev: Option<State>,
) -> Option<()> {
    let pos_before = value::<f32>(c, scroller, "get_ScrollPosition")?;
    let size_before = value::<f32>(c, scroller, "get_ScrollSize")?;
    let follow = should_follow_bottom(pos_before, size_before, prev.map(|s| (s.last_pos, s.last_size, s.at_end)));
    if let Some(y) = new_y {
        c.api.invoke(list, "set_offsetMin", &mut [[x, y].as_mut_ptr().cast()]);
    }
    let size_after = value::<f32>(c, scroller, "get_ScrollSize")?;
    let mut pos_after = pos_before;
    if follow && (new_y.is_some() || pos_before < size_after - SAME || pos_before > size_after + SAME) {
        let mut latest = size_after.max(0.0);
        c.api.invoke(scroller, "set_ScrollPosition", &mut [(&raw mut latest).cast()]);
        pos_after = value::<f32>(c, scroller, "get_ScrollPosition").unwrap_or(latest);
    }
    let at_end = follow || pos_after >= size_after - AT_END;
    STATE.set(Some(State { list, moved_from, moved_to, last_pos: pos_after, last_size: size_after, at_end }));
    Some(())
}

unsafe fn follow_panel(c: &Context, scroller: *mut c_void) -> Option<()> {
    let chat = scroller.byte_add(c.owner).cast::<*mut c_void>().read();
    if chat.is_null() || chat.cast::<*mut Il2CppClass>().read() != c.chat {
        return None;
    }
    let info = chat.byte_add(c.message_info).cast::<*mut c_void>().read();
    if info.is_null() {
        return None;
    }
    let list = c.api.invoke(scroller, "get_transform", &mut [])?;
    let [x, now] = value::<[f32; 2]>(c, list, "get_offsetMin")?;
    let prev = STATE.get().filter(|s| s.list == list);
    let moved_from = prev.and_then(|s| s.moved_from.filter(|_| (s.moved_to - now).abs() <= SAME));

    let panel = info.byte_add(c.panel).cast::<*mut c_void>().read();
    if !value::<bool>(c, panel, "get_activeInHierarchy")? {
        // Without a panel the game decides the edge; only undo our own previous shift if the game didn't already move it.
        return apply_scroll(c, scroller, list, x, moved_from, None, 0.0, prev);
    }
    let panel = c.api.invoke(panel, "get_transform", &mut [])?;
    let place = c.api.invoke(list, "get_parent", &mut [])?;
    // Left, bottom, width and height around the pivot.
    let [_, panel_bottom, _, panel_height] = value::<[f32; 4]>(c, panel, "get_rect")?;
    let [_, list_bottom, ..] = value::<[f32; 4]>(c, list, "get_rect")?;
    let panel_top = height_in(c, place, panel, panel_bottom + panel_height)? + PANEL_GAP;
    let to = edge(now, height_in(c, place, list, list_bottom)?, panel_top);
    let (next_from, next_to) = match to {
        Some(y) => (Some(moved_from.unwrap_or(now)), y),
        None => (moved_from, prev.map_or(now, |s| s.moved_to)),
    };
    apply_scroll(c, scroller, list, x, to, next_from, next_to, prev)
}

unsafe extern "system-unwind" fn detour_late_update(scroller: *mut c_void, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    let ctx = CONTEXT.get().filter(|_| !scroller.is_null());
    if let Some(c) = ctx {
        guarded(&FUSE, (), || {
            follow_panel(c, scroller);
        });
    }
    let original = ORIG_LATE_UPDATE.load(Ordering::Acquire);
    if !original.is_null() {
        std::mem::transmute::<*mut c_void, LateUpdateFn>(original)(scroller, method);
    }
    if let Some(c) = ctx {
        guarded(&FUSE, (), || {
            follow_panel(c, scroller);
        });
    }
}

unsafe fn find(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Option<(Context, *mut c_void)> {
    const GAME: &str = "Assembly-CSharp.dll";
    let chat = api.find_class(dom, GAME, "GentleManiac", "UISocialChatInfo")?;
    let info = api.find_nested_class(dom, GAME, "UISocialChatInfo", "MessageInfo")?;
    let (assembly, space) = ("Assembly-CSharp-firstpass.dll", "EnhancedUI.EnhancedScroller");
    let scroller = api
        .find_class(dom, GAME, space, "EnhancedScroller")
        .or_else(|| api.find_class(dom, assembly, space, "EnhancedScroller"))?;
    let context = Context {
        api: *api,
        chat,
        owner: api.find_field_offset(scroller, "_delegate")?,
        message_info: api.find_field_offset(chat, "_messageInfo")?,
        panel: api.find_field_offset(info, "go")?,
    };
    Some((context, api.find_method(scroller, "LateUpdate", 0)?.1))
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    let Some((context, late_update)) = find(api, dom) else {
        logger::log_line("chat_scroll", "skip: this version of the game has another chat");
        return false;
    };
    let _ = CONTEXT.set(context);
    let Ok(original) = MinHook::create_hook(late_update, detour_late_update as *mut c_void) else {
        return false;
    };
    ORIG_LATE_UPDATE.store(original, Ordering::Release);
    let is_on = MinHook::enable_hook(late_update).is_ok();
    logger::log_line("chat_scroll", if is_on { "OK: messages end above the panel" } else { "not enabled" });
    is_on
}

#[cfg(test)]
mod tests {
    use super::{edge, should_follow_bottom};

    #[test]
    fn messages_end_where_the_panel_begins() {
        // A panel that grew, one that shrank, one that is in place, and one below the place of the messages.
        assert_eq!(edge(100.0, -440.0, -220.0), Some(320.0));
        assert_eq!(edge(320.0, -220.0, -440.0), Some(100.0));
        assert_eq!(edge(320.0, -220.0, -220.2), None);
        assert_eq!(edge(100.0, -440.0, -900.0), Some(0.0));
        assert_eq!(edge(100.0, -440.0, f32::NAN), None);
        assert_eq!(edge(100.0, -440.0, f32::INFINITY), None);
    }

    #[test]
    fn keeps_following_bottom_when_game_shrinks_viewport_before_late_update() {
        // Already at bottom before resize:
        assert!(should_follow_bottom(600.0, 600.0, None));
        // Game called SetScrollerHeight(+440) before LateUpdate: ScrollSize jumped 600 -> 1040, ScrollPosition still 600.
        assert!(should_follow_bottom(600.0, 1040.0, Some((600.0, 600.0, true))));
        // New message bubble arrived while at bottom: ScrollSize grew 600 -> 720, ScrollPosition still 600.
        assert!(should_follow_bottom(600.0, 720.0, Some((600.0, 600.0, true))));
        // User manually scrolled up from 1040 to 700 (ScrollSize unchanged): must NOT force-scroll back down.
        assert!(!should_follow_bottom(700.0, 1040.0, Some((1040.0, 1040.0, true))));
        // User stayed scrolled up while a new bubble arrived: must stay where they are reading.
        assert!(!should_follow_bottom(700.0, 1160.0, Some((700.0, 1040.0, false))));
        // Non-finite values never trigger scroll.
        assert!(!should_follow_bottom(f32::NAN, 100.0, Some((100.0, 100.0, true))));
        assert!(!should_follow_bottom(100.0, f32::INFINITY, Some((100.0, 100.0, true))));
    }
}

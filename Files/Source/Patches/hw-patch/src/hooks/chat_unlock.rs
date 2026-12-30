//! Triggers `MyGameFriendshipManager.UpdateChatReward()` right after a chat completes (`ChattingState >= 2`),
//! so chats gated by `FriendshipContentsTrigger.FinishChat (10)` unlock immediately instead of waiting for a
//! full `Scene_Lobby.Start()` scene reload.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

type ModifyDataFn =
    unsafe extern "system-unwind" fn(*mut c_void, *mut c_void, i64, u8, *const Il2CppMethodInfo);

/// `EFriendshipAppStateType.FinishChat (2)` and `FinishEvent (3)`.
const CHAT_DONE: u8 = 2;

struct Context {
    api: Il2CppApi,
    state_offset: usize,
    update_chat_reward: *const Il2CppMethodInfo,
}

// Pointers belong to IL2CPP metadata for the lifetime of the game process.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_MODIFY_DATA: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("chat_unlock");

thread_local! {
    static IN_UPDATE: Cell<bool> = const { Cell::new(false) };
}

fn should_refresh_chat_rewards(state: u8) -> bool {
    state >= CHAT_DONE
}

unsafe fn refresh_after_finish(c: &Context, mgr: *mut c_void, chat: *mut c_void) {
    if mgr.is_null() || chat.is_null() {
        return;
    }
    let state = chat.byte_add(c.state_offset).cast::<u8>().read();
    if !should_refresh_chat_rewards(state) {
        return;
    }
    if IN_UPDATE.replace(true) {
        return;
    }
    let _ = c.api.call(c.update_chat_reward, mgr, &mut []);
    IN_UPDATE.set(false);
}

unsafe extern "system-unwind" fn detour_modify_data(
    mgr: *mut c_void,
    chat: *mut c_void,
    update_time: i64,
    is_noti: u8,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    let original = ORIG_MODIFY_DATA.load(Ordering::Acquire);
    if !original.is_null() {
        std::mem::transmute::<*mut c_void, ModifyDataFn>(original)(mgr, chat, update_time, is_noti, method);
    }
    if let Some(c) = CONTEXT.get() {
        guarded(&FUSE, (), || {
            refresh_after_finish(c, mgr, chat);
        });
    }
}

unsafe fn find(api: &Il2CppApi, dom: *mut Il2CppDomain) -> Option<(Context, *mut c_void)> {
    const GAME: &str = "Assembly-CSharp.dll";
    let mgr = api.find_class(dom, GAME, "GentleManiac", "MyGameFriendshipManager")?;
    let chat_data = api.find_class(dom, GAME, "GentleManiac.Networking", "AppChattingData")?;
    let state_offset = api.find_field_offset(chat_data, "<ChattingState>k__BackingField")?;
    let (_, modify_fn) = api.find_method(mgr, "ModifyData", 3)?;
    let (update_chat_reward, _) = api.find_method(mgr, "UpdateChatReward", 0)?;
    Some((Context { api: *api, state_offset, update_chat_reward }, modify_fn))
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    let Some((context, modify_fn)) = find(api, dom) else {
        logger::log_line("chat_unlock", "skip: MyGameFriendshipManager.ModifyData(3) not found");
        return false;
    };
    let _ = CONTEXT.set(context);
    let Ok(original) = MinHook::create_hook(modify_fn, detour_modify_data as *mut c_void) else {
        return false;
    };
    ORIG_MODIFY_DATA.store(original, Ordering::Release);
    let is_on = MinHook::enable_hook(modify_fn).is_ok();
    logger::log_line(
        "chat_unlock",
        if is_on { "OK: FinishChat rewards refresh immediately after chat end" } else { "not enabled" },
    );
    is_on
}

#[cfg(test)]
mod tests {
    use super::should_refresh_chat_rewards;

    #[test]
    fn only_completed_or_event_done_chats_trigger_refresh() {
        assert!(!should_refresh_chat_rewards(0));
        assert!(!should_refresh_chat_rewards(1));
        assert!(should_refresh_chat_rewards(2));
        assert!(should_refresh_chat_rewards(3));
    }
}

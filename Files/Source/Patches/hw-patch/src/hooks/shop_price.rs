//! Hook 6: goods sold for real money show their price struck out and the game's own word for "free".
//! Every such label of the client asks `IAPManager.GetPurchaseProductPrice`. Prices in gold, crystals
//! and items are the original game's business and stay as they are.
//!
//! If this fails, the client shows the original price. The server charges nothing either way.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppClass, Il2CppDomain, Il2CppMethodInfo, Il2CppString};
use crate::logger;

const DATA_IMAGE: &str = "GentleManiac.GameData.dll";
/// `Localizing` id of the client's own "free" label.
const FREE_TEXT_ID: i32 = 2531;
const FREE_TEXT_FALLBACK: &str = "免费！";

struct Context {
    api: Il2CppApi,
    localizing: *mut Il2CppClass,
}

// SAFETY: class pointers of the runtime are valid in every thread until the process ends.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static ORIG_PRICE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("shop_price");

fn struck(original: &str, free: &str) -> String {
    if original.is_empty() {
        free.to_string()
    } else {
        format!("<s>{original}</s> {free}")
    }
}

/// The client's word for "free", looked up each time because the language can change.
unsafe fn free_text(c: &Context) -> String {
    let lookup = || {
        let field = c.api.find_static_field(c.localizing, "Table")?;
        let mut table: *mut c_void = null_mut();
        (c.api.field_static_get_value)(field, (&raw mut table).cast());
        let mut id = FREE_TEXT_ID;
        let row = c.api.invoke(table, "get_Item", &mut [(&raw mut id).cast()])?;
        let text = c.api.invoke(row, "get_LocalizingText", &mut [])?;
        Il2CppApi::read_string(text.cast(), 32)
    };
    lookup().unwrap_or_else(|| FREE_TEXT_FALLBACK.to_string())
}

/// The unwinding ABI lets an exception of the game pass through.
unsafe extern "system-unwind" fn detour_price(
    this: *mut c_void,
    pack: *mut c_void,
    language: i32,
    method: *const Il2CppMethodInfo,
) -> *mut Il2CppString {
    let _guard = HookGuard::enter();
    let orig: unsafe extern "system-unwind" fn(
        *mut c_void,
        *mut c_void,
        i32,
        *const Il2CppMethodInfo,
    ) -> *mut Il2CppString = std::mem::transmute(ORIG_PRICE.load(Ordering::Acquire));
    let price = orig(this, pack, language, method);
    let Some(c) = CONTEXT.get() else { return price };
    guarded(&FUSE, price, || {
        let original = Il2CppApi::read_string(price, 64).unwrap_or_default();
        let text = c.api.new_string(&struck(original.trim(), &free_text(c)));
        if text.is_null() {
            price
        } else {
            text
        }
    })
}

/// Returns false while the game's assemblies are still loading.
pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    if api.find_image(dom, DATA_IMAGE).is_none() {
        return false;
    }
    let localizing = api.find_class(dom, DATA_IMAGE, "GentleManiac.DataTable", "Localizing");
    let target = api
        .find_class(dom, "Assembly-CSharp.dll", "GentleManiac", "IAPManager")
        .and_then(|class| api.find_method(class, "GetPurchaseProductPrice", 2));
    let (Some(localizing), Some((_, target))) = (localizing, target) else {
        logger::log_line("shop_price", "skip: price label not found");
        return true;
    };
    let _ = CONTEXT.set(Context { api: *api, localizing });
    let hooked = MinHook::create_hook(target, detour_price as *mut c_void).and_then(|trampoline| {
        ORIG_PRICE.store(trampoline, Ordering::Release);
        MinHook::enable_hook(target)
    });
    let line = match hooked {
        Ok(()) => "OK: real money prices are shown as free".to_string(),
        Err(e) => format!("skip: cannot hook ({e:?})"),
    };
    logger::log_line("shop_price", &line);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_original_price_is_struck_out() {
        assert_eq!(struck("3.99 USD", "免费！"), "<s>3.99 USD</s> 免费！");
        assert_eq!(struck("", "免费！"), "免费！");
    }
}

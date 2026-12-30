//! Hook 2: Local Free Shop & Steam IAP Purchase Bypass + Infinite Event Countdown Text Rewriter.
//!   1. Bypasses `IAPSteamStore.Purchase` (Win64 ABI 16-byte `UniTask` sret in RCX) by
//!      synthesizing an authorized Steam MicroTxn response (`m_bAuthorized=1`)
//!      and invoking `OnPurchaseComplete` -> `OnSuccessPurchase` cleanly.
//!   2. Rewrites 2099 / >3650-day unlocked event countdown texts to `"无限期"` in `TMP_Text.set_text`.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo, Il2CppString};
use crate::logger;

/// `IAPSteamStore.AppID` of the client.
const HW_STEAM_APP_ID: u32 = 3279780;

type OnPurchaseCompleteFn = unsafe extern "system" fn(*mut c_void, *const c_void, *const Il2CppMethodInfo);
type OnSuccessPurchaseFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type TmpSetTextFn = unsafe extern "system" fn(*mut c_void, *mut Il2CppString, *const Il2CppMethodInfo);

static FN_ON_COMPLETE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_ON_SUCCESS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static PURCHASE_FUSE: Fuse = Fuse::new("free_shop.purchase");
static TEXT_FUSE: Fuse = Fuse::new("free_shop.countdown_text");
static OFF_RECEIPT: AtomicUsize = AtomicUsize::new(usize::MAX);
static ORIG_TMP_SET_TEXT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static STRING_NEW_FN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

#[repr(C)]
struct SteamMicroTxnAuthResp {
    app_id: u32,
    _pad: u32,
    order_id: u64,
    authorized: u8,
    _pad2: [u8; 7],
}

/// The original warns before every purchase when the Steam overlay or login is missing. Nothing is paid here,
/// so neither is needed. An empty id is what the original returns after such a warning.
unsafe extern "system" fn detour_market_id(_this: *mut c_void, _method: *const Il2CppMethodInfo) -> *mut Il2CppString {
    let string_new = STRING_NEW_FN.load(Ordering::Acquire);
    let string_new: unsafe extern "C" fn(*const std::ffi::c_char) -> *mut Il2CppString =
        std::mem::transmute(string_new);
    string_new(c"".as_ptr())
}

/// Pure UI text rewriter for 2099 / >3650-day countdown labels (unit-tested offline).
pub fn rewrite_countdown_text(txt: &str) -> Option<String> {
    if txt.is_empty() || txt.chars().count() > 80 {
        return None;
    }
    if txt.contains("2099/12/31")
        || txt.contains("2099-12-31")
        || txt.contains("2099.12.31")
        || txt.contains("2099年12月31")
    {
        return Some("无限期".to_string());
    }
    // Check 4-5 digit day counts like "剩余 9999 天" or "9999天"
    if let Some(day_idx) = txt.find('天') {
        let before = &txt[..day_idx];
        let trimmed = before.trim_end();
        let digit_count = trimmed.chars().rev().take_while(|c| c.is_ascii_digit()).count();
        if (4..=5).contains(&digit_count) {
            if let Some(pref_end) = trimmed.char_indices().rev().nth(digit_count - 1).map(|(i, _)| i) {
                let prefix = &trimmed[..pref_end];
                if prefix.starts_with("剩余") {
                    return Some(format!("{prefix}无限期"));
                }
            }
            return Some("无限期".to_string());
        }
    }
    None
}

/// Win64 ABI: `UniTask` (16 bytes) is returned via hidden `retbuf` pointer in RCX.
unsafe extern "system" fn detour_iap_purchase(
    retbuf: *mut c_void,
    this_ptr: *mut c_void,
    product_id: i32,
    quantity: i32,
    _product_type: *mut Il2CppString,
    purchase_idx: i64,
    _method: *const Il2CppMethodInfo,
) -> *mut c_void {
    let _guard = HookGuard::enter();
    let task = guarded(&PURCHASE_FUSE, null_mut(), || {
        let on_complete_p = FN_ON_COMPLETE.load(Ordering::Acquire);
        let on_success_p = FN_ON_SUCCESS.load(Ordering::Acquire);
        let receipt_off = OFF_RECEIPT.load(Ordering::Acquire);
        if this_ptr.is_null() || on_complete_p.is_null() || on_success_p.is_null() || receipt_off == usize::MAX {
            return null_mut();
        }
        let resp = SteamMicroTxnAuthResp {
            app_id: HW_STEAM_APP_ID,
            _pad: 0,
            order_id: purchase_idx as u64,
            authorized: 1,
            _pad2: [0; 7],
        };
        let on_complete: OnPurchaseCompleteFn = std::mem::transmute(on_complete_p);
        on_complete(this_ptr, (&resp as *const SteamMicroTxnAuthResp).cast(), std::ptr::null());

        let receipt = *(this_ptr.cast::<u8>().add(receipt_off) as *const *mut c_void);
        logger::log_line(
            "free_shop",
            &format!(
                "IAP bypassed: productId={product_id} qty={quantity} purchaseIdx={purchase_idx} hasReceipt={}",
                !receipt.is_null()
            ),
        );
        let on_success: OnSuccessPurchaseFn = std::mem::transmute(on_success_p);
        on_success(retbuf, this_ptr, receipt, std::ptr::null())
    });

    if !task.is_null() {
        return task;
    }
    if !retbuf.is_null() {
        std::ptr::write_bytes(retbuf.cast::<u8>(), 0, 16);
    }
    retbuf
}

unsafe extern "system" fn detour_tmp_set_text(
    this_ptr: *mut c_void,
    str_ptr: *mut Il2CppString,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    let final_str = guarded(&TEXT_FUSE, str_ptr, || {
        if let Some(txt) = Il2CppApi::read_string(str_ptr, 80) {
            if let Some(replaced) = rewrite_countdown_text(&txt) {
                let fn_ptr = STRING_NEW_FN.load(Ordering::Acquire);
                if !fn_ptr.is_null() {
                    let string_new: unsafe extern "C" fn(*const std::ffi::c_char) -> *mut Il2CppString =
                        std::mem::transmute(fn_ptr);
                    if let Ok(cs) = std::ffi::CString::new(replaced.as_str()) {
                        let new_s = string_new(cs.as_ptr());
                        if !new_s.is_null() {
                            return new_s;
                        }
                    }
                }
            }
        }
        str_ptr
    });

    let orig_ptr = ORIG_TMP_SET_TEXT.load(Ordering::Acquire);
    if !orig_ptr.is_null() {
        let orig: TmpSetTextFn = std::mem::transmute(orig_ptr);
        orig(this_ptr, final_str, method);
    }
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    STRING_NEW_FN.store(api.string_new as *mut c_void, Ordering::Release);
    let mut installed_any = false;
    let mut purchase_ok = false;

    // 1) IAPSteamStore.Purchase bypass
    if let Some(iap_cls) = api.find_class(dom, "Assembly-CSharp.dll", "GentleManiac", "IAPSteamStore") {
        let p_purch = api.find_methods_any_arity(iap_cls, "Purchase").first().map(|x| x.1);
        let p_comp = api.find_methods_any_arity(iap_cls, "OnPurchaseComplete").first().map(|x| x.1);
        let p_succ = api.find_methods_any_arity(iap_cls, "OnSuccessPurchase").first().map(|x| x.1);
        let off_rec = api.find_field_offset(iap_cls, "_lastPurchaseReceipt");

        if let (Some(fp), Some(fc), Some(fs), Some(off)) = (p_purch, p_comp, p_succ, off_rec) {
            FN_ON_COMPLETE.store(fc, Ordering::Release);
            FN_ON_SUCCESS.store(fs, Ordering::Release);
            OFF_RECEIPT.store(off, Ordering::Release);
            if MinHook::create_hook(fp, detour_iap_purchase as *mut c_void).is_ok() && MinHook::enable_hook(fp).is_ok()
            {
                logger::log_line("free_shop", &format!("OK: hooked IAPSteamStore.Purchase (receiptOff=0x{off:X})"));
                purchase_ok = true;
            }
        }
    }

    if purchase_ok {
        let class = api.find_class(dom, "Assembly-CSharp.dll", "GentleManiac", "IAPSteamStore");
        let market_id = class.and_then(|class| api.find_method(class, "get_MarketID", 0));
        let quiet = market_id.is_some_and(|(_, target)| {
            MinHook::create_hook(target, detour_market_id as *mut c_void).is_ok()
                && MinHook::enable_hook(target).is_ok()
        });
        logger::log_line(
            "free_shop",
            if quiet { "OK: no Steam overlay warning" } else { "skip: overlay warning stays" },
        );
    }
    installed_any |= purchase_ok;
    if !purchase_ok {
        logger::log_line("free_shop", "skip: IAPSteamStore.Purchase not hooked, packs cannot be bought");
    }

    // 2) TMP_Text.set_text countdown rewriter
    if let Some(tmp_cls) = api.find_class(dom, "Unity.TextMeshPro.dll", "TMPro", "TMP_Text") {
        if let Some((_mi, fp)) = api.find_method(tmp_cls, "set_text", 1) {
            if let Ok(tramp) = MinHook::create_hook(fp, detour_tmp_set_text as *mut c_void) {
                ORIG_TMP_SET_TEXT.store(tramp, Ordering::Release);
                if MinHook::enable_hook(fp).is_ok() {
                    logger::log_line("free_shop", "OK: hooked TMP_Text.set_text (2099 -> 无限期)");
                    installed_any = true;
                }
            }
        }
    }

    installed_any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_2099_and_long_day_countdowns() {
        assert_eq!(rewrite_countdown_text("剩余 9999 天").as_deref(), Some("剩余 无限期"));
        assert_eq!(rewrite_countdown_text("2099-12-31 结束").as_deref(), Some("无限期"));
        assert_eq!(rewrite_countdown_text("剩余 3 天"), None);
    }
}

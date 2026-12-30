//! Hook 3: Robust Auto Guest Login (`LoginSelectPopupPresenter`).
//!   - Hides all 5 third-party OAuth buttons (Google / Apple / Steam / BlueStacks / Erolabs).
//!   - Auto-invokes `_guestLoginButton.onClick.Invoke()` once per popup (zero UniTask ABI risk).
//!   - Circuit breaker on `OnLoginFailed` prevents infinite retry loops; resets on `OnLoginSuccess`.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use minhook::MinHook;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo};
use crate::logger;

type InitFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *const Il2CppMethodInfo);
type FailFn = unsafe extern "system" fn(*mut c_void, i32, *const Il2CppMethodInfo);
type SuccFn = unsafe extern "system" fn(*mut c_void, u8, i32, *const Il2CppMethodInfo);
type GetGoFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type SetActiveFn = unsafe extern "system" fn(*mut c_void, u8, *const Il2CppMethodInfo);
type GetOnClickFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo) -> *mut c_void;
type EvtInvokeFn = unsafe extern "system" fn(*mut c_void, *const Il2CppMethodInfo);

static ORIG_INIT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_FAIL: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static ORIG_SUCC: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

static FN_GET_GO: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_GO: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_SET_ACTIVE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_SET_ACTIVE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_GET_ON_CLICK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_GET_ON_CLICK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FN_EVT_INVOKE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static MI_EVT_INVOKE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

static FUSE: Fuse = Fuse::new("auto_login");
static OFF_VIEW: AtomicUsize = AtomicUsize::new(usize::MAX);
static OFF_GUEST_BTN: AtomicUsize = AtomicUsize::new(usize::MAX);
static HIDE_OFFS: [AtomicUsize; 5] = [
    AtomicUsize::new(usize::MAX),
    AtomicUsize::new(usize::MAX),
    AtomicUsize::new(usize::MAX),
    AtomicUsize::new(usize::MAX),
    AtomicUsize::new(usize::MAX),
];

static CIRCUIT_BREAKER: AtomicBool = AtomicBool::new(false);
static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_ATTEMPT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_PRES_PTR: AtomicUsize = AtomicUsize::new(0);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

unsafe extern "system" fn detour_on_fail(this_ptr: *mut c_void, err_code: i32, method: *const Il2CppMethodInfo) {
    let _guard = HookGuard::enter();
    CIRCUIT_BREAKER.store(true, Ordering::Release);
    IN_FLIGHT.store(false, Ordering::Release);
    logger::push_diag_event(
        "auto_login_circuit_open",
        &format!("OnLoginFailed(code={err_code}) -> manual guest button remains ready"),
    );
    let orig_p = ORIG_FAIL.load(Ordering::Acquire);
    if !orig_p.is_null() {
        let orig: FailFn = std::mem::transmute(orig_p);
        orig(this_ptr, err_code, method);
    }
}

unsafe extern "system" fn detour_on_succ(
    this_ptr: *mut c_void,
    is_reg: u8,
    platform: i32,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    CIRCUIT_BREAKER.store(false, Ordering::Release);
    IN_FLIGHT.store(false, Ordering::Release);
    LAST_PRES_PTR.store(0, Ordering::Release);
    logger::log_line("auto_login", "OnLoginSuccess observed -> state reset");
    let orig_p = ORIG_SUCC.load(Ordering::Acquire);
    if !orig_p.is_null() {
        let orig: SuccFn = std::mem::transmute(orig_p);
        orig(this_ptr, is_reg, platform, method);
    }
}

unsafe extern "system" fn detour_init(
    this_ptr: *mut c_void,
    login_args: *mut c_void,
    spinner: *mut c_void,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    let orig_p = ORIG_INIT.load(Ordering::Acquire);
    if !orig_p.is_null() {
        let orig: InitFn = std::mem::transmute(orig_p);
        orig(this_ptr, login_args, spinner, method);
    }

    guarded(&FUSE, (), || {
        if this_ptr.is_null() {
            return;
        }
        let off_view = OFF_VIEW.load(Ordering::Acquire);
        let off_guest = OFF_GUEST_BTN.load(Ordering::Acquire);
        if off_view == usize::MAX || off_guest == usize::MAX {
            return;
        }
        let view_ptr = *(this_ptr.cast::<u8>().add(off_view) as *const *mut c_void);
        if view_ptr.is_null() {
            return;
        }

        let get_go: GetGoFn = std::mem::transmute(FN_GET_GO.load(Ordering::Acquire));
        let mi_get_go = MI_GET_GO.load(Ordering::Acquire);
        let set_active: SetActiveFn = std::mem::transmute(FN_SET_ACTIVE.load(Ordering::Acquire));
        let mi_set_active = MI_SET_ACTIVE.load(Ordering::Acquire);

        // 1) Always hide all 5 third-party OAuth buttons
        for slot in &HIDE_OFFS {
            let off = slot.load(Ordering::Acquire);
            if off == usize::MAX {
                continue;
            }
            let btn = *(view_ptr.cast::<u8>().add(off) as *const *mut c_void);
            if !btn.is_null() {
                let go = get_go(btn, mi_get_go);
                if !go.is_null() {
                    set_active(go, 0, mi_set_active);
                }
            }
        }

        // 2) Keep Guest button active
        let guest_btn = *(view_ptr.cast::<u8>().add(off_guest) as *const *mut c_void);
        if guest_btn.is_null() {
            return;
        }
        let guest_go = get_go(guest_btn, mi_get_go);
        if !guest_go.is_null() {
            set_active(guest_go, 1, mi_set_active);
        }

        // 3) Auto-invoke Guest Login once with circuit breaker + 4s cooldown + per-instance guard
        if CIRCUIT_BREAKER.load(Ordering::Acquire) {
            logger::log_line("auto_login", "skipped auto-click (circuit breaker open)");
            return;
        }
        let now = now_ms();
        let last = LAST_ATTEMPT_MS.load(Ordering::Acquire);
        let pres_addr = this_ptr as usize;
        if IN_FLIGHT.load(Ordering::Acquire)
            || LAST_PRES_PTR.load(Ordering::Acquire) == pres_addr
            || now.saturating_sub(last) < 4000
        {
            return;
        }

        let get_on_click: GetOnClickFn = std::mem::transmute(FN_GET_ON_CLICK.load(Ordering::Acquire));
        let mi_get_on_click = MI_GET_ON_CLICK.load(Ordering::Acquire);
        let evt = get_on_click(guest_btn, mi_get_on_click);
        if evt.is_null() {
            return;
        }

        IN_FLIGHT.store(true, Ordering::Release);
        LAST_ATTEMPT_MS.store(now, Ordering::Release);
        LAST_PRES_PTR.store(pres_addr, Ordering::Release);

        logger::log_line("auto_login", "Auto-invoking Guest Login (skipping 4-button account-link popup)");
        let invoke: EvtInvokeFn = std::mem::transmute(FN_EVT_INVOKE.load(Ordering::Acquire));
        invoke(evt, MI_EVT_INVOKE.load(Ordering::Acquire));
    });
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain) -> bool {
    let Some(pres_cls) = api.find_class(dom, "Assembly-CSharp.dll", "GentleManiac", "LoginSelectPopupPresenter") else {
        return false;
    };
    let Some(view_cls) = api.find_class(dom, "Assembly-CSharp.dll", "GentleManiac", "LoginSelectPopup") else {
        return false;
    };
    let Some(comp_cls) = api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "Component") else {
        return false;
    };
    let Some(go_cls) = api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine", "GameObject") else {
        return false;
    };
    let Some(btn_cls) = api.find_class(dom, "UnityEngine.UI.dll", "UnityEngine.UI", "Button") else {
        return false;
    };
    let Some(evt_cls) = api.find_class(dom, "UnityEngine.CoreModule.dll", "UnityEngine.Events", "UnityEvent") else {
        return false;
    };

    let Some((_mi_init, fp_init)) = api.find_method(pres_cls, "Initialize", 2) else { return false };
    let Some((mi_get_go, fp_get_go)) = api.find_method(comp_cls, "get_gameObject", 0) else { return false };
    let Some((mi_set_act, fp_set_act)) = api.find_method(go_cls, "SetActive", 1) else { return false };
    let Some((mi_get_clk, fp_get_clk)) = api.find_method(btn_cls, "get_onClick", 0) else { return false };
    let Some((mi_invoke, fp_invoke)) = api.find_method(evt_cls, "Invoke", 0) else { return false };

    let Some(off_view) = api.find_field_offset(pres_cls, "_view") else { return false };
    let Some(off_guest) = api.find_field_offset(view_cls, "_guestLoginButton") else { return false };

    FN_GET_GO.store(fp_get_go, Ordering::Release);
    MI_GET_GO.store(mi_get_go as *mut c_void, Ordering::Release);
    FN_SET_ACTIVE.store(fp_set_act, Ordering::Release);
    MI_SET_ACTIVE.store(mi_set_act as *mut c_void, Ordering::Release);
    FN_GET_ON_CLICK.store(fp_get_clk, Ordering::Release);
    MI_GET_ON_CLICK.store(mi_get_clk as *mut c_void, Ordering::Release);
    FN_EVT_INVOKE.store(fp_invoke, Ordering::Release);
    MI_EVT_INVOKE.store(mi_invoke as *mut c_void, Ordering::Release);
    OFF_VIEW.store(off_view, Ordering::Release);
    OFF_GUEST_BTN.store(off_guest, Ordering::Release);

    let hide_names = [
        "_googleLoginButton",
        "_appleLoginButton",
        "_steamLoginButton",
        "_blueStacksLoginButton",
        "_erolabsLoginButton",
    ];
    for (idx, fname) in hide_names.iter().enumerate() {
        if let Some(off) = api.find_field_offset(view_cls, fname) {
            HIDE_OFFS[idx].store(off, Ordering::Release);
        }
    }

    if let Some((_mi, fp_fail)) = api.find_method(pres_cls, "OnLoginFailed", 1) {
        if let Ok(tramp) = MinHook::create_hook(fp_fail, detour_on_fail as *mut c_void) {
            ORIG_FAIL.store(tramp, Ordering::Release);
            let _ = MinHook::enable_hook(fp_fail);
        }
    }
    if let Some((_mi, fp_succ)) = api.find_method(pres_cls, "OnLoginSuccess", 2) {
        if let Ok(tramp) = MinHook::create_hook(fp_succ, detour_on_succ as *mut c_void) {
            ORIG_SUCC.store(tramp, Ordering::Release);
            let _ = MinHook::enable_hook(fp_succ);
        }
    }

    if let Ok(tramp) = MinHook::create_hook(fp_init, detour_init as *mut c_void) {
        ORIG_INIT.store(tramp, Ordering::Release);
        if MinHook::enable_hook(fp_init).is_ok() {
            logger::log_line(
                "auto_login",
                &format!("OK: hooked LoginSelectPopupPresenter.Initialize (offView=0x{off_view:X}, offGuest=0x{off_guest:X})"),
            );
            return true;
        }
    }
    false
}

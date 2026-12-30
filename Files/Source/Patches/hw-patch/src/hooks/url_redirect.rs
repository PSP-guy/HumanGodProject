//! Hook 1: In-process `UnityWebRequest` URL redirection to local private server.
//! Rewrites `https?://([a-z0-9-]+\.)?gentlemaniac-dev\.com(/.*)?` -> `<redirect_url><path>`.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::OnceLock;

use minhook::MinHook;
use windows::core::PCWSTR;
use windows::Win32::System::Environment::SetEnvironmentVariableW;

use crate::crash_guard::{guarded, Fuse, HookGuard};
use crate::il2cpp::{Il2CppApi, Il2CppDomain, Il2CppMethodInfo, Il2CppString};
use crate::logger;

type SetUrlFn = unsafe extern "system" fn(*mut c_void, *mut Il2CppString, *const Il2CppMethodInfo);

static ORIG_SET_URL: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static FUSE: Fuse = Fuse::new("url_redirect");
static REDIRECT_BASE: OnceLock<String> = OnceLock::new();
static STRING_NEW_FN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static REWRITE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

/// Pure URL rewrite function (unit-tested without game process).
pub fn rewrite_target_url(orig: &str, redirect_base: &str) -> Option<String> {
    let rest = orig.strip_prefix("https://").or_else(|| orig.strip_prefix("http://"))?;

    let (host, suffix) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_no_port = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    if host_no_port == "gentlemaniac-dev.com" || host_no_port.ends_with(".gentlemaniac-dev.com") {
        let base = redirect_base.trim_end_matches('/');
        return Some(format!("{base}{suffix}"));
    }
    None
}

pub fn ensure_process_no_proxy() {
    let val: Vec<u16> = "127.0.0.1,localhost,::1\0".encode_utf16().collect();
    for key in ["NO_PROXY\0", "no_proxy\0"] {
        let wkey: Vec<u16> = key.encode_utf16().collect();
        unsafe {
            let _ = SetEnvironmentVariableW(PCWSTR(wkey.as_ptr()), PCWSTR(val.as_ptr()));
        }
    }
    logger::log_line("url_redirect", "Set process-local NO_PROXY/no_proxy=127.0.0.1,localhost,::1");
}

unsafe extern "system" fn detour_set_url(
    this_ptr: *mut c_void,
    url_ptr: *mut Il2CppString,
    method: *const Il2CppMethodInfo,
) {
    let _guard = HookGuard::enter();
    let final_url = guarded(&FUSE, url_ptr, || {
        if let (Some(base), Some(orig_url)) = (REDIRECT_BASE.get(), Il2CppApi::read_string(url_ptr, 4096)) {
            if let Some(rewritten) = rewrite_target_url(&orig_url, base) {
                let fn_ptr = STRING_NEW_FN.load(Ordering::Acquire);
                if !fn_ptr.is_null() {
                    let string_new: unsafe extern "C" fn(*const std::ffi::c_char) -> *mut Il2CppString =
                        std::mem::transmute(fn_ptr);
                    if let Ok(cs) = std::ffi::CString::new(rewritten.as_str()) {
                        let new_str = string_new(cs.as_ptr());
                        if !new_str.is_null() {
                            let n = REWRITE_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                            if n < 25 {
                                logger::log_line("url_redirect", &format!("{orig_url} -> {rewritten}"));
                            }
                            return new_str;
                        }
                    }
                }
            }
        }
        url_ptr
    });

    let orig_ptr = ORIG_SET_URL.load(Ordering::Acquire);
    if !orig_ptr.is_null() {
        let orig: SetUrlFn = std::mem::transmute(orig_ptr);
        orig(this_ptr, final_url, method);
    }
}

pub unsafe fn install(api: &Il2CppApi, dom: *mut Il2CppDomain, redirect_url: &str) -> bool {
    let _ = REDIRECT_BASE.set(redirect_url.trim_end_matches('/').to_string());
    STRING_NEW_FN.store(api.string_new as *mut c_void, Ordering::Release);

    let Some(uwr_cls) =
        api.find_class(dom, "UnityEngine.UnityWebRequestModule.dll", "UnityEngine.Networking", "UnityWebRequest")
    else {
        return false;
    };

    for method_name in ["InternalSetUrl", "SetUrl", "set_url"] {
        if let Some((_mi, fn_ptr)) = api.find_method(uwr_cls, method_name, 1) {
            match MinHook::create_hook(fn_ptr, detour_set_url as *mut c_void) {
                Ok(tramp) => {
                    ORIG_SET_URL.store(tramp, Ordering::Release);
                    if MinHook::enable_hook(fn_ptr).is_ok() {
                        logger::push_diag_event(
                            "url_redirect_ready",
                            &format!("hooked UnityWebRequest.{method_name} -> {redirect_url}"),
                        );
                        return true;
                    }
                }
                Err(e) => {
                    logger::log_line("url_redirect", &format!("MinHook failed on {method_name}: {e:?}"));
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_official_domains_only() {
        assert_eq!(
            rewrite_target_url("https://live-api.gentlemaniac-dev.com/auth/steam-auth?v=1", "http://127.0.0.1:10091")
                .as_deref(),
            Some("http://127.0.0.1:10091/auth/steam-auth?v=1")
        );
        assert_eq!(
            rewrite_target_url("https://gentlemaniac-dev.com/entrance/service-info-v2", "http://127.0.0.1:10091/")
                .as_deref(),
            Some("http://127.0.0.1:10091/entrance/service-info-v2")
        );
        assert_eq!(rewrite_target_url("https://store.steampowered.com/api/test", "http://127.0.0.1:10091"), None);
    }
}

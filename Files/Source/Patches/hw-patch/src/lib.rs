//! Horizon Walker PS — Native Proxy DLL (`hw-patch` -> `version.dll`).
//!
//! Architecture:
//!   - `proxy`: 17 portable x64 naked tail-jump forwarders to `%SystemRoot%\System32\version.dll`.
//!   - `DllMain`: zero heavy work inside Windows Loader Lock; disables thread notifications,
//!     resolves real `System32\version.dll` exports, and spawns `hooks::bootstrap_worker`.
//!   - `hooks`: modular IL2CPP dynamic hooks (`url_redirect`, `free_shop`, `auto_login`, `chat_scroll`,
//!     `lobby_adjutant`).
//!   - `crash_guard`: SEH-guarded calls with per-hook fuses + VEH telemetry.

// Every `unsafe fn` here has the same contract: it runs inside the live game process with valid IL2CPP pointers.
#![allow(clippy::missing_safety_doc)]

pub mod config;
pub mod crash_guard;
pub mod hooks;
pub mod il2cpp;
pub mod logger;
pub mod proxy;
pub mod runtime_ready;

use std::ffi::c_void;
use std::thread;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "system" fn DllMain(
    h_module: *mut c_void,
    ul_reason_for_call: u32,
    _lp_reserved: *mut c_void,
) -> i32 {
    match ul_reason_for_call {
        DLL_PROCESS_ATTACH => {
            let _ = DisableThreadLibraryCalls(HMODULE(h_module));
            proxy::init_real_version_dll();
            if config::is_game_host() {
                let _ = thread::Builder::new().name("hw-patch-init".into()).spawn(hooks::bootstrap_worker);
            }
        }
        DLL_PROCESS_DETACH => {
            crash_guard::uninstall();
        }
        _ => {}
    }
    1
}

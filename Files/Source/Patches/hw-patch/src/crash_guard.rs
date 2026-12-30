//! Fault isolation for hook bodies.
//! `guarded` survives both Rust panics and hardware faults, then trips the hook's fuse so
//! the detour falls back to the original game behaviour for the rest of the process.
//!
//! The Vectored Exception Handler below is telemetry only.
//! Note: `std::panic::catch_unwind` only catches Rust panics, NOT hardware SEH faults
//! (such as `0xC0000005` STATUS_ACCESS_VIOLATION). This VEH records exact RIP + code
//! whenever a fault occurs inside our hook boundary so offset drift is diagnosed immediately.

use std::cell::Cell;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use windows::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, RemoveVectoredExceptionHandler, EXCEPTION_POINTERS,
};

use crate::logger;

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
const STATUS_ACCESS_VIOLATION: u32 = 0xC0000005;
const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xC000001D;

static VEH_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    static HOOK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

pub struct HookGuard;

impl HookGuard {
    #[inline]
    pub fn enter() -> Self {
        HOOK_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        Self
    }
}

impl Drop for HookGuard {
    #[inline]
    fn drop(&mut self) {
        HOOK_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

extern "C" {
    fn hw_seh_call(
        body: unsafe extern "C-unwind" fn(*mut c_void),
        ctx: *mut c_void,
        code: *mut u32,
        addr: *mut *mut c_void,
    ) -> i32;
}

struct Call<F, R> {
    body: Option<F>,
    out: Option<R>,
}

unsafe extern "C-unwind" fn run_call<F: FnOnce() -> R, R>(ctx: *mut c_void) {
    let call = &mut *ctx.cast::<Call<F, R>>();
    if let Some(body) = call.body.take() {
        call.out = catch_unwind(AssertUnwindSafe(body)).ok();
    }
}

/// Runs `body`, turning a panic or hardware fault into `Err(reason)`.
/// After a hardware fault the destructors of `body`'s locals do not run.
pub fn try_call<R, F: FnOnce() -> R>(body: F) -> Result<R, String> {
    let mut call = Call { body: Some(body), out: None };
    let mut code = 0u32;
    let mut addr: *mut c_void = std::ptr::null_mut();
    let completed = unsafe { hw_seh_call(run_call::<F, R>, (&raw mut call).cast(), &mut code, &mut addr) };
    if completed == 0 {
        return Err(format!("code=0x{code:08X} addr={addr:p}"));
    }
    call.out.ok_or_else(|| "rust panic".to_string())
}

/// One-shot switch: after the first failure the guarded body never runs again.
pub struct Fuse {
    name: &'static str,
    blown: AtomicBool,
}

impl Fuse {
    pub const fn new(name: &'static str) -> Self {
        Self { name, blown: AtomicBool::new(false) }
    }
}

pub fn guarded<R>(fuse: &Fuse, fallback: R, body: impl FnOnce() -> R) -> R {
    if fuse.blown.load(Ordering::Acquire) {
        return fallback;
    }
    match try_call(body) {
        Ok(v) => v,
        Err(reason) => {
            fuse.blown.store(true, Ordering::Release);
            logger::push_diag_event("hook_disabled", &format!("{}: {reason}", fuse.name));
            fallback
        }
    }
}

unsafe extern "system" fn veh_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    let in_hook = HOOK_DEPTH.with(|d| d.get() > 0);
    if !in_hook || info.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let rec = (*info).ExceptionRecord;
    let ctx = (*info).ContextRecord;
    if rec.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let code = (*rec).ExceptionCode.0 as u32;
    if code == STATUS_ACCESS_VIOLATION || code == STATUS_ILLEGAL_INSTRUCTION {
        let addr = (*rec).ExceptionAddress as usize;
        let rip = if !ctx.is_null() { (*ctx).Rip as usize } else { 0 };
        logger::push_diag_event("veh_fault_in_hook", &format!("code=0x{code:08X} addr=0x{addr:X} rip=0x{rip:X}"));
    }
    EXCEPTION_CONTINUE_SEARCH
}

pub fn install() {
    unsafe {
        let h = AddVectoredExceptionHandler(1, Some(veh_handler));
        if !h.is_null() {
            VEH_HANDLE.store(h, Ordering::Release);
            logger::log_line("crash_guard", "VEH installed cleanly");
        }
    }
}

pub fn uninstall() {
    let h = VEH_HANDLE.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !h.is_null() {
        unsafe {
            let _ = RemoveVectoredExceptionHandler(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn read_bad_pointer(addr: usize) -> i32 {
        unsafe { std::ptr::read_volatile(std::hint::black_box(addr) as *const i32) }
    }

    #[test]
    fn access_violation_returns_fallback_and_blows_fuse() {
        let fuse = Fuse::new("av");
        let runs = AtomicU32::new(0);
        for _ in 0..2 {
            let got = guarded(&fuse, -1, || {
                runs.fetch_add(1, Ordering::Relaxed);
                read_bad_pointer(0x10)
            });
            assert_eq!(got, -1);
        }
        assert_eq!(runs.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn panic_returns_fallback_and_blows_fuse() {
        let fuse = Fuse::new("panic");
        assert_eq!(guarded(&fuse, 7, || panic!("boom")), 7);
        assert_eq!(guarded(&fuse, 7, || 1), 7);
    }

    #[test]
    fn healthy_body_keeps_running() {
        let fuse = Fuse::new("ok");
        assert_eq!(guarded(&fuse, 0, || 1), 1);
        assert_eq!(guarded(&fuse, 0, || 2), 2);
    }

    #[test]
    fn try_call_can_be_retried_after_a_fault() {
        assert!(try_call(|| read_bad_pointer(0x10)).unwrap_err().contains("0xC0000005"));
        assert_eq!(try_call(|| 5), Ok(5));
    }
}

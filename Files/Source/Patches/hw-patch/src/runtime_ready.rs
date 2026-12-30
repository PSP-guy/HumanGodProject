//! Tells when `il2cpp_init` has returned.
//!
//! Calling any IL2CPP export earlier makes the garbage collector abort the game with a message box.
//! UnityPlayer looks `il2cpp_init` up through `GetProcAddress`, so we answer that one lookup with a
//! wrapper. Only the import slot of UnityPlayer is changed; no code is patched.

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible};

use crate::logger;

type GetProcAddressFn = unsafe extern "system" fn(*mut c_void, *const c_char) -> *mut c_void;
type Il2CppInitFn = unsafe extern "C" fn(*const c_char) -> i32;

static NEXT_LOOKUP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static REAL_INIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INIT_DONE: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn lookup(module: *mut c_void, name: *const c_char) -> *mut c_void {
    let next: GetProcAddressFn = std::mem::transmute(NEXT_LOOKUP.load(Ordering::Acquire));
    let found = next(module, name);
    // Values up to 0xFFFF are ordinals, not strings.
    if !found.is_null() && name as usize > 0xFFFF && CStr::from_ptr(name) == c"il2cpp_init" {
        REAL_INIT.store(found, Ordering::Release);
        return init_wrapper as *mut c_void;
    }
    found
}

unsafe extern "C" fn init_wrapper(domain_name: *const c_char) -> i32 {
    let real: Il2CppInitFn = std::mem::transmute(REAL_INIT.load(Ordering::Acquire));
    let result = real(domain_name);
    INIT_DONE.store(true, Ordering::Release);
    result
}

/// Must run before UnityPlayer loads GameAssembly.dll.
/// It runs after every static DLL initialised, so a slot already taken by Doorstop is chained, not lost.
pub fn watch() -> bool {
    unsafe {
        let Ok(unity) = GetModuleHandleW(w!("UnityPlayer.dll")) else {
            return false;
        };
        let Some(slot) = find_import(unity.0 as *const u8, c"GetProcAddress") else {
            return false;
        };
        NEXT_LOOKUP.store(*slot, Ordering::Release);
        let mut old = PAGE_PROTECTION_FLAGS::default();
        if VirtualProtect(slot.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old).is_err() {
            return false;
        }
        (*slot.cast::<AtomicPtr<c_void>>()).store(lookup as *mut c_void, Ordering::Release);
        VirtualProtect(slot.cast(), size_of::<usize>(), old, &mut old).is_ok()
    }
}

/// Blocks until the runtime can be used. `false` after `timeout`.
pub fn wait(timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if INIT_DONE.load(Ordering::Acquire) {
            logger::log_line("runtime", "il2cpp_init finished");
            return true;
        }
        // Fallback if the lookup was missed: Unity shows its window only after the runtime is up.
        if REAL_INIT.load(Ordering::Acquire).is_null() && unity_window_visible() {
            logger::log_line("runtime", "il2cpp_init not observed, continuing because the game window is visible");
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn unity_window_visible() -> bool {
    unsafe extern "system" fn check(hwnd: HWND, found: LPARAM) -> BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut name = [0u16; 32];
        let len = GetClassNameW(hwnd, &mut name) as usize;
        let hit = pid == GetCurrentProcessId()
            && IsWindowVisible(hwnd).as_bool()
            && String::from_utf16_lossy(&name[..len]) == "UnityWndClass";
        if hit {
            *(found.0 as *mut bool) = true;
        }
        BOOL::from(!hit)
    }
    let mut found = false;
    // Stopping the enumeration early is reported as an error; `found` is the result.
    unsafe {
        let _ = EnumWindows(Some(check), LPARAM(&raw mut found as isize));
    }
    found
}

/// Address-table slot of a function that the loaded 64-bit module `base` imports by name.
unsafe fn find_import(base: *const u8, wanted: &CStr) -> Option<*mut *mut c_void> {
    let u32_at = |rva: usize| base.add(rva).cast::<u32>().read_unaligned() as usize;
    let nt = u32_at(0x3C);
    let mut desc = u32_at(nt + 0x90); // optional header (nt + 0x18) + import directory entry (0x78)
    if desc == 0 {
        return None;
    }
    // IMAGE_IMPORT_DESCRIPTOR: 20 bytes, name table at +0, address table at +16, all-zero terminator.
    while u32_at(desc + 16) != 0 {
        let (names, addresses) = (u32_at(desc), u32_at(desc + 16));
        for i in 0.. {
            let entry = base.add(names + i * 8).cast::<u64>().read_unaligned();
            if names == 0 || entry == 0 {
                break;
            }
            let by_name = entry >> 63 == 0;
            if by_name && CStr::from_ptr(base.add(entry as usize + 2).cast()) == wanted {
                return Some(base.add(addresses + i * 8) as *mut *mut c_void);
            }
        }
        desc += 20;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::PCWSTR;

    #[test]
    fn finds_the_live_import_slot() {
        unsafe {
            let me = GetModuleHandleW(PCWSTR::null()).unwrap().0 as *const u8;
            let slot = find_import(me, c"GetProcAddress").expect("std imports GetProcAddress");
            assert!(!(*slot).is_null());
            assert!(find_import(me, c"NoSuchFunction").is_none());
        }
    }

    #[test]
    fn only_il2cpp_init_is_wrapped() {
        unsafe extern "system" fn next(_: *mut c_void, name: *const c_char) -> *mut c_void {
            if name as usize == 7 {
                return 7 as *mut c_void;
            }
            fake_init as *mut c_void
        }
        unsafe extern "C" fn fake_init(_: *const c_char) -> i32 {
            assert!(!INIT_DONE.load(Ordering::Acquire), "must not signal before init has finished");
            42
        }
        unsafe {
            NEXT_LOOKUP.store(next as *mut c_void, Ordering::Release);
            let m = std::ptr::null_mut();
            assert_eq!(lookup(m, 7 as *const c_char) as usize, 7);
            assert_eq!(lookup(m, c"other".as_ptr()), fake_init as *mut c_void);
            let init: Il2CppInitFn = std::mem::transmute(lookup(m, c"il2cpp_init".as_ptr()));
            assert!(!INIT_DONE.load(Ordering::Acquire));
            assert_eq!(init(std::ptr::null()), 42);
            assert!(INIT_DONE.load(Ordering::Acquire));
        }
    }
}

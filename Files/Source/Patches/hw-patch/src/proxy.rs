//! Portable x64 `version.dll` proxy export forwarders (ordinals @1..@17).
//! Loads the real `%SystemRoot%\System32\version.dll` dynamically via `GetSystemDirectoryW`
//! (zero hardcoded drive letters, zero recursion) and tail-jumps with `naked_asm!`.

use std::arch::naked_asm;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

macro_rules! define_proxy_exports {
    ($(($idx:expr, $export_name:ident, $c_name:literal, $sym_name:ident)),* $(,)?) => {
        static REAL_FUNCS: [AtomicPtr<c_void>; 17] = [
            $( { let _ = $idx; AtomicPtr::new(null_mut()) } ),*
        ];

        /// Resolve all 17 real `System32\version.dll` function pointers.
        /// Safe to call once during `DLL_PROCESS_ATTACH` (system32\version.dll is a Known/leaf DLL).
        pub unsafe fn init_real_version_dll() -> bool {
            let mut buf = [0u16; 260];
            let len = GetSystemDirectoryW(Some(&mut buf)) as usize;
            if len == 0 || len + 13 >= buf.len() {
                return false;
            }
            let suffix: Vec<u16> = "\\version.dll\0".encode_utf16().collect();
            buf[len..len + suffix.len()].copy_from_slice(&suffix);

            let Ok(hmod) = LoadLibraryW(PCWSTR(buf.as_ptr())) else {
                return false;
            };
            if hmod.is_invalid() {
                return false;
            }

            $(
                if let Some(fp) = GetProcAddress(hmod, PCSTR(concat!($c_name, "\0").as_ptr())) {
                    REAL_FUNCS[$idx].store(fp as *mut c_void, Ordering::Release);
                }
            )*
            true
        }

        $(
            #[unsafe(no_mangle)]
            #[unsafe(naked)]
            pub unsafe extern "system" fn $sym_name() {
                naked_asm!(
                    "lea rax, [rip + {table}]",
                    "mov rax, [rax + {offset}]",
                    "test rax, rax",
                    "jz 2f",
                    "jmp rax",
                    "2:",
                    "xor eax, eax",
                    "ret",
                    table = sym REAL_FUNCS,
                    offset = const ($idx * 8),
                );
            }
        )*
    };
}

define_proxy_exports!(
    (0, GetFileVersionInfoA, "GetFileVersionInfoA", hw_proxy_GetFileVersionInfoA),
    (1, GetFileVersionInfoByHandle, "GetFileVersionInfoByHandle", hw_proxy_GetFileVersionInfoByHandle),
    (2, GetFileVersionInfoExA, "GetFileVersionInfoExA", hw_proxy_GetFileVersionInfoExA),
    (3, GetFileVersionInfoExW, "GetFileVersionInfoExW", hw_proxy_GetFileVersionInfoExW),
    (4, GetFileVersionInfoSizeA, "GetFileVersionInfoSizeA", hw_proxy_GetFileVersionInfoSizeA),
    (5, GetFileVersionInfoSizeExA, "GetFileVersionInfoSizeExA", hw_proxy_GetFileVersionInfoSizeExA),
    (6, GetFileVersionInfoSizeExW, "GetFileVersionInfoSizeExW", hw_proxy_GetFileVersionInfoSizeExW),
    (7, GetFileVersionInfoSizeW, "GetFileVersionInfoSizeW", hw_proxy_GetFileVersionInfoSizeW),
    (8, GetFileVersionInfoW, "GetFileVersionInfoW", hw_proxy_GetFileVersionInfoW),
    (9, VerFindFileA, "VerFindFileA", hw_proxy_VerFindFileA),
    (10, VerFindFileW, "VerFindFileW", hw_proxy_VerFindFileW),
    (11, VerInstallFileA, "VerInstallFileA", hw_proxy_VerInstallFileA),
    (12, VerInstallFileW, "VerInstallFileW", hw_proxy_VerInstallFileW),
    (13, VerLanguageNameA, "VerLanguageNameA", hw_proxy_VerLanguageNameA),
    (14, VerLanguageNameW, "VerLanguageNameW", hw_proxy_VerLanguageNameW),
    (15, VerQueryValueA, "VerQueryValueA", hw_proxy_VerQueryValueA),
    (16, VerQueryValueW, "VerQueryValueW", hw_proxy_VerQueryValueW),
);

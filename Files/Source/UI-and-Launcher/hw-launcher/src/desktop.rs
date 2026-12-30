//! Native Windows pieces: message boxes, file dialogs, the window and the single-instance lock.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, ITaskbarList2, TaskbarList, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, FindWindowW, GetWindowRect, IsIconic, MessageBoxW, RegisterWindowMessageW,
    SendMessageTimeoutW, SetForegroundWindow, SetWindowPos, ASFW_ANY, IDYES, MB_ICONERROR, MB_ICONWARNING, MB_OK,
    MB_SETFOREGROUND, MB_YESNO, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOZORDER,
};

pub const WINDOW_TITLE: &str = "地平线行者 启动器";

fn window() -> Option<HWND> {
    // SAFETY: the string outlives the call.
    unsafe { FindWindowW(None, &HSTRING::from(WINDOW_TITLE)) }.ok().filter(|w| !w.is_invalid())
}

/// Brings the launcher that is already open for this save to the front, also when it is hidden in the tray. False when there
/// is none, or when it does not answer.
pub fn show_open_window(name: &str) -> bool {
    let title = HSTRING::from(WINDOW_TITLE);
    let mut window = HWND::default();
    // SAFETY: the strings and the answer outlive the calls; a window that closed in between makes them fail harmlessly.
    unsafe {
        let message = RegisterWindowMessageW(&HSTRING::from(name));
        // Only a program the player has just started may pass on the right to come to the front.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        while let Ok(next) = FindWindowExW(None, Some(window), None, &title) {
            window = next;
            let mut answer = 0;
            let (none, wait) = ((WPARAM(0), LPARAM(0)), 3000);
            SendMessageTimeoutW(window, message, none.0, none.1, SMTO_ABORTIFHUNG, wait, Some(&mut answer));
            if answer == 1 {
                return true;
            }
        }
    }
    false
}

pub fn bring_to_front(window: isize) {
    // SAFETY: a plain call; Windows may refuse it, then the taskbar button blinks.
    let _ = unsafe { SetForegroundWindow(HWND(window as _)) };
}

/// Releases the taskbar fullscreen state before minimizing or hiding, so the launcher does not compete with a fullscreen game swapchain.
pub fn clear_fullscreen_mark(window: isize) {
    let window = HWND(window as _);
    // SAFETY: plain COM call on the UI thread; failure is harmless.
    unsafe {
        if let Ok(taskbar) = CoCreateInstance::<_, ITaskbarList2>(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
            let _ = taskbar.HrInit();
            let _ = taskbar.MarkFullscreenWindow(window, false);
        }
    }
}

/// Lets the window fill its screen. It covers the taskbar, unless `with_taskbar`: Windows shows it again as soon as the
/// window leaves its place free, and one that hides by itself comes up when the last line of the screen is free.
pub fn fill_screen(window: isize, with_taskbar: bool) {
    let window = HWND(window as _);
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `info` has its size set, and it and `now` outlive the calls; the other calls take plain values.
    unsafe {
        if IsIconic(window).as_bool()
            || !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
        {
            return;
        }
        let (all, free) = (info.rcMonitor, info.rcWork);
        let wanted = RECT { bottom: if with_taskbar { free.bottom.min(all.bottom - 2) } else { all.bottom }, ..all };
        if let Ok(taskbar) = CoCreateInstance::<_, ITaskbarList2>(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
            let _ = taskbar.HrInit();
            let _ = taskbar.MarkFullscreenWindow(window, !with_taskbar);
        }
        let mut now = RECT::default();
        // This runs after every change of the size, so it must not cause one without need.
        if GetWindowRect(window, &mut now).is_err() || now != wanted {
            let (width, height) = (wanted.right - wanted.left, wanted.bottom - wanted.top);
            let _ = SetWindowPos(window, None, wanted.left, wanted.top, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

pub enum Pick<'a> {
    Folder,
    OpenSave,
    OpenMod,
    OpenModFolder,
    OpenHwmiRuntime,
    /// With the suggested name.
    StoreSave(&'a str),
}

/// Lets the player choose a file or folder. `None` when they close the dialog. Needs a thread of its own.
pub fn pick(what: Pick) -> windows::core::Result<Option<PathBuf>> {
    // SAFETY: COM is set up for this thread and released after the dialog is gone.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let picked = show_dialog(what);
        CoUninitialize();
        picked
    }
}

unsafe fn show_dialog(what: Pick) -> windows::core::Result<Option<PathBuf>> {
    let dialog: IFileDialog = match what {
        Pick::StoreSave(_) => CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?,
        _ => CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?,
    };
    let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
    let filter = [COMDLG_FILTERSPEC { pszName: w!("存档文件"), pszSpec: w!("*.db") }];
    match what {
        Pick::Folder => {
            options |= FOS_PICKFOLDERS;
            dialog.SetTitle(w!("选择游戏所在的文件夹"))?;
        }
        Pick::OpenSave => dialog.SetFileTypes(&filter)?,
        Pick::OpenMod => {
            dialog.SetTitle(w!("选择 Mod 或 HWMI 压缩包"))?;
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("Mod 压缩包 (*.zip;*.7z;*.rar)"),
                pszSpec: w!("*.zip;*.7z;*.rar"),
            }])?;
        }
        Pick::OpenModFolder => {
            options |= FOS_PICKFOLDERS;
            dialog.SetTitle(w!("选择已解压的 Mod 或 HWMI 文件夹"))?;
        }
        Pick::OpenHwmiRuntime => {
            dialog.SetTitle(w!("选择 HWMI 换装工具压缩包（.zip / .7z / .rar）"))?;
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("HWMI 工具压缩包 (*.zip;*.7z;*.rar)"),
                pszSpec: w!("*.zip;*.7z;*.rar"),
            }])?;
        }
        Pick::StoreSave(name) => {
            dialog.SetFileTypes(&filter)?;
            dialog.SetDefaultExtension(w!("db"))?;
            dialog.SetFileName(&HSTRING::from(name))?;
        }
    }
    dialog.SetOptions(options)?;
    if dialog.Show(window()).is_err() {
        return Ok(None);
    }
    let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let text = path.to_hstring();
    CoTaskMemFree(Some(path.0 as *const _));
    Ok(Some(PathBuf::from(text.to_os_string())))
}

/// Opens the folder of a file with the file selected, or a folder itself.
pub fn show_in_explorer(path: &Path) -> std::io::Result<()> {
    let mut explorer = Command::new("explorer.exe");
    if path.is_file() {
        explorer.arg("/select,");
    }
    explorer.arg(path).spawn().map(|_| ())
}

/// Opens an address with the program Windows has for it: a page in the browser, a `steam:` one in Steam.
pub fn open_address(url: &str) -> std::io::Result<()> {
    Command::new("rundll32.exe").arg("url.dll,FileProtocolHandler").arg(url).spawn().map(|_| ())
}

pub fn show_info(text: &str) {
    // SAFETY: both strings outlive the call.
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("Horizon Walker PS"), MB_OK | MB_SETFOREGROUND);
    }
}

pub fn show_error(text: &str) {
    // SAFETY: both strings outlive the call.
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("Horizon Walker PS"), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

pub fn ask_yes_no(text: &str) -> bool {
    let style = MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND;
    // SAFETY: both strings outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Horizon Walker PS"), style) == IDYES }
}

/// Held for the life of the process; Windows releases it even after a crash.
pub struct SaveLock(HANDLE);

/// The same for every launcher that uses this save, and for no other.
pub fn instance_name(db_path: &Path) -> String {
    let full = std::path::absolute(db_path).unwrap_or_else(|_| db_path.to_path_buf());
    let mut h = DefaultHasher::new();
    full.to_string_lossy().to_lowercase().hash(&mut h);
    format!("HorizonWalkerPS_{:016x}", h.finish())
}

impl SaveLock {
    /// `None` when another launcher already uses this save.
    pub fn acquire(db_path: &Path) -> windows::core::Result<Option<Self>> {
        let name = HSTRING::from(format!("Local\\{}", instance_name(db_path)));
        // SAFETY: `name` outlives the call and the handle is owned by the returned value.
        unsafe {
            let handle = CreateMutexW(None, false, &name)?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle)?;
                return Ok(None);
            }
            Ok(Some(Self(handle)))
        }
    }
}

impl Drop for SaveLock {
    fn drop(&mut self) {
        // SAFETY: we own this handle.
        unsafe { CloseHandle(self.0).ok() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e06_one_launcher_per_save() {
        let p = std::env::temp_dir().join(format!("lock_{}.db", std::process::id()));
        let first = SaveLock::acquire(&p).unwrap();
        assert!(first.is_some());
        assert!(SaveLock::acquire(&p).unwrap().is_none());
        assert!(SaveLock::acquire(&p.with_extension("other")).unwrap().is_some());
        drop(first);
        assert!(SaveLock::acquire(&p).unwrap().is_some());
    }
}

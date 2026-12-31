//! The icon beside the clock while the launcher is hidden, and the messages of Windows that `tao` does not pass on.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    DefSubclassProc, SetWindowSubclass, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP,
    NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICONDATAW,
    NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetSystemMetrics, LoadImageW, RegisterWindowMessageW,
    SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenuEx, HICON, IMAGE_ICON, LR_SHARED, MF_STRING, SM_CXSMICON,
    SM_CYSMICON, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CONTEXTMENU, WM_DISPLAYCHANGE,
};

use std::cell::Cell;

use crate::desktop::WINDOW_TITLE;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wish {
    Open,
    Exit,
    /// The screen has another size now.
    Fill,
}

const FROM_ICON: u32 = WM_APP + 77;
const OPEN: usize = 1;
const EXIT: usize = 2;

struct Hook {
    window: HWND,
    tell: Box<dyn Fn(Wish)>,
    is_shown: Cell<bool>,
    /// Without it nobody would hear a click on the icon.
    is_ready: Cell<bool>,
    /// Sent to every window when the taskbar starts again after a crash; all icons are gone then.
    taskbar_is_new: u32,
    second_start: u32,
}

/// Belongs to the thread of the window.
pub struct Tray(&'static Hook);

impl Tray {
    /// `name` is the message a second start sends, see `desktop::show_open_window`. The hook stays as long as the program.
    pub fn new(window: isize, name: &str, tell: impl Fn(Wish) + 'static) -> Self {
        // SAFETY: the strings outlive the calls, and the hook is never freed.
        unsafe {
            let hook: &'static Hook = Box::leak(Box::new(Hook {
                window: HWND(window as _),
                tell: Box::new(tell),
                is_shown: Cell::new(false),
                is_ready: Cell::new(false),
                taskbar_is_new: RegisterWindowMessageW(w!("TaskbarCreated")),
                second_start: RegisterWindowMessageW(&HSTRING::from(name)),
            }));
            hook.is_ready
                .set(SetWindowSubclass(hook.window, Some(on_message), 1, (&raw const *hook) as usize).as_bool());
            if !hook.is_ready.get() {
                tracing::warn!("the messages of the window cannot be read: {}", windows::core::Error::from_thread());
            }
            Self(hook)
        }
    }

    /// False when Windows does not take the icon; the window must not be hidden then.
    pub fn show(&self, with_hint: bool) -> bool {
        let is_shown = self.0.is_ready.get() && self.0.add();
        self.0.is_shown.set(is_shown);
        if is_shown && with_hint {
            let mut data = self.0.data();
            data.uFlags |= NIF_INFO;
            data.dwInfoFlags = NIIF_INFO;
            if crate::desktop::is_english() {
                put(&mut data.szInfoTitle, "Launcher is still running");
                put(&mut data.szInfo, "Click this icon to reopen, or right-click to exit.");
            } else {
                put(&mut data.szInfoTitle, "启动器还在运行");
                put(&mut data.szInfo, "点这个图标可以重新打开，右键可以退出。");
            }
            // SAFETY: `data` has its size set and outlives the call.
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }
        is_shown
    }

    pub fn hide(&self) {
        if self.0.is_shown.replace(false) {
            // SAFETY: as above.
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.0.data()) };
        }
    }
}

/// Copies a text into a field of fixed size, with the zero at its end.
fn put(field: &mut [u16], text: &str) {
    let room = field.len() - 1;
    for (to, from) in field.iter_mut().zip(text.encode_utf16().take(room).chain([0])) {
        *to = from;
    }
}

impl Hook {
    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: FROM_ICON,
            ..Default::default()
        };
        put(&mut data.szTip, WINDOW_TITLE);
        // SAFETY: plain values; the first icon of the exe is shared and never freed.
        let icon = unsafe {
            let (width, height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
            GetModuleHandleW(None)
                .and_then(|exe| LoadImageW(Some(exe.into()), PCWSTR(1 as _), IMAGE_ICON, width, height, LR_SHARED))
        };
        if let Ok(icon) = icon {
            data.hIcon = HICON(icon.0);
            data.uFlags |= NIF_ICON;
        }
        data
    }

    fn add(&self) -> bool {
        let mut data = self.data();
        // SAFETY: `data` has its size set and outlives the calls.
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                return false;
            }
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            if Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool() {
                return true;
            }
            // Its clicks would come in another form, so better none than one that does nothing.
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            false
        }
    }

    fn menu(&self, at: POINT) -> Option<Wish> {
        // SAFETY: the menu is ours and destroyed at the end; the window belongs to this thread.
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let en = crate::desktop::is_english();
            let _ = AppendMenuW(menu, MF_STRING, OPEN, if en { w!("Open Launcher") } else { w!("打开启动器") });
            let _ = AppendMenuW(menu, MF_STRING, EXIT, if en { w!("Exit") } else { w!("退出") });
            let _ = SetMenuDefaultItem(menu, OPEN as u32, 0);
            // Otherwise the menu stays open when the player clicks elsewhere.
            let _ = SetForegroundWindow(self.window);
            let style = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            let chosen = TrackPopupMenuEx(menu, style.0, at.x, at.y, self.window, None);
            let _ = DestroyMenu(menu);
            match chosen.0 as usize {
                OPEN => Some(Wish::Open),
                EXIT => Some(Wish::Exit),
                _ => None,
            }
        }
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    hook: usize,
) -> LRESULT {
    // SAFETY: `Tray::new` gave the address of a hook that is never freed.
    let hook = unsafe { &*(hook as *const Hook) };
    match message {
        FROM_ICON => {
            let wish = match lparam.0 as u32 & 0xffff {
                NIN_SELECT | NIN_BALLOONUSERCLICK => Some(Wish::Open),
                WM_CONTEXTMENU => {
                    // Both are signed: a screen on the left has negative places.
                    let at = |shift: u32| i32::from((wparam.0 >> shift) as u16 as i16);
                    hook.menu(POINT { x: at(0), y: at(16) })
                }
                _ => None,
            };
            if let Some(wish) = wish {
                (hook.tell)(wish);
            }
            return LRESULT(0);
        }
        // A second start asks whether this is the launcher of its save.
        m if m == hook.second_start && m != 0 => {
            (hook.tell)(Wish::Open);
            return LRESULT(1);
        }
        m if m == hook.taskbar_is_new && m != 0 && hook.is_shown.get() && !hook.add() => {
            hook.is_shown.set(false);
            (hook.tell)(Wish::Open);
        }
        WM_DISPLAYCHANGE => (hook.tell)(Wish::Fill),
        _ => {}
    }
    // SAFETY: passes on what Windows gave us.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::put;

    #[test]
    fn texts_are_cut_to_the_field() {
        let mut field = [7u16; 4];
        put(&mut field, "启动器还在");
        assert_eq!(String::from_utf16(&field).unwrap(), "启动器\0");
        put(&mut field, "a");
        assert_eq!(field[..2], [97, 0]);
    }
}

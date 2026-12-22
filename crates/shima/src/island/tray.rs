//! The notification-area icon (Windows side of [`crate::tray`]): `Shell_NotifyIconW` with
//! `NOTIFYICON_VERSION_4`, named by a GUID derived from this exe's path, owned by a hidden
//! top-level window of its own. The island stays NOACTIVATE: the only foreground Shima ever takes
//! is this owner's, while the menu is open after the user's click (Windows closes a popup menu on
//! an outside click only when its owner is the foreground window). Nothing here runs while idle:
//! Explorer draws the icon and messages come only on interaction or when Explorer restarts.

use super::render::{pcwstr, wide};
use crate::model::SystemEvent;
use crate::tray::{Item, TrayCmd, tooltip};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{LIM_SMALL, LoadIconMetric};
use windows::Win32::UI::Shell::{
    NIF_GUID, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETFOCUS, NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, PCWSTR, Result, w};

/// The icon's callback message (`LOWORD(lParam)` = the event, `wParam` = the anchor point).
pub const WM_APP_TRAY: u32 = WM_APP + 9;
/// Keyboard activation of the icon (Enter / Space), as `NIN_SELECT` is a click.
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
/// Icon resources in the exe (build.rs): the island, and the island with the crit dot.
const ICON: u16 = 1;
const ICON_ALERT: u16 = 2;

/// `RegisterWindowMessageW("TaskbarCreated")`: Explorer (re)started, every icon must be added again.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub fn taskbar_created() -> u32 {
    TASKBAR_CREATED.load(Ordering::Relaxed)
}

pub struct Tray {
    hinst: HINSTANCE,
    owner: HWND,
    guid: GUID,
    /// [`ICON`] and [`ICON_ALERT`] at the current small-icon size.
    icons: [HICON; 2],
    added: bool,
    adds: u64,
    /// What the icon shows: (crit dot, user-hidden island); the tooltip follows from it.
    look: Cell<(bool, bool)>,
}

impl Tray {
    /// Create the hidden owner window and load the icons; [`Tray::add`] shows it.
    pub fn new(hinst: HINSTANCE, exe: &std::path::Path) -> Result<Tray> {
        unsafe {
            TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
            let class = w!("Shima.TrayOwner");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(owner_proc),
                hInstance: hinst,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            // A real top-level window (Explorer broadcasts TaskbarCreated to those; a message-only
            // window can't be the foreground the menu needs), never shown; a tool window so the
            // menu's moment in front leaves no trace in Alt+Tab.
            let owner = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("Shima"), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst), None)?;
            let guid = GUID::from_u128(crate::tray::guid(exe));
            let icons = load_icons(hinst);
            if icons.iter().any(|i| i.is_invalid()) {
                destroy(icons);
                let _ = DestroyWindow(owner);
                return Err(windows::core::Error::new(windows::Win32::Foundation::E_FAIL, "icon resources missing"));
            }
            Ok(Tray { hinst, owner, guid, icons, added: false, adds: 0, look: Cell::new((false, false)) })
        }
    }

    pub fn owner(&self) -> HWND {
        self.owner
    }

    pub fn added(&self) -> bool {
        self.added
    }

    pub fn adds(&self) -> u64 {
        self.adds
    }

    pub fn guid(&self) -> String {
        format!("{:?}", self.guid)
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.owner, uFlags: NIF_GUID, guidItem: self.guid, ..Default::default() }
    }

    /// The icon and tooltip for the current look.
    fn full(&self) -> NOTIFYICONDATAW {
        let (dot, hidden) = self.look.get();
        let mut d = self.data();
        d.uFlags |= NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_APP_TRAY;
        d.hIcon = self.icons[dot as usize];
        let tip: Vec<u16> = tooltip(crate::strings::lang(), dot, hidden).encode_utf16().take(d.szTip.len() - 1).collect();
        d.szTip[..tip.len()].copy_from_slice(&tip);
        d
    }

    /// Add the icon (at start, and again after Explorer restarts). Version 4 is set on every add:
    /// Windows keeps it neither across adds nor sessions.
    pub fn add(&mut self) -> bool {
        let d = self.full();
        unsafe {
            let mut ok = Shell_NotifyIconW(NIM_ADD, &d).as_bool();
            if !ok {
                // Explorer still lists this GUID (a run that ended without removing it).
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
                ok = Shell_NotifyIconW(NIM_ADD, &d).as_bool();
            }
            if ok {
                let mut v = self.data();
                v.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &v);
                self.adds += 1;
            }
            self.added = ok;
        }
        self.added
    }

    /// Show the crit dot / say the island is hidden; Explorer is told only on a change.
    pub fn set_look(&self, dot: bool, user_hidden: bool) {
        if self.look.replace((dot, user_hidden)) != (dot, user_hidden) && self.added {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &self.full());
            }
        }
    }

    pub fn dot(&self) -> bool {
        self.look.get().0
    }

    /// The small-icon size follows the DPI: load both again at the new one.
    pub fn reload_icons(&mut self) {
        let old = std::mem::replace(&mut self.icons, load_icons(self.hinst));
        destroy(old);
        if self.added {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &self.full());
            }
        }
    }

    /// Back to the notification area after a menu was dismissed (keyboard users continue there).
    fn give_focus(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_SETFOCUS, &self.data());
        }
    }
}

impl Drop for Tray {
    /// No ghost icon after the island ends.
    fn drop(&mut self) {
        unsafe {
            if self.added {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            }
            let _ = DestroyWindow(self.owner);
        }
        destroy(self.icons);
    }
}

fn load_icons(hinst: HINSTANCE) -> [HICON; 2] {
    let load = |id: u16| unsafe { LoadIconMetric(Some(hinst), PCWSTR(id as usize as *const u16), LIM_SMALL).unwrap_or_default() };
    [load(ICON), load(ICON_ALERT)]
}

fn destroy(icons: [HICON; 2]) {
    for i in icons.into_iter().filter(|i| !i.is_invalid()) {
        unsafe {
            let _ = DestroyIcon(i);
        }
    }
}

/// The menu at `(x, y)`, owned by `owner`, and what the user picked. The app is not borrowed
/// while it is open (its modal loop keeps dispatching the island's messages).
fn menu(owner: HWND, x: i32, y: i32, items: &[Option<Item>]) -> Option<TrayCmd> {
    unsafe {
        let m = CreatePopupMenu().ok()?;
        for it in items {
            let _ = match it {
                Some(i) => {
                    let label = wide(&i.label);
                    let mut flags = MF_STRING;
                    if i.checked {
                        flags |= MF_CHECKED;
                    }
                    if !i.enabled {
                        flags |= MF_GRAYED;
                    }
                    AppendMenuW(m, flags, i.cmd.id() as usize, pcwstr(&label))
                }
                None => AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null()),
            };
        }
        let _ = SetMenuDefaultItem(m, TrayCmd::Settings.id(), 0);
        let _ = SetForegroundWindow(owner);
        let id = TrackPopupMenuEx(m, (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0, x, y, owner, None).0 as u32;
        // The documented companion of a foreground popup menu: a benign message so the next
        // click on the icon opens it again.
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(m);
        TrayCmd::from_id(id)
    }
}

/// Signed 16-bit halves of a packed point.
fn point(v: usize) -> (i32, i32) {
    ((v & 0xFFFF) as i16 as i32, ((v >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn owner_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APP_TRAY => {
            match (lp.0 & 0xFFFF) as u32 {
                WM_CONTEXTMENU => {
                    let (x, y) = point(wp.0);
                    let Some(items) = super::with_app(|a| a.tray_menu()) else { return LRESULT(0) };
                    match menu(hwnd, x, y, &items) {
                        Some(c) => {
                            super::with_app(|a| a.tray_command(c));
                        }
                        None => {
                            super::with_app(|a| a.tray.as_ref().map(Tray::give_focus));
                        }
                    }
                }
                NIN_SELECT | NIN_KEYSELECT => {
                    super::with_app(|a| a.tray_command(TrayCmd::Settings));
                }
                _ => {}
            }
            LRESULT(0)
        }
        m if m != 0 && m == taskbar_created() => {
            super::with_app(|a| a.system_event(SystemEvent::TaskbarCreated));
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

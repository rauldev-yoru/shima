//! Windows side of hiding over full screen ([`crate::fullscreen`] decides): what wakes the island
//! and what it reads. Event-driven only, so a PC at rest costs nothing:
//!
//! * Out-of-context WinEvent hooks (delivered through the UI thread's message loop):
//!   `EVENT_SYSTEM_FOREGROUND` and `EVENT_SYSTEM_MINIMIZESTART..END` for every process (a game
//!   left with Alt+Tab minimises a moment after another window came forward), and
//!   `EVENT_OBJECT_LOCATIONCHANGE` only for the foreground window's thread, re-scoped on every
//!   foreground change, at the end of every drag (`EVENT_SYSTEM_MOVESIZEEND`) and at every
//!   verdict (monitor changes, ABN, resume) and filtered to
//!   that window itself (a system-wide one fires for every caret and moving window). It is not
//!   set at all while the foreground window is a shell window or on another monitor: those can't
//!   cover the island, and the thread hook costs ~50 calls/s while the user types. Hook layout
//!   from PixelPerch (MIT, see THIRD-PARTY-NOTICES.md).
//! * The shell's `ABN_FULLSCREENAPP` (the island registers as an appbar that reserves no space)
//!   as one more trigger, never as the decision: it doesn't say which monitor.
//!
//! Each trigger posts [`WM_APP_FS`]; the island debounces and then calls [`read`].

use crate::fullscreen::{Facts, Rect, SHELL_CLASSES, Verdict, Window, decide};
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{ABM_NEW, ABM_REMOVE, APPBARDATA, QUNS_RUNNING_D3D_FULL_SCREEN, SHAppBarMessage, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::*;

/// A trigger: `wParam` = 1 when the foreground window changed (re-scope the location hook).
pub const WM_APP_FS: u32 = WM_APP + 5;
/// The appbar callback message: `wParam` = `ABN_*`.
pub const WM_APP_APPBAR: u32 = WM_APP + 6;

/// The island's window, for the hook callback (hooks carry no context).
static TARGET: AtomicIsize = AtomicIsize::new(0);
/// Every hook callback, filtered out or not: what the hooks cost the island (the pipe's
/// `fs_hook_calls`; the location hook also fires for the foreground thread's carets and child
/// windows).
pub static HOOK_CALLS: AtomicU64 = AtomicU64::new(0);

fn post(foreground: bool) {
    let h = TARGET.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_APP_FS, WPARAM(foreground as usize), LPARAM(0));
        }
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    match event {
        // A drag may have taken the foreground window to or from the island's monitor.
        EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_MOVESIZEEND => post(true),
        EVENT_SYSTEM_MINIMIZESTART | EVENT_SYSTEM_MINIMIZEEND => post(false),
        // Only the foreground window itself moving or resizing (F11, a game going full screen).
        _ if id_object == OBJID_WINDOW.0 && id_child == CHILDID_SELF as i32 && hwnd == unsafe { GetForegroundWindow() } => post(false),
        _ => {}
    }
}

/// The hooks and the appbar registration; dropped (unhooked, removed) with the island.
pub struct Watch {
    hwnd: HWND,
    global: Vec<HWINEVENTHOOK>,
    /// The location hook and the window's (process, thread) it watches: a thread id alone may be
    /// reused by another process.
    location: Option<(HWINEVENTHOOK, u32, u32)>,
    location_failed: bool,
    appbar: bool,
}

const FLAGS: u32 = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;

impl Watch {
    pub fn start(hwnd: HWND) -> Watch {
        TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
        let hook = |from, to| unsafe { SetWinEventHook(from, to, None, Some(on_event), 0, 0, FLAGS) };
        let global = [
            hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            hook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            hook(EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
        ];
        let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, uCallbackMessage: WM_APP_APPBAR, ..Default::default() };
        let appbar = unsafe { SHAppBarMessage(ABM_NEW, &mut abd) } != 0;
        let mut w = Watch { hwnd, global: global.into_iter().filter(|h| !h.is_invalid()).collect(), location: None, location_failed: false, appbar };
        w.rehook();
        w
    }

    /// Whether every hook is in place (logged once at start when not).
    pub fn complete(&self) -> bool {
        self.global.len() == 3 && !self.location_failed && self.appbar
    }

    /// The location hook is set now (the pipe's `fs_location_hook`).
    pub fn location_hooked(&self) -> bool {
        self.location.is_some()
    }

    /// Scope the location hook to the foreground window's thread (its window's moves and resizes
    /// are reported on it), or drop it while that window can't cover the island's monitor.
    pub fn rehook(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        let mut pid = 0u32;
        let thread = unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
        let wanted = thread != 0 && pid != std::process::id() && could_cover(fg);
        if wanted && self.location.is_some_and(|(_, p, t)| (p, t) == (pid, thread)) {
            return;
        }
        if let Some((h, _, _)) = self.location.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        if !wanted {
            return;
        }
        let h = unsafe { SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(on_event), pid, thread, FLAGS) };
        self.location_failed = h.is_invalid();
        if !h.is_invalid() {
            self.location = Some((h, pid, thread));
        }
    }
}

/// `w` (its root) is on the island's monitor and not one of the shell's own windows.
fn could_cover(w: HWND) -> bool {
    let root = unsafe { GetAncestor(w, GA_ROOT) };
    if root.is_invalid() || unsafe { MonitorFromWindow(root, MONITOR_DEFAULTTONEAREST) } != super::island_monitor().handle {
        return false;
    }
    let mut class = [0u16; 256];
    let n = unsafe { GetClassNameW(root, &mut class) }.max(0) as usize;
    !SHELL_CLASSES.contains(&String::from_utf16_lossy(&class[..n]).as_str())
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            for h in self.global.drain(..).chain(self.location.take().map(|(h, _, _)| h)) {
                let _ = UnhookWinEvent(h);
            }
            if self.appbar {
                let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: self.hwnd, ..Default::default() };
                SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
        }
        TARGET.store(0, Ordering::Relaxed);
    }
}

fn rect(r: RECT) -> Rect {
    Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

/// Read the foreground window (or `target`, the dev pipe's stand-in) and decide. `hidden`: the
/// island is hidden for full screen now; `settled`: the last look after a trigger.
pub fn read(target: Option<HWND>, hidden: bool, settled: bool) -> Verdict {
    let m = super::island_monitor();
    let (monitor, monitor_rect) = (m.handle, rect(m.rect));
    let d3d_full_screen = unsafe { SHQueryUserNotificationState() } == Ok(QUNS_RUNNING_D3D_FULL_SCREEN);
    let fg = target.unwrap_or_else(|| unsafe { GetForegroundWindow() });
    let root = unsafe { GetAncestor(fg, GA_ROOT) };
    let mut class = [0u16; 256];
    let foreground = (!root.is_invalid()).then(|| unsafe {
        let n = GetClassNameW(root, &mut class).max(0) as usize;
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, Some(&mut pid));
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(root, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
        let mut r = RECT::default();
        let _ = GetWindowRect(root, &mut r);
        let style = GetWindowLongW(root, GWL_STYLE) as u32;
        let ex = GetWindowLongW(root, GWL_EXSTYLE) as u32;
        (
            n,
            pid,
            cloaked != 0,
            rect(r),
            IsZoomed(root).as_bool(),
            style & (WS_CAPTION.0 | WS_THICKFRAME.0) != 0,
            ex & WS_EX_TOPMOST.0 != 0,
            MonitorFromWindow(root, MONITOR_DEFAULTTONEAREST) == monitor,
        )
    });
    let name = foreground.map(|f| String::from_utf16_lossy(&class[..f.0])).unwrap_or_default();
    let window = foreground.map(|(_, pid, cloaked, r, zoomed, framed, topmost, on_island_monitor)| Window {
        class: &name,
        ours: pid == std::process::id(),
        cloaked,
        on_island_monitor,
        rect: r,
        zoomed,
        framed,
        topmost,
    });
    decide(&Facts { foreground: window, monitor: monitor_rect, d3d_full_screen, hidden, settled })
}

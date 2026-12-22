//! `shima-fs-fixture.exe`: test windows for Shima's full-screen checks on a real PC (dev only,
//! never shipped). Every window is ours, nearly invisible (layered, alpha 1), click-through,
//! a tool window (no taskbar button) and placed at the BOTTOM of the z-order without activation,
//! so it covers nothing of the user's: only its geometry, class and style matter to the island,
//! which judges it through the dev pipe's `sim foreground <hwnd>`. Scripted line by line on stdin:
//!
//! `show cover` (borderless, the primary monitor whole), `show cover-other` (the same on another
//! monitor; `ERR` when there is only one), `show maximized` (framed, maximized flag, the work
//! area plus the frame, like Windows maximizes), `show maximized-cover` (the same over the whole
//! monitor: an auto-hidden taskbar), `show cloaked` (`cover`, cloaked by DWM), `hide`,
//! `blink` (minimise and restore without activation: real EVENT_SYSTEM_MINIMIZE* for the island's
//! hooks), `foreground` (ask Windows for the foreground for the current window: granted only when
//! the user's foreground lock allows it), `restore` (give it back to the window that had it),
//! `quit`. stdout: `READY pid=<pid> monitors=<n>`, then `OK <command> [hwnd=<n>] ...` or
//! `ERR <command> <why>` per line. Quits (giving the foreground back) when stdin closes or after
//! 3 minutes, whatever the script does.

#[cfg(not(windows))]
fn main() {
    eprintln!("shima-fs-fixture makes Windows test windows: Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(windows)]
mod win {
    use std::io::{BufRead, Write};
    use std::sync::mpsc;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, w};

    const WM_APP_LINE: u32 = WM_APP + 1;
    const LIFETIME_TIMER: usize = 1;
    const LIFETIME_MS: u32 = 180_000;
    /// `MONITORINFOF_PRIMARY`.
    const PRIMARY: u32 = 1;

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    fn say(line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    /// (rcMonitor, rcWork, primary) of every monitor.
    fn monitors() -> Vec<(RECT, RECT, bool)> {
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe {
                if GetMonitorInfoW(m, &mut mi).as_bool() {
                    (*(lp.0 as *mut Vec<(RECT, RECT, bool)>)).push((mi.rcMonitor, mi.rcWork, mi.dwFlags & PRIMARY != 0));
                }
            }
            BOOL(1)
        }
        let mut v: Vec<(RECT, RECT, bool)> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
        }
        v
    }

    /// Grow `r` by the sizing frame of a captioned window, as Windows places a maximized one (its
    /// caption stays inside: the top overhangs by the border only, like the sides).
    fn with_frame(r: RECT) -> RECT {
        let mut f = RECT::default();
        unsafe {
            let _ = AdjustWindowRectEx(&mut f, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0));
        }
        RECT { left: r.left + f.left, top: r.top + f.left, right: r.right + f.right, bottom: r.bottom + f.bottom }
    }

    struct Fixture {
        window: Option<HWND>,
        /// The foreground window before `foreground` took it, to give it back.
        prev: Option<HWND>,
    }

    impl Fixture {
        fn show(&mut self, mode: &str) -> Result<String, String> {
            self.hide();
            let mons = monitors();
            let primary = mons.iter().find(|m| m.2).copied().ok_or("no primary monitor")?;
            let (rect, style, cloak) = match mode {
                "cover" => (primary.0, WS_POPUP, false),
                "cloaked" => (primary.0, WS_POPUP, true),
                "cover-other" => (mons.iter().find(|m| !m.2).ok_or("one monitor only")?.0, WS_POPUP, false),
                "maximized" => (with_frame(primary.1), WS_OVERLAPPEDWINDOW | WS_MAXIMIZE, false),
                "maximized-cover" => (with_frame(primary.0), WS_OVERLAPPEDWINDOW | WS_MAXIMIZE, false),
                _ => return Err("unknown mode".into()),
            };
            let (x, y, cx, cy) = (rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top);
            unsafe {
                let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
                let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW;
                let h = CreateWindowExW(ex, w!("ShimaFsFixture"), w!("Shima full-screen fixture"), style, x, y, cx, cy, None, None, Some(instance), None)
                    .map_err(|e| e.to_string())?;
                // Alpha 1 of 255: composed by DWM (neither cloaked nor hidden), yet invisible.
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 1, LWA_ALPHA);
                if cloak {
                    let on = BOOL(1);
                    DwmSetWindowAttribute(h, DWMWA_CLOAK, &on as *const _ as *const _, 4).map_err(|e| e.to_string())?;
                }
                // At the bottom, never activated: the user's windows stay above it.
                SetWindowPos(h, Some(HWND_BOTTOM), x, y, cx, cy, SWP_NOACTIVATE | SWP_SHOWWINDOW).map_err(|e| e.to_string())?;
                self.window = Some(h);
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                Ok(format!("hwnd={} rect={},{},{},{} zoomed={}", h.0 as usize, r.left, r.top, r.right, r.bottom, IsZoomed(h).as_bool()))
            }
        }

        fn hide(&mut self) {
            self.restore();
            if let Some(h) = self.window.take() {
                unsafe {
                    let _ = DestroyWindow(h);
                }
            }
        }

        fn blink(&self) -> Result<String, String> {
            let h = self.window.ok_or("no window")?;
            unsafe {
                let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(h, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
            Ok(String::new())
        }

        /// Windows grants it only when the user's foreground lock allows it (idle long enough,
        /// or no foreground window): asked once, never forced, never with input.
        fn foreground(&mut self) -> Result<String, String> {
            let h = self.window.ok_or("no window")?;
            unsafe {
                let prev = GetForegroundWindow();
                let _ = SetForegroundWindow(h);
                let got = GetForegroundWindow() == h;
                if got {
                    self.prev = Some(prev).filter(|p| !p.is_invalid());
                }
                Ok(format!("got={got}"))
            }
        }

        fn restore(&mut self) -> bool {
            match self.prev.take() {
                Some(p) => unsafe { SetForegroundWindow(p).as_bool() },
                None => false,
            }
        }
    }

    pub fn run() -> i32 {
        unsafe {
            // Physical pixels, like the island: the rects must match the monitor exactly.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let Ok(instance) = GetModuleHandleW(None) else { return 1 };
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance.into(), lpszClassName: w!("ShimaFsFixture"), ..Default::default() });
            let Ok(inbox) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("ShimaFsFixture"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) else {
                return 1;
            };
            SetTimer(Some(inbox), LIFETIME_TIMER, LIFETIME_MS, None);
            let (tx, rx) = mpsc::channel::<String>();
            let hw = inbox.0 as isize;
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines() {
                    let Ok(line) = line else { break };
                    // PowerShell's redirected stdin starts with a UTF-8 BOM.
                    if tx.send(line.trim_start_matches('\u{feff}').trim().to_owned()).is_err() {
                        break;
                    }
                    let _ = PostMessageW(Some(HWND(hw as *mut _)), WM_APP_LINE, WPARAM(0), LPARAM(0));
                }
                // stdin closed (the test is gone): quit too.
                let _ = tx.send("quit".into());
                let _ = PostMessageW(Some(HWND(hw as *mut _)), WM_APP_LINE, WPARAM(0), LPARAM(0));
            });
            say(&format!("READY pid={} monitors={}", std::process::id(), monitors().len()));
            let mut f = Fixture { window: None, prev: None };
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let lines: Vec<String> = match msg.message {
                    WM_APP_LINE => rx.try_iter().collect(),
                    WM_TIMER if msg.hwnd == inbox => vec!["quit".into()],
                    _ => {
                        DispatchMessageW(&msg);
                        continue;
                    }
                };
                for line in lines {
                    let (verb, arg) = line.split_once(' ').unwrap_or((&line, ""));
                    let r = match verb {
                        "quit" => {
                            f.hide();
                            say("OK quit");
                            return 0;
                        }
                        "show" => f.show(arg),
                        "hide" => {
                            f.hide();
                            Ok(String::new())
                        }
                        "blink" => f.blink(),
                        "foreground" => f.foreground(),
                        "restore" => Ok(format!("back={}", f.restore())),
                        _ => Err("unknown command".into()),
                    };
                    match r {
                        Ok(s) => say(format!("OK {line} {s}").trim_end()),
                        Err(e) => say(&format!("ERR {line} {e}")),
                    }
                }
            }
            0
        }
    }
}

//! Start-up: one window per data folder (a later launch hands its `--open` over), and should
//! the window be shown without activating it?
//!
//! Test launches on the user's PC (`tools/pc.py launch`) must never take the foreground away
//! from what the user is doing. The launcher asks for that in the standard Win32 way: it starts
//! the process with `STARTUPINFO.wShowWindow = SW_SHOWNOACTIVATE` (WMI
//! `Win32_ProcessStartup.ShowWindow`). winit ignores that value (it calls `ShowWindow(SW_SHOW)`
//! and, when allowed by the foreground lock, the window becomes active), so the app reads it
//! itself and builds the viewport with `with_active(false)`. Explorer, Start menu and shortcuts
//! launch with `SW_SHOWNORMAL`, so real users still get a focused window.
//!
//! `WNL_NO_ACTIVATE=1` forces no-activate (for launchers that cannot set the show flag),
//! `WNL_NO_ACTIVATE=0` forces a normal activating start.

use eframe::egui;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock};

/// Env var override, see module docs.
pub const ENV: &str = "WNL_NO_ACTIVATE";

/// `SW_SHOWMINNOACTIVE`, `SW_SHOWNA`, `SW_SHOWNOACTIVATE` (winuser.h).
const NO_ACTIVATE_SHOW_CMDS: [u16; 3] = [7, 8, 4];

/// Pure decision, unit-tested on Linux.
/// `env`: value of [`ENV`]; `startup_show`: `wShowWindow` when `STARTF_USESHOWWINDOW` is set.
pub fn decide(env: Option<&str>, startup_show: Option<u16>) -> bool {
    match env.map(str::trim) {
        Some("1") | Some("true") | Some("yes") => true,
        Some("0") | Some("false") | Some("no") => false,
        _ => startup_show.is_some_and(|s| NO_ACTIVATE_SHOW_CMDS.contains(&s)),
    }
}

/// True when this process was asked to start without taking the foreground.
pub fn no_activate() -> bool {
    decide(std::env::var(ENV).ok().as_deref(), startup_show_window())
}

#[cfg(windows)]
fn startup_show_window() -> Option<u16> {
    use windows::Win32::System::Threading::{GetStartupInfoW, STARTF_USESHOWWINDOW, STARTUPINFOW};
    let mut si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    // SAFETY: GetStartupInfoW only fills the struct we own.
    unsafe { GetStartupInfoW(&mut si) };
    (si.dwFlags & STARTF_USESHOWWINDOW == STARTF_USESHOWWINDOW).then_some(si.wShowWindow)
}

#[cfg(not(windows))]
fn startup_show_window() -> Option<u16> {
    None
}

/// What later launches on the same data folder ask of the window: the plugin to show
/// (`--open <id>`, e.g. the island's "Falta configurar" alert).
pub struct Requests {
    pub rx: Receiver<String>,
    /// Set once the window exists, so a request wakes it.
    pub wake: Arc<OnceLock<egui::Context>>,
}

impl Requests {
    /// A window nobody can hand anything to.
    fn none() -> Self {
        Requests { rx: std::sync::mpsc::channel().1, wake: Arc::default() }
    }
}

/// One settings window per data folder, keyed by its hand-off pipe `pipe`
/// (`Store::settings_pipe`). The first launch serves the pipe and gets the [`Requests`] of later
/// ones; a later launch hands its `open` to the running window, brings it up (without the
/// foreground when started no-activate) and gets `None`.
#[cfg(windows)]
pub fn single_instance(pipe: &str, open: Option<&str>) -> Option<Requests> {
    handoff::single_instance(pipe, open)
}

#[cfg(not(windows))]
pub fn single_instance(_pipe: &str, _open: Option<&str>) -> Option<Requests> {
    Some(Requests::none())
}

/// The running window's hand-off pipe: user-only DACL, local clients only, its first instance
/// is the single-instance guard. One line in (`open <id>` or `show`), one line out (`ok` or
/// `denied`). Only Shima's own programs (this folder's or the installed ones) are served, and of
/// those a process inside a plugin's Job is denied (asked of the island, which owns the Jobs; no
/// island answering means none runs — a paused island has no pipe, but then only Shima's own
/// programs get this far), and a client only talks to a server whose
/// program is this very exe: whoever squats the name gets nothing, and the launch opens its own
/// window instead.
#[cfg(windows)]
mod handoff {
    use super::Requests;
    use shima_store::paths::{canon, program_in};
    use shima_store::winio::{UserOnly, accept, answer, image_path, read_line, wait_io};
    use std::sync::Arc;
    use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
        WriteFile,
    };
    use windows::Win32::System::Pipes::{
        CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
        PIPE_WAIT, WaitNamedPipeW,
    };
    use windows::Win32::System::Threading::CreateEventW;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOWNOACTIVATE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::{BOOL, PCWSTR};

    /// Shima's programs (the island and this window), trusted on the hand-off pipe only from
    /// this folder or the install folder.
    const ISLAND_EXE: &str = "shima.exe";
    const SETTINGS_EXE: &str = "shima-settings.exe";

    /// A client that connects and sends nothing is dropped after this.
    const IO_TIMEOUT_MS: u32 = 2_000;
    /// The window answers after asking the island about the client (its reply waits up to 3 s).
    const REPLY_TIMEOUT_MS: u32 = 5_000;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// A kernel handle closed on drop.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    enum Server {
        /// Our own program serves the name (its pid).
        Ours(Owned, u32),
        /// Something else holds the name.
        Squatter,
        Missing,
        Busy,
    }

    fn connect(pipe: &str) -> Server {
        let name = wide(pipe);
        // Anonymous: a squatter can't act as us with this handle.
        let opened = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                None,
            )
        };
        let h = match opened {
            Ok(h) => Owned(h),
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Server::Missing,
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                unsafe {
                    let _ = WaitNamedPipeW(PCWSTR(name.as_ptr()), IO_TIMEOUT_MS);
                }
                return Server::Busy;
            }
            Err(_) => return Server::Squatter,
        };
        let mut pid = 0u32;
        let ours = unsafe { GetNamedPipeServerProcessId(h.0, &mut pid) }.is_ok()
            && image_path(pid).zip(std::env::current_exe().ok()).is_some_and(|(a, b)| a.as_os_str().eq_ignore_ascii_case(b.as_os_str()));
        if ours { Server::Ours(h, pid) } else { Server::Squatter }
    }

    pub fn single_instance(pipe: &str, open: Option<&str>) -> Option<Requests> {
        for _ in 0..3 {
            match connect(pipe) {
                Server::Ours(h, pid) => {
                    if hand_off(&h, open) {
                        bring_up(pid);
                    }
                    return None;
                }
                // Another program took the name: it gets nothing, the user gets a window.
                Server::Squatter => return Some(Requests::none()),
                Server::Busy => {}
                Server::Missing => {
                    if let Some(r) = serve(pipe) {
                        return Some(r);
                    }
                }
            }
        }
        Some(Requests::none())
    }

    /// Send the request and read the window's answer; `true` when it took it.
    fn hand_off(h: &Owned, open: Option<&str>) -> bool {
        let line = open.map_or_else(|| "show\n".to_owned(), |id| format!("open {id}\n"));
        let Ok(ev) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else { return false };
        let ev = Owned(ev);
        unsafe {
            if wait_io(h.0, ev.0, IO_TIMEOUT_MS, |ov| WriteFile(h.0, Some(line.as_bytes()), None, Some(ov))).is_err() {
                return false;
            }
            read_line(h.0, ev.0, REPLY_TIMEOUT_MS).is_some_and(|r| r.starts_with(b"ok"))
        }
    }

    /// Is process `pid` inside a plugin's Job, or possibly so? Only Shima's own programs (this
    /// folder's or the installed ones) can pass: while the island is paused (`suspend`) it has no
    /// pipe to ask, yet its plugins still run. Those are then asked of the island, which must be
    /// one of Shima's own programs too; anything else fails closed.
    fn from_plugin(pid: u32) -> bool {
        let dirs: Vec<std::path::PathBuf> = std::env::current_exe()
            .ok()
            .and_then(|p| canon(&p).parent().map(std::path::Path::to_path_buf))
            .into_iter()
            .chain(shima_store::paths::installed_dir().map(|d| canon(&d)))
            .collect();
        let ours = |pid: u32, names: &[&str]| image_path(pid).is_some_and(|img| program_in(&canon(&img), names, &dirs));
        if !ours(pid, &[ISLAND_EXE, SETTINGS_EXE]) {
            return true;
        }
        match shima_store::island::request_checked(&format!("job-check {pid}"), |server| ours(server, &[ISLAND_EXE])) {
            Ok(None) => false,
            Ok(Some((_, Some(reply)))) => serde_json::from_str::<serde_json::Value>(&reply).ok().and_then(|v| v["plugin"].as_bool()) != Some(false),
            Ok(Some((_, None))) | Err(_) => true,
        }
    }

    /// Create the first instance and serve it on a thread; `None` when the name exists already
    /// (another launch won the race).
    fn serve(pipe: &str) -> Option<Requests> {
        let sd = UserOnly::new().ok()?;
        let name = wide(pipe);
        let h = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                512,
                512,
                0,
                Some(&sd.attributes()),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let ev = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake: Arc<std::sync::OnceLock<eframe::egui::Context>> = Arc::default();
        let (raw, raw_ev, w) = (h.0 as usize, ev.0 as usize, wake.clone());
        // The pipe lives as long as the window's process.
        let _ = std::thread::Builder::new().name("settings-requests".into()).spawn(move || {
            let (h, ev) = (HANDLE(raw as *mut _), HANDLE(raw_ev as *mut _));
            loop {
                unsafe {
                    if !accept(h, ev) {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        continue;
                    }
                    if let Some(line) = read_line(h, ev, IO_TIMEOUT_MS) {
                        let text = String::from_utf8_lossy(&line);
                        let mut client = 0u32;
                        let plugin = GetNamedPipeClientProcessId(h, &mut client).is_err() || from_plugin(client);
                        let asked = match text.trim().split_once(' ') {
                            Some(("open", id)) if shima_core::manifest::id_ok(id) => Some(Some(id.to_owned())),
                            None if text.trim() == "show" => Some(None),
                            _ => None,
                        };
                        let reply = match asked {
                            Some(open) if !plugin => {
                                if let Some(id) = open
                                    && tx.send(id).is_err()
                                {
                                    return;
                                }
                                if let Some(c) = w.get() {
                                    c.request_repaint();
                                }
                                "ok"
                            }
                            _ => "denied",
                        };
                        answer(h, ev, IO_TIMEOUT_MS, reply);
                    }
                    let _ = DisconnectNamedPipe(h);
                }
            }
        });
        Some(Requests { rx, wake })
    }

    /// Show the running window (`pid`): restored if minimised, brought forward unless this launch
    /// must not take the foreground.
    fn bring_up(pid: u32) {
        let mut found = (pid, None::<HWND>);
        unsafe extern "system" fn by_pid(hwnd: HWND, lp: LPARAM) -> BOOL {
            let found = unsafe { &mut *(lp.0 as *mut (u32, Option<HWND>)) };
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid == found.0 && unsafe { IsWindowVisible(hwnd) }.as_bool() {
                found.1 = Some(hwnd);
                return BOOL(0);
            }
            BOOL(1)
        }
        unsafe {
            let _ = EnumWindows(Some(by_pid), LPARAM(&mut found as *mut _ as isize));
        }
        let Some(w) = found.1 else { return };
        let quiet = super::no_activate();
        unsafe {
            if IsIconic(w).as_bool() {
                let _ = ShowWindow(w, if quiet { SW_SHOWNOACTIVATE } else { SW_RESTORE });
            }
            // A launch that must not take the user's foreground (tests) leaves it where it is.
            if !quiet {
                let _ = SetForegroundWindow(w);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::decide;

    #[test]
    fn startup_flag_decides_without_env() {
        assert!(decide(None, Some(4))); // SW_SHOWNOACTIVATE
        assert!(decide(None, Some(7))); // SW_SHOWMINNOACTIVE
        assert!(decide(None, Some(8))); // SW_SHOWNA
        assert!(!decide(None, Some(1))); // SW_SHOWNORMAL (Explorer, shortcuts)
        assert!(!decide(None, None));
    }

    #[test]
    fn env_overrides_startup_flag() {
        assert!(decide(Some("1"), None));
        assert!(decide(Some("1"), Some(1)));
        assert!(!decide(Some("0"), Some(4)));
        assert!(decide(Some("junk"), Some(4)));
        assert!(!decide(Some(""), None));
    }
}

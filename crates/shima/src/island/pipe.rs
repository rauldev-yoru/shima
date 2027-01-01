//! The island's control pipe `\\.\pipe\shima-control-<16 hex of SHA-256(user SID)>` (one per
//! Windows user: pipe names are machine-wide, so fast user switching gives each user their own
//! single instance): answers `state` (JSON snapshot), `plugins`
//! (JSON array of plugin states) and `job-check <pid>` itself, and hands every other allowlisted
//! command (`expand`, `collapse`, `quit`, `boxes`, `view <id>`, shima-settings' `reload <id>`,
//! `settings-changed <id>`, `island-settings`, `rescan`, the harness's `suspend <ms>`, a second
//! start's `open-settings`, and with
//! `SHIMA_DEV=1` `invoke <box id>`, `tap <x> <y>`, `hover on|off`, `raise <severity> <key>`,
//! `sim <event>`, `tray <entry>|menu`) to the UI thread, waiting for its answer. Agents drive the island with it without
//! synthetic input; `view <id>` and `boxes` are debugging commands (they expose no more than
//! `plugins` already does to the user's own processes). One line in, one line out, per
//! connection; overlapped I/O with a 2 s timeout, so a silent client can't hold the single
//! instance.
//!
//! `suspend <ms>`: once the island hid, the pipe is closed, so its name (the single-instance
//! guard) is free for a dev build; it is created again when the resume event named in the answer
//! is set or `ms` runs out, retried while another island still holds the name, and only then is
//! the island shown again. A harness that dies before resuming leaves the island hidden no longer
//! than `ms`; a process that keeps the name no longer than `ms` + [`SHOW_ANYWAY`] (the island is
//! shown without its pipe and keeps retrying), unless that process is another island of this
//! program or of the install (the user started Shima meanwhile): then this one quits. The tray's
//! "Mostrar isla" ends a suspend through the same event ([`end_suspend`]).
//!
//! Access: the DACL grants GENERIC_ALL to the current user's SID only (protected, no inherited
//! ACEs), remote clients are rejected and the first instance is ours (FILE_FLAG_FIRST_PIPE_INSTANCE,
//! which also makes it a single-instance guard). A client running inside a plugin's Job is
//! answered `denied` whatever it asks. The resume event (`Local\shima-resume-<pid>-<128 random
//! bits>`, per session, refused if the name already exists) has the same user-only DACL.

use super::render::{pcwstr, wide};
use crate::model::{Command, Snapshot, ack_json, error_json};
use serde_json::json;
use shima_store::island::{pipe_name, request_checked};
use shima_store::winio::{UserOnly, accept, answer, image_path, random_hex, read_line};
use std::collections::VecDeque;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::{PCWSTR, Result};

pub const WM_APP_CMD: u32 = WM_APP + 1;
/// A `suspend` is over: the island shows itself. `wParam` = 1 while another process still holds
/// the pipe's name ([`SHOW_ANYWAY`]), 0 once the pipe is ours again, [`RESUMED_BY_OTHER`] when
/// the holder is another island of this program or of the install (the user started Shima
/// during the pause): this one quits rather than be a second island.
pub const WM_APP_RESUMED: u32 = WM_APP + 8;
pub const RESUMED_BY_OTHER: usize = 2;
/// A client that connects and then sends (or reads) nothing is dropped after this, so it can't
/// hold the single pipe instance.
const IO_TIMEOUT_MS: u32 = 2_000;
/// How long the pipe thread waits for the UI thread's answer (inside the client's 2 s).
const UI_REPLY_MS: u64 = 1_500;
/// Retry period while another island holds the name after a suspend ended.
const RECLAIM_RETRY: Duration = Duration::from_secs(1);
/// Past a suspend's own time, how long the island stays hidden waiting for its pipe's name.
pub const SHOW_ANYWAY: Duration = Duration::from_secs(60);

/// Commands for the UI thread, each with where its answer goes.
pub type Inbox = Arc<Mutex<VecDeque<(Command, SyncSender<String>)>>>;

/// `create`'s error when the name already exists (another island, or whatever took the name);
/// any other error is a real failure.
pub fn name_taken(e: &windows::core::Error) -> bool {
    e.code() == ERROR_ACCESS_DENIED.to_hresult() || e.code() == ERROR_PIPE_BUSY.to_hresult()
}

/// Create the first (and only) pipe instance. Fails when another shima already owns it.
pub fn create() -> Result<HANDLE> {
    let sd = UserOnly::new()?;
    let name = wide(pipe_name());
    let h = unsafe {
        CreateNamedPipeW(
            pcwstr(&name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            Some(&sd.attributes()),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(windows::core::Error::from_thread());
    }
    Ok(h)
}

/// Queue `c` for the UI thread (one `WM_APP_CMD`) and wait for its answer.
fn ask_ui(hwnd: isize, inbox: &Inbox, c: Command) -> String {
    let (tx, rx) = sync_channel(1);
    if let Ok(mut q) = inbox.lock() {
        q.push_back((c, tx));
    }
    if unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_CMD, WPARAM(0), LPARAM(0)) }.is_err() {
        return error_json("post failed");
    }
    rx.recv_timeout(Duration::from_millis(UI_REPLY_MS)).unwrap_or_else(|_| error_json("island busy"))
}

/// The event that ends a `suspend` early (raw handle), and its name; made once per process. The
/// name carries 128 random bits and must be new: an event someone else created first under it
/// keeps its own security descriptor (ours is ignored) and could be left set to end every pause.
fn resume_event() -> Option<&'static (isize, String)> {
    static EVENT: OnceLock<Option<(isize, String)>> = OnceLock::new();
    EVENT
        .get_or_init(|| {
            let made = (|| -> Result<(isize, String)> {
                let name = format!("Local\\shima-resume-{}-{}", std::process::id(), random_hex(16)?);
                let sd = UserOnly::new()?;
                let ev = unsafe { CreateEventW(Some(&sd.attributes()), false, false, pcwstr(&wide(&name)))? };
                if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                    unsafe {
                        let _ = CloseHandle(ev);
                    }
                    return Err(windows::core::Error::from_hresult(ERROR_ALREADY_EXISTS.to_hresult()));
                }
                Ok((ev.0 as isize, name))
            })();
            made.inspect_err(|e| super::log(&format!("no resume event, `suspend` refused: {e}"))).ok()
        })
        .as_ref()
}

/// The pipe's name is held by another island of this program or of the install (asked of the
/// pipe's server as Windows reports it; nothing is sent).
fn taken_by_ours() -> bool {
    matches!(
        request_checked("ping", |_| false),
        Ok(Some((pid, None))) if pid != std::process::id() && image_path(pid).is_some_and(|img| super::our_program(&img))
    )
}

/// End a running `suspend` now (the tray's "Mostrar isla"): the pipe thread takes the name back.
pub fn end_suspend() {
    if let Some((ev, _)) = resume_event() {
        unsafe {
            let _ = SetEvent(HANDLE(*ev as *mut _));
        }
    }
}

/// Serve forever on `pipe` (raw HANDLE value). `hwnd` is the island window (raw value).
pub fn serve(pipe: isize, hwnd: isize, snap: Arc<Mutex<Snapshot>>, plugins: Arc<Mutex<String>>, inbox: Inbox) {
    let mut h = HANDLE(pipe as *mut _);
    let Ok(ev) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else { return };
    let resume = resume_event().map(|(e, name)| (HANDLE(*e as *mut _), name.as_str()));
    let post = |what: usize| unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_RESUMED, WPARAM(what), LPARAM(0));
    };
    loop {
        unsafe {
            if !accept(h, ev) {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            let mut suspend = None;
            if let Some(line) = read_line(h, ev, IO_TIMEOUT_MS) {
                let text = String::from_utf8_lossy(&line);
                let mut client = 0u32;
                // A plugin runs as the user, so the DACL lets it in; it must not drive the island
                // (quit it, reload or re-configure plugins).
                let from_plugin = GetNamedPipeClientProcessId(h, &mut client).is_err() || crate::host::spawn_win::in_plugin_job(client);
                let reply = match Command::parse(text.lines().next().unwrap_or("")) {
                    _ if from_plugin => error_json("denied: plugin processes may not use the control pipe"),
                    Some(Command::State) => snap.lock().map(|s| Snapshot { diag: crate::diag::read(), ..s.clone() }.to_json()).unwrap_or_else(|_| error_json("poisoned")),
                    Some(Command::Ping) => ack_json(&Command::Ping),
                    Some(Command::Plugins) => plugins.lock().map(|p| p.clone()).unwrap_or_else(|_| error_json("poisoned")),
                    Some(Command::JobCheck(pid)) => json!({"ok": true, "cmd": "job-check", "plugin": crate::host::spawn_win::in_plugin_job(pid)}).to_string(),
                    Some(Command::Suspend(_)) if resume.is_none() => error_json("suspend unavailable"),
                    Some(c @ Command::Suspend(ms)) => {
                        // A resume set while nothing was suspended must not end this one at once.
                        if let Some((e, _)) = &resume {
                            let _ = ResetEvent(*e);
                        }
                        let r = ask_ui(hwnd, &inbox, c);
                        // Only once the UI thread hid the island does the pipe go.
                        if r.starts_with("{\"ok\":true") {
                            suspend = resume.map(|(e, name)| (e, ms, name));
                        }
                        match &suspend {
                            Some((_, _, name)) => json!({"ok": true, "cmd": "suspend", "ms": ms, "resume_event": name}).to_string(),
                            None => r,
                        }
                    }
                    Some(c) => ask_ui(hwnd, &inbox, c),
                    None => error_json(
                        "unknown command (state|plugins|boxes|view <id>|expand|collapse|quit|ping|reload <id>|settings-changed <id>|island-settings|rescan|job-check <pid>|suspend <ms>|open-settings; dev: invoke <box id>|tap <x> <y>|hover on|off|raise <severity> <key>|sim timechange|resume|intl|workarea|lock|unlock|display-off|display-on|endsession|taskbar-created|foreground <hwnd>|foreground off|tray settings|hide|show|autostart|quit|menu)",
                    ),
                };
                answer(h, ev, IO_TIMEOUT_MS, &reply);
            }
            let _ = DisconnectNamedPipe(h);
            if let Some((resume, ms, _)) = suspend {
                let show_by = Instant::now() + Duration::from_millis(ms.into()) + SHOW_ANYWAY;
                let _ = CloseHandle(h);
                let _ = WaitForSingleObject(resume, ms);
                let mut shown = false;
                h = loop {
                    match create() {
                        Ok(p) => break p,
                        Err(_) => {
                            if !shown && Instant::now() >= show_by {
                                shown = true;
                                if taken_by_ours() {
                                    post(RESUMED_BY_OTHER);
                                    return;
                                }
                                super::log("suspend over, another process still holds the control pipe's name: shown without it, retrying");
                                post(1);
                            }
                            std::thread::sleep(RECLAIM_RETRY);
                        }
                    }
                };
                post(0);
            }
        }
    }
}

//! The island's control pipe `\\.\pipe\shima-control`: answers `state` (JSON snapshot), `plugins`
//! (JSON array of plugin states) and `job-check <pid>` itself, and hands every other allowlisted
//! command (`expand`, `collapse`, `quit`, `boxes`, `view <id>`, shima-settings' `reload <id>`,
//! `settings-changed <id>`, `island-settings`, `rescan`, and with `SHIMA_DEV=1` `invoke <box id>`,
//! `tap <x> <y>`, `hover on|off`, `raise <severity> <key>`, `sim <timechange|resume|intl>`) to the UI thread, waiting for its
//! answer. Agents
//! drive the island with it without synthetic input; `view <id>` and `boxes` are debugging
//! commands (they expose no more than `plugins` already does to the user's own processes). One line in, one line out, per connection;
//! overlapped I/O with a 2 s timeout, so a silent client can't hold the single instance.
//!
//! Access: the DACL grants GENERIC_ALL to the current user's SID only (protected, no inherited
//! ACEs), remote clients are rejected and the first instance is ours (FILE_FLAG_FIRST_PIPE_INSTANCE,
//! which also makes it a single-instance guard). A client running inside a plugin's Job is
//! answered `denied` whatever it asks.

use super::render::{pcwstr, wide};
use crate::model::{Command, PIPE_NAME, Snapshot, ack_json, error_json};
use serde_json::json;
use shima_store::winio::{UserOnly, accept, answer, read_line};
use std::collections::VecDeque;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{PCWSTR, Result};

pub const WM_APP_CMD: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
/// A client that connects and then sends (or reads) nothing is dropped after this, so it can't
/// hold the single pipe instance.
const IO_TIMEOUT_MS: u32 = 2_000;
/// How long the pipe thread waits for the UI thread's answer (inside the client's 2 s).
const UI_REPLY_MS: u64 = 1_500;

/// Commands for the UI thread, each with where its answer goes.
pub type Inbox = Arc<Mutex<VecDeque<(Command, SyncSender<String>)>>>;

/// Create the first (and only) pipe instance. Fails when another shima already owns it.
pub fn create() -> Result<HANDLE> {
    let sd = UserOnly::new()?;
    let name = wide(PIPE_NAME);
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

/// Serve forever on `pipe` (raw HANDLE value). `hwnd` is the island window (raw value).
pub fn serve(pipe: isize, hwnd: isize, snap: Arc<Mutex<Snapshot>>, plugins: Arc<Mutex<String>>, inbox: Inbox) {
    let h = HANDLE(pipe as *mut _);
    let Ok(ev) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else { return };
    loop {
        unsafe {
            if !accept(h, ev) {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            if let Some(line) = read_line(h, ev, IO_TIMEOUT_MS) {
                let text = String::from_utf8_lossy(&line);
                let mut client = 0u32;
                // A plugin runs as the user, so the DACL lets it in; it must not drive the island
                // (quit it, reload or re-configure plugins).
                let from_plugin = GetNamedPipeClientProcessId(h, &mut client).is_err() || crate::host::spawn_win::in_plugin_job(client);
                let reply = match Command::parse(text.lines().next().unwrap_or("")) {
                    _ if from_plugin => error_json("denied: plugin processes may not use the control pipe"),
                    Some(Command::State) => snap.lock().map(|s| s.to_json()).unwrap_or_else(|_| error_json("poisoned")),
                    Some(Command::Ping) => ack_json(&Command::Ping),
                    Some(Command::Plugins) => plugins.lock().map(|p| p.clone()).unwrap_or_else(|_| error_json("poisoned")),
                    Some(Command::JobCheck(pid)) => json!({"ok": true, "cmd": "job-check", "plugin": crate::host::spawn_win::in_plugin_job(pid)}).to_string(),
                    Some(c) => ask_ui(hwnd, &inbox, c),
                    None => error_json(
                        "unknown command (state|plugins|boxes|view <id>|expand|collapse|quit|ping|reload <id>|settings-changed <id>|island-settings|rescan|job-check <pid>; dev: invoke <box id>|tap <x> <y>|hover on|off|raise <severity> <key>|sim timechange|resume|intl)",
                    ),
                };
                answer(h, ev, IO_TIMEOUT_MS, &reply);
            }
            let _ = DisconnectNamedPipe(h);
        }
    }
}

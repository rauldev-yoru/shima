//! The island's control pipe `\\.\pipe\shima-control`: answers `state` (JSON snapshot) and `plugins`
//! (JSON array of plugin states) itself, and hands every other allowlisted command (`expand`,
//! `collapse`, `alert`, `quit`, `view <id>`, and shima-settings' `reload <id>`,
//! `settings-changed <id>`, `island-settings`) to the UI thread, waiting for its answer. Agents
//! drive states with it without synthetic input; `view <id>` is a debugging command (it exposes
//! no more than `plugins` already does to the user's own processes). One line in, one line out, per connection;
//! overlapped I/O with a 2 s timeout, so a silent client can't hold the single instance.
//!
//! Access: the DACL grants GENERIC_ALL to the current user's SID only (protected, no inherited
//! ACEs), remote clients are rejected and the first instance is ours (FILE_FLAG_FIRST_PIPE_INSTANCE,
//! which also makes it a single-instance guard). A client running inside a plugin's Job is
//! answered `denied` whatever it asks.

use super::render::{pcwstr, wide};
use crate::model::{Command, PIPE_NAME, Snapshot, ack_json, error_json};
use crate::winio::{UserOnly, wait_io};
use std::collections::VecDeque;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
use windows::Win32::System::IO::{GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE};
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

/// Wait for the next client (no timeout: idle until someone connects).
unsafe fn connect(h: HANDLE, ev: HANDLE) -> bool {
    let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
    let mut n = 0u32;
    unsafe {
        match ConnectNamedPipe(h, Some(&raw mut ov)) {
            Ok(()) => true,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => GetOverlappedResultEx(h, &ov, &mut n, INFINITE, false).is_ok(),
            Err(_) => false,
        }
    }
}

/// One request line (up to ~1 KiB); `None` when the client goes silent or away first.
unsafe fn read_line(h: HANDLE, ev: HANDLE) -> Option<Vec<u8>> {
    let mut buf = [0u8; 256];
    let mut line = Vec::new();
    loop {
        let n = unsafe { wait_io(h, ev, IO_TIMEOUT_MS, |ov| ReadFile(h, Some(&mut buf), None, Some(ov))).ok()? };
        line.extend_from_slice(&buf[..n as usize]);
        if n == 0 || line.contains(&b'\n') || line.len() > 1024 {
            return Some(line);
        }
    }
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
            if !connect(h, ev) {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            if let Some(line) = read_line(h, ev) {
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
                    Some(c) => ask_ui(hwnd, &inbox, c),
                    None => error_json("unknown command (state|plugins|view <id>|expand|collapse|alert|quit|ping|reload <id>|settings-changed <id>|island-settings)"),
                };
                let out = format!("{reply}\n");
                let _ = wait_io(h, ev, IO_TIMEOUT_MS, |ov| WriteFile(h, Some(out.as_bytes()), None, Some(ov)));
                // DisconnectNamedPipe drops unread bytes: give the client (bounded) time to read
                // the reply and close its end.
                let mut eof = [0u8; 1];
                let _ = wait_io(h, ev, IO_TIMEOUT_MS, |ov| ReadFile(h, Some(&mut eof), None, Some(ov)));
            }
            let _ = DisconnectNamedPipe(h);
        }
    }
}

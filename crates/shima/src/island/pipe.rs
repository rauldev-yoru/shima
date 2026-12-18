//! Debug pipe `\\.\pipe\shima-debug` for agents: answers `state` (JSON snapshot) and `plugins`
//! (JSON array of plugin states), and forwards
//! `expand` / `collapse` / `alert` / `quit` to the UI thread, so states can be driven without
//! synthetic input. One line in, one line out, per connection; overlapped I/O with a 2 s timeout,
//! so a silent client can't hold the single instance.
//!
//! Access: the DACL grants GENERIC_ALL to the current user's SID only (protected, no inherited
//! ACEs), remote clients are rejected and the first instance is ours (FILE_FLAG_FIRST_PIPE_INSTANCE,
//! which also makes it a single-instance guard).

use super::render::{pcwstr, wide};
use crate::model::{ack_json, error_json, Command, Snapshot, PIPE_NAME};
use crate::winio::{wait_io, UserOnly};
use std::sync::{Arc, Mutex};
use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE};
use windows::Win32::System::IO::{GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_CMD: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
/// A client that connects and then sends (or reads) nothing is dropped after this, so it can't
/// hold the single pipe instance.
const IO_TIMEOUT_MS: u32 = 2_000;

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

/// Serve forever on `pipe` (raw HANDLE value). `hwnd` is the island window (raw value).
pub fn serve(pipe: isize, hwnd: isize, snap: Arc<Mutex<Snapshot>>, plugins: Arc<Mutex<String>>) {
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
                let reply = match Command::parse(text.lines().next().unwrap_or("")) {
                    Some(Command::State) => snap.lock().map(|s| s.to_json()).unwrap_or_else(|_| error_json("poisoned")),
                    Some(Command::Ping) => ack_json(Command::Ping),
                    Some(Command::Plugins) => plugins.lock().map(|p| p.clone()).unwrap_or_else(|_| error_json("poisoned")),
                    Some(c) => {
                        let posted = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_CMD, WPARAM(c.code()), LPARAM(0));
                        if posted.is_ok() { ack_json(c) } else { error_json("post failed") }
                    }
                    None => error_json("unknown command (state|plugins|expand|collapse|alert|quit|ping)"),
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

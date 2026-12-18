//! Debug pipe `\\.\pipe\shima-debug` for agents: answers `state` (JSON snapshot) and forwards
//! `expand` / `collapse` / `alert` / `quit` to the UI thread, so states can be driven without
//! synthetic input. One line in, one line out, per connection; overlapped I/O with a 2 s timeout,
//! so a silent client can't hold the single instance.
//!
//! Access: the DACL grants GENERIC_ALL to the current user's SID only (protected, no inherited
//! ACEs), remote clients are rejected and the first instance is ours (FILE_FLAG_FIRST_PIPE_INSTANCE,
//! which also makes it a single-instance guard).

use super::render::{pcwstr, wide};
use crate::model::{ack_json, error_json, Command, Snapshot, PIPE_NAME};
use std::sync::{Arc, Mutex};
use windows::core::{Result, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken, INFINITE};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_CMD: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
/// A client that connects and then sends (or reads) nothing is dropped after this, so it can't
/// hold the single pipe instance.
const IO_TIMEOUT_MS: u32 = 2_000;

fn current_user_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut _), len, &mut len);
        let _ = CloseHandle(token);
        r?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s)?;
        let out = s.to_string().unwrap_or_default();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        Ok(out)
    }
}

/// Create the first (and only) pipe instance. Fails when another shima already owns it.
pub fn create() -> Result<HANDLE> {
    let sid = current_user_sid()?;
    let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(pcwstr(&sddl), SDDL_REVISION_1, &mut sd, None)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let name = wide(PIPE_NAME);
        let h = CreateNamedPipeW(
            pcwstr(&name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            Some(&sa),
        );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        if h == INVALID_HANDLE_VALUE {
            return Err(windows::core::Error::from_thread());
        }
        Ok(h)
    }
}

/// Run one overlapped read/write on `h` and wait at most `timeout_ms` for it; a late one is
/// cancelled (and waited for: the OVERLAPPED and the buffer must outlive the I/O). Returns the
/// bytes transferred.
unsafe fn wait_io(h: HANDLE, ev: HANDLE, timeout_ms: u32, start: impl FnOnce(*mut OVERLAPPED) -> Result<()>) -> Option<u32> {
    let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
    let mut n = 0u32;
    unsafe {
        if let Err(e) = start(&raw mut ov)
            && e.code() != ERROR_IO_PENDING.to_hresult()
        {
            return None;
        }
        if GetOverlappedResultEx(h, &ov, &mut n, timeout_ms, false).is_ok() {
            return Some(n);
        }
        let _ = CancelIoEx(h, Some(&raw const ov));
        let _ = GetOverlappedResult(h, &ov, &mut n, true);
    }
    None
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
        let n = unsafe { wait_io(h, ev, IO_TIMEOUT_MS, |ov| ReadFile(h, Some(&mut buf), None, Some(ov)))? };
        line.extend_from_slice(&buf[..n as usize]);
        if n == 0 || line.contains(&b'\n') || line.len() > 1024 {
            return Some(line);
        }
    }
}

/// Serve forever on `pipe` (raw HANDLE value). `hwnd` is the island window (raw value).
pub fn serve(pipe: isize, hwnd: isize, snap: Arc<Mutex<Snapshot>>) {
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
                    Some(c) => {
                        let posted = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP_CMD, WPARAM(c.code()), LPARAM(0));
                        if posted.is_ok() { ack_json(c) } else { error_json("post failed") }
                    }
                    None => error_json("unknown command (state|expand|collapse|alert|quit|ping)"),
                };
                let out = format!("{reply}\n");
                wait_io(h, ev, IO_TIMEOUT_MS, |ov| WriteFile(h, Some(out.as_bytes()), None, Some(ov)));
                // DisconnectNamedPipe drops unread bytes: give the client (bounded) time to read
                // the reply and close its end.
                let mut eof = [0u8; 1];
                wait_io(h, ev, IO_TIMEOUT_MS, |ov| ReadFile(h, Some(&mut eof), None, Some(ov)));
            }
            let _ = DisconnectNamedPipe(h);
        }
    }
}

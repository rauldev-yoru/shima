//! Debug pipe `\\.\pipe\shima-debug` for agents: answers `state` (JSON snapshot) and forwards
//! `expand` / `collapse` / `alert` / `quit` to the UI thread, so states can be driven without
//! synthetic input. One line in, one line out, per connection.
//!
//! Access: the DACL grants GENERIC_ALL to the current user's SID only (protected, no inherited
//! ACEs), remote clients are rejected and the first instance is ours (FILE_FLAG_FIRST_PIPE_INSTANCE,
//! which also makes it a single-instance guard).

use super::render::{pcwstr, wide};
use crate::model::{ack_json, error_json, Command, Snapshot, PIPE_NAME};
use std::sync::{Arc, Mutex};
use windows::core::{Result, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::FileSystem::{FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_CMD: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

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
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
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

/// Serve forever on `pipe` (raw HANDLE value). `hwnd` is the island window (raw value).
pub fn serve(pipe: isize, hwnd: isize, snap: Arc<Mutex<Snapshot>>) {
    let h = HANDLE(pipe as *mut _);
    loop {
        unsafe {
            if let Err(e) = ConnectNamedPipe(h, None)
                && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            let mut buf = [0u8; 256];
            let mut line = Vec::new();
            loop {
                let mut n = 0u32;
                if ReadFile(h, Some(&mut buf), Some(&mut n), None).is_err() || n == 0 {
                    break;
                }
                line.extend_from_slice(&buf[..n as usize]);
                if line.contains(&b'\n') || line.len() > 1024 {
                    break;
                }
            }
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
            let mut written = 0u32;
            let _ = WriteFile(h, Some(out.as_bytes()), Some(&mut written), None);
            let _ = FlushFileBuffers(h);
            let _ = DisconnectNamedPipe(h);
        }
    }
}

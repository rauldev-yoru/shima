//! Win32 helpers shared by the island's pipes (control, plugin stdin) and the settings window's
//! hand-off pipe: overlapped I/O with a deadline, a security descriptor that admits only the
//! current user, the full image path of a process (who is at the other end of a pipe), known
//! folders, random names and whether this process is elevated.

use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR, Result};

/// Run one overlapped read/write on `h` (opened with `FILE_FLAG_OVERLAPPED`; `ev` a manual-reset
/// event) and wait at most `timeout_ms` for it. A late one is cancelled, and waited for because
/// the OVERLAPPED and the buffer must outlive the I/O; it fails with `WAIT_TIMEOUT`. Returns the
/// bytes transferred.
///
/// # Safety
/// `h` and `ev` must be valid handles, and `start` must start at most one I/O on `h` with the
/// OVERLAPPED it gets.
pub unsafe fn wait_io(h: HANDLE, ev: HANDLE, timeout_ms: u32, start: impl FnOnce(*mut OVERLAPPED) -> Result<()>) -> Result<u32> {
    let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
    let mut n = 0u32;
    unsafe {
        if let Err(e) = start(&raw mut ov)
            && e.code() != ERROR_IO_PENDING.to_hresult()
        {
            return Err(e);
        }
        GetOverlappedResultEx(h, &ov, &mut n, timeout_ms, false).inspect_err(|_| {
            let _ = CancelIoEx(h, Some(&raw const ov));
            let _ = GetOverlappedResult(h, &ov, &mut n, true);
        })?;
    }
    Ok(n)
}

/// Wait for the next client of the overlapped server pipe `h` (no timeout: idle until one
/// connects). `false` when the pipe failed.
///
/// # Safety
/// `h` (overlapped server end) and `ev` (manual-reset event) must be valid handles.
pub unsafe fn accept(h: HANDLE, ev: HANDLE) -> bool {
    use windows::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows::Win32::System::Pipes::ConnectNamedPipe;
    let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
    let mut n = 0u32;
    unsafe {
        match ConnectNamedPipe(h, Some(&raw mut ov)) {
            Ok(()) => true,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => GetOverlappedResultEx(h, &ov, &mut n, u32::MAX, false).is_ok(),
            Err(_) => false,
        }
    }
}

/// One request line (up to ~1 KiB), each read bounded by `timeout_ms`; `None` when the client
/// goes silent or away first.
///
/// # Safety
/// As [`wait_io`].
pub unsafe fn read_line(h: HANDLE, ev: HANDLE, timeout_ms: u32) -> Option<Vec<u8>> {
    use windows::Win32::Storage::FileSystem::ReadFile;
    let mut buf = [0u8; 256];
    let mut line = Vec::new();
    loop {
        let n = unsafe { wait_io(h, ev, timeout_ms, |ov| ReadFile(h, Some(&mut buf), None, Some(ov))).ok()? };
        line.extend_from_slice(&buf[..n as usize]);
        if n == 0 || line.contains(&b'\n') || line.len() > 1024 {
            return Some(line);
        }
    }
}

/// Send `reply` to the client of `h`, then give it (bounded) time to read it and close its end:
/// `DisconnectNamedPipe` drops unread bytes, and `FlushFileBuffers` could block for ever.
///
/// # Safety
/// As [`wait_io`].
pub unsafe fn answer(h: HANDLE, ev: HANDLE, timeout_ms: u32, reply: &str) {
    use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    let out = format!("{reply}\n");
    unsafe {
        let _ = wait_io(h, ev, timeout_ms, |ov| WriteFile(h, Some(out.as_bytes()), None, Some(ov)));
        let mut eof = [0u8; 1];
        let _ = wait_io(h, ev, timeout_ms, |ov| ReadFile(h, Some(&mut eof), None, Some(ov)));
    }
}

/// The current user's SID as text (`S-1-5-21-…`).
pub fn current_user_sid() -> Result<String> {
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

/// `D:P(A;;GA;;;<user SID>)`: GENERIC_ALL for the current user only, protected (no inherited
/// ACEs). Pipes created with it are closed to other users, services and anonymous clients, which
/// the default descriptor (read for Everyone and Anonymous) is not.
pub struct UserOnly(PSECURITY_DESCRIPTOR);

impl UserOnly {
    pub fn new() -> Result<Self> {
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", current_user_sid()?).encode_utf16().chain(Some(0)).collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None)? };
        Ok(UserOnly(sd))
    }

    /// Non-inheritable attributes carrying the descriptor; valid while `self` lives.
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.0.0, bInheritHandle: false.into() }
    }
}

impl Drop for UserOnly {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

/// Full path of the program process `pid` runs (`None` when it can't be opened or read).
pub fn image_path(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 32_768];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(p);
        r.ok()?;
        Some(std::ffi::OsString::from_wide(&buf[..len as usize]).into())
    }
}

/// A known folder's path (`FOLDERID_*`), whether or not it exists yet.
pub fn known_folder(id: &windows::core::GUID) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(std::path::PathBuf::from)
    }
}

/// `n` random bytes from the system RNG, as lowercase hex.
pub fn random_hex(n: usize) -> Result<String> {
    use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
    let mut v = vec![0u8; n];
    unsafe { BCryptGenRandom(None, &mut v, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
    Ok(v.iter().map(|b| format!("{b:02x}")).collect())
}

/// This process runs with an elevated (administrator) token. `false` when it can't be read.
pub fn elevated() -> bool {
    use windows::Win32::Security::{TOKEN_ELEVATION, TokenElevation};
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, Some((&raw mut e).cast()), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len).is_ok();
        let _ = CloseHandle(tok);
        ok && e.TokenIsElevated != 0
    }
}

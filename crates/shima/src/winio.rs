//! Win32 helpers shared by the control pipe and the plugins' stdin pipe: overlapped I/O with a
//! deadline, and a security descriptor that admits only the current user.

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

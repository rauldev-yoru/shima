//! `shima.exe --identity-check <out.json>` (F0 spike V2): proves the sparse identity package
//! works end to end. Writes a small JSON report (no notification text, only counts):
//!
//! * `package_full_name`: from `GetCurrentPackageFullName`; `null` = the process has no
//!   package identity (package not registered, or the exe is not in its external location).
//! * `access_before` / `access_after`: `UserNotificationListener` access status around
//!   `RequestAccessAsync` (`allowed`, `denied`, `unspecified`).
//! * `toast_count`: number of toasts currently in the Action Center (only when allowed).
//!
//! RequestAccessAsync is called from an STA thread that pumps messages while it waits, as the
//! docs ask for a UI thread (it may show a consent prompt on first use).
//! Docs: https://learn.microsoft.com/en-us/windows/apps/design/shell/tiles-and-notifications/notification-listener

use std::path::Path;
use std::time::{Duration, Instant};

use windows_future::AsyncStatus;
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::NotificationKinds;
use windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};
use windows::core::PWSTR;

const WAIT: Duration = Duration::from_secs(120);

fn package_full_name() -> Option<String> {
    let mut len = 0u32;
    let first = unsafe { GetCurrentPackageFullName(&mut len, None) };
    if first == APPMODEL_ERROR_NO_PACKAGE || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let rc = unsafe { GetCurrentPackageFullName(&mut len, Some(PWSTR(buf.as_mut_ptr()))) };
    if rc.0 != 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]))
}

fn status_name(s: UserNotificationListenerAccessStatus) -> &'static str {
    match s {
        UserNotificationListenerAccessStatus::Allowed => "allowed",
        UserNotificationListenerAccessStatus::Denied => "denied",
        _ => "unspecified",
    }
}

/// Pump this thread's messages until `done()` or the timeout.
fn pump_until(mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    let mut msg = MSG::default();
    while start.elapsed() < WAIT {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    false
}

fn json_str(v: Option<&str>) -> String {
    match v {
        Some(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        None => "null".into(),
    }
}

pub fn run(out: &Path) -> i32 {
    let mut error: Option<String> = None;
    let (mut before, mut after, mut toasts) = (None, None, None::<u32>);
    let package = package_full_name();

    let result: windows::core::Result<()> = (|| {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        let listener = UserNotificationListener::Current()?;
        before = Some(status_name(listener.GetAccessStatus()?));
        let op = listener.RequestAccessAsync()?;
        if !pump_until(|| op.Status().map(|s| s != AsyncStatus::Started).unwrap_or(true)) {
            error = Some("RequestAccessAsync timed out".into());
            return Ok(());
        }
        let status = op.GetResults()?;
        after = Some(status_name(status));
        if status == UserNotificationListenerAccessStatus::Allowed {
            let list = listener.GetNotificationsAsync(NotificationKinds::Toast)?;
            if pump_until(|| list.Status().map(|s| s != AsyncStatus::Started).unwrap_or(true)) {
                toasts = Some(list.GetResults()?.Size()?);
            } else {
                error = Some("GetNotificationsAsync timed out".into());
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        error = Some(format!("{:#010x} {}", e.code().0, e.message()));
    }

    let report = format!(
        "{{\"package_full_name\":{},\"access_before\":{},\"access_after\":{},\"toast_count\":{},\"error\":{}}}\n",
        json_str(package.as_deref()),
        json_str(before),
        json_str(after),
        toasts.map_or("null".into(), |n| n.to_string()),
        json_str(error.as_deref()),
    );
    match std::fs::write(out, report) {
        Ok(()) if package.is_some() && after == Some("allowed") => 0,
        Ok(()) => 1,
        Err(_) => 2,
    }
}

//! Focus-safe start-up: should the first window be shown without activating it?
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
    let mut si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: GetStartupInfoW only fills the struct we own.
    unsafe { GetStartupInfoW(&mut si) };
    (si.dwFlags & STARTF_USESHOWWINDOW == STARTF_USESHOWWINDOW).then_some(si.wShowWindow)
}

#[cfg(not(windows))]
fn startup_show_window() -> Option<u16> {
    None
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

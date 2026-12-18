//! Native system info. Real implementation under `cfg(windows)` via the `windows` crate;
//! a Linux stand-in elsewhere so the app runs and tests on the server.

#[derive(Debug, Clone, PartialEq)]
pub struct SystemInfo {
    pub os: String,
    pub logical_cpus: u32,
    /// `None` when the platform has no cheap native query (Linux stand-in).
    pub monitors: Option<u32>,
}

impl SystemInfo {
    /// Deterministic value for tests and snapshots.
    pub fn fixed() -> Self {
        Self {
            os: "TestOS".to_owned(),
            logical_cpus: 8,
            monitors: Some(2),
        }
    }

    pub fn monitors_text(&self) -> String {
        match self.monitors {
            Some(n) => n.to_string(),
            None => "n/a (Linux stand-in)".to_owned(),
        }
    }

    #[cfg(windows)]
    pub fn query() -> Self {
        use windows::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};
        // SAFETY: both are plain Win32 queries with no pointers involved.
        let (cpus, monitors) = unsafe {
            (
                GetActiveProcessorCount(ALL_PROCESSOR_GROUPS),
                GetSystemMetrics(SM_CMONITORS),
            )
        };
        Self {
            os: "Windows (Win32)".to_owned(),
            logical_cpus: cpus,
            monitors: u32::try_from(monitors).ok(),
        }
    }

    #[cfg(not(windows))]
    pub fn query() -> Self {
        Self {
            os: format!("{} (stand-in)", std::env::consts::OS),
            logical_cpus: std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1),
            monitors: None,
        }
    }
}

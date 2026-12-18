//! shima: native notch for Windows 11 — the resident island process.
//!
//! * [`model`]: portable island model (modes, shapes, spring, debug-pipe protocol, D3D driver
//!   choice), tested on Linux. Views, layout and alerts live in `shima-core`.
//! * `island` (Windows only): the DirectComposition + Direct2D window, the component painter
//!   and `--selftest`.
//! * Settings run in the separate `shima-settings.exe` (egui), so this process never links egui.

pub mod model;
#[cfg(windows)]
pub mod identity;
#[cfg(windows)]
pub mod island;

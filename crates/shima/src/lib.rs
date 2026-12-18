//! shima: native notch for Windows 11 — the resident island process.
//!
//! * [`model`]: portable island model (modes, shapes, spring, control-pipe protocol, D3D driver
//!   choice, command line), tested on Linux. Views, layout, alerts and the plugin protocol live
//!   in `shima-core`.
//! * [`host`]: the plugin host (processes, supervision, logs); a Job Object backend on Windows
//!   and a `std::process` stand-in elsewhere, so its logic is tested on Linux.
//! * [`check`]: `--plugin-check`, the protocol conformance runner (any OS).
//! * `island` (Windows only): the DirectComposition + Direct2D window, the component painter
//!   and `--selftest`.
//! * Settings run in the separate `shima-settings.exe` (egui), so this process never links egui.

pub mod check;
pub mod host;
#[cfg(windows)]
pub mod identity;
#[cfg(windows)]
pub mod island;
pub mod model;
#[cfg(windows)]
mod winio;

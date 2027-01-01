//! shima: native notch for Windows 11 — the resident island process.
//!
//! * [`model`]: portable island model (modes, shapes, spring, control-pipe protocol, D3D driver
//!   choice, command line), tested on Linux. Views, layout, alerts and the plugin protocol live
//!   in `shima-core`.
//! * [`host`]: the plugin host (processes, supervision, logs); a Job Object backend on Windows
//!   and a `std::process` stand-in elsewhere, so its logic is tested on Linux; built-in plugins
//!   run on threads through its in-process transport.
//! * [`builtin`]: the plugins compiled into Shima (the clock, music), on the same SDK as any plugin.
//! * [`ui`]: what the island shows (pill, tabs, banner, scheme question), what clicks do and the
//!   mouse's hover intent, portable and tested on Linux; [`strings`]: the island's own words.
//! * [`fullscreen`]: when a full-screen app on the island's monitor hides the island (portable
//!   rule; the Windows hooks live in `island`).
//! * [`tray`]: the notification-area icon's menu, tooltip and GUID (portable; drawn by `island`).
//! * [`install`]: `--install` / `--uninstall` (layout and rules portable, the work on Windows).
//! * [`check`]: `--plugin-check`, the protocol conformance runner (any OS).
//! * [`diag`]: process-wide counters the control pipe's `state` reports (soak diagnostics).
//! * `imaging` (Windows only): picture decoding shared by the painter and the music art.
//! * `island` (Windows only): the DirectComposition + Direct2D window, the component painter
//!   and `--selftest`.
//! * [`showcase`]: the documentation scenes `--selftest <dir> --showcase <file>` renders
//!   (portable model and the shape spring's frames; dev only, nothing the island uses).
//! * Settings run in the separate `shima-settings.exe` (egui), so this process never links egui.

pub mod builtin;
pub mod check;
pub mod diag;
pub mod fullscreen;
pub mod host;
#[cfg(windows)]
pub mod identity;
#[cfg(windows)]
pub mod imaging;
pub mod install;
#[cfg(windows)]
pub mod island;
pub mod model;
pub mod showcase;
pub mod strings;
pub mod tray;
pub mod ui;

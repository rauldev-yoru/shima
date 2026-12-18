#![cfg_attr(windows, windows_subsystem = "windows")] // no console window on Windows

//! `shima-settings.exe`: on-demand settings window (egui). Started by `shima.exe --settings`.

use shima_settings::{AppState, SystemInfo, WnlApp};

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Shima settings")
            .with_inner_size([420.0, 300.0]) // same logical size as the kittest harness
            // Dev/test launches (tools/pc.py launch) must not take the user's foreground: winit
            // otherwise shows the window with SW_SHOW and Windows activates it whenever the
            // foreground lock allows (e.g. the user idle > ForegroundLockTimeout).
            .with_active(!shima_settings::launch::no_activate()),
        ..Default::default()
    };
    eframe::run_native(
        "shima-settings",
        options,
        Box::new(|_cc| Ok(Box::new(WnlApp::new(AppState::new(SystemInfo::query()))))),
    )
}

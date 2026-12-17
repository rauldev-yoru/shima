#![cfg_attr(windows, windows_subsystem = "windows")] // no console window on Windows

//! `shima.exe`            resident island (Windows; DirectComposition + Direct2D, no egui)
//! `shima.exe --selftest <dir>`  render every island state to PNG offscreen (no window)
//! `shima.exe --settings` on-demand settings window (egui; placeholder in F0)

use shima::{AppState, SystemInfo, WnlApp};

fn settings() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("shima")
            .with_inner_size([420.0, 300.0]) // same logical size as the kittest harness
            // Dev/test launches (tools/pc.py launch) must not take the user's foreground: winit
            // otherwise shows the window with SW_SHOW and Windows activates it whenever the
            // foreground lock allows (e.g. the user idle > ForegroundLockTimeout).
            .with_active(!shima::launch::no_activate()),
        ..Default::default()
    };
    eframe::run_native(
        "shima",
        options,
        Box::new(|_cc| Ok(Box::new(WnlApp::new(AppState::new(SystemInfo::query()))))),
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("--settings") => match settings() {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("settings: {e}");
                1
            }
        },
        #[cfg(windows)]
        Some("--selftest") => {
            let dir = args.get(1).map(std::path::PathBuf::from).unwrap_or_else(|| "selftest".into());
            shima::island::selftest::run(&dir)
        }
        #[cfg(windows)]
        Some("--identity-check") => {
            let out = args.get(1).map(std::path::PathBuf::from).unwrap_or_else(|| "identity-check.json".into());
            shima::identity::run(&out)
        }
        #[cfg(windows)]
        None => shima::island::run(),
        #[cfg(not(windows))]
        None | Some("--selftest") => {
            eprintln!("the island is Windows-only; on this OS use `--settings` (egui) or `cargo test`");
            2
        }
        Some(other) => {
            eprintln!("unknown argument {other}; use --settings or --selftest <dir>");
            2
        }
    };
    std::process::exit(code);
}

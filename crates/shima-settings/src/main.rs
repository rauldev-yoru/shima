#![cfg_attr(windows, windows_subsystem = "windows")] // no console window on Windows

//! `shima-settings.exe`: on-demand settings window (egui). Started by `shima.exe --settings`;
//! command line in `cli`.

use shima_settings::cli::{self, Cmd};
use shima_settings::model::System;
use shima_settings::{SettingsApp, strings};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match cli::parse(&args, std::env::var_os(shima_store::DATA_DIR_ENV).is_some_and(|v| !v.is_empty())) {
        Ok(a) => a,
        Err(e) => {
            println!("{e}");
            std::process::exit(2);
        }
    };
    let Cmd::Window { open } = &a.cmd else {
        let (code, line) = cli::run(&a, &System, std::io::stdin().lock());
        println!("{line}");
        std::process::exit(code);
    };
    let (store, open) = (a.store(), open.clone());
    let Some(requests) = shima_settings::launch::single_instance(&store.settings_pipe(), open.as_deref()) else { return };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(strings::WINDOW_TITLE)
            .with_inner_size([760.0, 560.0]) // same logical size as the kittest harness
            // Dev/test launches (tools/pc.py launch) must not take the user's foreground: winit
            // otherwise shows the window with SW_SHOW and Windows activates it whenever the
            // foreground lock allows (e.g. the user idle > ForegroundLockTimeout).
            .with_active(!shima_settings::launch::no_activate()),
        ..Default::default()
    };
    let r = eframe::run_native(
        "shima-settings",
        options,
        Box::new(move |cc| {
            let _ = requests.wake.set(cc.egui_ctx.clone());
            Ok(Box::new(SettingsApp::new(store, Box::new(System), open.as_deref()).with_requests(requests.rx)))
        }),
    );
    if let Err(e) = r {
        eprintln!("shima-settings: {e}");
        std::process::exit(1);
    }
}

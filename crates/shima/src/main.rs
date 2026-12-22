#![cfg_attr(windows, windows_subsystem = "windows")] // no console window on Windows

//! `shima.exe [--d3d warp|hw] [--plugin <dir>]... [--dev-ping-idle-ms <ms>]`
//!                                   resident island (DirectComposition + Direct2D on a WARP
//!                                   D3D11 device; `--d3d hw` or `SHIMA_D3D=hw` uses the GPU),
//!                                   hosting the installed plugins the user approved in
//!                                   shima-settings; `--plugin <dir>` also loads a folder
//!                                   WITHOUT consent: refused unless `SHIMA_DEV=1` (dev runs)
//! `shima.exe --selftest <dir>`      render the island states and the component/surface fixture
//!                                   matrix to PNG offscreen, with checks in `selftest.json`
//!                                   (`--selftest <dir> --showcase <file>`: the documentation
//!                                   scenes of a showcase file instead, see `shima::showcase`)
//! `shima.exe --identity-check <out.json>`  package identity + notification access report
//! `shima.exe --clock-check`         the clock's text now in the user's Windows formats (JSON)
//! `shima.exe --media-check`         the media sessions Windows reports: app ids, states,
//!                                   booleans and numbers (JSON lines; never titles or art)
//! `shima.exe --plugin-check <dir>`  protocol conformance run of one plugin (any OS)
//! `shima.exe --settings`            start `shima-settings.exe` (egui, separate process)
//! `shima.exe --install [--yes]`     install or update this folder's build for the current user
//!                                   (`%LOCALAPPDATA%\Programs\Shima`, start with Windows, Start
//!                                   menu, Installed apps), then start it without focus; refused
//!                                   as administrator (the island and its plugins would be too)
//! `shima.exe --uninstall [--yes]`   remove the program and its registrations; never user data
//! `shima.exe --autostart`           the island, started by Windows (the `Run` value)
//!
//! The island itself logs and exits when started as administrator, for the same reason.

use shima::model::{D3dDriver, IslandArgs};

/// Settings live in their own exe next to this one, so the resident island never loads egui.
fn settings() -> i32 {
    let exe = std::env::current_exe().map(|p| p.with_file_name(format!("shima-settings{}", std::env::consts::EXE_SUFFIX)));
    match exe.and_then(|p| std::process::Command::new(p).spawn()) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("cannot start shima-settings: {e}");
            1
        }
    }
}

#[cfg(windows)]
fn island(driver: D3dDriver, args: IslandArgs) -> i32 {
    shima::island::run(driver, &args)
}

#[cfg(not(windows))]
fn island(driver: D3dDriver, args: IslandArgs) -> i32 {
    eprintln!("the island is Windows-only (requested D3D driver: {driver:?}, {} plugin(s)); on this OS use `cargo test` or --plugin-check", args.plugins.len());
    2
}

#[cfg(windows)]
fn install(cli: shima::install::Cli) -> i32 {
    shima::install::win::run(cli)
}

#[cfg(windows)]
fn install_usage(e: &str) -> i32 {
    shima::install::win::usage_error(e)
}

#[cfg(not(windows))]
fn install(cli: shima::install::Cli) -> i32 {
    eprintln!("{cli:?}: installing is Windows-only");
    2
}

#[cfg(not(windows))]
fn install_usage(e: &str) -> i32 {
    eprintln!("{e}");
    2
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(cli) = shima::install::Cli::parse(&args) {
        let code = cli.map_or_else(|e| install_usage(&e), install);
        std::process::exit(code);
    }
    let code = match args.first().map(String::as_str) {
        Some("--settings") => settings(),
        #[cfg(windows)]
        Some("--selftest") => {
            let dir = args.get(1).map(std::path::PathBuf::from).unwrap_or_else(|| "selftest".into());
            match (args.get(2).map(String::as_str), args.get(3)) {
                // Documentation scenes only (dev): `--selftest <dir> --showcase <file>`.
                (Some("--showcase"), Some(file)) => shima::island::selftest::run_showcase(&dir, std::path::Path::new(file)),
                _ => shima::island::selftest::run(&dir),
            }
        }
        #[cfg(windows)]
        Some("--clock-check") => shima::island::locale::check(),
        #[cfg(windows)]
        Some("--media-check") => shima::builtin::music::smtc::check(),
        #[cfg(windows)]
        Some("--identity-check") => {
            let out = args.get(1).map(std::path::PathBuf::from).unwrap_or_else(|| "identity-check.json".into());
            shima::identity::run(&out)
        }
        Some("--plugin-check") => match args.get(1) {
            Some(dir) => shima::check::run(std::path::Path::new(dir)),
            None => {
                eprintln!("usage: shima --plugin-check <plugin dir>");
                2
            }
        },
        _ => {
            let env = std::env::var(D3dDriver::ENV).ok();
            let dev = std::env::var(IslandArgs::DEV_ENV).is_ok_and(|v| v == "1");
            let parsed = IslandArgs::parse(&args, dev).and_then(|a| Ok((D3dDriver::select(a.d3d.as_deref(), env.as_deref())?, a)));
            match parsed {
                Ok((driver, a)) => island(driver, a),
                Err(e) => {
                    eprintln!("{e}");
                    2
                }
            }
        }
    };
    std::process::exit(code);
}

#![cfg_attr(windows, windows_subsystem = "windows")] // no console window on Windows

//! `shima.exe [--d3d warp|hw]`       resident island (DirectComposition + Direct2D on a WARP
//!                                   D3D11 device; `--d3d hw` or `SHIMA_D3D=hw` uses the GPU)
//! `shima.exe --selftest <dir>`      render the island states and the component/surface fixture
//!                                   matrix to PNG offscreen, with checks in `selftest.json`
//! `shima.exe --identity-check <out.json>`  package identity + notification access report
//! `shima.exe --settings`            start `shima-settings.exe` (egui, separate process)

use shima::model::D3dDriver;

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
fn island(driver: D3dDriver) -> i32 {
    shima::island::run(driver)
}

#[cfg(not(windows))]
fn island(driver: D3dDriver) -> i32 {
    eprintln!("the island is Windows-only (requested D3D driver: {driver:?}); on this OS use `cargo test`");
    2
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("--settings") => settings(),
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
        None | Some("--d3d") => {
            let env = std::env::var(D3dDriver::ENV).ok();
            match D3dDriver::select(args.get(1).map(String::as_str), env.as_deref()) {
                Ok(driver) => island(driver),
                Err(e) => {
                    eprintln!("{e}");
                    2
                }
            }
        }
        Some(other) => {
            eprintln!("unknown argument {other}; use --d3d, --selftest <dir>, --identity-check <out> or --settings");
            2
        }
    };
    std::process::exit(code);
}

//! Command line of `shima-settings.exe`.
//!
//! ```text
//! shima-settings [--data-dir <dir>] [--open <id>]       the window (--open selects a plugin and
//!                                                       opens its consent dialog if it waits for one)
//! shima-settings [--data-dir <dir>] --approve <id> [--hash <h>]   dev/test: what the dialog's
//!                                                       "Aprobar" does; it approves only the
//!                                                       manifest with consent hash <h> (the one
//!                                                       a reviewer saw; default: the current one)
//!                                                       and prints the hash it approved
//! shima-settings [--data-dir <dir>] --set <id> <key> <value>      one setting, validated like the form
//! shima-settings [--data-dir <dir>] --set-secret <id> <key>       a secret, read from the first line
//!                                                       of stdin (never from the command line,
//!                                                       which every process can read)
//! shima-settings [--data-dir <dir>] --move <id> up|down           "Subir" / "Bajar"
//! shima-settings [--data-dir <dir>] --enable|--disable <id>       "Activar" / "Desactivar"
//! shima-settings [--data-dir <dir>] --style notch|island          "Estilo"
//! ```
//!
//! The dev/test commands run the same [`crate::model`] calls as the window (and tell the island
//! the same way). Consent is the user's act in the window, so they only work on a test data
//! folder: `--data-dir <dir>` or `SHIMA_DATA_DIR` is required, never the user's real one.
//! Output: one `OK …` / `ERROR …` line, exit code 0 / 1 (2 = usage).

use crate::model::{self, Env, Outcome};
use shima_core::settings::Style;
use shima_store::Store;
use std::io::BufRead;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    Window { open: Option<String> },
    Approve { id: String, hash: Option<String> },
    Set { id: String, key: String, value: String },
    SetSecret { id: String, key: String },
    Move { id: String, up: bool },
    Enable { id: String, on: bool },
    Style(Style),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Args {
    pub data_dir: Option<PathBuf>,
    pub cmd: Cmd,
}

const USAGE: &str = "usage: shima-settings [--data-dir <dir>] [--open <id> | --approve <id> [--hash <h>] | --set <id> <key> <value> | --set-secret <id> <key> | --move <id> up|down | --enable <id> | --disable <id> | --style notch|island]";

/// `data_dir_env`: `SHIMA_DATA_DIR` is set (the test commands need it or `--data-dir`).
pub fn parse(args: &[String], data_dir_env: bool) -> Result<Args, String> {
    let mut it = args.iter().cloned();
    let (mut data_dir, mut cmd) = (None, Cmd::Window { open: None });
    while let Some(flag) = it.next() {
        let mut next = || it.next().ok_or_else(|| format!("{flag} needs a value; {USAGE}"));
        match flag.as_str() {
            "--data-dir" => data_dir = Some(PathBuf::from(next()?)),
            "--open" => cmd = Cmd::Window { open: Some(next()?) },
            "--approve" => cmd = Cmd::Approve { id: next()?, hash: None },
            "--hash" => match &mut cmd {
                Cmd::Approve { hash, .. } => *hash = Some(next()?),
                _ => return Err(USAGE.into()),
            },
            "--set" => cmd = Cmd::Set { id: next()?, key: next()?, value: next()? },
            "--set-secret" => cmd = Cmd::SetSecret { id: next()?, key: next()? },
            "--move" => {
                let id = next()?;
                let up = match next()?.as_str() {
                    "up" => true,
                    "down" => false,
                    _ => return Err(USAGE.into()),
                };
                cmd = Cmd::Move { id, up };
            }
            "--enable" => cmd = Cmd::Enable { id: next()?, on: true },
            "--disable" => cmd = Cmd::Enable { id: next()?, on: false },
            "--style" => {
                let name = next()?;
                cmd = Cmd::Style(Style::from_name(&name).ok_or(USAGE)?);
            }
            _ => return Err(USAGE.into()),
        }
    }
    if !matches!(cmd, Cmd::Window { .. }) && data_dir.is_none() && !data_dir_env {
        return Err(format!(
            "--approve, --set, --set-secret, --move, --enable, --disable and --style are test commands: they need --data-dir <dir> or {}",
            shima_store::DATA_DIR_ENV
        ));
    }
    Ok(Args { data_dir, cmd })
}

impl Args {
    pub fn store(&self) -> Store {
        self.data_dir.as_deref().map_or_else(Store::from_env, Store::under)
    }
}

/// Run a dev/test command; returns the exit code and the line to print.
pub fn run(a: &Args, env: &dyn Env, stdin: impl BufRead) -> (i32, String) {
    let store = a.store();
    let manifest = |id: &str| model::installed(&store, id);
    let (what, r) = match &a.cmd {
        Cmd::Window { .. } => return (2, USAGE.into()),
        Cmd::Approve { id, hash } => {
            let shown = match hash {
                Some(h) => Ok(h.clone()),
                None => manifest(id).map(|m| m.consent_hash()),
            };
            (format!("approve {id} hash={}", shown.as_deref().unwrap_or("-")), shown.and_then(|h| model::approve(&store, env, id, &h)))
        }
        Cmd::Set { id, key, value } => (format!("set {id} {key}"), model::configurable(&store, id).and_then(|m| model::set_value(&store, env, &m, key, value))),
        Cmd::SetSecret { id, key } => {
            let line = stdin.lines().next().and_then(Result::ok).unwrap_or_default();
            let value = line.trim_end_matches('\r');
            (format!("set-secret {id} {key}"), manifest(id).and_then(|m| model::save_secret(&store, env, &m, key, Some(value))))
        }
        Cmd::Move { id, up } => (format!("move {id} {}", if *up { "up" } else { "down" }), model::move_plugin(&store, env, id, *up)),
        Cmd::Enable { id, on } => (format!("{} {id}", if *on { "enable" } else { "disable" }), model::set_enabled(&store, env, id, *on)),
        Cmd::Style(style) => (format!("style {}", style.as_str()), model::save_style(&store, env, *style)),
    };
    match r {
        Ok(o) => {
            let island = match o {
                Outcome::Applied => "applied".into(),
                Outcome::IslandOff => "not-running".into(),
                Outcome::IslandBusy => "busy".into(),
                Outcome::IslandError(e) => format!("error:{e}"),
            };
            (0, format!("OK {what} island={island}"))
        }
        Err(e) => (1, format!("ERROR {what} {e:?}")),
    }
}

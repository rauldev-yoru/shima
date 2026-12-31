//! What the settings window does, without egui, so the window and the dev/test CLI share it:
//! the plugin list (built-ins and installed plugins, in the user's order) with each plugin's
//! state, consent (approve, enable/disable, revoke), the order, the settings form, secrets, mutes
//! and the island's style and quiet hours. Every change is written through `shima_store` and then
//! announced to the running island over its pipe.

use serde_json::Value;
use shima_core::alerts::{MuteFor, MuteRule};
use shima_core::builtin;
use shima_core::consent::Consent;
use shima_core::manifest::{Manifest, command_line};
use shima_core::settings::{Field, FieldError, Kind, MAX_SECRET_BYTES, PluginSettings, QuietSpan, Style, parse_hhmm};
use shima_store::Store;
use shima_store::island::{self, Notice};
use shima_store::program::{self, ProgramError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A plugin's state as the running island reports it (pipe `plugins`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    pub state: String,
    pub last_error: Option<String>,
}

/// The world outside the window: clock, the island, `PATH`, the file manager. Tests use a fake.
pub trait Env {
    fn now_ms(&self) -> i64;
    fn notify(&self, n: &Notice) -> Outcome;
    fn runtime(&self) -> HashMap<String, Runtime>;
    /// The program the island would start for this plugin (the consent dialog shows it).
    fn resolve(&self, m: &Manifest, dir: &Path) -> Result<PathBuf, ProgramError>;
    fn open_folder(&self, dir: &Path);
}

/// How the island answered a notice: `{"ok":true,…}`, `{"ok":false,"error":…}` (e.g. the plugin
/// is not loaded), busy (the notice is queued and applied once the island's UI thread is free: it
/// answered `island busy`, or nothing within the client's timeout), or no island at all.
pub fn outcome(reply: std::io::Result<Option<String>>) -> Outcome {
    match reply {
        Ok(None) => Outcome::IslandOff,
        Ok(Some(line)) => {
            let v: Value = serde_json::from_str(&line).unwrap_or_default();
            match v["error"].as_str() {
                _ if v["ok"] == true => Outcome::Applied,
                Some(ISLAND_BUSY) => Outcome::IslandBusy,
                e => Outcome::IslandError(e.unwrap_or(&line).to_owned()),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Outcome::IslandBusy,
        Err(e) => Outcome::IslandError(e.to_string()),
    }
}

/// The island's answer when its UI thread did not take the command within its wait.
const ISLAND_BUSY: &str = "island busy";

pub struct System;

impl Env for System {
    fn now_ms(&self) -> i64 {
        shima_core::time::wall_ms()
    }

    fn notify(&self, n: &Notice) -> Outcome {
        outcome(island::notify(n))
    }

    fn runtime(&self) -> HashMap<String, Runtime> {
        let list: Vec<Value> = island::request("plugins").ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        list.iter()
            .filter_map(|p| {
                let rt = Runtime { state: p["state"].as_str()?.to_owned(), last_error: p["last_error"].as_str().map(String::from) };
                Some((p["id"].as_str()?.to_owned(), rt))
            })
            .collect()
    }

    fn resolve(&self, m: &Manifest, dir: &Path) -> Result<PathBuf, ProgramError> {
        program::resolve_program(m, dir)
    }

    fn open_folder(&self, dir: &Path) {
        #[cfg(windows)]
        let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
        #[cfg(not(windows))]
        let _ = dir;
    }
}

/// One plugin: a built-in, or a folder of the plugins folder. Everything the window shows about
/// it is read here, once per refresh, never per frame.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    /// Part of Shima ("Integrado"): no consent, no folder; only turned on or off.
    pub builtin: bool,
    pub dir: PathBuf,
    pub manifest: Result<Manifest, String>,
    pub consent: Consent,
    /// A required setting or secret is missing, or a stored value is invalid: the island won't
    /// start it until they are saved.
    pub needs_settings: bool,
    /// What the consent dialog says runs ([`what_runs`]); empty for an invalid manifest.
    pub runs: (String, Option<ProgramError>),
    /// The real folder when the plugin folder is a junction or symbolic link.
    pub link: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Invalid,
    Pending,
    Changed,
    Disabled,
    Active,
    NeedsSettings,
    Failed(Option<String>),
    /// Approved; not running right now (island off, starting, on demand…).
    Approved,
    /// A built-in that is on; not running right now.
    Enabled,
}

impl Entry {
    pub fn status(&self, rt: Option<&Runtime>) -> Status {
        match (&self.manifest, self.consent, rt.map(|r| r.state.as_str())) {
            (Err(_), ..) => Status::Invalid,
            (_, Consent::Pending, _) => Status::Pending,
            (_, Consent::Changed, _) => Status::Changed,
            (_, Consent::Disabled, _) => Status::Disabled,
            (_, Consent::Approved, Some("Running")) => Status::Active,
            (_, Consent::Approved, Some("NeedsSettings")) => Status::NeedsSettings,
            (_, Consent::Approved, _) if self.needs_settings => Status::NeedsSettings,
            (_, Consent::Approved, Some("Failed")) => Status::Failed(rt.and_then(|r| r.last_error.clone())),
            (_, Consent::Approved, _) if self.builtin => Status::Enabled,
            (_, Consent::Approved, _) => Status::Approved,
        }
    }
}

/// The built-in and installed plugins with their consent, in the user's order (what ranks them
/// on the island).
pub fn entries(store: &Store, env: &dyn Env) -> Vec<Entry> {
    let (consent, island, now_ms) = (store.consent(), store.island_settings(), env.now_ms());
    let needs = |m: &Manifest, id: &str| store.plugin_config(m, &store.plugin_settings(id), now_ms).is_err();
    let builtins = builtin::manifests().into_iter().map(|m| {
        let on = !island.disabled_builtins.contains(&m.id);
        let c = if on { Consent::Approved } else { Consent::Disabled };
        Entry {
            id: m.id.clone(),
            builtin: true,
            dir: PathBuf::new(),
            needs_settings: needs(&m, &m.id),
            manifest: Ok(m),
            consent: c,
            runs: (String::new(), Some(ProgramError::Builtin)),
            link: None,
        }
    });
    let installed = store.discover().into_iter().map(|d| {
        let id = d.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // The island loads the built-in under that id, never this folder.
        let manifest = d.manifest.and_then(|m| if builtin::is_builtin(&m.id) { Err(format!("id {:?} is taken by a built-in plugin", m.id)) } else { Ok(m) });
        let c = manifest.as_ref().map_or(Consent::Pending, |m| consent.decide(m, d.folder.as_deref()));
        let needs_settings = manifest.as_ref().is_ok_and(|m| needs(m, &id));
        let runs = manifest.as_ref().map_or_else(|_| (String::new(), None), |m| what_runs(env, m, &d.dir));
        let link = program::folder_link(&d.dir);
        Entry { id, builtin: false, dir: d.dir, manifest, consent: c, needs_settings, runs, link }
    });
    let mut all: Vec<Entry> = builtins.chain(installed).collect();
    let order = plugin_order(&island, &all);
    // The island loads no invalid folder: they go last, unranked, after the ones it orders.
    all.sort_by_key(|e| order.iter().position(|o| *o == e.id && e.manifest.is_ok()).unwrap_or(usize::MAX));
    all
}

fn plugin_order(island: &shima_core::settings::IslandSettings, all: &[Entry]) -> Vec<String> {
    let (installed, builtins) = split(all);
    island.order(&installed, &builtins)
}

/// The `(installed, builtins)` the island loads: valid manifests only (a folder named like a
/// built-in is invalid, see [`entries`]).
fn split(all: &[Entry]) -> (Vec<&str>, Vec<&str>) {
    shima_core::settings::split_builtins(all.iter().filter(|e| e.manifest.is_ok()).map(|e| (e.id.as_str(), e.builtin)))
}

/// Move plugin `id` one place up (or down) in the user's order; the island re-ranks at once.
pub fn move_plugin(store: &Store, env: &dyn Env, id: &str, up: bool) -> Done {
    let all = entries(store, env);
    let (installed, builtins) = split(&all);
    let mut s = store.island_settings();
    if !s.move_plugin(id, up, &installed, &builtins) {
        return Err(Refused::CannotMove(id.into()));
    }
    store.save_island_settings(&s)?;
    tell(env, Notice::IslandSettings)
}

/// "Buscar plugins": the island loads plugin folders added since it started and stops the ones
/// removed (the window reads the folder itself on every refresh).
pub fn rescan(env: &dyn Env) -> Outcome {
    env.notify(&Notice::Rescan)
}

/// What the consent dialog says runs: the resolved program and its args as one command line,
/// or the manifest's entry as written plus why it doesn't resolve.
pub fn what_runs(env: &dyn Env, m: &Manifest, dir: &Path) -> (String, Option<ProgramError>) {
    match env.resolve(m, dir) {
        Ok(p) => (command_line(&p.to_string_lossy(), &m.entry.args), None),
        Err(e) => (m.entry.display(), Some(e)),
    }
}

/// A change was saved; how the island took it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Applied,
    IslandOff,
    /// Queued: the island applies it as soon as its UI thread is free.
    IslandBusy,
    IslandError(String),
}

/// Why nothing was saved; `strings::refused` words it.
#[derive(Clone, Debug, PartialEq)]
pub enum Refused {
    /// These fields are wrong.
    Fields(Vec<(String, FieldError)>),
    NotInstalled(String),
    /// The manifest doesn't validate (the reason, as the validator gives it).
    BadManifest(String),
    NotApproved(String),
    /// Already first (or last): nothing to move.
    CannotMove(String),
    NotASetting(String),
    NotASecret(String),
    /// The manifest on disk is not the one the consent dialog showed: nothing was approved.
    ChangedWhileShown(String),
    /// The approval was revoked (and the island told), but deleting the secrets failed.
    SecretsLeft {
        dir: PathBuf,
        why: String,
    },
    /// Writing the file or the secret failed.
    Io(String),
}

impl From<std::io::Error> for Refused {
    fn from(e: std::io::Error) -> Self {
        Refused::Io(e.to_string())
    }
}

pub type Done = Result<Outcome, Refused>;

fn tell(env: &dyn Env, n: Notice) -> Done {
    Ok(env.notify(&n))
}

/// The manifest of the installed plugin `id`.
pub fn installed(store: &Store, id: &str) -> Result<Manifest, Refused> {
    store.find(id).ok_or_else(|| Refused::NotInstalled(id.into()))?.manifest.map_err(Refused::BadManifest)
}

/// A plugin whose settings the user can change: a built-in, else an installed one.
pub fn configurable(store: &Store, id: &str) -> Result<Manifest, Refused> {
    builtin::manifests().into_iter().find(|m| m.id == id).map_or_else(|| installed(store, id), Ok)
}

/// Approve the plugin, only if its manifest is still the one the consent dialog showed (its
/// `consent_hash`): the window doesn't poll, so the dialog may be hours old. Bound to the folder
/// as it is now (a reinstalled folder asks again).
pub fn approve(store: &Store, env: &dyn Env, id: &str, shown_hash: &str) -> Done {
    let d = store.find(id).ok_or_else(|| Refused::NotInstalled(id.into()))?;
    let m = d.manifest.map_err(Refused::BadManifest)?;
    if m.consent_hash() != shown_hash {
        return Err(Refused::ChangedWhileShown(id.into()));
    }
    let folder = d.folder.ok_or_else(|| Refused::Io(format!("{}: folder identity unreadable", d.dir.display())))?;
    let mut c = store.consent();
    c.approve(&m, &folder, env.now_ms());
    store.save_consent(&c)?;
    tell(env, Notice::Reload(id.into()))
}

pub fn set_enabled(store: &Store, env: &dyn Env, id: &str, enabled: bool) -> Done {
    if builtin::is_builtin(id) {
        // A built-in has no consent record: its off switch lives in the island's settings.
        let mut s = store.island_settings();
        s.disabled_builtins.retain(|d| d != id);
        if !enabled {
            s.disabled_builtins.push(id.into());
        }
        store.save_island_settings(&s)?;
        return tell(env, Notice::Reload(id.into()));
    }
    let mut c = store.consent();
    if !c.set_enabled(id, enabled) {
        return Err(Refused::NotApproved(id.into()));
    }
    store.save_consent(&c)?;
    tell(env, Notice::Reload(id.into()))
}

/// Withdraw the approval, have the island stop the plugin, then delete its secrets: once told,
/// the plugin can't write a secret back (a stopping session refuses `secrets/*`), and a failed
/// delete still leaves it revoked and stopped.
pub fn revoke(store: &Store, env: &dyn Env, id: &str) -> Done {
    let mut c = store.consent();
    c.revoke(id);
    store.save_consent(&c)?;
    let told = env.notify(&Notice::Reload(id.into()));
    let secrets = store.secrets(id);
    secrets.remove_all().map_err(|e| Refused::SecretsLeft { dir: secrets.dir().to_path_buf(), why: e.to_string() })?;
    Ok(told)
}

/// The records of a plugin whose folder is gone ("Limpiar"): consent, secrets, settings, data.
pub fn forget(store: &Store, id: &str) -> Result<(), Refused> {
    store.forget(id).map_err(Refused::from)
}

/// A form value: text for text, numbers and choices; a flag for booleans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Draft {
    Text(String),
    Bool(bool),
}

fn draft_of(f: &Field, v: Option<&Value>) -> Draft {
    match (&f.kind, v) {
        (Kind::Boolean, v) => Draft::Bool(v.and_then(Value::as_bool).unwrap_or(false)),
        (_, Some(Value::String(s))) => Draft::Text(s.clone()),
        (_, Some(v)) => Draft::Text(v.to_string()),
        (_, None) => Draft::Text(String::new()),
    }
}

/// The form for the plugin's non-secret settings: stored values, else defaults.
pub fn drafts(m: &Manifest, s: &PluginSettings) -> Vec<(String, Draft)> {
    m.settings.fields.iter().filter(|f| f.kind != Kind::Secret).map(|f| (f.key.clone(), draft_of(f, s.values.get(&f.key).or(f.default.as_ref())))).collect()
}

/// Validate `form` (the window passes only the fields the user changed) over the settings on disk
/// and save the result (mutes and the other keys are kept); nothing is saved on any error.
pub fn save_settings(store: &Store, env: &dyn Env, m: &Manifest, form: &[(String, Draft)]) -> Done {
    let mut s = store.plugin_settings(&m.id);
    let mut errors = Vec::new();
    for (key, d) in form {
        let Some(f) = m.settings.field(key) else { continue };
        let parsed = match d {
            Draft::Text(t) => f.parse_input(t),
            Draft::Bool(b) => Ok(Some(Value::Bool(*b))),
        };
        match parsed {
            Ok(Some(v)) => {
                s.values.insert(key.clone(), v);
            }
            Ok(None) => {
                s.values.remove(key);
            }
            Err(e) => errors.push((key.clone(), e)),
        }
    }
    if errors.is_empty()
        && let Err(e) = m.settings.effective(&s.values)
    {
        errors = e;
    }
    if !errors.is_empty() {
        return Err(Refused::Fields(errors));
    }
    store.save_plugin_settings(&m.id, &s)?;
    tell(env, Notice::SettingsChanged(m.id.clone()))
}

/// One setting from text (the CLI), through the same validation as the form.
pub fn set_value(store: &Store, env: &dyn Env, m: &Manifest, key: &str, text: &str) -> Done {
    let f = m.settings.field(key).filter(|f| f.kind != Kind::Secret).ok_or_else(|| Refused::NotASetting(key.into()))?;
    let mut form = drafts(m, &store.plugin_settings(&m.id));
    let d = if f.kind == Kind::Boolean { Draft::Bool(text.trim() == "true") } else { Draft::Text(text.into()) };
    if let Some(slot) = form.iter_mut().find(|(k, _)| k == key) {
        slot.1 = d;
    }
    save_settings(store, env, m, &form)
}

/// Store a secret the manifest declares, or delete it with `None`.
pub fn save_secret(store: &Store, env: &dyn Env, m: &Manifest, key: &str, value: Option<&str>) -> Done {
    if !m.settings.secret_keys().any(|k| k == key) {
        return Err(Refused::NotASecret(key.into()));
    }
    match value {
        Some("") => return Err(Refused::Fields(vec![(key.into(), FieldError::Required)])),
        Some(v) if v.len() > MAX_SECRET_BYTES => return Err(Refused::Fields(vec![(key.into(), FieldError::TooLong(MAX_SECRET_BYTES))])),
        _ => {}
    }
    store.secrets(&m.id).set(key, value)?;
    tell(env, Notice::SettingsChanged(m.id.clone()))
}

pub fn add_mute(store: &Store, env: &dyn Env, id: &str, pattern: &str, f: MuteFor) -> Done {
    let now = env.now_ms();
    let mut s = store.plugin_settings(id);
    if !s.add_mute(MuteRule::new(pattern.trim(), f, now), now) {
        return Err(Refused::Fields(vec![("pattern".into(), FieldError::WrongType)]));
    }
    store.save_plugin_settings(id, &s)?;
    tell(env, Notice::SettingsChanged(id.into()))
}

pub fn remove_mute(store: &Store, env: &dyn Env, id: &str, pattern: &str) -> Done {
    let mut s = store.plugin_settings(id);
    s.muted.retain(|m| m.pattern != pattern);
    store.save_plugin_settings(id, &s)?;
    tell(env, Notice::SettingsChanged(id.into()))
}

/// Quiet hours (`None` = off) and whether critical alerts pass them.
pub fn save_island(store: &Store, env: &dyn Env, quiet: Option<(&str, &str)>, crit_bypasses: bool) -> Done {
    if let Some((start, end)) = quiet {
        let errors: Vec<(String, FieldError)> =
            [("start", start), ("end", end)].into_iter().filter(|(_, v)| parse_hhmm(v).is_none()).map(|(k, _)| (k.into(), FieldError::WrongType)).collect();
        if !errors.is_empty() {
            return Err(Refused::Fields(errors));
        }
    }
    let mut s = store.island_settings();
    s.quiet_hours = quiet.map(|(start, end)| QuietSpan { start: start.trim().into(), end: end.trim().into() });
    s.crit_bypasses_quiet = crit_bypasses;
    store.save_island_settings(&s)?;
    tell(env, Notice::IslandSettings)
}

/// "Estilo": the running island takes the new shape at once, no restart.
pub fn save_style(store: &Store, env: &dyn Env, style: Style) -> Done {
    let mut s = store.island_settings();
    s.style.set(style);
    store.save_island_settings(&s)?;
    tell(env, Notice::IslandSettings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_ok_answer_counts_as_applied_and_busy_means_queued() {
        assert_eq!(outcome(Ok(Some(r#"{"ok":true,"cmd":"reload"}"#.into()))), Outcome::Applied);
        assert_eq!(outcome(Ok(Some(r#"{"ok":false,"error":"island busy"}"#.into()))), Outcome::IslandBusy);
        assert_eq!(outcome(Err(std::io::ErrorKind::TimedOut.into())), Outcome::IslandBusy);
        assert_eq!(outcome(Ok(Some(r#"{"ok":false,"error":"x is not loaded"}"#.into()))), Outcome::IslandError("x is not loaded".into()));
        assert_eq!(outcome(Ok(None)), Outcome::IslandOff);
    }
}

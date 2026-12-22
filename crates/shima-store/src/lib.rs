//! Shima's on-disk state, shared by `shima.exe` (the island and its plugin host) and
//! `shima-settings.exe`, so both read and write the same files the same way:
//!
//! | What | Where (Windows) |
//! |---|---|
//! | Installed plugins, one folder per id | `%LOCALAPPDATA%\Shima\plugins\<id>\` |
//! | Consent records (machine-local, like the plugins they approve) | `%LOCALAPPDATA%\Shima\consent.json` |
//! | `open_uri` schemes confirmed in the island (written by the island only) | `%LOCALAPPDATA%\Shima\schemes.json` |
//! | Secrets (DPAPI, per user) | `%LOCALAPPDATA%\Shima\secrets\<id>\` |
//! | Plugin logs | `%LOCALAPPDATA%\Shima\logs\plugins\` |
//! | The island's own log (`island.log`, rotated at 1 MiB, 3 files) | `%LOCALAPPDATA%\Shima\logs\` |
//! | Island settings (quiet hours) | `%APPDATA%\Shima\settings.json` |
//! | Plugin settings (+ its `muted` list), plugin data | `%APPDATA%\Shima\plugins\<id>\{settings.json,data\}` |
//!
//! `SHIMA_DATA_DIR=<dir>` moves all of it under `<dir>\Local` and `<dir>\Roaming` (tests and
//! dev runs never touch the user's real data). Off Windows the stand-in uses the XDG folders.
//! Nothing here is ever deleted on its own: the records of a plugin whose folder is gone stay
//! (ignored) until the user clears them ([`Store::orphans`], [`Store::forget`]).

pub mod island;
pub mod paths;
pub mod program;
pub mod secrets;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;
#[cfg(windows)]
pub mod winio;

use serde_json::Value;
use shima_core::builtin::is_builtin;
use shima_core::consent::{ConsentFile, SchemeFile};
use shima_core::manifest::{self, Manifest, id_ok};
use shima_core::settings::{FieldError, IslandSettings, Kind, PluginSettings};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const DATA_DIR_ENV: &str = "SHIMA_DATA_DIR";
/// Decrypted secrets are handed out in this wrapper (wiped on drop); re-exported so the exes
/// don't each depend on `zeroize`.
pub use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    /// Machine-local data (`%LOCALAPPDATA%\Shima`).
    pub local: PathBuf,
    /// Roaming user data (`%APPDATA%\Shima`).
    pub roaming: PathBuf,
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// A plugin found in the plugins folder; `manifest` is the reason when it can't be used.
#[derive(Clone, Debug)]
pub struct Discovered {
    pub dir: PathBuf,
    pub manifest: Result<Manifest, String>,
    /// [`folder_id`] of `dir` (what a consent record is bound to).
    pub folder: Option<String>,
}

/// What is left of a plugin whose folder is gone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Orphan {
    pub id: String,
    pub consent: bool,
    pub secrets: bool,
    /// Its settings and data folder.
    pub settings: bool,
}

/// Load and validate `<dir>/shima-plugin.json` for this Shima's version.
pub fn load_manifest(dir: &Path) -> Result<Manifest, String> {
    let path = dir.join(manifest::FILE_NAME);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    manifest::parse(&bytes, env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())
}

/// Identity of a folder that a delete + create under the same name doesn't keep: volume serial
/// + file index on Windows, device + inode elsewhere. Junctions are followed (the target counts).
#[cfg(windows)]
pub fn folder_id(dir: &Path) -> io::Result<String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle};
    // BACKUP_SEMANTICS: the only way to open a directory handle.
    let f = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(dir)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.map_err(io::Error::other)?;
    Ok(format!("{:08x}-{:08x}{:08x}", info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}

#[cfg(not(windows))]
pub fn folder_id(dir: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(dir)?;
    Ok(format!("{:x}-{:x}", m.dev(), m.ino()))
}

/// A temp name beside `path`, unique per process and call: the island and the settings window
/// may write the same file at the same time.
pub(crate) fn temp_beside(path: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)))
}

/// Write `bytes` to a new file, flushed to disk before it is closed.
pub(crate) fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Write through a unique sibling temp file (synced) and a rename, so a reader never sees half
/// a file, not even after a power cut.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temp_beside(path);
    let written = write_synced(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

fn read_or_empty(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

fn to_json<T: serde::Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_default()
}

/// Sub-folder names of `dir` that are plugin ids.
fn id_dirs(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| id_ok(n)).collect()
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

impl Store {
    /// The user's folders, or `$SHIMA_DATA_DIR/{Local,Roaming}`.
    pub fn from_env() -> Store {
        if let Some(d) = env_dir(DATA_DIR_ENV) {
            return Store::under(&d);
        }
        let home = || env_dir("HOME").unwrap_or_else(std::env::temp_dir);
        if cfg!(windows) {
            let local = env_dir("LOCALAPPDATA").unwrap_or_else(std::env::temp_dir);
            let roaming = env_dir("APPDATA").unwrap_or_else(|| local.clone());
            Store { local: local.join("Shima"), roaming: roaming.join("Shima") }
        } else {
            let local = env_dir("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local/share"));
            let roaming = env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config"));
            Store { local: local.join("shima"), roaming: roaming.join("shima") }
        }
    }

    pub fn under(root: &Path) -> Store {
        Store { local: root.join("Local"), roaming: root.join("Roaming") }
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.local.join("plugins")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.island_logs_dir().join("plugins")
    }

    pub fn island_logs_dir(&self) -> PathBuf {
        self.local.join("logs")
    }

    fn consent_file(&self) -> PathBuf {
        self.local.join("consent.json")
    }

    fn island_settings_file(&self) -> PathBuf {
        self.roaming.join("settings.json")
    }

    fn plugin_settings_file(&self, id: &str) -> PathBuf {
        self.roaming.join("plugins").join(id).join("settings.json")
    }

    /// The plugin's own data folder (`initialize.plugin.dataDir`), created on demand.
    pub fn plugin_data_dir(&self, id: &str) -> io::Result<PathBuf> {
        let d = self.roaming.join("plugins").join(id).join("data");
        std::fs::create_dir_all(&d)?;
        Ok(d)
    }

    /// Every sub-folder of the plugins folder that has a manifest, by folder name. The folder
    /// must be named after the manifest's `id` (settings, secrets and consent are keyed by it).
    pub fn discover(&self) -> Vec<Discovered> {
        let Ok(rd) = std::fs::read_dir(self.plugins_dir()) else { return Vec::new() };
        let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.join(manifest::FILE_NAME).is_file()).collect();
        dirs.sort();
        dirs.into_iter()
            .map(|dir| {
                let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let manifest = load_manifest(&dir)
                    .and_then(|m| if m.id == folder { Ok(m) } else { Err(format!("the folder {folder:?} must be named after the plugin id {:?}", m.id)) });
                let folder = folder_id(&dir).ok();
                Discovered { dir, manifest, folder }
            })
            .collect()
    }

    /// The installed plugin `id`, if its folder exists.
    pub fn find(&self, id: &str) -> Option<Discovered> {
        self.discover().into_iter().find(|d| d.dir.file_name().is_some_and(|n| n == id))
    }

    /// Consent, secrets or settings of plugins whose folder is gone, by id. They are ignored
    /// (a plugin installed again under the id starts Pending) and kept until [`Self::forget`].
    /// Built-ins have no folder but are never orphans: "Limpiar" must not delete their settings
    /// or data.
    pub fn orphans(&self) -> Vec<Orphan> {
        let mut found: BTreeMap<String, Orphan> = BTreeMap::new();
        let mut mark = |id: String, set: fn(&mut Orphan)| set(found.entry(id.clone()).or_insert_with(|| Orphan { id, ..Orphan::default() }));
        for id in self.consent().plugins.into_keys() {
            mark(id, |o| o.consent = true);
        }
        for id in id_dirs(&self.local.join("secrets")) {
            mark(id, |o| o.secrets = true);
        }
        for id in id_dirs(&self.roaming.join("plugins")) {
            mark(id, |o| o.settings = true);
        }
        found.into_values().filter(|o| !is_builtin(&o.id) && !self.plugins_dir().join(&o.id).exists()).collect()
    }

    /// The user's "Limpiar" on an orphan: its consent record, secrets, settings and data go.
    /// Refused once a folder of that id exists again (that plugin's records are not orphans) and
    /// for a built-in's id.
    pub fn forget(&self, id: &str) -> io::Result<()> {
        if !id_ok(id) || is_builtin(id) || self.plugins_dir().join(id).exists() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{id} is installed or built in")));
        }
        let mut c = self.consent();
        if c.plugins.contains_key(id) {
            c.revoke(id);
            self.save_consent(&c)?;
        }
        remove_dir(&self.local.join("secrets").join(id))?;
        remove_dir(&self.roaming.join("plugins").join(id))
    }

    pub fn consent(&self) -> ConsentFile {
        ConsentFile::parse(&read_or_empty(&self.consent_file()))
    }

    pub fn save_consent(&self, c: &ConsentFile) -> io::Result<()> {
        write_atomic(&self.consent_file(), &to_json(c))
    }

    /// The island's confirmed `open_uri` schemes (only the island writes them).
    pub fn schemes(&self) -> SchemeFile {
        SchemeFile::parse(&read_or_empty(&self.local.join("schemes.json")))
    }

    pub fn save_schemes(&self, s: &SchemeFile) -> io::Result<()> {
        write_atomic(&self.local.join("schemes.json"), &to_json(s))
    }

    /// The settings window's hand-off pipe for this data folder (one window per folder): a
    /// stable name, so its first instance is the single-instance guard.
    pub fn settings_pipe(&self) -> String {
        let hash = shima_core::manifest::sha256_hex(self.local.to_string_lossy().as_bytes());
        format!(r"\\.\pipe\shima-settings-{}", &hash[..16])
    }

    pub fn plugin_settings(&self, id: &str) -> PluginSettings {
        PluginSettings::parse(&read_or_empty(&self.plugin_settings_file(id)))
    }

    pub fn save_plugin_settings(&self, id: &str, s: &PluginSettings) -> io::Result<()> {
        write_atomic(&self.plugin_settings_file(id), &to_json(s))
    }

    pub fn island_settings(&self) -> IslandSettings {
        IslandSettings::parse(&read_or_empty(&self.island_settings_file()))
    }

    pub fn save_island_settings(&self, s: &IslandSettings) -> io::Result<()> {
        write_atomic(&self.island_settings_file(), &to_json(s))
    }

    /// What the plugin gets in `initialize.settings` with these stored settings, or every field
    /// the user still has to fill in: an invalid or missing required value, or a required secret
    /// not stored. Until then the plugin waits for its settings instead of starting.
    pub fn plugin_config(&self, m: &Manifest, s: &PluginSettings, now_ms: i64) -> Result<Value, Vec<(String, FieldError)>> {
        let secrets = self.secrets(&m.id);
        let missing = m.settings.fields.iter().filter(|f| f.required && f.kind == Kind::Secret && !secrets.has(&f.key)).map(|f| (f.key.clone(), FieldError::Required));
        match s.for_plugin(&m.settings, now_ms) {
            Ok(v) => {
                let missing: Vec<_> = missing.collect();
                if missing.is_empty() { Ok(v) } else { Err(missing) }
            }
            Err(mut e) => {
                e.extend(missing);
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempStore;

    #[test]
    fn discovery_keys_plugins_by_folder_and_reports_unusable_ones() {
        let t = TempStore::new("discover");
        let plugins = t.store.plugins_dir();
        let manifest = |id: &str| format!(r#"{{"id": "{id}", "name": "x", "version": "1.0.0", "shimaApi": 1, "entry": "x.exe"}}"#);
        for (folder, text) in [("alpha", manifest("alpha")), ("beta", manifest("other")), ("gamma", "{".into())] {
            std::fs::create_dir_all(plugins.join(folder)).unwrap();
            std::fs::write(plugins.join(folder).join(manifest::FILE_NAME), text).unwrap();
        }
        std::fs::create_dir_all(plugins.join("no-manifest")).unwrap();
        let found = t.store.discover();
        let summary: Vec<(String, bool)> = found.iter().map(|d| (d.dir.file_name().unwrap().to_string_lossy().into_owned(), d.manifest.is_ok())).collect();
        assert_eq!(summary, [("alpha".into(), true), ("beta".into(), false), ("gamma".into(), false)]);
        assert!(found[1].manifest.as_ref().unwrap_err().contains("named after the plugin id"));
    }

    #[test]
    fn a_plugin_waits_for_a_required_secret_as_for_a_required_value() {
        let t = TempStore::new("config");
        let m = manifest::parse(
            br#"{"id": "demo", "name": "Demo", "version": "1.0.0", "shimaApi": 1, "entry": "demo.exe", "permissions": ["secrets"],
                "settings": {"type": "object", "required": ["token", "url"], "properties": {"token": {"type": "string", "writeOnly": true}, "url": {"type": "string"}}}}"#,
            "0.1.0",
        )
        .unwrap();
        let mut s = PluginSettings::default();
        assert_eq!(t.store.plugin_config(&m, &s, 0).unwrap_err(), [("url".into(), FieldError::Required), ("token".into(), FieldError::Required)]);
        s.values.insert("url".into(), "https://x.example".into());
        t.store.secrets("demo").set("token", Some("tok")).unwrap();
        assert_eq!(t.store.plugin_config(&m, &s, 0).unwrap()["url"], "https://x.example");
    }

    #[test]
    fn records_of_a_removed_plugin_are_ignored_kept_and_cleared_only_on_request() {
        use shima_core::consent::Consent;
        let t = TempStore::new("orphans");
        let dir = t.store.plugins_dir().join("demo");
        let install = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(manifest::FILE_NAME), r#"{"id": "demo", "name": "Demo", "version": "1.0.0", "shimaApi": 1, "entry": "demo.exe"}"#).unwrap();
        };
        install(&dir);
        let d = t.store.find("demo").unwrap();
        let mut c = t.store.consent();
        c.approve(d.manifest.as_ref().unwrap(), d.folder.as_deref().unwrap(), 0);
        t.store.save_consent(&c).unwrap();
        t.store.secrets("demo").set("token", Some("tok-1")).unwrap();
        t.store.save_plugin_settings("demo", &PluginSettings::default()).unwrap();
        assert!(t.store.orphans().is_empty());
        // Deleted and installed again (the old folder is moved away first, so the new one can't
        // reuse its identity).
        let old = t.root.join("old-demo");
        std::fs::rename(&dir, &old).unwrap();
        assert_eq!(t.store.orphans(), [Orphan { id: "demo".into(), consent: true, secrets: true, settings: true }]);
        install(&dir);
        std::fs::remove_dir_all(&old).unwrap();
        let d = t.store.find("demo").unwrap();
        assert_eq!(t.store.consent().decide(d.manifest.as_ref().unwrap(), d.folder.as_deref()), Consent::Pending, "a stale record approves nothing");
        assert!(t.store.orphans().is_empty() && t.store.forget("demo").is_err(), "an installed plugin's records are not orphans");
        std::fs::remove_dir_all(&dir).unwrap();
        t.store.forget("demo").unwrap();
        assert!(t.store.orphans().is_empty() && !t.store.secrets("demo").has("token") && !t.store.roaming.join("plugins/demo").exists());
        let leftovers: Vec<_> = std::fs::read_dir(&t.store.local).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
        assert!(leftovers.is_empty(), "atomic writes leave no temp file");
    }

    #[test]
    fn a_built_in_is_never_an_orphan_and_its_data_is_never_cleared() {
        let t = TempStore::new("builtin-orphans");
        let mut s = PluginSettings::default();
        s.values.insert("lyricsOnline".into(), true.into());
        t.store.save_plugin_settings("music", &s).unwrap();
        let data = t.store.plugin_data_dir("music").unwrap();
        std::fs::write(data.join("lyrics.json"), "{}").unwrap();
        t.store.save_plugin_settings("clock", &PluginSettings::default()).unwrap();
        assert!(t.store.orphans().is_empty(), "no folder under plugins, still not an orphan");
        assert!(t.store.forget("music").is_err() && t.store.forget("clock").is_err());
        assert!(t.store.plugin_settings("music").values["lyricsOnline"] == true && data.join("lyrics.json").exists());
    }
}

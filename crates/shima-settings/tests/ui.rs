//! Headless UI tests of the settings window: widgets found by accessible label (AccessKit, the
//! same names UIA exposes on Windows), effects checked on disk and in what the island is told,
//! PNG snapshots of the key screens. Plus the dev/test CLI, which runs the same model calls.
//!
//! Snapshots live in `tests/snapshots/`. Update with `UPDATE_SNAPSHOTS=1 cargo test`.
//! Adapter: egui_kittest prefers a CPU adapter (lavapipe/llvmpipe) for reproducible pixels;
//! set `WNL_KITTEST_GPU=1` to render on the first discrete/integrated GPU instead (see README).

use eframe::{egui_wgpu, wgpu};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, HarnessBuilder};
use shima_core::consent::Consent;
use shima_core::manifest::{Interpreter, Manifest};
use shima_core::settings::{QuietSpan, Style};
use shima_settings::model::{Env, Outcome, Runtime};
use shima_settings::strings as s;
use shima_settings::{SettingsApp, cli, egui};
use shima_store::island::Notice;
use shima_store::load_manifest;
use shima_store::program::ProgramError;
use shima_store::testing::TempStore;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SIZE: egui::Vec2 = egui::vec2(760.0, 560.0);
/// A fixed "now" (2027-01-15 08:00 UTC) so mute countdowns are stable in snapshots.
const NOW: i64 = 1_800_000_000_000;

fn builder() -> HarnessBuilder<SettingsApp> {
    // No mouse cursor in snapshots: keeps them about the UI, not about where the last click was.
    let b = Harness::builder().with_size(SIZE).with_pixels_per_point(1.0).with_render_cursor(false);
    if std::env::var_os("WNL_KITTEST_GPU").is_some() { b.wgpu_setup(gpu_setup()) } else { b.wgpu() }
}

/// Prefer a real GPU (discrete > integrated) over llvmpipe.
fn gpu_setup() -> egui_wgpu::WgpuSetup {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.native_adapter_selector = Some(Arc::new(|adapters, _surface| {
        let mut v: Vec<_> = adapters.iter().collect();
        v.sort_by_key(|a| match a.get_info().device_type {
            wgpu::DeviceType::DiscreteGpu => 0,
            wgpu::DeviceType::IntegratedGpu => 1,
            wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
            wgpu::DeviceType::Cpu => 3,
        });
        let a = v.first().map(|a| (*a).clone()).ok_or("no adapter")?;
        eprintln!("kittest adapter: {:?}", a.get_info());
        Ok(a)
    }));
    egui_wgpu::WgpuSetup::CreateNew(setup)
}

/// Where the fake `PATH` lookup says hello's program is: a fixed path, so snapshots don't
/// depend on the temporary folder.
const HELLO_EXE: &str = r"C:\Users\me\AppData\Local\Shima\plugins\hello\hello.exe";

/// The island, as far as the window can tell: records what it is told. `no_program`: the
/// plugin's program doesn't resolve. `answer`: what the island replies (default: applied).
#[derive(Clone, Default)]
struct Fake {
    told: Arc<Mutex<Vec<Notice>>>,
    no_program: bool,
    answer: Option<Outcome>,
}

impl Env for Fake {
    fn now_ms(&self) -> i64 {
        NOW
    }

    fn notify(&self, n: &Notice) -> Outcome {
        self.told.lock().unwrap().push(n.clone());
        self.answer.clone().unwrap_or(Outcome::Applied)
    }

    fn runtime(&self) -> HashMap<String, Runtime> {
        HashMap::new()
    }

    fn resolve(&self, _m: &Manifest, _dir: &Path) -> Result<PathBuf, ProgramError> {
        if self.no_program { Err(ProgramError::NotOnPath(Interpreter::Python)) } else { Ok(HELLO_EXE.into()) }
    }

    fn open_folder(&self, _dir: &Path) {}
}

impl Fake {
    fn told(&self) -> Vec<Notice> {
        self.told.lock().unwrap().clone()
    }
}

/// A temporary store with the `hello` example installed (`edit` changes its manifest).
struct Fixture(TempStore);

impl Fixture {
    fn with(name: &str, approved: bool, edit: impl FnOnce(&mut serde_json::Value)) -> Fixture {
        let t = TempStore::new(&format!("settings-{name}"));
        let dir = t.store.plugins_dir().join("hello");
        std::fs::create_dir_all(&dir).unwrap();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello/shima-plugin.json");
        let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        edit(&mut manifest);
        std::fs::write(dir.join("shima-plugin.json"), manifest.to_string()).unwrap();
        if approved {
            let d = t.store.find("hello").unwrap();
            let mut c = t.store.consent();
            c.approve(d.manifest.as_ref().unwrap(), d.folder.as_deref().unwrap(), 0);
            t.store.save_consent(&c).unwrap();
        }
        Fixture(t)
    }

    fn new(name: &str, approved: bool) -> Fixture {
        Fixture::with(name, approved, |_| {})
    }

    fn harness(&self, env: &Fake, open: Option<&str>) -> Harness<'static, SettingsApp> {
        let (store, env, open) = (self.0.store.clone(), env.clone(), open.map(String::from));
        let mut h = builder().build_eframe(move |_cc| SettingsApp::new(store, Box::new(env), open.as_deref()));
        h.run();
        h
    }

    fn store(&self) -> &shima_store::Store {
        &self.0.store
    }

    fn consent(&self) -> Consent {
        let d = self.store().find("hello").unwrap();
        self.store().consent().decide(d.manifest.as_ref().unwrap(), d.folder.as_deref())
    }

    /// Rewrite hello's manifest on disk.
    fn edit(&self, edit: impl FnOnce(&mut serde_json::Value)) {
        let path = self.store().plugins_dir().join("hello").join("shima-plugin.json");
        let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        edit(&mut manifest);
        std::fs::write(path, manifest.to_string()).unwrap();
    }
}

fn set_text(h: &mut Harness<'_, SettingsApp>, label: &str, text: &str) {
    h.get_by_label(label).set_text_value_accesskit(text);
    h.run();
}

fn click(h: &mut Harness<'_, SettingsApp>, label: &str) {
    h.get_by_label(label).click_accesskit();
    h.run();
}

#[test]
fn a_pending_plugin_runs_only_after_the_consent_dialog_is_approved() {
    let (f, env) = (Fixture::new("consent", false), Fake::default());
    let mut h = f.harness(&env, None);
    click(&mut h, &s::list_item(Some(1), "Hello", s::STATE_PENDING, false));
    click(&mut h, s::REVIEW);
    h.get_by_label(&s::consent_title("Hello"));
    h.get_by_label(HELLO_EXE);
    h.get_by_label(s::CONSENT_NOT_PINNED);
    h.get_by_label(&s::permission("secrets", &[]));
    h.get_by_label("token");
    h.get_by_label(s::CONSENT_NATIVE);
    h.snapshot("consent_dialog");
    click(&mut h, s::CANCEL);
    assert_eq!((f.consent(), env.told()), (Consent::Pending, vec![]), "cancel approves nothing");
    click(&mut h, s::REVIEW);
    click(&mut h, s::APPROVE);
    assert_eq!((f.consent(), env.told()), (Consent::Approved, vec![Notice::Reload("hello".into())]));
    h.get_by_label(&s::list_item(Some(1), "Hello", s::STATE_APPROVED, false));
    click(&mut h, s::DISABLE);
    assert_eq!(f.consent(), Consent::Disabled);
}

#[test]
fn a_later_launch_asking_for_a_plugin_selects_it_in_the_running_window() {
    let (f, env) = (Fixture::new("requests", true), Fake::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let (store, env2) = (f.store().clone(), env.clone());
    let mut h = builder().build_eframe(move |_cc| SettingsApp::new(store, Box::new(env2), None).with_requests(rx));
    h.run();
    assert!(h.query_by_label("Hello").is_none(), "nothing selected yet");
    tx.send("hello".into()).unwrap();
    h.run();
    h.get_by_label("Hello");
    // Typing a secret, then asked again for the same plugin (kept) and for another one: the
    // window says so instead of dropping what was typed.
    set_text(&mut h, "Token de ejemplo", "tok-a-medias");
    tx.send("hello".into()).unwrap();
    tx.send("otro".into()).unwrap();
    h.run();
    h.get_by_label(&s::asked_for("otro"));
    h.get_by_label("Hello");
}

#[test]
fn the_consent_dialog_warns_when_the_program_does_not_resolve() {
    let f = Fixture::new("no-program", false);
    let h = f.harness(&Fake { no_program: true, ..Fake::default() }, Some("hello"));
    h.get_by_label(&s::program_error(&ProgramError::NotOnPath(Interpreter::Python)));
}

#[test]
fn a_missing_required_secret_shows_falta_configurar_until_it_is_saved() {
    let (f, env) = (Fixture::with("needs", true, |m| m["settings"]["required"] = serde_json::json!(["token"])), Fake::default());
    let mut h = f.harness(&env, Some("hello"));
    h.get_by_label(&s::list_item(Some(1), "Hello", s::STATE_NEEDS_SETTINGS, false));
    set_text(&mut h, "Token de ejemplo", "tok-123456");
    click(&mut h, &s::save_secret("Token de ejemplo"));
    h.get_by_label(&s::list_item(Some(1), "Hello", s::STATE_APPROVED, false));
}

#[test]
fn the_settings_form_refuses_invalid_values_inline_and_secrets_are_never_shown_back() {
    let (f, env) = (Fixture::new("form", true), Fake::default());
    let mut h = f.harness(&env, Some("hello"));
    set_text(&mut h, "Saludo", "un saludo de más de veinticuatro letras");
    click(&mut h, s::SAVE_SETTINGS);
    h.get_by_label("Máximo 24 caracteres.");
    h.snapshot("settings_form_error");
    assert!(f.store().plugin_settings("hello").values.is_empty() && env.told().is_empty(), "nothing saved");
    set_text(&mut h, "Saludo", "Buenas");
    click(&mut h, s::SAVE_SETTINGS);
    assert_eq!(f.store().plugin_settings("hello").values.get("greeting"), Some(&serde_json::json!("Buenas")));
    assert!(h.query_by_label("Máximo 24 caracteres.").is_none());
    set_text(&mut h, "Token de ejemplo", "tok-123456");
    click(&mut h, &s::save_secret("Token de ejemplo"));
    assert_eq!(f.store().secrets("hello").get("token").unwrap().as_deref().map(String::as_str), Some("tok-123456"));
    h.get_by_label(s::SECRET_STORED);
    assert_eq!(h.get_by_label("Token de ejemplo").accesskit_node().value().unwrap_or_default(), "", "the input empties once saved");
    assert_eq!(env.told(), vec![Notice::SettingsChanged("hello".into()); 2]);
    click(&mut h, &s::clear_secret("Token de ejemplo"));
    assert_eq!(f.store().secrets("hello").get("token").unwrap(), None);
}

#[test]
fn mute_rules_are_added_for_a_duration_listed_and_removed() {
    let (f, env) = (Fixture::new("mutes", true), Fake::default());
    let mut h = f.harness(&env, Some("hello"));
    set_text(&mut h, s::MUTE_PATTERN, "disk*");
    click(&mut h, s::MUTE_FOR);
    click(&mut h, s::mute_for(shima_core::alerts::MuteFor::EightHours));
    click(&mut h, s::MUTE_ADD);
    set_text(&mut h, s::MUTE_PATTERN, "oom");
    click(&mut h, s::MUTE_FOR);
    click(&mut h, s::mute_for(shima_core::alerts::MuteFor::Forever));
    click(&mut h, s::MUTE_ADD);
    set_text(&mut h, s::MUTE_PATTERN, "a*b");
    click(&mut h, s::MUTE_ADD);
    h.get_by_label("disk* · quedan 8 h");
    h.get_by_label("oom · siempre");
    h.get_by_label(s::BAD_PATTERN);
    h.snapshot("mute_rules");
    let muted = f.store().plugin_settings("hello").muted;
    assert_eq!(muted.iter().map(|m| (m.pattern.as_str(), m.until_ms)).collect::<Vec<_>>(), [("disk*", Some(NOW + 8 * 3_600_000)), ("oom", None)]);
    click(&mut h, &s::remove_mute("disk*"));
    assert_eq!(f.store().plugin_settings("hello").muted.len(), 1);
    assert_eq!(env.told().len(), 3, "two adds and one removal reach the island; the bad pattern doesn't");
}

#[test]
fn quiet_hours_need_valid_times_and_reach_the_island() {
    let (f, env) = (Fixture::new("quiet", true), Fake::default());
    let mut h = f.harness(&env, None);
    click(&mut h, s::NAV_ISLAND);
    click(&mut h, s::QUIET_ENABLED);
    set_text(&mut h, s::QUIET_START, "25:00");
    click(&mut h, s::SAVE_ISLAND);
    h.get_by_label(s::BAD_TIME);
    h.snapshot("island_quiet_hours");
    assert!(f.store().island_settings().quiet_hours.is_none());
    set_text(&mut h, s::QUIET_START, "22:30");
    click(&mut h, s::CRIT_BYPASS);
    click(&mut h, s::SAVE_ISLAND);
    let saved = f.store().island_settings();
    assert_eq!((saved.quiet_hours, saved.crit_bypasses_quiet), (Some(QuietSpan { start: "22:30".into(), end: "07:00".into() }), false));
    assert_eq!(env.told(), vec![Notice::IslandSettings]);
}

#[test]
fn the_style_applies_on_one_click_and_reaches_the_island() {
    let (f, env) = (Fixture::new("style", true), Fake::default());
    let mut h = f.harness(&env, None);
    click(&mut h, s::NAV_ISLAND);
    assert_eq!(f.store().island_settings().style.get(), Style::Island, "the island is the default until F7e");
    click(&mut h, &s::style_name(s::STYLE_ISLAND));
    assert!(env.told().is_empty(), "the style already shown is not saved again");
    click(&mut h, &s::style_name(s::STYLE_NOTCH));
    assert_eq!(f.store().island_settings().style.get(), Style::Notch);
    assert_eq!(env.told(), vec![Notice::IslandSettings]);
    // A save that fails leaves the radio on the saved style: the same click retries it.
    let file = f.store().roaming.join("settings.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    click(&mut h, &s::style_name(s::STYLE_ISLAND));
    std::fs::remove_dir(&file).unwrap();
    click(&mut h, &s::style_name(s::STYLE_ISLAND));
    assert_eq!(f.store().island_settings().style.get(), Style::Island);
    let argv = ["--data-dir", f.0.root.to_str().unwrap(), "--style", "notch"].map(String::from);
    let (code, line) = cli::run(&cli::parse(&argv, false).unwrap(), &env, std::io::empty());
    assert_eq!((code, line.as_str(), f.store().island_settings().style.get()), (0, "OK style notch island=applied", Style::Notch));
    assert!(cli::parse(&["--data-dir", "x", "--style", "pill"].map(String::from), false).is_err());
}

#[test]
fn the_dev_cli_needs_a_test_data_folder_and_reads_secrets_from_stdin() {
    let (f, env) = (Fixture::new("cli", false), Fake::default());
    let argv = |extra: &[&str]| extra.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let refused = cli::parse(&argv(&["--approve", "hello"]), false).unwrap_err();
    assert!(refused.contains("--data-dir"), "never on the user's real data: {refused}");
    let args = |extra: &[&str]| cli::parse(&argv(&[&["--data-dir", f.0.root.to_str().unwrap()], extra].concat()), false).unwrap();
    let hash = load_manifest(&f.store().plugins_dir().join("hello")).unwrap().consent_hash();
    assert_eq!(cli::run(&args(&["--approve", "hello"]), &env, &b""[..]), (0, format!("OK approve hello hash={hash} island=applied")));
    assert_eq!(f.consent(), Consent::Approved);
    assert_eq!(cli::run(&args(&["--set", "hello", "greeting", "Buenas"]), &env, &b""[..]).0, 0);
    assert_eq!(cli::run(&args(&["--set-secret", "hello", "token"]), &env, &b"tok-from-stdin\r\n"[..]).0, 0);
    assert_eq!(f.store().secrets("hello").get("token").unwrap().as_deref().map(String::as_str), Some("tok-from-stdin"));
    assert_eq!(cli::run(&args(&["--set-secret", "hello", "greeting"]), &env, &b"x\n"[..]).0, 1, "only declared secrets");
    // A built-in's settings too (the music built-in's lyrics folder).
    assert_eq!(cli::run(&args(&["--set", "music", "lyricsFolder", "C:\\lrc"]), &env, &b""[..]).0, 0);
    assert_eq!(f.store().plugin_settings("music").values["lyricsFolder"], "C:\\lrc");
}

#[test]
fn approve_takes_only_the_manifest_the_dialog_showed() {
    let (f, env) = (Fixture::new("toctou", false), Fake::default());
    let mut h = f.harness(&env, Some("hello"));
    h.get_by_label(&s::consent_title("Hello"));
    // Changed on disk while the dialog is open (the window doesn't poll).
    f.edit(|m| m["permissions"].as_array_mut().unwrap().push("media".into()));
    click(&mut h, s::APPROVE);
    assert_eq!((f.consent(), env.told()), (Consent::Pending, vec![]), "nothing approved");
    let (changed, _) = s::refused(&shima_settings::model::Refused::ChangedWhileShown("hello".into()));
    assert!(!h.query_all_by_label(&changed).collect::<Vec<_>>().is_empty());
    // The dialog is back, now with what the manifest asks for.
    h.get_by_label(&s::permission("media", &[]));
    click(&mut h, s::APPROVE);
    assert_eq!(f.consent(), Consent::Approved);
}

#[test]
fn records_of_a_removed_plugin_are_listed_until_cleared_by_the_user() {
    let (f, env) = (Fixture::new("orphans", true), Fake::default());
    // "old" was approved, given a secret and settings, then its folder was deleted.
    let mut c = f.store().consent();
    let record = c.plugins["hello"].clone();
    c.plugins.insert("old".into(), record);
    f.store().save_consent(&c).unwrap();
    f.store().secrets("old").set("token", Some("tok-123456")).unwrap();
    f.store().save_plugin_settings("old", &Default::default()).unwrap();
    let mut h = f.harness(&env, None);
    h.get_by_label(s::ORPHANS_TITLE);
    h.get_by_label(&s::orphan_row(&shima_store::Orphan { id: "old".into(), consent: true, secrets: true, settings: true }));
    h.snapshot("orphans");
    click(&mut h, &s::clean_orphan("old"));
    h.get_by_label(&s::orphan_cleaned("old"));
    assert!(h.query_by_label(s::ORPHANS_TITLE).is_none());
    assert!(f.store().orphans().is_empty() && !f.store().consent().plugins.contains_key("old") && !f.store().secrets("old").has("token"));
    assert_eq!(f.consent(), Consent::Approved, "the installed plugin's records stay");
}

#[cfg(unix)]
#[test]
fn the_consent_dialog_shows_where_a_linked_plugin_folder_points() {
    let f = Fixture::new("link", false);
    let (dir, real) = (f.store().plugins_dir().join("hello"), f.0.root.join("elsewhere"));
    std::fs::rename(&dir, &real).unwrap();
    std::os::unix::fs::symlink(&real, &dir).unwrap();
    let h = f.harness(&Fake::default(), Some("hello"));
    h.get_by_label(&s::folder_link(&real.canonicalize().unwrap()));
}

#[cfg(unix)]
#[test]
fn a_revoke_whose_secrets_cannot_be_deleted_still_revokes_and_tells_the_island_first() {
    use std::os::unix::fs::PermissionsExt;
    let (f, env) = (Fixture::new("revoke", true), Fake::default());
    f.store().secrets("hello").set("token", Some("tok-123456")).unwrap();
    let secrets = f.store().local.join("secrets");
    // The plugin's folder can't be unlinked from a read-only parent.
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o555)).unwrap();
    let r = shima_settings::model::revoke(f.store(), &env, "hello");
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(r, Err(shima_settings::model::Refused::SecretsLeft { .. })), "{r:?}");
    assert_eq!((f.consent(), env.told()), (Consent::Pending, vec![Notice::Reload("hello".into())]));
}

#[test]
fn the_built_in_clock_is_listed_integrado_and_the_order_rescan_and_focus_reach_disk_and_island() {
    let (f, env) = (Fixture::new("order", true), Fake::default());
    let mut h = f.harness(&env, Some("clock"));
    h.get_by_label(s::BUILTIN);
    h.get_by_label(s::BUILTIN_HINT);
    assert!(h.query_by_label(s::REVOKE).is_none() && h.query_by_label(s::OPEN_FOLDER).is_none(), "a built-in is only turned off");
    // Installed plugins come before built-ins until the user moves them.
    click(&mut h, &s::move_up("Reloj"));
    assert_eq!(f.store().island_settings().plugin_order, ["clock", "hello", "music"]);
    h.get_by_label(&s::list_item(Some(1), "Reloj", s::STATE_ENABLED, true));
    h.snapshot("builtin_order");
    click(&mut h, s::DISABLE);
    assert_eq!(f.store().island_settings().disabled_builtins, ["clock"]);
    // A plugin copied in while the window is open: listed on "Buscar plugins", which also tells
    // the island; another one: listed when the window gets the focus back.
    let copy = |id: &str| {
        let dir = f.store().plugins_dir().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(f.store().plugins_dir().join("hello/shima-plugin.json")).unwrap()).unwrap();
        m["id"] = id.into();
        m["name"] = id.into();
        std::fs::write(dir.join("shima-plugin.json"), m.to_string()).unwrap();
    };
    copy("nuevo");
    click(&mut h, s::RESCAN);
    h.get_by_label(&s::list_item(Some(4), "nuevo", s::STATE_PENDING, false));
    h.get_by_label(s::RESCAN_DONE);
    h.snapshot("rescan");
    copy("otro");
    h.event(egui::Event::WindowFocused(true));
    h.run();
    h.get_by_label(&s::list_item(Some(5), "otro", s::STATE_PENDING, false));
    assert_eq!(env.told(), vec![Notice::IslandSettings, Notice::Reload("clock".into()), Notice::Rescan]);
}

#[test]
fn a_focus_refresh_never_changes_what_the_consent_dialog_approves() {
    let (f, env) = (Fixture::new("toctou-focus", false), Fake::default());
    let mut h = f.harness(&env, Some("hello"));
    h.get_by_label(&s::consent_title("Hello"));
    // Rewritten while the window had no focus; the click that focuses it lands on "Aprobar".
    f.edit(|m| m["permissions"].as_array_mut().unwrap().push("media".into()));
    h.event(egui::Event::WindowFocused(true));
    h.run();
    assert!(h.query_by_label(&s::permission("media", &[])).is_none(), "the dialog still shows what it opened with");
    click(&mut h, s::APPROVE);
    assert_eq!((f.consent(), env.told()), (Consent::Pending, vec![]), "the new manifest is never approved unseen");
    h.get_by_label(&s::permission("media", &[]));
}

#[test]
fn rescan_reports_a_busy_or_failing_island_as_such() {
    let f = Fixture::new("rescan-outcomes", true);
    for (answer, text, detail) in [(Outcome::IslandBusy, s::RESCAN_BUSY, None), (Outcome::IslandError("a: bad".into()), s::RESCAN_ERROR, Some("a: bad"))] {
        let env = Fake { answer: Some(answer), ..Fake::default() };
        let mut h = f.harness(&env, None);
        click(&mut h, s::RESCAN);
        h.get_by_label(text);
        if let Some(d) = detail {
            h.get_by_label(&s::detail(d));
        }
        assert!(h.query_by_label(s::RESCAN_DONE).is_none());
    }
}

#[test]
fn only_plugins_the_island_loads_are_numbered_and_a_folder_named_like_a_built_in_shows_why() {
    let (f, env) = (Fixture::new("numbering", true), Fake::default());
    let dir = f.store().plugins_dir().join("clock");
    std::fs::create_dir_all(&dir).unwrap();
    let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(f.store().plugins_dir().join("hello/shima-plugin.json")).unwrap()).unwrap();
    m["id"] = "clock".into();
    std::fs::write(dir.join("shima-plugin.json"), m.to_string()).unwrap();
    let mut h = f.harness(&env, Some("music"));
    h.get_by_label(&s::list_item(Some(1), "Hello", s::STATE_APPROVED, false));
    h.get_by_label(&s::list_item(Some(2), "Reloj", s::STATE_ENABLED, true));
    h.get_by_label(&s::list_item(Some(3), "Música", s::STATE_ENABLED, true));
    assert!(h.get_by_label(&s::move_down("Música")).accesskit_node().is_disabled(), "last of the ranked ones");
    // The music built-in's details: where it connects and its lyrics settings (online off).
    h.get_by_label(&s::connects_to(&["lrclib.net".into()]));
    h.get_by_label("Letras en línea (lrclib.net)");
    click(&mut h, &s::list_item(None, "clock", s::STATE_INVALID, false));
    let why = shima_settings::model::entries(f.store(), &env).into_iter().find(|e| e.id == "clock" && !e.builtin).unwrap().manifest.unwrap_err();
    h.get_by_label(&s::invalid_manifest(&why));
}

#[test]
fn saving_the_form_writes_only_what_the_user_changed() {
    let (f, env) = (Fixture::new("changed-only", true), Fake::default());
    let mut h = f.harness(&env, Some("music"));
    // The island stores "Activar letras" while the window shows the old value (no focus event:
    // the island never takes the focus).
    let mut on = f.store().plugin_settings("music");
    on.values.insert("lyricsOnline".into(), true.into());
    f.store().save_plugin_settings("music", &on).unwrap();
    set_text(&mut h, "Carpeta de letras (.lrc)", "C:\\lrc");
    click(&mut h, s::SAVE_SETTINGS);
    let saved = f.store().plugin_settings("music").values;
    assert_eq!((saved.get("lyricsOnline"), saved.get("lyricsFolder")), (Some(&true.into()), Some(&"C:\\lrc".into())));
    // The refresh after saving shows it.
    assert_eq!(h.get_by_label("Letras en línea (lrclib.net)").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
}

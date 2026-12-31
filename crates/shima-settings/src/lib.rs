//! shima-settings: the on-demand settings window (egui), a separate process so the resident
//! island never links egui. Pages: **Plugins** (built-in and installed plugins with their state,
//! in the user's order with "Subir" / "Bajar", "Buscar plugins", the consent dialog,
//! enable/disable/revoke, the settings form generated from the manifest's schema, secrets and
//! alert mutes) and **Isla** (the style, notch or island, applied at once; global quiet hours). Every change goes through [`model`] (shared
//! with the dev/test CLI in [`cli`]) and is announced to the running island over its pipe. The
//! window reads everything again when it gets the focus back (no folder watching).
//!
//! * [`SettingsApp::ui`] draws everything into any `egui::Ui`: eframe calls it from the exe,
//!   tests from an `egui_kittest::Harness`.
//! * The outside world (clock, island, file manager) is the injected [`model::Env`].
//! * Every interactive widget has an accessible name from [`strings`] (kittest and UIA find
//!   widgets by them).

pub mod cli;
pub mod launch;
pub mod model;
pub mod strings;

pub use eframe::egui;

use egui::{Color32, RichText, Stroke};
use model::{Done, Draft, Entry, Env, Outcome, Refused, Runtime, Status};
use shima_core::alerts::MuteFor;
use shima_core::consent::Consent;
use shima_core::manifest::{Manifest, Program};
use shima_core::settings::{FieldError, Kind, PluginSettings, Style};
use shima_core::theme::{Rgba, Theme};
use shima_store::program::ProgramError;
use shima_store::{Orphan, Store, Zeroizing};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use strings as s;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Plugins,
    Island,
}

/// The selected plugin's editable state, and what it shows from disk (read on select and after
/// every change, never per frame).
struct Form {
    id: String,
    drafts: Vec<(String, Draft)>,
    /// The settings on disk as the form last read them: a draft still equal to its entry is
    /// one the user didn't touch. Saving writes only the others, so a value the island stored
    /// meanwhile (the music page's "Activar letras") is never overwritten by a stale draft.
    loaded: Vec<(String, Draft)>,
    errors: HashMap<String, FieldError>,
    /// Secret inputs (never pre-filled: stored values are not shown back).
    secrets: HashMap<String, Zeroizing<String>>,
    /// Secret keys with a stored value.
    stored: HashSet<String>,
    /// Stored settings (for the mute list).
    saved: PluginSettings,
    mute_pattern: String,
    mute_for: MuteFor,
    mute_error: bool,
}

struct IslandForm {
    style: Style,
    enabled: bool,
    start: String,
    end: String,
    crit: bool,
    bad: Vec<String>,
}

/// The last result line: Spanish text, whether it is an error, and the technical reason.
struct Banner {
    text: String,
    error: bool,
    detail: Option<String>,
}

/// What the consent dialog shows, read once when it opens: refreshes (focus, the island asking)
/// never change it, so "Aprobar" approves exactly what was on screen.
struct Review {
    id: String,
    manifest: Manifest,
    runs: (String, Option<ProgramError>),
    link: Option<PathBuf>,
}

impl Review {
    fn of(e: &Entry) -> Option<Review> {
        Some(Review { id: e.id.clone(), manifest: e.manifest.as_ref().ok()?.clone(), runs: e.runs.clone(), link: e.link.clone() })
    }
}

pub struct SettingsApp {
    store: Store,
    env: Box<dyn Env>,
    pub page: Page,
    entries: Vec<Entry>,
    runtime: HashMap<String, Runtime>,
    /// Records of plugins whose folder is gone.
    orphans: Vec<Orphan>,
    /// `(id, built-in?)`: an installed folder may carry a built-in's id (shown invalid).
    selected: Option<(String, bool)>,
    /// The open consent dialog.
    consent_for: Option<Review>,
    form: Option<Form>,
    island: IslandForm,
    status: Option<Banner>,
    styled: bool,
    /// Plugins later launches asked to show (`--open` while this window runs).
    requests: Option<std::sync::mpsc::Receiver<String>>,
}

fn color(c: Rgba) -> Color32 {
    let u = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(u(c.r), u(c.g), u(c.b), u(c.a))
}

/// The island's dark tokens applied to egui.
pub fn visuals() -> egui::Visuals {
    let t = Theme::dark();
    let mut v = egui::Visuals::dark();
    v.panel_fill = color(t.bg);
    v.window_fill = color(t.surface);
    v.window_stroke = Stroke::new(1.0, color(t.rim.over(t.bg)));
    v.faint_bg_color = color(t.surface);
    v.extreme_bg_color = color(t.field);
    v.widgets.noninteractive.fg_stroke.color = color(t.text);
    v.widgets.inactive.fg_stroke.color = color(t.text);
    v.hyperlink_color = color(t.accent);
    v.warn_fg_color = color(t.warn);
    v.error_fg_color = color(t.crit);
    v.selection.bg_fill = color(t.accent.alpha(0.30).over(t.bg));
    v.selection.stroke = Stroke::new(1.0, color(t.accent));
    for (w, fill) in [(&mut v.widgets.inactive, t.control), (&mut v.widgets.hovered, t.control_hover), (&mut v.widgets.active, t.control_active)] {
        w.bg_fill = color(fill);
        w.weak_bg_fill = w.bg_fill;
    }
    v
}

fn status_text(st: &Status) -> (&'static str, Rgba) {
    let t = Theme::dark();
    match st {
        Status::Invalid => (s::STATE_INVALID, t.crit),
        Status::Pending => (s::STATE_PENDING, t.warn),
        Status::Changed => (s::STATE_CHANGED, t.warn),
        Status::Disabled => (s::STATE_DISABLED, t.secondary),
        Status::Active => (s::STATE_ACTIVE, t.ok),
        Status::NeedsSettings => (s::STATE_NEEDS_SETTINGS, t.warn),
        Status::Failed(_) => (s::STATE_FAILED, t.crit),
        Status::Approved => (s::STATE_APPROVED, t.info),
        Status::Enabled => (s::STATE_ENABLED, t.info),
    }
}

impl SettingsApp {
    /// `open`: select this plugin at start (and open its consent dialog when it waits for one).
    pub fn new(store: Store, env: Box<dyn Env>, open: Option<&str>) -> Self {
        let isl = store.island_settings();
        let island = IslandForm {
            style: isl.style.get(),
            enabled: isl.quiet_hours.is_some(),
            start: isl.quiet_hours.as_ref().map_or(s::QUIET_DEFAULT.0.into(), |q| q.start.clone()),
            end: isl.quiet_hours.as_ref().map_or(s::QUIET_DEFAULT.1.into(), |q| q.end.clone()),
            crit: isl.crit_bypasses_quiet,
            bad: Vec::new(),
        };
        let mut app = SettingsApp {
            store,
            env,
            page: Page::Plugins,
            entries: Vec::new(),
            runtime: HashMap::new(),
            orphans: Vec::new(),
            selected: None,
            consent_for: None,
            form: None,
            island,
            status: None,
            styled: false,
            requests: None,
        };
        app.refresh();
        if let Some(id) = open {
            app.open(id);
        }
        app
    }

    /// Show the plugins that later launches ask for (see `launch::single_instance`).
    pub fn with_requests(mut self, rx: std::sync::mpsc::Receiver<String>) -> Self {
        self.requests = Some(rx);
        self
    }

    /// Select plugin `id` on the plugins page, with its consent dialog when it waits for one.
    fn open(&mut self, id: &str) {
        (self.page, self.status) = (Page::Plugins, None);
        let builtin = self.entry(id).is_some_and(|e| e.builtin);
        self.select(id, builtin);
        if let Some(e) = self.entry(id).filter(|e| matches!(e.consent, Consent::Pending | Consent::Changed)) {
            self.consent_for = Review::of(e);
        }
    }

    /// Re-read everything shown from disk and the island (after start and every change).
    fn refresh(&mut self) {
        self.entries = model::entries(&self.store, self.env.as_ref());
        self.runtime = self.env.runtime();
        self.orphans = self.store.orphans();
        self.load_form();
    }

    /// What the selected plugin's form shows from disk: which secrets are stored, its mutes, and
    /// the settings the user hasn't changed.
    fn load_form(&mut self) {
        let Some(id) = self.form.as_ref().map(|f| f.id.clone()) else { return };
        let secrets = self.store.secrets(&id);
        let manifest = self.entry(&id).and_then(|e| e.manifest.as_ref().ok());
        let keys = manifest.map(|m| m.settings.secret_keys().map(String::from).collect::<Vec<_>>());
        let saved = self.store.plugin_settings(&id);
        let on_disk = manifest.map(|m| model::drafts(m, &saved));
        let Some(form) = self.form.as_mut() else { return };
        form.stored = keys.unwrap_or_default().into_iter().filter(|k| secrets.has(k)).collect();
        if let Some(on_disk) = on_disk {
            for (key, draft) in &mut form.drafts {
                let untouched = form.loaded.iter().any(|(k, d)| k == key && d == draft);
                if let Some((_, d)) = on_disk.iter().find(|(k, _)| k == key).filter(|_| untouched) {
                    *draft = d.clone();
                }
            }
            form.loaded = on_disk;
        }
        form.saved = saved;
    }

    /// The plugin the island loads under `id` (a folder carrying a built-in's id is invalid and
    /// never this one).
    fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id && e.manifest.is_ok())
    }

    /// The selected plugin's form holds something not saved yet (a changed setting, a typed
    /// secret, a mute pattern).
    fn form_dirty(&self) -> bool {
        let Some(f) = &self.form else { return false };
        f.drafts != f.loaded || f.secrets.values().any(|v| !v.is_empty()) || !f.mute_pattern.is_empty()
    }

    fn select(&mut self, id: &str, builtin: bool) {
        self.selected = Some((id.into(), builtin));
        self.form = self.entry(id).filter(|e| e.builtin == builtin).and_then(|e| e.manifest.as_ref().ok()).map(|m| {
            let drafts = model::drafts(m, &self.store.plugin_settings(id));
            Form {
                id: id.into(),
                loaded: drafts.clone(),
                drafts,
                errors: HashMap::new(),
                secrets: HashMap::new(),
                stored: HashSet::new(),
                saved: PluginSettings::default(),
                mute_pattern: String::new(),
                mute_for: MuteFor::OneHour,
                mute_error: false,
            }
        });
        self.load_form();
    }

    /// Show how a change went; `Fields` errors are returned for the form that caused them.
    fn report(&mut self, r: Done) -> Vec<(String, FieldError)> {
        let (text, error, detail, fields) = match r {
            Ok(Outcome::Applied) => (s::APPLIED.to_owned(), false, None, Vec::new()),
            Ok(Outcome::IslandOff) => (s::ISLAND_OFF.to_owned(), false, None, Vec::new()),
            Ok(Outcome::IslandBusy) => (s::ISLAND_BUSY.to_owned(), false, None, Vec::new()),
            Ok(Outcome::IslandError(e)) => (s::ISLAND_ERROR.to_owned(), true, Some(e), Vec::new()),
            Err(Refused::Fields(f)) => (s::FIX_FIELDS.to_owned(), true, None, f),
            Err(r) => {
                let (text, detail) = s::refused(&r);
                (text, true, detail, Vec::new())
            }
        };
        self.status = Some(Banner { text, error, detail });
        self.refresh();
        fields
    }

    /// Draw the whole window. Works in eframe and in an `egui_kittest::Harness`.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let asked: Vec<String> = self.requests.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for id in asked.into_iter().filter(|id| shima_core::manifest::id_ok(id)) {
            // The island asked because the plugin's state changed since this window last read it.
            self.refresh();
            if self.form.as_ref().is_some_and(|f| f.id == id) {
                continue; // already shown: keep what the user is typing
            }
            if self.consent_for.is_some() || self.form_dirty() {
                // Never swap a consent dialog or an unsaved form from under the user.
                self.status = Some(Banner { text: s::asked_for(&id), error: false, detail: None });
                continue;
            }
            self.open(&id);
        }
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true)))) {
            // Back to the window: plugins may have been copied in, or the island changed states.
            self.refresh();
        }
        if !std::mem::replace(&mut self.styled, true) {
            ctx.set_visuals_of(egui::Theme::Dark, visuals());
            ctx.set_theme(egui::Theme::Dark);
        }
        egui::Panel::top("nav").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(s::WINDOW_TITLE);
                ui.add_space(16.0);
                for (page, label) in [(Page::Plugins, s::NAV_PLUGINS), (Page::Island, s::NAV_ISLAND)] {
                    if ui.selectable_label(self.page == page, label).clicked() {
                        self.page = page;
                        self.status = None;
                    }
                }
            });
            if let Some(b) = &self.status {
                let t = Theme::dark();
                ui.label(RichText::new(&b.text).color(color(if b.error { t.crit } else { t.ok })));
                if let Some(d) = &b.detail {
                    ui.label(RichText::new(s::detail(d)).small().color(color(t.secondary)));
                }
            }
            ui.add_space(4.0);
        });
        match self.page {
            Page::Plugins => self.plugins_page(ui),
            Page::Island => {
                egui::CentralPanel::default().show(ui, |ui| self.island_page(ui));
            }
        }
        if let Some(review) = self.consent_for.take() {
            self.consent_dialog(&ctx, review);
        }
    }

    fn plugins_page(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("plugin-list").exact_size(230.0).show(ui, |ui| {
            ui.add_space(6.0);
            if ui.button(s::RESCAN).clicked() {
                let (text, error, detail) = match model::rescan(self.env.as_ref()) {
                    Outcome::Applied => (s::RESCAN_DONE, false, None),
                    Outcome::IslandOff => (s::RESCAN_OFF, false, None),
                    Outcome::IslandBusy => (s::RESCAN_BUSY, false, None),
                    Outcome::IslandError(e) => (s::RESCAN_ERROR, true, Some(e)),
                };
                self.status = Some(Banner { text: text.into(), error, detail });
                self.refresh();
            }
            ui.add_space(4.0);
            if self.entries.iter().all(|e| e.builtin) {
                ui.label(s::NO_PLUGINS);
                ui.label(RichText::new(self.store.plugins_dir().display().to_string()).small());
            }
            let mut pick = None;
            // Numbered like the island ranks them: it loads no invalid folder.
            let mut rank = 0;
            for e in &self.entries {
                let name = e.manifest.as_ref().map_or(e.id.as_str(), |m| m.name.as_str());
                let (state, tone) = status_text(&e.status(self.runtime.get(&e.id)));
                let position = e.manifest.is_ok().then(|| {
                    rank += 1;
                    rank
                });
                let text = RichText::new(s::list_item(position, name, state, e.builtin)).color(color(tone));
                let key = (e.id.clone(), e.builtin);
                if ui.selectable_label(self.selected.as_ref() == Some(&key), text).clicked() {
                    pick = Some(key);
                }
            }
            if let Some((id, builtin)) = pick {
                self.status = None;
                self.select(&id, builtin);
            }
            self.orphans_list(ui);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            let shown = self.selected.as_ref().and_then(|(id, b)| self.entries.iter().find(|e| e.id == *id && e.builtin == *b)).cloned();
            egui::ScrollArea::vertical().show(ui, |ui| match shown {
                Some(e) => self.details(ui, &e),
                None => {
                    ui.label(s::SELECT_PLUGIN);
                }
            });
        });
    }

    /// Records of removed plugins, kept (ignored) until the user clears them.
    fn orphans_list(&mut self, ui: &mut egui::Ui) {
        if self.orphans.is_empty() {
            return;
        }
        let t = Theme::dark();
        ui.add_space(12.0);
        ui.separator();
        ui.label(RichText::new(s::ORPHANS_TITLE).strong());
        ui.label(RichText::new(s::ORPHANS_HINT).small().color(color(t.secondary)));
        let mut clean = None;
        for o in &self.orphans {
            ui.horizontal_wrapped(|ui| {
                ui.label(s::orphan_row(o));
                if ui.button(s::CLEAN).accessible_name(s::clean_orphan(&o.id)).clicked() {
                    clean = Some(o.id.clone());
                }
            });
        }
        if let Some(id) = clean {
            match model::forget(&self.store, &id) {
                Ok(()) => {
                    self.status = Some(Banner { text: s::orphan_cleaned(&id), error: false, detail: None });
                    self.refresh();
                }
                Err(r) => {
                    self.report(Err(r));
                }
            }
        }
    }

    fn details(&mut self, ui: &mut egui::Ui, e: &Entry) {
        let st = e.status(self.runtime.get(&e.id));
        let (state, tone) = status_text(&st);
        let small = |ui: &mut egui::Ui, why: &str| ui.label(RichText::new(s::detail(why)).small().color(color(Theme::dark().secondary)));
        let m = match &e.manifest {
            Ok(m) => m,
            Err(why) => {
                ui.heading(&e.id);
                ui.label(RichText::new(state).color(color(tone)));
                ui.label(s::invalid_manifest(why));
                small(ui, why);
                return;
            }
        };
        ui.horizontal(|ui| {
            ui.heading(&m.name);
            if e.builtin {
                let t = Theme::dark();
                egui::Frame::new().fill(color(t.fill(shima_core::view::Tone::Info))).corner_radius(9.0).inner_margin(egui::Margin::symmetric(8, 1)).show(ui, |ui| {
                    ui.label(RichText::new(s::BUILTIN).small().strong().color(color(t.on_fill(shima_core::view::Tone::Info))));
                });
            }
        });
        ui.label(RichText::new(s::id_version(&m.id, &m.version)).color(color(Theme::dark().secondary)));
        if e.builtin {
            ui.label(RichText::new(s::BUILTIN_HINT).color(color(Theme::dark().secondary)));
        }
        if let Some(d) = &m.description {
            ui.label(d);
        }
        if !m.network_hosts.is_empty() {
            ui.label(RichText::new(s::connects_to(&m.network_hosts)).color(color(Theme::dark().secondary)));
        }
        ui.label(RichText::new(state).strong().color(color(tone)));
        if let Status::Failed(Some(why)) = &st {
            ui.label(s::failure(why));
            small(ui, why);
        }
        if st == Status::Changed {
            ui.label(s::CHANGED_HINT);
        }
        if st == Status::NeedsSettings {
            ui.label(s::NEEDS_SETTINGS_HINT);
        }
        ui.horizontal(|ui| {
            let mut done = None;
            match e.consent {
                Consent::Pending | Consent::Changed => {
                    if ui.button(s::REVIEW).clicked() {
                        self.status = None;
                        self.consent_for = Review::of(e);
                    }
                }
                Consent::Approved | Consent::Disabled => {
                    let enabled = e.consent == Consent::Approved;
                    if ui.button(if enabled { s::DISABLE } else { s::ENABLE }).clicked() {
                        done = Some(model::set_enabled(&self.store, self.env.as_ref(), &e.id, !enabled));
                    }
                    if !e.builtin && ui.button(s::REVOKE).clicked() {
                        done = Some(model::revoke(&self.store, self.env.as_ref(), &e.id));
                    }
                }
            }
            if !e.builtin && ui.button(s::OPEN_FOLDER).clicked() {
                self.env.open_folder(&e.dir);
            }
            if let Some(r) = done {
                self.report(r);
            }
        });
        self.order_row(ui, e, &m.name);
        ui.add_space(8.0);
        if self.form.as_ref().is_some_and(|f| f.id == e.id) {
            self.settings_section(ui, m);
            self.secrets_section(ui, m);
            if m.allows("alerts") {
                self.mutes_section(ui, m);
            }
        }
    }

    /// "Subir" / "Bajar": the plugin's place in the order the island ranks by (valid entries only,
    /// as numbered in the list).
    fn order_row(&mut self, ui: &mut egui::Ui, e: &Entry, name: &str) {
        let ranked: Vec<&Entry> = self.entries.iter().filter(|x| x.manifest.is_ok()).collect();
        let at = ranked.iter().position(|x| x.id == e.id).unwrap_or(0);
        let last = ranked.len().saturating_sub(1);
        let mut done = None;
        ui.horizontal(|ui| {
            for (up, text, label, can) in [(true, s::MOVE_UP, s::move_up(name), at > 0), (false, s::MOVE_DOWN, s::move_down(name), at < last)] {
                if ui.add_enabled(can, egui::Button::new(text)).accessible_name(label).clicked() {
                    done = Some(model::move_plugin(&self.store, self.env.as_ref(), &e.id, up));
                }
            }
        });
        ui.label(RichText::new(s::ORDER_HINT).color(color(Theme::dark().secondary)));
        if let Some(r) = done {
            self.report(r);
        }
    }

    fn error_line(ui: &mut egui::Ui, text: String) {
        ui.label(RichText::new(text).color(color(Theme::dark().crit)));
    }

    fn settings_section(&mut self, ui: &mut egui::Ui, m: &Manifest) {
        let Some(form) = self.form.as_mut() else { return };
        if form.drafts.is_empty() {
            return;
        }
        ui.separator();
        ui.label(RichText::new(s::SECTION_SETTINGS).strong());
        for (key, draft) in &mut form.drafts {
            let Some(f) = m.settings.field(key) else { continue };
            ui.add_space(4.0);
            match draft {
                Draft::Bool(b) => {
                    ui.checkbox(b, f.title.as_str());
                }
                Draft::Text(text) => {
                    let l = ui.label(&f.title);
                    match &f.kind {
                        Kind::Choice(options) => {
                            egui::ComboBox::from_id_salt(f.key.as_str())
                                .selected_text(text.clone())
                                .show_ui(ui, |ui| {
                                    for o in options {
                                        // Also closes on an accessibility click (UIA Invoke), which a pointer-less click doesn't.
                                        if ui.selectable_value(text, o.clone(), o.as_str()).clicked() {
                                            ui.close();
                                        }
                                    }
                                })
                                .response
                                .labelled_by(l.id);
                        }
                        _ => {
                            ui.add(egui::TextEdit::singleline(text).desired_width(280.0)).labelled_by(l.id);
                        }
                    }
                }
            }
            if let Some(d) = &f.description {
                ui.label(RichText::new(d).color(color(Theme::dark().secondary)));
            }
            if let Some(err) = form.errors.get(&f.key) {
                Self::error_line(ui, s::field_error(&f.kind, err));
            }
        }
        ui.add_space(4.0);
        if ui.button(s::SAVE_SETTINGS).clicked() {
            let changed: Vec<(String, Draft)> = form.drafts.iter().filter(|kd| !form.loaded.contains(kd)).cloned().collect();
            let r = model::save_settings(&self.store, self.env.as_ref(), m, &changed);
            let fields = self.report(r);
            if let Some(form) = self.form.as_mut() {
                form.errors = fields.into_iter().collect();
            }
        }
    }

    fn secrets_section(&mut self, ui: &mut egui::Ui, m: &Manifest) {
        let fields: Vec<_> = m.settings.fields.iter().filter(|f| f.kind == Kind::Secret).cloned().collect();
        if fields.is_empty() {
            return;
        }
        ui.separator();
        ui.label(RichText::new(s::SECTION_SECRETS).strong());
        for f in fields {
            let stored = self.form.as_ref().is_some_and(|form| form.stored.contains(&f.key));
            let mut done = None;
            ui.add_space(4.0);
            let title = ui
                .horizontal(|ui| {
                    let t = Theme::dark();
                    let l = ui.label(&f.title);
                    ui.label(RichText::new(if stored { s::SECRET_STORED } else { s::SECRET_EMPTY }).color(color(if stored { t.ok } else { t.secondary })));
                    l.id
                })
                .inner;
            if let Some(d) = &f.description {
                ui.label(RichText::new(d).color(color(Theme::dark().secondary)));
            }
            ui.horizontal(|ui| {
                let Some(form) = self.form.as_mut() else { return };
                let value = form.secrets.entry(f.key.clone()).or_default();
                ui.add(egui::TextEdit::singleline(&mut **value).password(true).desired_width(220.0)).labelled_by(title);
                if ui.button(s::SAVE).accessible_name(s::save_secret(&f.title)).clicked() {
                    done = Some((model::save_secret(&self.store, self.env.as_ref(), m, &f.key, Some(value.as_str())), true));
                }
                if stored && ui.button(s::CLEAR).accessible_name(s::clear_secret(&f.title)).clicked() {
                    done = Some((model::save_secret(&self.store, self.env.as_ref(), m, &f.key, None), false));
                }
            });
            if let Some((r, saved)) = done {
                let ok = r.is_ok();
                let fields = self.report(r);
                if let Some(form) = self.form.as_mut() {
                    // A stored secret is never shown back: the input empties once it is saved.
                    if ok && saved {
                        form.secrets.remove(&f.key);
                    }
                    form.errors.remove(&f.key);
                    form.errors.extend(fields);
                }
            }
            if let Some(err) = self.form.as_ref().and_then(|form| form.errors.get(&f.key)) {
                Self::error_line(ui, s::field_error(&f.kind, err));
            }
        }
    }

    fn mutes_section(&mut self, ui: &mut egui::Ui, m: &Manifest) {
        ui.separator();
        ui.label(RichText::new(s::SECTION_MUTES).strong());
        let now = self.env.now_ms();
        let live = self.form.as_ref().map(|f| f.saved.live_mutes(now)).unwrap_or_default();
        let mut done = None;
        if live.is_empty() {
            ui.label(s::NO_MUTES);
        }
        for rule in &live {
            ui.horizontal(|ui| {
                ui.label(s::mute_row(&rule.pattern, &s::mute_left(rule.until_ms.map(|u| u - now))));
                if ui.button(s::REMOVE).accessible_name(s::remove_mute(&rule.pattern)).clicked() {
                    done = Some(model::remove_mute(&self.store, self.env.as_ref(), &m.id, &rule.pattern));
                }
            });
        }
        let Some(form) = self.form.as_mut() else { return };
        // Label on its own line, like the settings fields: the row would not fit beside it.
        let pattern = ui.label(s::MUTE_PATTERN).id;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut form.mute_pattern).desired_width(140.0)).labelled_by(pattern);
            let l = ui.label(s::MUTE_FOR);
            egui::ComboBox::from_id_salt("mute-for")
                .selected_text(s::mute_for(form.mute_for))
                .show_ui(ui, |ui| {
                    for f in [MuteFor::OneHour, MuteFor::EightHours, MuteFor::Forever] {
                        if ui.selectable_value(&mut form.mute_for, f, s::mute_for(f)).clicked() {
                            ui.close();
                        }
                    }
                })
                .response
                .labelled_by(l.id);
            if ui.button(s::MUTE_ADD).clicked() {
                done = Some(model::add_mute(&self.store, self.env.as_ref(), &m.id, &form.mute_pattern, form.mute_for));
            }
        });
        if self.form.as_ref().is_some_and(|f| f.mute_error) {
            Self::error_line(ui, s::BAD_PATTERN.into());
        }
        if let Some(r) = done {
            let bad = !self.report(r).is_empty();
            if let Some(form) = self.form.as_mut() {
                form.mute_error = bad;
                if !bad {
                    form.mute_pattern.clear();
                }
            }
        }
    }

    fn island_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new(s::STYLE_TITLE).strong());
        ui.label(RichText::new(s::STYLE_HINT).color(color(Theme::dark().secondary)));
        let picked = ui.horizontal(|ui| {
            let mut picked = None;
            for (style, label) in [(Style::Notch, s::STYLE_NOTCH), (Style::Island, s::STYLE_ISLAND)] {
                // The page's own nav entry is also "Isla": the name says which control this is.
                if ui.radio(self.island.style == style, label).accessible_name(s::style_name(label)).clicked() && self.island.style != style {
                    picked = Some(style);
                }
            }
            picked
        });
        // No save button: like the order, a style is one click the island shows at once.
        if let Some(style) = picked.inner {
            // Only a saved style shows as picked: the radio must match the file and the island.
            let r = model::save_style(&self.store, self.env.as_ref(), style);
            if r.is_ok() {
                self.island.style = style;
            }
            self.report(r);
        }
        ui.add_space(10.0);
        ui.label(RichText::new(s::QUIET_TITLE).strong());
        ui.label(RichText::new(s::QUIET_HINT).color(color(Theme::dark().secondary)));
        let f = &mut self.island;
        ui.checkbox(&mut f.enabled, s::QUIET_ENABLED);
        ui.add_enabled_ui(f.enabled, |ui| {
            for (label, value, key) in [(s::QUIET_START, &mut f.start, "start"), (s::QUIET_END, &mut f.end, "end")] {
                ui.horizontal(|ui| {
                    let l = ui.label(label);
                    ui.add(egui::TextEdit::singleline(value).desired_width(70.0)).labelled_by(l.id);
                });
                if f.bad.iter().any(|b| b == key) {
                    Self::error_line(ui, s::BAD_TIME.into());
                }
            }
            ui.checkbox(&mut f.crit, s::CRIT_BYPASS);
        });
        if ui.button(s::SAVE_ISLAND).clicked() {
            let quiet = f.enabled.then_some((f.start.as_str(), f.end.as_str()));
            let r = model::save_island(&self.store, self.env.as_ref(), quiet, f.crit);
            self.island.bad = self.report(r).into_iter().map(|(k, _)| k).collect();
        }
    }

    /// Draws `review` (taken out of `consent_for` for the frame) and puts it back while open.
    fn consent_dialog(&mut self, ctx: &egui::Context, review: Review) {
        let Review { manifest: m, runs: (runs, unresolved), link, .. } = &review;
        let t = Theme::dark();
        let none = || s::CONSENT_NONE.to_owned();
        // E.g. "changed while you reviewed it": the backdrop hides the page's status line.
        let warning = self.status.as_ref().filter(|b| b.error).map(|b| b.text.clone());
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::unique("consent")).backdrop_color(color(t.scrim)).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(s::consent_title(&m.name));
            if let Some(w) = &warning {
                ui.label(RichText::new(w).color(color(t.crit)));
            }
            ui.add_space(6.0);
            let secrets: Vec<&str> = m.settings.secret_keys().collect();
            let rows = [
                (s::CONSENT_ID, m.id.clone()),
                (s::CONSENT_VERSION, m.version.clone()),
                (s::CONSENT_SCHEMES, if m.uri_schemes.is_empty() { none() } else { m.uri_schemes.iter().map(|x| s::scheme(x)).collect::<Vec<_>>().join(", ") }),
                (s::CONSENT_SECRETS, if secrets.is_empty() { none() } else { secrets.join(", ") }),
                (s::CONSENT_LIMITS, s::limits(m.limits)),
            ];
            egui::Grid::new("consent-grid").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                for (k, v) in rows {
                    ui.label(RichText::new(k).color(color(t.secondary)));
                    ui.label(v);
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            // Full width and wrapped: a real path is longer than the grid's value column.
            ui.label(RichText::new(s::CONSENT_RUNS).color(color(t.secondary)));
            ui.add(egui::Label::new(runs.as_str()).wrap());
            if let Some(e) = unresolved {
                ui.label(RichText::new(s::program_error(e)).color(color(t.crit)));
            }
            if let Some(real) = link {
                ui.add(egui::Label::new(RichText::new(s::folder_link(real)).color(color(t.warn))).wrap());
            }
            ui.label(RichText::new(s::CONSENT_NATIVE).color(color(t.warn)));
            if matches!(m.entry.program, Program::Interpreter(_)) {
                ui.label(RichText::new(s::CONSENT_INTERPRETER).color(color(t.warn)));
            }
            ui.label(RichText::new(s::CONSENT_NOT_PINNED).color(color(t.warn)));
            ui.add_space(6.0);
            ui.label(RichText::new(s::CONSENT_PERMISSIONS).color(color(t.secondary)));
            if m.permissions.is_empty() {
                ui.label(none());
            }
            ui.indent("permissions", |ui| {
                for p in &m.permissions {
                    ui.label(s::permission(p, &m.network_hosts));
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let primary = egui::Button::new(RichText::new(s::APPROVE).color(color(t.bg))).fill(color(t.accent));
                if ui.add(primary).clicked() {
                    answer = Some(true);
                }
                if ui.button(s::CANCEL).clicked() {
                    answer = Some(false);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                let r = model::approve(&self.store, self.env.as_ref(), &review.id, &m.consent_hash());
                let changed = matches!(r, Err(Refused::ChangedWhileShown(_)));
                self.report(r);
                // The report says it changed; the dialog now shows what is on disk, frozen again.
                if changed {
                    self.consent_for = self.entry(&review.id).and_then(Review::of);
                }
            }
            Some(false) => {}
            None => self.consent_for = Some(review),
        }
    }
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        SettingsApp::ui(self, ui);
    }
}

//! shima: native notch for Windows 11.
//!
//! * [`model`]: portable (core) island model (modes, shapes, spring, debug-pipe protocol), tested on Linux.
//! * `island` (Windows only): the resident DirectComposition + Direct2D window and `--selftest`.
//! * The egui app below ([`WnlApp`]) is only for the future `--settings` process (generated from
//!   the win-native-lab gui-egui template); island mode never initialises egui.
//!
//! Settings-app notes (template):
//!
//! * [`AppState`] holds all state and the pure logic (counter, greeting, theme).
//! * [`AppState::ui`] draws the whole UI into any `egui::Ui`: eframe calls it from
//!   [`WnlApp`], tests call it from an `egui_kittest::Harness`.
//! * [`SystemInfo`] is injected, so tests can use a fixed value and snapshots are stable.

pub mod model;
#[cfg(windows)]
pub mod identity;
#[cfg(windows)]
pub mod island;
pub mod launch;
pub mod sysinfo;

pub use sysinfo::SystemInfo;

/// Accessible names. Tests (kittest `get_by_label`) and Windows UIA (windows-sosa
/// `ui_snapshot`) find widgets by these exact strings.
pub mod labels {
    pub const INCREMENT: &str = "+";
    pub const DECREMENT: &str = "-";
    pub const COUNT_PREFIX: &str = "Count: ";
    pub const NAME_FIELD: &str = "Name";
    pub const GREET: &str = "Greet";
    pub const DARK_MODE: &str = "Dark mode";
    pub const SYSTEM_HEADING: &str = "System";
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub count: i64,
    pub name: String,
    pub greeting: Option<String>,
    pub dark_mode: bool,
    pub system: SystemInfo,
}

impl AppState {
    pub fn new(system: SystemInfo) -> Self {
        Self {
            count: 0,
            name: String::new(),
            greeting: None,
            dark_mode: true,
            system,
        }
    }

    pub fn increment(&mut self) {
        self.count += 1;
    }

    pub fn decrement(&mut self) {
        self.count -= 1;
    }

    /// Pure greeting logic.
    pub fn greeting_for(name: &str) -> String {
        let name = name.trim();
        if name.is_empty() {
            "Hello, stranger!".to_owned()
        } else {
            format!("Hello, {name}!")
        }
    }

    pub fn greet(&mut self) {
        self.greeting = Some(Self::greeting_for(&self.name));
    }

    pub fn theme(&self) -> egui::Theme {
        if self.dark_mode {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        }
    }

    /// Draw the whole UI. Works in eframe and in an `egui_kittest::Harness`.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        // Apply the theme every frame (cheap; the context ignores no-op changes).
        if ui.ctx().theme() != self.theme() {
            ui.ctx().set_theme(self.theme());
        }

        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("shima");
            ui.separator();

            // Counter
            ui.horizontal(|ui| {
                if ui.button(labels::DECREMENT).clicked() {
                    self.decrement();
                }
                ui.label(format!("{}{}", labels::COUNT_PREFIX, self.count));
                if ui.button(labels::INCREMENT).clicked() {
                    self.increment();
                }
            });

            // Greeting: the label is tied to the text field so it has an accessible name.
            ui.horizontal(|ui| {
                let label = ui.label(labels::NAME_FIELD);
                ui.text_edit_singleline(&mut self.name)
                    .labelled_by(label.id);
                if ui.button(labels::GREET).clicked() {
                    self.greet();
                }
            });
            if let Some(greeting) = &self.greeting {
                ui.label(greeting);
            }

            // Theme
            ui.checkbox(&mut self.dark_mode, labels::DARK_MODE);

            ui.separator();
            ui.label(egui::RichText::new(labels::SYSTEM_HEADING).strong());
            egui::Grid::new("system_grid")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("OS");
                    ui.label(&self.system.os);
                    ui.end_row();
                    ui.label("Logical CPUs");
                    ui.label(self.system.logical_cpus.to_string());
                    ui.end_row();
                    ui.label("Monitors");
                    ui.label(self.system.monitors_text());
                    ui.end_row();
                });
        });
    }
}

/// eframe wrapper.
pub struct WnlApp {
    pub state: AppState,
}

impl WnlApp {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

impl eframe::App for WnlApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.state.ui(ui);
    }
}

pub use eframe::egui;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greeting_logic() {
        assert_eq!(AppState::greeting_for("  Raul "), "Hello, Raul!");
        assert_eq!(AppState::greeting_for(""), "Hello, stranger!");
    }

    #[test]
    fn counter_logic() {
        let mut s = AppState::new(SystemInfo::fixed());
        s.increment();
        s.increment();
        s.decrement();
        assert_eq!(s.count, 1);
    }
}

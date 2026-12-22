//! The notification-area icon, portable part: its menu (what each entry says and does), its
//! tooltip, and the GUID that names it. The Windows side (`island::tray`) only turns these into
//! `Shell_NotifyIconW` calls and a popup menu.

use crate::strings;
use shima_core::time::Lang;
use std::path::Path;

/// A tray menu entry, also the dev pipe's `tray <name>` (the same function as the click).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCmd {
    Settings,
    Hide,
    Show,
    /// Write or remove the `Run` value that starts Shima with Windows.
    Autostart,
    Quit,
}

impl TrayCmd {
    const ALL: [TrayCmd; 5] = [TrayCmd::Settings, TrayCmd::Hide, TrayCmd::Show, TrayCmd::Autostart, TrayCmd::Quit];

    /// The menu item id (`TrackPopupMenuEx` returns it; 0 means cancelled).
    pub fn id(self) -> u32 {
        self as u32 + 1
    }

    pub fn from_id(id: u32) -> Option<TrayCmd> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            TrayCmd::Settings => "settings",
            TrayCmd::Hide => "hide",
            TrayCmd::Show => "show",
            TrayCmd::Autostart => "autostart",
            TrayCmd::Quit => "quit",
        }
    }

    pub fn parse(s: &str) -> Option<TrayCmd> {
        Self::ALL.into_iter().find(|c| c.name() == s)
    }
}

/// One line of the menu; `None` in [`menu`] is a separator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub cmd: TrayCmd,
    pub label: String,
    pub checked: bool,
    pub enabled: bool,
}

/// The menu as the user sees it: Ajustes · Ocultar/Mostrar isla · Iniciar con Windows (✓ while
/// the `Run` value exists; greyed without an install, as it always starts the installed copy) ·
/// Salir. Hide and Show are one entry that says what a click does (`hidden`: by the user or by a
/// pause; showing ends either).
pub fn menu(l: Lang, hidden: bool, autostart: bool, installed: bool) -> Vec<Option<Item>> {
    let item = |cmd, label, checked| Some(Item { cmd, label, checked, enabled: true });
    vec![
        item(TrayCmd::Settings, strings::tray_settings(l), false),
        if hidden { item(TrayCmd::Show, strings::tray_show(l), false) } else { item(TrayCmd::Hide, strings::tray_hide(l), false) },
        Some(Item { cmd: TrayCmd::Autostart, label: strings::tray_autostart(l), checked: autostart, enabled: installed }),
        None,
        item(TrayCmd::Quit, strings::tray_quit(l), false),
    ]
}

/// The icon's tooltip: a critical alert waiting while the island is hidden says so (the icon also
/// gets its dot); a user-hidden island says it is hidden.
pub fn tooltip(l: Lang, crit_waiting: bool, user_hidden: bool) -> String {
    if crit_waiting {
        strings::tray_tip_crit(l)
    } else if user_hidden {
        strings::tray_tip_hidden(l)
    } else {
        "Shima".into()
    }
}

/// The icon's GUID for the exe at `path`: an RFC 9562 version 8 GUID from the first 16 bytes of
/// the SHA-256 of the path as Windows compares it. Windows binds an icon GUID to the binary that
/// first used it, so one fixed GUID would make the installed copy and a dev build refuse each
/// other's icon; it only needs to be stable per path. Changing the derivation after the first
/// real install would cost users the icon's "show in the taskbar" choice.
pub fn guid(path: &Path) -> u128 {
    let digest = shima_core::manifest::sha256(crate::install::norm(path).as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x80;
    b[8] = (b[8] & 0x3f) | 0x80;
    u128::from_be_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_says_what_a_click_does_and_ids_round_trip() {
        let labels = |m: Vec<Option<Item>>| {
            m.into_iter().map(|i| i.map(|i| format!("{}{}{}", i.label, if i.checked { " ✓" } else { "" }, if i.enabled { "" } else { " (gris)" }))).collect::<Vec<_>>()
        };
        assert_eq!(
            labels(menu(Lang::Es, false, true, true)),
            [Some("Abrir ajustes".into()), Some("Ocultar isla".into()), Some("Iniciar con Windows ✓".into()), None, Some("Salir".into())]
        );
        assert_eq!(menu(Lang::Es, true, false, true)[1].as_ref().map(|i| (i.cmd, i.label.as_str())), Some((TrayCmd::Show, "Mostrar isla")));
        assert_eq!(labels(menu(Lang::Es, false, false, false))[2].as_deref(), Some("Iniciar con Windows (gris)"), "no install: nothing to start");
        for c in TrayCmd::ALL {
            assert_eq!((TrayCmd::from_id(c.id()), TrayCmd::parse(c.name())), (Some(c), Some(c)));
        }
        assert_eq!(TrayCmd::from_id(0), None, "0 = the menu was cancelled");
    }

    #[test]
    fn tooltip_names_a_waiting_crit_first() {
        assert_eq!(tooltip(Lang::Es, false, false), "Shima");
        assert_eq!(tooltip(Lang::Es, false, true), "Shima (oculta)");
        assert_eq!(tooltip(Lang::Es, true, true), "Shima: alerta crítica en espera");
    }

    #[test]
    fn guid_is_a_v8_per_exe_path_as_windows_compares_it() {
        let g = guid(Path::new(r"C:\Users\u\AppData\Local\Programs\Shima\shima.exe"));
        assert_eq!(g, guid(Path::new(r"\\?\c:\users\U\AppData\Local\Programs\Shima\SHIMA.EXE")), "same file, same icon");
        assert_eq!(g, guid(Path::new("C:/Users/u/AppData/Local/Programs/Shima/shima.exe")));
        assert_ne!(g, guid(Path::new(r"C:\Users\u\Projects\wnl-dev\shima\shima.exe")), "a dev build gets its own icon");
        let b = g.to_be_bytes();
        assert_eq!((b[6] >> 4, b[8] >> 6), (8, 0b10), "version 8, RFC variant");
        // Pinned: the derivation must not change once real installs exist (Windows keys the
        // user's icon choices to it).
        assert_eq!(format!("{g:032x}"), "42abd28a32408ecfbeb4e514d9607edc");
    }
}

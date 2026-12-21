//! The island's own words (host alerts, plugin states, the scheme question), per [`Lang`]. Plugin
//! views bring their own text; these are the only strings the island writes itself.

use shima_core::time::Lang;

/// The language the host speaks to plugins (`initialize`'s `locale`) and the island writes in.
pub fn lang() -> Lang {
    Lang::from_locale(Some(crate::host::LOCALE))
}

fn pick(l: Lang, es: String, en: String) -> String {
    if l == Lang::Es { es } else { en }
}

pub fn plugin_failed(l: Lang, name: &str) -> String {
    pick(l, format!("El plugin «{name}» falló"), format!("Plugin “{name}” failed"))
}

pub fn needs_settings(l: Lang, name: &str) -> String {
    pick(l, format!("Falta configurar «{name}»"), format!("“{name}” needs settings"))
}

/// The body of the host's alert about a failed plugin (a click opens its tab).
pub fn see_plugin(l: Lang) -> String {
    pick(l, "Clic para ver el plugin".into(), "Click to see the plugin".into())
}

/// The body of the host's alert about missing settings (a click opens them).
pub fn open_settings(l: Lang) -> String {
    pick(l, "Clic para abrir sus ajustes".into(), "Click to open its settings".into())
}

pub fn no_plugins(l: Lang) -> String {
    pick(l, "No hay plugins activos".into(), "No active plugins".into())
}

pub fn no_expanded_view(l: Lang, name: &str) -> String {
    pick(l, format!("«{name}» no tiene vista ampliada"), format!("“{name}” has no expanded view"))
}

pub fn starting(l: Lang, name: &str) -> String {
    pick(l, format!("Iniciando «{name}»…"), format!("Starting “{name}”…"))
}

pub fn restarting(l: Lang, name: &str) -> String {
    pick(l, format!("«{name}» se cerró y se reinicia"), format!("“{name}” closed and is restarting"))
}

pub fn needs_settings_page(l: Lang, name: &str) -> String {
    pick(l, format!("Falta configurar «{name}» (⚙)"), format!("“{name}” needs settings (⚙)"))
}

pub fn stopped(l: Lang) -> String {
    pick(l, "Plugin detenido".into(), "Plugin stopped".into())
}

pub fn scheme_question(l: Lang, scheme: &str, name: &str) -> String {
    pick(l, format!("¿Abrir {scheme} de «{name}»?"), format!("Open {scheme} from “{name}”?"))
}

/// An `open_url`/`open_uri` click whose target no handler took (`what`: the scheme or the host,
/// never the whole link, which may carry a token).
pub fn open_failed(l: Lang, what: &str) -> String {
    pick(l, format!("No se pudo abrir «{what}»"), format!("Could not open “{what}”"))
}

pub fn copy_failed(l: Lang) -> String {
    pick(l, "No se pudo copiar: otra app usa el portapapeles".into(), "Could not copy: another app holds the clipboard".into())
}

pub fn scheme_note(l: Lang) -> String {
    pick(l, "Se recordará para este plugin".into(), "Remembered for this plugin".into())
}

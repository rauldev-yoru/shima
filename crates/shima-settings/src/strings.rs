//! Every user-facing string of the settings window (Spanish), in one place so a translation
//! only touches this file. Accessible names come from here too: tests and UIA find widgets by
//! these exact texts.

use crate::model::Refused;
use shima_core::alerts::MuteFor;
use shima_core::manifest::Limits;
use shima_core::settings::{FieldError, Kind};
use shima_store::Orphan;
use shima_store::program::ProgramError;

pub const WINDOW_TITLE: &str = "Ajustes de Shima";
pub const NAV_PLUGINS: &str = "Plugins";
pub const NAV_ISLAND: &str = "Isla";

pub const NO_PLUGINS: &str = "No hay plugins instalados. Copia la carpeta de un plugin en:";
pub const RESCAN: &str = "Buscar plugins";
pub const RESCAN_DONE: &str = "Lista actualizada; la isla cargó los plugins nuevos.";
pub const RESCAN_OFF: &str = "Lista actualizada. Shima no está corriendo: los cargará al iniciar.";
pub const RESCAN_BUSY: &str = "Lista actualizada; la isla está ocupada y cargará los plugins nuevos en cuanto se libere.";
pub const RESCAN_ERROR: &str = "Lista actualizada, pero la isla no pudo cargar los plugins nuevos.";
pub const BUILTIN: &str = "Integrado";
pub const BUILTIN_HINT: &str = "Viene con Shima: no necesita aprobación y no se puede quitar, solo desactivar.";
pub const MOVE_UP: &str = "Subir";
pub const MOVE_DOWN: &str = "Bajar";
pub const ORDER_HINT: &str = "El orden de la lista decide quién gana la pastilla y, a igual gravedad, qué alerta se muestra primero.";
pub const SELECT_PLUGIN: &str = "Elige un plugin de la lista.";

pub const STATE_INVALID: &str = "Manifiesto inválido";
pub const STATE_PENDING: &str = "Pendiente de aprobar";
pub const STATE_CHANGED: &str = "Cambió: aprobar de nuevo";
pub const STATE_DISABLED: &str = "Desactivado";
pub const STATE_ACTIVE: &str = "Activo";
pub const STATE_NEEDS_SETTINGS: &str = "Falta configurar";
pub const STATE_FAILED: &str = "Falló";
pub const STATE_APPROVED: &str = "Aprobado";
pub const STATE_ENABLED: &str = "Activado";

pub const REVIEW: &str = "Revisar permisos y aprobar";
pub const ENABLE: &str = "Activar";
pub const DISABLE: &str = "Desactivar";
pub const REVOKE: &str = "Revocar aprobación";
pub const OPEN_FOLDER: &str = "Abrir carpeta";
pub const NEEDS_SETTINGS_HINT: &str = "Completa los ajustes y secretos obligatorios: arranca en cuanto los guardes.";
pub const CHANGED_HINT: &str = "El plugin cambió lo que puede hacer desde que lo aprobaste: no corre hasta que lo apruebes de nuevo.";

pub const CONSENT_ID: &str = "Id";
pub const CONSENT_VERSION: &str = "Versión";
pub const CONSENT_RUNS: &str = "Qué se ejecuta";
pub const CONSENT_PERMISSIONS: &str = "Permisos";
pub const CONSENT_SCHEMES: &str = "Enlaces propios que puede abrir";
pub const CONSENT_SECRETS: &str = "Secretos que puede leer";
pub const CONSENT_LIMITS: &str = "Límites";
pub const CONSENT_NONE: &str = "ninguno";
pub const CONSENT_NATIVE: &str = "Es un programa que corre con tus permisos de usuario: puede leer tus archivos y usar la red como cualquier programa tuyo. Shima solo controla lo que pasa por Shima (alertas, secretos y enlaces), y un programa nativo también puede hacer eso por su cuenta, sin pedírselo a Shima.";
pub const CONSENT_INTERPRETER: &str = "Los argumentos del intérprete no están limitados a la carpeta del plugin. La ruta del intérprete sale del PATH de esta ventana; la isla lo busca en el suyo al arrancarlo y podría encontrar otro.";
pub const CONSENT_NOT_PINNED: &str = "Aprobar no fija sus archivos: si el programa o sus scripts cambian, no se vuelve a pedir permiso.";
pub const APPROVE: &str = "Aprobar";
pub const CANCEL: &str = "Cancelar";

pub const SECTION_SETTINGS: &str = "Ajustes";
pub const SAVE_SETTINGS: &str = "Guardar ajustes";
pub const SECTION_SECRETS: &str = "Secretos";
pub const SECRET_STORED: &str = "guardado";
pub const SECRET_EMPTY: &str = "sin guardar";
pub const SAVE: &str = "Guardar";
pub const CLEAR: &str = "Borrar";
pub const SECTION_MUTES: &str = "Alertas silenciadas";
pub const NO_MUTES: &str = "Ninguna.";
pub const MUTE_PATTERN: &str = "Clave o prefijo (termina en *)";
pub const MUTE_FOR: &str = "Duración";
pub const MUTE_ADD: &str = "Silenciar";
pub const REMOVE: &str = "Quitar";
pub const BAD_PATTERN: &str = "Clave inválida: sin «/» y con «*» solo al final.";

pub const STYLE_TITLE: &str = "Estilo";
pub const STYLE_HINT: &str = "Notch: pegado al borde de arriba de la pantalla. Isla: flota un poco más abajo.";
pub const STYLE_NOTCH: &str = "Notch";
pub const STYLE_ISLAND: &str = "Isla";

/// Accessible name of a style's radio button ("Estilo: Notch").
pub fn style_name(label: &str) -> String {
    format!("{STYLE_TITLE}: {label}")
}

pub const QUIET_TITLE: &str = "Horario silencioso";
pub const QUIET_HINT: &str = "Durante este horario las alertas no abren la isla; solo suman al contador.";
pub const QUIET_ENABLED: &str = "Activar horario silencioso";
pub const QUIET_START: &str = "Desde (HH:MM)";
pub const QUIET_END: &str = "Hasta (HH:MM)";
pub const CRIT_BYPASS: &str = "Las alertas críticas lo atraviesan";
pub const SAVE_ISLAND: &str = "Guardar horario";
pub const BAD_TIME: &str = "Hora inválida: usa HH:MM (24 h).";
/// Shown when quiet hours were never set.
pub const QUIET_DEFAULT: (&str, &str) = ("22:00", "07:00");

pub const APPLIED: &str = "Guardado y aplicado en la isla.";
pub const ISLAND_OFF: &str = "Guardado. Shima no está corriendo: lo aplicará al iniciar.";
pub const ISLAND_BUSY: &str = "Guardado; la isla está ocupada y lo aplicará en cuanto se libere.";
pub const ISLAND_ERROR: &str = "Guardado, pero la isla no respondió.";
pub const FIX_FIELDS: &str = "Revisa los campos marcados.";

pub const ORPHANS_TITLE: &str = "Registros sin plugin";
pub const ORPHANS_HINT: &str = "Su carpeta ya no está. No se usan: si vuelves a instalar el plugin, pide aprobación de nuevo. Solo se borran si pulsas Limpiar.";
pub const CLEAN: &str = "Limpiar";

pub fn consent_title(name: &str) -> String {
    format!("¿Permitir «{name}»?")
}

pub fn folder_link(real: &std::path::Path) -> String {
    format!("La carpeta del plugin es un enlace a: {}", real.display())
}

/// English reasons from the validator, the host or the OS, shown small under a Spanish line.
pub fn detail(why: &str) -> String {
    format!("Detalle técnico: {why}")
}

/// Why nothing was saved (`Fields` errors are shown next to each field), and the technical
/// reason behind it when there is one.
pub fn refused(r: &Refused) -> (String, Option<String>) {
    match r {
        Refused::Fields(_) => (FIX_FIELDS.into(), None),
        Refused::NotInstalled(id) => (format!("«{id}» ya no está instalado."), None),
        Refused::BadManifest(why) => (invalid_manifest(why), Some(why.clone())),
        Refused::NotApproved(id) => (format!("«{id}» no está aprobado."), None),
        Refused::CannotMove(id) => (format!("«{id}» ya está en ese extremo de la lista."), None),
        Refused::NotASetting(key) => (format!("«{key}» no es un ajuste de este plugin."), None),
        Refused::NotASecret(key) => (format!("«{key}» no es un secreto de este plugin."), None),
        Refused::ChangedWhileShown(id) => (format!("«{id}» cambió mientras lo revisabas: revísalo de nuevo."), None),
        Refused::SecretsLeft { dir, why } => {
            (format!("Aprobación revocada y plugin detenido, pero sus secretos no se pudieron borrar: bórralos a mano en {}.", dir.display()), Some(why.clone()))
        }
        Refused::Io(e) => ("No se pudo guardar.".into(), Some(e.clone())),
    }
}

/// The validator's reason in Spanish where it is a common one.
pub fn invalid_manifest(why: &str) -> String {
    let what = if why.contains("must be named after the plugin id") {
        "la carpeta tiene que llamarse como el id del plugin"
    } else if why.contains("needs Shima") {
        "necesita una versión más nueva de Shima"
    } else if why.contains("shima-plugin.json:") && why.contains("os error") {
        "no se pudo leer shima-plugin.json"
    } else {
        "shima-plugin.json no es válido"
    };
    format!("Manifiesto inválido: {what}.")
}

/// Why the island stopped the plugin (its `last_error`), in Spanish where it is a common one.
pub fn failure(why: &str) -> String {
    let what = if why.contains("crashes within") {
        "se cerró demasiadas veces seguidas y ya no se reinicia"
    } else if why.starts_with("Hung") {
        "dejó de responder"
    } else if why.starts_with("Flooding") {
        "enviaba demasiados mensajes"
    } else if why.starts_with("memory limit") {
        "superó su límite de memoria"
    } else if why.starts_with("spawn failed") || why.contains("not found") {
        "no se pudo iniciar su programa"
    } else if why.starts_with("process exited") || why.starts_with("stdout closed") {
        "su programa se cerró"
    } else {
        "falló"
    };
    format!("El plugin {what}.")
}

/// Why the program the consent dialog would run can't be found.
pub fn program_error(e: &ProgramError) -> String {
    let why = match e {
        ProgramError::NotOnPath(i) => format!("no se encontró «{}» en el PATH", i.as_str()),
        ProgramError::Missing(p) => format!("no existe {}", p.display()),
        ProgramError::Outside(real) => format!("apunta fuera de la carpeta del plugin ({})", real.display()),
        ProgramError::Io(e) => format!("no se pudo comprobar ({e})"),
        ProgramError::Builtin => "corre dentro de Shima".into(),
    };
    format!("El programa no se encuentra: {why}. El plugin no podrá arrancar.")
}

pub fn scheme(s: &str) -> String {
    format!("{s}://")
}

pub fn mute_row(pattern: &str, left: &str) -> String {
    format!("{pattern} · {left}")
}

/// `position`: 1-based place in the user's order, the rank the island uses; `None` for a folder
/// the island doesn't load (invalid manifest).
pub fn list_item(position: Option<usize>, name: &str, state: &str, builtin: bool) -> String {
    let head = position.map_or_else(|| name.to_owned(), |p| format!("{p} · {name}"));
    if builtin { format!("{head} · {state} · {BUILTIN}") } else { format!("{head} · {state}") }
}

pub fn move_up(name: &str) -> String {
    format!("Subir «{name}»")
}

pub fn move_down(name: &str) -> String {
    format!("Bajar «{name}»")
}

pub fn id_version(id: &str, version: &str) -> String {
    format!("{id} · versión {version}")
}

pub fn save_secret(title: &str) -> String {
    format!("Guardar {title}")
}

pub fn clear_secret(title: &str) -> String {
    format!("Borrar {title}")
}

pub fn remove_mute(pattern: &str) -> String {
    format!("Quitar {pattern}")
}

pub fn clean_orphan(id: &str) -> String {
    format!("Limpiar {id}")
}

pub fn orphan_cleaned(id: &str) -> String {
    format!("Registros de «{id}» borrados.")
}

/// The island asked to show plugin `id` while the user was in the middle of something here.
pub fn asked_for(id: &str) -> String {
    format!("Se pidió abrir «{id}»")
}

/// What is left of a removed plugin: `old · consentimiento, secretos, ajustes y datos`.
pub fn orphan_row(o: &Orphan) -> String {
    let parts: Vec<&str> =
        [(o.consent, "consentimiento"), (o.secrets, "secretos"), (o.settings, "ajustes y datos")].into_iter().filter(|(on, _)| *on).map(|(_, p)| p).collect();
    format!("{} · {}", o.id, parts.join(", "))
}

pub fn mute_for(f: MuteFor) -> &'static str {
    match f {
        MuteFor::OneHour => "1 h",
        MuteFor::EightHours => "8 h",
        MuteFor::Forever => "Siempre",
    }
}

/// What is left of a mute (`None` = for ever).
pub fn mute_left(left_ms: Option<i64>) -> String {
    let Some(ms) = left_ms else { return "siempre".into() };
    let min = (ms.max(0) + 59_999) / 60_000;
    match (min / 60, min % 60) {
        (0, m) => format!("queda {m} min"),
        (h, 0) => format!("quedan {h} h"),
        (h, m) => format!("quedan {h} h {m} min"),
    }
}

pub fn limits(l: Limits) -> String {
    format!("Memoria {} MB · CPU {} % · {} procesos", l.memory_mb, l.cpu_percent, l.processes)
}

/// A permission in words and whether it flows through Shima (which can then refuse it) or is
/// only declared.
pub fn permission(p: &str, hosts: &[String]) -> String {
    let (what, enforced) = match p {
        "alerts" => ("Mostrar alertas en la isla", true),
        "secrets" => ("Leer los secretos que declara", true),
        "secrets.write" => ("Guardar o borrar sus secretos", true),
        "notifications.read" => ("Leer tus notificaciones de Windows", true),
        "media" => ("Ver y controlar la música que suena", true),
        "openUrl" => ("Abrir enlaces", true),
        "clipboard.write" => ("Copiar texto al portapapeles", true),
        "network" => ("Usar la red", false),
        "files.read" => ("Leer tus archivos", false),
        "files.write" => ("Escribir tus archivos", false),
        other => (other, false),
    };
    let how = if enforced { "pasa por Shima" } else { "solo declarado: Shima no puede impedirlo" };
    match p {
        "network" if !hosts.is_empty() => format!("{what}: {} ({how})", hosts.join(", ")),
        _ => format!("{what} ({how})"),
    }
}

/// The hosts a plugin declares it connects to (`network.hosts`), on its details.
pub fn connects_to(hosts: &[String]) -> String {
    format!("Se conecta a: {} (declarado)", hosts.join(", "))
}

pub fn field_error(kind: &Kind, e: &FieldError) -> String {
    match e {
        FieldError::Required => "Obligatorio.".into(),
        FieldError::WrongType => match kind {
            Kind::Integer { .. } => "Debe ser un número entero.".into(),
            Kind::Number { .. } => "Debe ser un número.".into(),
            _ => "Valor inválido.".into(),
        },
        FieldError::TooShort(n) => format!("Mínimo {n} caracteres."),
        FieldError::TooLong(n) => format!("Máximo {n} caracteres."),
        FieldError::BelowMin(m) => format!("Mínimo {m}."),
        FieldError::AboveMax(m) => format!("Máximo {m}."),
        FieldError::NotAnOption => "Elige una opción de la lista.".into(),
        FieldError::NotUri => "Debe ser un enlace, por ejemplo https://…".into(),
    }
}

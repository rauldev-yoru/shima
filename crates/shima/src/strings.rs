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

pub fn tray_settings(l: Lang) -> String {
    pick(l, "Abrir ajustes".into(), "Open settings".into())
}

pub fn tray_hide(l: Lang) -> String {
    pick(l, "Ocultar isla".into(), "Hide island".into())
}

pub fn tray_show(l: Lang) -> String {
    pick(l, "Mostrar isla".into(), "Show island".into())
}

pub fn tray_autostart(l: Lang) -> String {
    pick(l, "Iniciar con Windows".into(), "Start with Windows".into())
}

pub fn tray_quit(l: Lang) -> String {
    pick(l, "Salir".into(), "Quit".into())
}

pub fn tray_tip_hidden(l: Lang) -> String {
    pick(l, "Shima (oculta)".into(), "Shima (hidden)".into())
}

pub fn tray_tip_crit(l: Lang) -> String {
    pick(l, "Shima: alerta crítica en espera".into(), "Shima: critical alert waiting".into())
}

pub fn tray_no_install(l: Lang) -> String {
    pick(
        l,
        "Shima no está instalada: el inicio con Windows abre la copia instalada".into(),
        "Shima is not installed: starting with Windows opens the installed copy".into(),
    )
}

// The installer's errors (a terminal, or message boxes when Installed apps runs it).

pub fn install_bad_test_key(l: Lang, var: &str, key: &str) -> String {
    pick(l, format!("{var} debe ser {key} o una clave dentro de ella"), format!("{var} must be {key} or a key inside it"))
}

pub fn install_relative_root(l: Lang, var: &str) -> String {
    pick(l, format!("{var} debe ser una carpeta absoluta"), format!("{var} must be an absolute folder"))
}

pub fn install_no_programs_folder(l: Lang) -> String {
    pick(l, "Windows no indicó dónde van los programas del usuario".into(), "Windows did not say where per-user programs go".into())
}

pub fn install_half_test(l: Lang, root: &str, reg: &str) -> String {
    pick(l, format!("define {root} y {reg} (instalación de prueba), o ninguna de las dos"), format!("set both {root} and {reg} (a test install), or neither"))
}

pub fn install_run_too_long(l: Lang, max: usize) -> String {
    pick(
        l,
        format!("el comando de inicio supera los {max} caracteres: Windows no lo ejecutaría"),
        format!("the start command is longer than {max} characters: Windows would not run it"),
    )
}

pub fn install_usage(l: Lang) -> String {
    pick(l, "uso: shima --install|--uninstall [--yes]".into(), "usage: shima --install|--uninstall [--yes]".into())
}

pub fn install_bad_pid(l: Lang) -> String {
    pick(l, "identificador de proceso no válido".into(), "bad process id".into())
}

pub fn install_no_folder(l: Lang) -> String {
    pick(l, "este programa no está en una carpeta".into(), "this program is not in a folder".into())
}

pub fn install_no_aside_name(l: Lang, name: &str) -> String {
    pick(l, format!("{name}: está en uso y no queda un nombre libre para apartarlo"), format!("{name}: in use and no free name to move it aside"))
}

pub fn install_aside_failed(l: Lang, name: &str, e: &str) -> String {
    pick(l, format!("{name} está en uso y no se pudo apartar: {e}"), format!("{name} in use, could not move it aside: {e}"))
}

/// What `--install` / `--uninstall` report, line by line.
pub enum Install<'a> {
    Installing {
        version: &'a str,
        dir: &'a str,
        test: bool,
    },
    Uninstalling {
        dir: &'a str,
        test: bool,
    },
    Elevated,
    Missing {
        file: &'a str,
    },
    Closed {
        pid: u32,
        ms: u128,
    },
    AskTerminate {
        pid: u32,
        secs: u64,
    },
    Cancelled,
    Terminated {
        pid: u32,
    },
    MovedAside {
        name: &'a str,
        aside: &'a str,
    },
    NotRestored {
        name: &'a str,
        e: &'a str,
        aside: &'a str,
    },
    AlreadyInPlace,
    Copied {
        files: &'a str,
    },
    RunSet {
        key: &'a str,
    },
    RunKeptOff,
    Shortcut {
        path: &'a str,
    },
    Entry {
        key: &'a str,
    },
    OtherRuns {
        pid: u32,
        image: &'a str,
    },
    Opened {
        pid: u32,
        ms: u128,
    },
    OpenedSilent {
        pid: u32,
        secs: u64,
    },
    Reopened {
        pid: u32,
    },
    DataKept {
        local: &'a str,
        roaming: &'a str,
    },
    RunRemoved,
    RunOther,
    ShortcutRemoved,
    EntryRemoved,
    CopyFinishes {
        path: &'a str,
    },
    FolderGone,
    NotRemoved {
        names: &'a str,
    },
    FilesAndFolder {
        n: usize,
    },
    FilesOnly {
        n: usize,
    },
    NotInstallFolder {
        dir: &'a str,
    },
    BadToken,
    Uninstalled,
    /// A question answered by `--yes`.
    AnsweredYes {
        q: &'a str,
    },
    /// The answers a terminal prompt offers.
    YesNo,
}

pub fn install(l: Lang, t: Install) -> String {
    use Install::*;
    let test = |t: bool| if t { pick(l, " (instalación de prueba)".into(), " (test install)".into()) } else { String::new() };
    match t {
        Installing { version, dir, test: t } => {
            pick(l, format!("Instalando Shima {version} en {dir}{}", test(t)), format!("Installing Shima {version} in {dir}{}", test(t)))
        }
        Uninstalling { dir, test: t } => pick(l, format!("Desinstalando Shima de {dir}{}", test(t)), format!("Uninstalling Shima from {dir}{}", test(t))),
        Elevated => pick(
            l,
            "ejecuta --install sin administrador: la isla y sus plugins quedarían como administrador".into(),
            "run --install without administrator rights: the island and its plugins would run as administrator".into(),
        ),
        Missing { file } => pick(l, format!("falta {file} junto a este programa"), format!("{file} is missing next to this program")),
        Closed { pid, ms } => pick(l, format!("Shima (pid {pid}) se cerró en {ms} ms"), format!("Shima (pid {pid}) quit in {ms} ms")),
        AskTerminate { pid, secs } => pick(
            l,
            format!("Shima (pid {pid}) no se cerró en {secs} s. ¿Terminarla? Sus plugins se cierran con ella."),
            format!("Shima (pid {pid}) did not quit in {secs} s. End it? Its plugins end with it."),
        ),
        Cancelled => pick(l, "cancelado: Shima sigue abierta".into(), "cancelled: Shima is still running".into()),
        Terminated { pid } => pick(l, format!("Shima (pid {pid}) terminada"), format!("Shima (pid {pid}) ended")),
        MovedAside { name, aside } => pick(
            l,
            format!("{name} estaba en uso: movido a {aside} (se borra en el próximo inicio)"),
            format!("{name} was in use: moved to {aside} (removed at the next start)"),
        ),
        NotRestored { name, e, aside } => {
            pick(l, format!("{name}: {e}; la versión anterior quedó como {aside}"), format!("{name}: {e}; the previous version is left as {aside}"))
        }
        AlreadyInPlace => pick(
            l,
            "Ya corre desde la carpeta instalada: solo se registran el inicio, el acceso y la entrada".into(),
            "Already running from the install folder: only the start entry, shortcut and app entry are written".into(),
        ),
        Copied { files } => pick(l, format!("Copiados: {files}"), format!("Copied: {files}")),
        RunSet { key } => pick(l, format!("Inicio con Windows: HKCU\\{key}"), format!("Start with Windows: HKCU\\{key}")),
        RunKeptOff => pick(l, "Inicio con Windows: apagado por el usuario, se deja así".into(), "Start with Windows: turned off by the user, left off".into()),
        Shortcut { path } => pick(l, format!("Acceso en Inicio: {path}"), format!("Start menu shortcut: {path}")),
        Entry { key } => pick(l, format!("Aplicaciones instaladas: HKCU\\{key}"), format!("Installed apps: HKCU\\{key}")),
        OtherRuns { pid, image } => pick(
            l,
            format!("Otra Shima corre (pid {pid}, {image}): no se toca ni se abre la instalada"),
            format!("Another Shima runs (pid {pid}, {image}): left alone, the installed one is not started"),
        ),
        Opened { pid, ms } => pick(
            l,
            format!("Shima abierta sin tomar el foco (pid {pid}, lista en {ms} ms)"),
            format!("Shima started without taking the focus (pid {pid}, ready in {ms} ms)"),
        ),
        OpenedSilent { pid, secs } => {
            pick(l, format!("Shima abierta (pid {pid}) pero no respondió en {secs} s"), format!("Shima started (pid {pid}) but did not answer in {secs} s"))
        }
        Reopened { pid } => pick(
            l,
            format!("La instalación falló: la Shima que se cerró vuelve a abrirse (pid {pid})"),
            format!("The install failed: the Shima it closed was started again (pid {pid})"),
        ),
        DataKept { local, roaming } => pick(l, format!("Tus datos no se tocan: {local} y {roaming}"), format!("Your data is not touched: {local} and {roaming}")),
        RunRemoved => pick(l, "Inicio con Windows: quitado".into(), "Start with Windows: removed".into()),
        RunOther => pick(l, "Inicio con Windows: apunta a otra copia, no se toca".into(), "Start with Windows: points at another copy, left alone".into()),
        ShortcutRemoved => pick(l, "Acceso en Inicio: quitado".into(), "Start menu shortcut: removed".into()),
        EntryRemoved => pick(l, "Aplicaciones instaladas: quitada".into(), "Installed apps: removed".into()),
        CopyFinishes { path } => pick(
            l,
            format!("Los archivos y los registros los quita una copia temporal al cerrarse este programa ({path})"),
            format!("A temporary copy removes the files and registrations once this program ends ({path})"),
        ),
        FolderGone => pick(l, "Archivos: la carpeta ya no está".into(), "Files: the folder is gone already".into()),
        NotRemoved { names } => pick(l, format!("no se pudo borrar {names} (¿sigue abierto?)"), format!("could not remove {names} (still open?)")),
        FilesAndFolder { n } => pick(l, format!("Archivos: {n} archivo(s) y la carpeta, borrados"), format!("Files: {n} file(s) and the folder removed")),
        FilesOnly { n } => pick(
            l,
            format!("Archivos: {n} archivo(s) borrados; la carpeta queda porque tiene otros archivos"),
            format!("Files: {n} file(s) removed; the folder stays, it holds other files"),
        ),
        NotInstallFolder { dir } => {
            pick(l, format!("{dir} no es la carpeta de instalación: no se borra nada"), format!("{dir} is not the install folder: nothing removed"))
        }
        BadToken => {
            pick(l, "no lo inició una desinstalación de esta instalación: no se borra nada".into(), "not started by an uninstall of this install: nothing removed".into())
        }
        Uninstalled => pick(l, "Shima se desinstaló".into(), "Shima was uninstalled".into()),
        AnsweredYes { q } => pick(l, format!("{q} sí (--yes)"), format!("{q} yes (--yes)")),
        YesNo => pick(l, "[s/N]".into(), "[y/N]".into()),
    }
}

//! `shima.exe --install` / `--uninstall`: the simple per-user install that lasts until a real
//! installer (F6). Portable part: where things go, the command line, the `Run` command and the
//! names of an update's leftovers; the Windows side (`win`) does the copying and registering.
//!
//! Installed = both exes in `%LOCALAPPDATA%\Programs\Shima`, a `Run` value `Shima` (starts it with
//! Windows; the user can turn it off in Settings > Apps > Startup, and Shima never reads or writes
//! what Windows records there), a Start-menu shortcut and an "Installed apps" entry, all per user.
//! User data (`%LOCALAPPDATA%\Shima`, `%APPDATA%\Shima`) is never touched, not even by
//! `--uninstall`. Installing over an install is the update.
//!
//! An update swaps each exe in or leaves it as it was, and a failed install starts again the
//! island it closed. `--uninstall` removes the files first and the registrations last (a file
//! still open keeps the install listed, so the user can try again); when it runs from the install
//! folder, a temporary copy finishes the job, and only with the random token the uninstall left in
//! the entry (`Uninstalling`), so nothing else can empty a registered install with
//! `--uninstall-finish`.
//!
//! Tests and PC runs install into a throwaway profile: `SHIMA_INSTALL_ROOT=<dir>` lays everything
//! out under `<dir>` like a profile (`Local\Programs\Shima`, `Roaming\…\Start Menu`, `Temp`) and
//! `SHIMA_INSTALL_REG=<key>` puts the `Run` and uninstall values under `HKCU\<key>` instead of
//! Windows' own keys. Both or neither, and the key must lie inside `Software\Shima-Test`: a half
//! test install would point the user's real `Run` value at a throwaway folder.

#[cfg(windows)]
pub mod win;

use crate::strings::{self, lang};
pub use shima_store::paths::{canon, norm, plain, same_path};
use std::path::{Path, PathBuf};

/// What an install is made of (built-ins, assets and the icon live inside the exes).
pub const FILES: [&str; 2] = ["shima.exe", "shima-settings.exe"];
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Shima";
pub const RUN_VALUE: &str = "Shima";
/// Added to the `Run` command: the island logs that Windows started it, and a duplicate start
/// exits quietly instead of opening the settings.
pub const AUTOSTART_FLAG: &str = "--autostart";
pub const ROOT_ENV: &str = shima_store::paths::INSTALL_ROOT_ENV;
pub const REG_ENV: &str = "SHIMA_INSTALL_REG";
/// Where a test install's registry values must live (under `HKCU`).
pub const TEST_REG: &str = r"Software\Shima-Test";
/// The uninstall entry's value holding the token an uninstall hands its temporary copy: only a
/// copy started by an uninstall of this install removes its files.
pub const UNINSTALLING_VALUE: &str = "Uninstalling";
/// Random bytes in that token.
pub const TOKEN_BYTES: usize = 16;
/// Windows ignores `Run` commands longer than this.
const RUN_MAX: usize = 260;
/// A locked exe is moved aside under at most this many names before the update gives up.
const ASIDE_NAMES: u32 = 10;
const UNINSTALL_COPY: &str = "shima-uninstall-";

/// The folders Windows gives a real install (known folders).
#[derive(Clone, Debug)]
pub struct System {
    /// `FOLDERID_UserProgramFiles` (`%LOCALAPPDATA%\Programs`).
    pub user_programs: PathBuf,
    /// `FOLDERID_Programs` (the user's Start-menu programs).
    pub start_programs: PathBuf,
    pub temp: PathBuf,
}

/// Where one install lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roots {
    /// The install folder (`…\Programs\Shima`).
    pub programs: PathBuf,
    /// The Start-menu shortcut.
    pub shortcut: PathBuf,
    /// Where `--uninstall` puts the copy of itself that removes the folder it ran from.
    pub temp: PathBuf,
    /// Registry keys under `HKCU`.
    pub run_key: String,
    pub uninstall_key: String,
}

impl Roots {
    pub fn real(s: System) -> Roots {
        Roots {
            programs: s.user_programs.join("Shima"),
            shortcut: s.start_programs.join("Shima.lnk"),
            temp: s.temp,
            run_key: RUN_KEY.into(),
            uninstall_key: UNINSTALL_KEY.into(),
        }
    }

    /// A throwaway install under `root` with its registry values under `HKCU\<reg>`.
    pub fn test(root: &Path, reg: &str) -> Result<Roots, String> {
        let inside = reg.len() > TEST_REG.len() && reg[..TEST_REG.len()].eq_ignore_ascii_case(TEST_REG) && reg.as_bytes()[TEST_REG.len()] == b'\\';
        if !(inside || reg.eq_ignore_ascii_case(TEST_REG)) || reg.contains("..") {
            return Err(strings::install_bad_test_key(lang(), REG_ENV, TEST_REG));
        }
        if !root.is_absolute() {
            return Err(strings::install_relative_root(lang(), ROOT_ENV));
        }
        Ok(Roots {
            programs: root.join(shima_store::paths::TEST_PROGRAMS),
            shortcut: root.join(r"Roaming\Microsoft\Windows\Start Menu\Programs\Shima.lnk"),
            temp: root.join("Temp"),
            run_key: format!(r"{reg}\Run"),
            uninstall_key: format!(r"{reg}\Uninstall\Shima"),
        })
    }

    /// From [`ROOT_ENV`] / [`REG_ENV`] (both = a test install, neither = the real one).
    pub fn select(root: Option<PathBuf>, reg: Option<String>, system: impl FnOnce() -> Option<System>) -> Result<Roots, String> {
        match (root, reg) {
            (Some(root), Some(reg)) => Roots::test(&root, &reg),
            (None, None) => system().map(Roots::real).ok_or_else(|| strings::install_no_programs_folder(lang())),
            _ => Err(strings::install_half_test(lang(), ROOT_ENV, REG_ENV)),
        }
    }

    /// The registry values are Windows' own (not a test install's).
    pub fn is_real(&self) -> bool {
        self.run_key == RUN_KEY
    }

    pub fn exe(&self) -> PathBuf {
        self.programs.join(FILES[0])
    }
}

/// The `Run` value for `exe`: quoted, plus [`AUTOSTART_FLAG`].
pub fn run_command(exe: &Path) -> Result<String, String> {
    let cmd = format!("\"{}\" {AUTOSTART_FLAG}", plain(exe).display());
    if cmd.encode_utf16().count() > RUN_MAX {
        return Err(strings::install_run_too_long(lang(), RUN_MAX));
    }
    Ok(cmd)
}

/// The program a `Run` command starts: the quoted path at its start (how [`run_command`] writes it).
pub fn run_target(cmd: &str) -> Option<PathBuf> {
    cmd.strip_prefix('"')?.split_once('"').map(|(p, _)| PathBuf::from(p))
}

/// The uninstall entry's `Publisher`: the crate's authors without e-mail addresses (as the exes'
/// VERSIONINFO, `build/winres.rs`).
pub fn publisher(authors: &str) -> String {
    authors.split(':').map(|a| a.split('<').next().unwrap_or("").trim()).filter(|a| !a.is_empty()).collect::<Vec<_>>().join(", ")
}

/// The temporary copy's token matches the one its uninstall left in the entry: both present, the
/// expected length of hex, equal (compared in constant time).
pub fn token_ok(expected: Option<&str>, given: &str) -> bool {
    let well_formed = |t: &str| t.len() == 2 * TOKEN_BYTES && t.bytes().all(|b| b.is_ascii_hexdigit());
    let Some(expected) = expected.filter(|e| well_formed(e)) else { return false };
    well_formed(given) && expected.bytes().zip(given.bytes()).fold(0u8, |d, (a, b)| d | (a.to_ascii_lowercase() ^ b.to_ascii_lowercase())) == 0
}

/// The environment of an island a real install starts: none of the switches that make a dev or
/// test island (dev commands, another data folder, a test install).
pub fn keep_for_installed(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    !(k == crate::model::IslandArgs::DEV_ENV || k == shima_store::DATA_DIR_ENV || k.starts_with("SHIMA_INSTALL_"))
}

/// The name of an uninstall's temporary copy (it runs as process `pid`).
pub fn uninstall_copy(pid: u32) -> String {
    format!("{UNINSTALL_COPY}{pid}.exe")
}

/// The process id in the name of an uninstall's temporary copy; `None` for any other file.
pub fn uninstall_copy_pid(name: &str) -> Option<u32> {
    let pid = name.strip_prefix(UNINSTALL_COPY)?.strip_suffix(".exe")?;
    pid.bytes().all(|b| b.is_ascii_digit()).then(|| pid.parse().ok())?
}

/// The install commands of `shima.exe`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cli {
    /// Install or update from the folder this exe runs from; `yes` answers the one question
    /// (stop a Shima that didn't quit) without asking.
    Install {
        yes: bool,
    },
    Uninstall {
        yes: bool,
    },
    /// The temporary copy of an uninstall that ran from the install folder: wait for process
    /// `after`, then remove the files of `dir` and the registrations (only if it is the install
    /// folder and `token` is the one that uninstall left in its entry).
    Finish {
        dir: PathBuf,
        after: u32,
        token: String,
    },
}

impl Cli {
    /// `None`: not an install command.
    pub fn parse(args: &[String]) -> Option<Result<Cli, String>> {
        let yes = |rest: &[String]| match rest {
            [] => Ok(false),
            [y] if y == "--yes" => Ok(true),
            _ => Err(strings::install_usage(lang())),
        };
        Some(match args.split_first()? {
            (cmd, rest) if cmd == "--install" => yes(rest).map(|yes| Cli::Install { yes }),
            (cmd, rest) if cmd == "--uninstall" => yes(rest).map(|yes| Cli::Uninstall { yes }),
            (cmd, [dir, pid, token]) if cmd == "--uninstall-finish" => {
                pid.parse().map(|after| Cli::Finish { dir: dir.into(), after, token: token.clone() }).map_err(|_| strings::install_bad_pid(lang()))
            }
            (cmd, _) if cmd == "--uninstall-finish" => Err(strings::install_usage(lang())),
            _ => return None,
        })
    }
}

/// A name to move the locked `file` aside to: `file.old`, else `file.1.old`, … The update tries
/// the next name while `taken` says one is still there (a previous update's, still running).
pub fn aside_name(file: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    (0..ASIDE_NAMES).map(|n| if n == 0 { format!("{file}.old") } else { format!("{file}.{n}.old") }).find(|n| !taken(n))
}

/// A file an update left in the install folder (a moved-aside exe, an unfinished copy): the next
/// start removes it from its own folder. Only Shima's own names, so nothing else there is touched.
pub fn is_leftover(name: &str) -> bool {
    FILES.iter().any(|f| {
        name.strip_prefix(f).is_some_and(|rest| {
            rest == ".new"
                || rest == ".old"
                || rest.strip_prefix('.').and_then(|r| r.strip_suffix(".old")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys() -> Option<System> {
        Some(System { user_programs: r"C:\U\AppData\Local\Programs".into(), start_programs: r"C:\U\Start\Programs".into(), temp: r"C:\U\Temp".into() })
    }

    #[test]
    fn a_test_install_needs_both_switches_and_a_test_key() {
        let real = Roots::select(None, None, sys).unwrap();
        assert!(real.is_real() && real.programs.ends_with("Shima") && real.uninstall_key == UNINSTALL_KEY);
        // The settings window finds the same folder (it trusts the programs in it).
        assert_eq!(Some(real.programs.clone()), shima_store::paths::install_dir(None, sys().map(|s| s.user_programs)));
        let root = std::env::temp_dir().join("shima-install-test");
        let t = Roots::select(Some(root.clone()), Some(r"Software\Shima-Test\run1".into()), sys).unwrap();
        assert_eq!(Some(t.programs.clone()), shima_store::paths::install_dir(Some(&root), None));
        assert_eq!((t.run_key.as_str(), t.uninstall_key.as_str()), (r"Software\Shima-Test\run1\Run", r"Software\Shima-Test\run1\Uninstall\Shima"));
        assert!(!t.is_real() && t.programs.starts_with(&root) && t.shortcut.starts_with(&root) && t.temp.starts_with(&root));
        // Half a test install would aim the user's real Run value at a throwaway folder.
        assert!(Roots::select(Some(root.clone()), None, sys).is_err() && Roots::select(None, Some(TEST_REG.into()), sys).is_err());
        for bad in [RUN_KEY, r"Software\Shima-Tester", r"Software\Shima-Test\..\..\Microsoft", "Shima-Test"] {
            assert!(Roots::select(Some(root.clone()), Some(bad.into()), sys).is_err(), "{bad}");
        }
        assert!(Roots::select(Some("relative".into()), Some(TEST_REG.into()), sys).is_err());
    }

    #[test]
    fn run_command_is_quoted_plain_and_short_enough() {
        let exe = Path::new(r"\\?\C:\Users\Ana María\AppData\Local\Programs\Shima\shima.exe");
        assert_eq!(run_command(exe).unwrap(), r#""C:\Users\Ana María\AppData\Local\Programs\Shima\shima.exe" --autostart"#);
        assert!(run_command(&Path::new(r"C:\").join("x".repeat(250)).join("shima.exe")).is_err());
        assert!(same_path(Path::new(r"\\?\c:\a\B\"), Path::new("C:/A/b")) && !same_path(Path::new(r"C:\a\b"), Path::new(r"C:\a\bc")));
        // Whose Run value it is: the quoted program, compared as a path (not a substring).
        let cmd = run_command(exe).unwrap();
        assert!(run_target(&cmd).is_some_and(|p| same_path(&p, Path::new(r"c:\users\ana maría\appdata\local\programs\shima\SHIMA.EXE"))));
        assert!(!run_target(r#""C:\Other\Shima\shima.exe.bak" --autostart"#).is_some_and(|p| same_path(&p, Path::new(r"C:\Other\Shima\shima.exe"))));
        assert_eq!(run_target(r"C:\Shima\shima.exe --autostart"), None, "unquoted: not ours");
    }

    #[test]
    fn only_uninstall_copies_name_a_process() {
        assert_eq!(uninstall_copy_pid(&uninstall_copy(4242)), Some(4242));
        for name in ["shima-uninstall-.exe", "shima-uninstall-12.exe.old", "shima-uninstall-1x.exe", "shima-uninstall-+1.exe", "shima.exe", "other-uninstall-1.exe"] {
            assert_eq!(uninstall_copy_pid(name), None, "{name}");
        }
    }

    #[test]
    fn install_commands_parse_and_others_are_not_ours() {
        let p = |v: &[&str]| Cli::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["--install"]), Some(Ok(Cli::Install { yes: false })));
        assert_eq!(p(&["--uninstall", "--yes"]), Some(Ok(Cli::Uninstall { yes: true })));
        assert_eq!(p(&["--uninstall-finish", r"C:\x", "42", "ab"]), Some(Ok(Cli::Finish { dir: r"C:\x".into(), after: 42, token: "ab".into() })));
        assert!(matches!(p(&["--install", "--force"]), Some(Err(_))) && matches!(p(&["--uninstall-finish", "x", "me", "t"]), Some(Err(_))));
        // The old two-argument form is a usage error, not an island start.
        assert!(matches!(p(&["--uninstall-finish", r"C:\x", "42"]), Some(Err(_))));
        assert_eq!(p(&["--autostart"]), None);
        assert_eq!(p(&[]), None);
    }

    #[test]
    fn leftovers_are_only_shimas_own_and_aside_names_skip_taken_ones() {
        for name in ["shima.exe.old", "shima.exe.3.old", "shima-settings.exe.new", "shima-settings.exe.old"] {
            assert!(is_leftover(name), "{name}");
        }
        for name in ["shima.exe", "other.exe.old", "shima.exe.x.old", "shima.exe..old", "shima.exe.old.txt", "island.log"] {
            assert!(!is_leftover(name), "{name}");
        }
        assert_eq!(aside_name("shima.exe", |_| false).as_deref(), Some("shima.exe.old"));
        assert_eq!(aside_name("shima.exe", |n| n == "shima.exe.old").as_deref(), Some("shima.exe.1.old"));
        assert_eq!(aside_name("shima.exe", |_| true), None);
    }

    #[test]
    fn only_the_uninstall_that_left_the_token_finishes() {
        let t = "0123456789abcdef0123456789ABCDEF";
        assert!(token_ok(Some(t), &t.to_lowercase()));
        // A finish started by hand, by another process, or after the entry was rewritten.
        assert!(!token_ok(None, t), "no token in the entry");
        assert!(!token_ok(Some(t), "0123456789abcdef0123456789abcdee"));
        assert!(!token_ok(Some(t), "0"), "a pid-like guess");
        assert!(!token_ok(Some(""), ""), "empty on both sides");
        let not_hex = "z".repeat(2 * TOKEN_BYTES);
        assert!(!token_ok(Some(&not_hex), &not_hex));
    }

    #[test]
    fn publisher_has_no_email_and_the_installed_island_no_dev_switches() {
        assert_eq!(publisher("Ana <ana@x.y>:Bo"), "Ana, Bo");
        assert!(!publisher(env!("CARGO_PKG_AUTHORS")).contains('@'));
        for k in ["SHIMA_DEV", "shima_data_dir", "SHIMA_INSTALL_ROOT", "SHIMA_INSTALL_REG"] {
            assert!(!keep_for_installed(k), "{k}");
        }
        for k in ["PATH", "SHIMA_D3D", "LOCALAPPDATA", "=C:"] {
            assert!(keep_for_installed(k), "{k}");
        }
    }
}

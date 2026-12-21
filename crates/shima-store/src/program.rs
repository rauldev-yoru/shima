//! Which program a manifest's entry starts. Shared by the island (it spawns that program) and
//! the settings window (its consent dialog shows that same full path, so the user approves what
//! actually runs).

use shima_core::manifest::{Interpreter, Manifest, Program};
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramError {
    /// The interpreter is not on `PATH`.
    NotOnPath(Interpreter),
    /// The exe is not in the plugin folder.
    Missing(PathBuf),
    /// The exe resolves (through a junction or symlink) to this path outside the plugin folder.
    Outside(PathBuf),
    Io(String),
    /// A built-in has no program: it runs inside Shima.
    Builtin,
}

impl fmt::Display for ProgramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProgramError::NotOnPath(i) => write!(f, "{} not found on PATH", i.as_str()),
            ProgramError::Missing(p) => write!(f, "{} not found", p.display()),
            ProgramError::Outside(real) => write!(f, "the exe resolves outside the plugin folder ({})", real.display()),
            ProgramError::Io(e) => f.write_str(e),
            ProgramError::Builtin => f.write_str("a built-in runs inside Shima"),
        }
    }
}

/// First `<name>[.exe]` in the directories of `path` (names in order), never inside `skip`
/// (compared without case or trailing separator).
fn find_on_path(names: &[&str], path: &OsStr, skip: Option<&Path>) -> Option<PathBuf> {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['/', '\\']).to_lowercase();
    let skip = skip.map(norm);
    names.iter().find_map(|n| {
        std::env::split_paths(path).filter(|d| skip.as_ref() != Some(&norm(d))).map(|d| d.join(format!("{n}{}", std::env::consts::EXE_SUFFIX))).find(|f| f.is_file())
    })
}

/// An interpreter from `PATH`. The stand-in also accepts `python3` for `python`.
fn which(i: Interpreter) -> Option<PathBuf> {
    let names: &[&str] = match i {
        Interpreter::Python if cfg!(windows) => &["python"],
        Interpreter::Python => &["python", "python3"],
        Interpreter::Node => &["node"],
        Interpreter::Uv => &["uv"],
    };
    // Its `python.exe` there is the Microsoft Store alias: it opens the Store, it runs no Python.
    let store = std::env::var_os("LOCALAPPDATA").filter(|_| i == Interpreter::Python).map(|l| Path::new(&l).join("Microsoft").join("WindowsApps"));
    find_on_path(names, &std::env::var_os("PATH")?, store.as_deref())
}

/// The program to start for a manifest's entry. Off Windows, `x.exe` means the native `x`.
/// An exe entry must resolve (junctions and symlinks followed) inside the plugin folder; its
/// absolute but unresolved path is returned (no `\\?\` prefix for `CreateProcessW`). Interpreter args are not
/// confined: `python -c ...` or an absolute script path is what the consent dialog shows.
pub fn resolve_program(m: &Manifest, dir: &Path) -> Result<PathBuf, ProgramError> {
    match &m.entry.program {
        Program::Interpreter(i) => which(*i).ok_or(ProgramError::NotOnPath(*i)),
        Program::Builtin => Err(ProgramError::Builtin),
        Program::Exe(rel) => {
            let rel = if cfg!(windows) { rel.as_str() } else { &rel[..rel.len() - 4] };
            let exe = rel.split(['/', '\\']).fold(dir.to_path_buf(), |p, s| p.join(s));
            if !exe.is_file() {
                return Err(ProgramError::Missing(exe));
            }
            let canon = |p: &Path| p.canonicalize().map_err(|e| ProgramError::Io(format!("{}: {e}", p.display())));
            let real = canon(&exe)?;
            if !real.starts_with(canon(dir)?) {
                return Err(ProgramError::Outside(real));
            }
            // Absolute, so the consent dialog shows the whole path even for a relative data folder.
            Ok(std::path::absolute(&exe).unwrap_or(exe))
        }
    }
}

/// Where the plugin folder really is when it is a junction or symbolic link (`None` for a plain
/// folder): the consent dialog says so, the files approved live there.
pub fn folder_link(dir: &Path) -> Option<PathBuf> {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    let real = dir.canonicalize().ok()?;
    // canonicalize spells Windows paths `\\?\C:\…`; the user knows them as `C:\…`.
    let shown = real.to_string_lossy().strip_prefix(r"\\?\").filter(|p| !p.starts_with("UNC\\")).map(PathBuf::from);
    Some(shown.unwrap_or(real))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::TempStore;
    use shima_core::manifest;

    #[test]
    fn a_linked_plugin_folder_shows_where_it_points() {
        let t = TempStore::new("link");
        let (real, link, plain) = (t.root.join("real"), t.root.join("link"), t.root.join("plain"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(folder_link(&link), Some(real.canonicalize().unwrap()));
        assert_eq!(folder_link(&plain), None);
    }

    #[test]
    fn an_exe_entry_must_resolve_inside_the_plugin_folder() {
        let t = TempStore::new("escape");
        let (dir, outside) = (t.root.join("plugin"), t.root.join("outside"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("x"), "").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("bin")).unwrap();
        let m = manifest::parse(br#"{"id": "esc", "name": "esc", "version": "0.1.0", "shimaApi": 1, "entry": "bin/x.exe"}"#, "0.1.0").unwrap();
        assert!(matches!(resolve_program(&m, &dir), Err(ProgramError::Outside(_))));
    }

    #[test]
    fn python_resolution_skips_the_store_alias_folder() {
        let t = TempStore::new("path");
        let (store, real) = (t.root.join("WindowsApps"), t.root.join("py"));
        for d in [&store, &real] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("python"), "").unwrap();
        }
        let path = std::env::join_paths([&store, &real]).unwrap();
        let store_spelled_otherwise = PathBuf::from(format!("{}/", store.display().to_string().to_uppercase()));
        assert_eq!(find_on_path(&["python"], &path, Some(&store_spelled_otherwise)), Some(real.join("python")));
        assert_eq!(find_on_path(&["python"], &path, None), Some(store.join("python")));
    }
}

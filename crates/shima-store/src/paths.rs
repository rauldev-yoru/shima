//! Paths the way Windows compares them, and where `shima.exe --install` puts the programs. Both
//! exes need these: the island installs and stops only its own copies, the settings window trusts
//! only Shima's own programs on its hand-off pipe.

use std::path::{Path, PathBuf};

/// Set (with `SHIMA_INSTALL_REG`) for a throwaway test install under this folder.
pub const INSTALL_ROOT_ENV: &str = "SHIMA_INSTALL_ROOT";
/// The install folder inside a test root (laid out like a user profile).
pub const TEST_PROGRAMS: &str = r"Local\Programs\Shima";

/// The install folder: `<test root>\Local\Programs\Shima`, else `Shima` in the user's programs
/// folder (`FOLDERID_UserProgramFiles`).
pub fn install_dir(test_root: Option<&Path>, user_programs: Option<PathBuf>) -> Option<PathBuf> {
    match test_root {
        Some(root) => Some(root.join(TEST_PROGRAMS)),
        None => user_programs.map(|p| p.join("Shima")),
    }
}

/// [`install_dir`] of this process's environment.
#[cfg(windows)]
pub fn installed_dir() -> Option<PathBuf> {
    let root = std::env::var_os(INSTALL_ROOT_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
    install_dir(root.as_deref(), crate::winio::known_folder(&windows::Win32::UI::Shell::FOLDERID_UserProgramFiles))
}

/// `path` without the `\\?\` prefix `canonicalize` adds (`\\?\UNC\srv\share` becomes
/// `\\srv\share`): shortcuts, `Run` and the uninstall entry hold the form users and Windows' own
/// tools expect.
pub fn plain(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    s.strip_prefix(r"\\?\").map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// `path` with links and junctions resolved (as a process's image path is), in [`plain`] form;
/// unchanged when it doesn't exist.
pub fn canon(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).map(|c| plain(&c)).unwrap_or_else(|_| path.to_path_buf())
}

/// `path` as Windows compares it (case, slashes, `\\?\`, a trailing separator): one form for
/// [`same_path`] and for what is derived from a path (the tray icon's GUID).
pub fn norm(path: &Path) -> String {
    plain(path).to_string_lossy().replace('/', r"\").trim_end_matches('\\').to_lowercase()
}

/// The same file or folder, compared the way Windows does.
pub fn same_path(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

/// `img` is one of Shima's programs (`names`) in one of `dirs`.
pub fn program_in(img: &Path, names: &[&str], dirs: &[PathBuf]) -> bool {
    let n = norm(img);
    let Some((dir, file)) = n.rsplit_once('\\') else { return false };
    names.iter().any(|f| f.eq_ignore_ascii_case(file)) && dirs.iter().any(|d| norm(d) == dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_keeps_unc_paths_absolute() {
        assert_eq!(plain(Path::new(r"\\?\C:\a\b")), PathBuf::from(r"C:\a\b"));
        assert_eq!(plain(Path::new(r"\\?\UNC\srv\share\Shima\shima.exe")), PathBuf::from(r"\\srv\share\Shima\shima.exe"));
        assert_eq!(plain(Path::new(r"C:\a")), PathBuf::from(r"C:\a"));
        assert!(same_path(Path::new(r"\\?\UNC\SRV\share\x\"), Path::new(r"\\srv\share\x")));
    }

    #[test]
    fn the_install_folder_and_its_programs() {
        assert_eq!(install_dir(Some(Path::new(r"C:\t")), None), Some(PathBuf::from(r"C:\t").join(TEST_PROGRAMS)));
        assert_eq!(install_dir(None, Some(r"C:\U\Programs".into())), Some(PathBuf::from(r"C:\U\Programs").join("Shima")));
        assert_eq!(install_dir(None, None), None);
        let dirs = [PathBuf::from(r"C:\U\Programs\Shima")];
        let names = ["shima.exe", "shima-settings.exe"];
        assert!(program_in(Path::new(r"\\?\c:\u\programs\shima\SHIMA.EXE"), &names, &dirs));
        assert!(!program_in(Path::new(r"C:\U\Programs\Shima\other.exe"), &names, &dirs));
        assert!(!program_in(Path::new(r"C:\U\Programs\Shima2\shima.exe"), &names, &dirs));
    }
}

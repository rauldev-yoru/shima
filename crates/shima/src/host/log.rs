//! Rotating plugin log: `<dir>/<id>.log`, rotated at 1 MiB into `.1` and `.2` (3 files at most),
//! one line per entry, lines cut at 8 KiB. Fed by the stderr thread and by the host (lifecycle,
//! `log` notifications, rejected input).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_BYTES: u64 = 1 << 20;
pub const MAX_LINE: usize = 8 * 1024;
const KEEP: usize = 3;

pub type SharedLog = Arc<Mutex<RotatingLog>>;

pub struct RotatingLog {
    path: PathBuf,
    file: Option<File>,
    size: u64,
}

/// `%LOCALAPPDATA%\Shima\logs\plugins` on Windows; the XDG state dir elsewhere (stand-in host).
pub fn default_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Shima"))
    } else {
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state"))).map(|d| d.join("shima"))
    };
    base.unwrap_or_else(std::env::temp_dir).join("logs").join("plugins")
}

impl RotatingLog {
    pub fn open(dir: &Path, id: &str) -> SharedLog {
        let _ = fs::create_dir_all(dir);
        let path = dir.join(format!("{id}.log"));
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Arc::new(Mutex::new(RotatingLog { file: None, path, size }))
    }

    fn rotated(&self, n: usize) -> PathBuf {
        let mut p = self.path.clone().into_os_string();
        p.push(format!(".{n}"));
        p.into()
    }

    fn rotate(&mut self) {
        self.file = None;
        for n in (2..KEEP).rev() {
            let _ = fs::rename(self.rotated(n - 1), self.rotated(n));
        }
        if fs::rename(&self.path, self.rotated(1)).is_err() {
            // Held open without FILE_SHARE_DELETE (e.g. `Get-Content -Wait`): start it over in
            // place rather than let it grow past the cap.
            let _ = OpenOptions::new().write(true).truncate(true).open(&self.path);
        }
        self.size = 0;
    }

    /// One line: `<unix ms> <source> <text>`. Control characters but tab become U+FFFD, so a
    /// plugin can't forge extra lines. Write errors are dropped: logging never stops a plugin.
    pub fn line(&mut self, source: &str, text: &str) {
        let ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let mut cut = text.len().min(MAX_LINE);
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        let clean: String = text[..cut].trim_end().chars().map(|c| if c.is_control() && c != '\t' { '\u{FFFD}' } else { c }).collect();
        let line = format!("{ms} {source} {clean}\n");
        if self.size + line.len() as u64 > MAX_BYTES {
            self.rotate();
        }
        if self.file.is_none() {
            self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
        }
        if let Some(f) = &mut self.file
            && f.write_all(line.as_bytes()).is_ok()
        {
            self.size += line.len() as u64;
        }
    }
}

pub fn write(log: &SharedLog, source: &str, text: &str) {
    if let Ok(mut l) = log.lock() {
        l.line(source, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_at_one_mib_keeps_three_files_and_cuts_long_lines() {
        let dir = std::env::temp_dir().join(format!("shima-log-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let log = RotatingLog::open(&dir, "p");
        let long = "x".repeat(MAX_LINE * 2);
        for _ in 0..(4 * MAX_BYTES as usize / MAX_LINE) {
            write(&log, "stderr", &long);
        }
        let mut names: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["p.log", "p.log.1", "p.log.2"]);
        for n in &names {
            let text = fs::read_to_string(dir.join(n)).unwrap();
            assert!(text.len() as u64 <= MAX_BYTES);
            assert!(text.lines().all(|l| l.len() < MAX_LINE + 40));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn control_characters_cannot_forge_lines_and_a_stuck_rotation_truncates() {
        let dir = std::env::temp_dir().join(format!("shima-log-test-{}-stuck", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // A non-empty directory where `p.log.1` goes: renaming the log onto it fails.
        fs::create_dir_all(dir.join("p.log.1").join("x")).unwrap();
        let log = RotatingLog::open(&dir, "p");
        write(&log, "plugin:info", "ok\r\n1 host forged\x1b[2J\tend");
        let first = fs::read_to_string(dir.join("p.log")).unwrap();
        assert_eq!(first.lines().count(), 1, "{first:?}");
        assert!(first.contains("ok\u{FFFD}\u{FFFD}1 host forged\u{FFFD}[2J\tend"), "{first:?}");
        let long = "x".repeat(MAX_LINE);
        for _ in 0..(3 * MAX_BYTES as usize / MAX_LINE) {
            write(&log, "stderr", &long);
        }
        assert!(fs::metadata(dir.join("p.log")).unwrap().len() <= MAX_BYTES);
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Rotating plugin log: `<dir>/<id>.log`, rotated at 1 MiB into `.1` and `.2` (3 files at most),
//! one line per entry, lines cut at 8 KiB, the plugin's known secret values (and their JSON-escaped
//! form) replaced by `[redacted]`. Fed by the stderr thread and by the host (lifecycle, `log`
//! notifications, rejected input).

use shima_store::Zeroizing;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_BYTES: u64 = 1 << 20;
pub const MAX_LINE: usize = 8 * 1024;
const KEEP: usize = 3;
/// Shorter secret values are not redacted: replacing every `a` would wreck the log.
pub const MIN_REDACTED_CHARS: usize = 4;
/// Values remembered per plugin, oldest dropped first: a plugin rotating its token can't grow the
/// island's memory or the work done (under the log's lock) for every line.
pub const MAX_REDACTED: usize = 64;
const REDACTED: &str = "[redacted]";

pub type SharedLog = Arc<Mutex<RotatingLog>>;

pub struct RotatingLog {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    /// Oldest first (the first dropped past [`MAX_REDACTED`]).
    secrets: VecDeque<Zeroizing<String>>,
}

impl RotatingLog {
    pub fn open(dir: &Path, id: &str) -> SharedLog {
        let _ = fs::create_dir_all(dir);
        let path = dir.join(format!("{id}.log"));
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Arc::new(Mutex::new(RotatingLog { file: None, path, size, secrets: VecDeque::new() }))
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
        // Before cutting, so a secret straddling the cut can't leave its head behind; longest
        // first, so a secret that contains another one is replaced whole (no tail left visible).
        let mut longest_first: Vec<&str> = self.secrets.iter().map(|s| s.as_str()).collect();
        longest_first.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let text = longest_first.iter().fold(text.to_owned(), |t, s| t.replace(s, REDACTED));
        let text = text.as_str();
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

/// One more value the plugin holds (stored, read or written): it and its JSON-escaped form are
/// redacted from now on. Values are only ever added, never replaced: a plugin still holds an old
/// token after the user saves a new one.
pub fn add_secret(log: &SharedLog, value: &str) {
    let Ok(mut l) = log.lock() else { return };
    let quoted = Zeroizing::new(serde_json::to_string(value).unwrap_or_default());
    let escaped = quoted.get(1..quoted.len().saturating_sub(1)).unwrap_or_default();
    for v in [value, escaped] {
        if v.chars().count() < MIN_REDACTED_CHARS || l.secrets.iter().any(|s| s.as_str() == v) {
            continue;
        }
        if l.secrets.len() == MAX_REDACTED {
            l.secrets.pop_front();
        }
        l.secrets.push_back(Zeroizing::new(v.to_owned()));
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
    fn control_characters_cannot_forge_lines_secrets_are_redacted_and_a_stuck_rotation_truncates() {
        let dir = std::env::temp_dir().join(format!("shima-log-test-{}-stuck", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // A non-empty directory where `p.log.1` goes: renaming the log onto it fails.
        fs::create_dir_all(dir.join("p.log.1").join("x")).unwrap();
        let log = RotatingLog::open(&dir, "p");
        write(&log, "plugin:info", "ok\r\n1 host forged\x1b[2J\tend");
        for v in ["abc", "tok-1234", "s3cr3t-value"] {
            add_secret(&log, v);
        }
        write(&log, "stderr", "token=tok-1234 refresh=s3cr3t-value abc");
        let first = fs::read_to_string(dir.join("p.log")).unwrap();
        assert_eq!(first.lines().count(), 2, "{first:?}");
        assert!(first.contains("ok\u{FFFD}\u{FFFD}1 host forged\u{FFFD}[2J\tend"), "{first:?}");
        assert!(first.contains("token=[redacted] refresh=[redacted] abc"), "known secrets redacted, too-short ones kept: {first:?}");
        let long = "x".repeat(MAX_LINE);
        for _ in 0..(3 * MAX_BYTES as usize / MAX_LINE) {
            write(&log, "stderr", &long);
        }
        assert!(fs::metadata(dir.join("p.log")).unwrap().len() <= MAX_BYTES);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redaction_covers_overlapping_and_escaped_values_and_stays_bounded() {
        let dir = std::env::temp_dir().join(format!("shima-log-test-{}-redact", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let log = RotatingLog::open(&dir, "p");
        // The shorter value first: replaced first, it would leave the longer one's tail.
        add_secret(&log, "abcd");
        add_secret(&log, "abcdefgh");
        add_secret(&log, "pa\"ss\\word");
        write(&log, "stderr", r#"long=abcdefgh json={"t":"pa\"ss\\word"}"#);
        let text = fs::read_to_string(dir.join("p.log")).unwrap();
        assert!(text.contains(r#"long=[redacted] json={"t":"[redacted]"}"#), "{text:?}");
        for n in 0..2 * MAX_REDACTED {
            add_secret(&log, &format!("rotated-token-{n}"));
        }
        let l = log.lock().unwrap();
        assert_eq!(l.secrets.len(), MAX_REDACTED);
        assert_eq!(l.secrets.back().map(|s| s.as_str()), Some(format!("rotated-token-{}", 2 * MAX_REDACTED - 1).as_str()), "the oldest go first");
        drop(l);
        let _ = fs::remove_dir_all(&dir);
    }
}

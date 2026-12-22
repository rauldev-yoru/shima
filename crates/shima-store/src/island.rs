//! Client side of the island's control pipe (`\\.\pipe\shima-control-<user>`, see [`pipe_name`]:
//! current-user-only DACL, local clients only), used by the settings app to tell a running island
//! what changed and by a second `shima.exe` start to ask the running one for its settings. One
//! command line in, one JSON line out. The answer is read on a helper thread and waited for at
//! most [`REPLY_TIMEOUT`] (and [`MAX_REPLY`] bytes): whatever holds the pipe's name, the
//! settings window never hangs on it.

use std::io;
use std::time::Duration;

/// What every control-pipe name starts with (the probe plugin looks for it).
pub const PIPE_PREFIX: &str = "shima-control-";
/// The island answers within its own 2 s I/O timeout; past this the window stops waiting.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
/// Its longest answer (`plugins`) is a few KiB per plugin.
pub const MAX_REPLY: u64 = 256 * 1024;

/// What the settings app may ask the island to do (the island's allowlist parses the same verbs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Consent, enabled state or the folder of this plugin changed: start, stop or restart it.
    Reload(String),
    /// Its settings, mutes or secrets changed: `settings/changed`, or a restart.
    SettingsChanged(String),
    /// Global island settings (quiet hours, plugin order) changed.
    IslandSettings,
    /// "Buscar plugins": load plugin folders added since start, stop the ones removed.
    Rescan,
}

pub const RELOAD: &str = "reload";
pub const SETTINGS_CHANGED: &str = "settings-changed";
pub const ISLAND_SETTINGS: &str = "island-settings";
pub const RESCAN: &str = "rescan";

impl Notice {
    /// The island's side: `None` unless the line is exactly a known verb and, where it takes one,
    /// a valid plugin id.
    pub fn parse(line: &str) -> Option<Notice> {
        use shima_core::manifest::id_ok;
        match line.trim().split_once(' ') {
            Some((RELOAD, id)) if id_ok(id) => Some(Notice::Reload(id.into())),
            Some((SETTINGS_CHANGED, id)) if id_ok(id) => Some(Notice::SettingsChanged(id.into())),
            None if line.trim() == ISLAND_SETTINGS => Some(Notice::IslandSettings),
            None if line.trim() == RESCAN => Some(Notice::Rescan),
            _ => None,
        }
    }

    pub fn line(&self) -> String {
        match self {
            Notice::Reload(id) => format!("{RELOAD} {id}"),
            Notice::SettingsChanged(id) => format!("{SETTINGS_CHANGED} {id}"),
            Notice::IslandSettings => ISLAND_SETTINGS.into(),
            Notice::Rescan => RESCAN.into(),
        }
    }
}

/// The control pipe of the user whose SID is `sid`: pipe names are one namespace for the whole
/// machine, so a fixed name would let only one signed-in user run Shima at a time (fast user
/// switching). A hash keeps the SID itself out of the name.
pub fn pipe_name_for(sid: &str) -> String {
    let hash = shima_core::manifest::sha256_hex(sid.as_bytes());
    format!(r"\\.\pipe\{PIPE_PREFIX}{}", &hash[..16])
}

/// This user's control pipe ([`pipe_name_for`] of the process token's SID): the island creates
/// it and every client opens it from here.
#[cfg(windows)]
pub fn pipe_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| pipe_name_for(&crate::winio::current_user_sid().unwrap_or_default()))
}

/// Send `n` to the running island and return its answer. `Ok(None)` when none runs (it reads
/// everything at start).
pub fn notify(n: &Notice) -> io::Result<Option<String>> {
    request(&n.line())
}

/// One request line (e.g. `plugins`) to the running island; `Ok(None)` when none runs.
/// `ErrorKind::ResourceBusy`: the line could not be sent (another client held the pipe for 2 s).
/// `ErrorKind::TimedOut`: it was sent and no answer came within [`REPLY_TIMEOUT`].
#[cfg(windows)]
pub fn request(line: &str) -> io::Result<Option<String>> {
    Ok(request_checked(line, |_| true)?.and_then(|(_, reply)| reply))
}

/// [`request`] to a server `trust` accepts by its process id, which Windows reports for the open
/// pipe (`GetNamedPipeServerProcessId`): whatever holds the name can't pass for another process
/// the way a pid in its own answer could. `Ok(Some((pid, None)))`: refused, nothing was sent.
#[cfg(windows)]
pub fn request_checked(line: &str, trust: impl FnOnce(u32) -> bool) -> io::Result<Option<(u32, Option<String>)>> {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT};
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    const ERROR_PIPE_BUSY: i32 = 231;
    for _ in 0..40 {
        // Anonymous: if the island isn't running and another process took the name, it can't
        // impersonate us.
        let open = std::fs::OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_SQOS_PRESENT.0 | SECURITY_ANONYMOUS.0).open(pipe_name());
        match open {
            Ok(mut f) => {
                let mut pid = 0u32;
                unsafe { GetNamedPipeServerProcessId(HANDLE(f.as_raw_handle()), &mut pid) }.map_err(io::Error::other)?;
                if !trust(pid) {
                    return Ok(Some((pid, None)));
                }
                writeln!(f, "{line}")?;
                return read_reply(f, REPLY_TIMEOUT).map(|r| Some((pid, Some(r))));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            // The island serves one client at a time.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::ResourceBusy, "island pipe busy for 2 s"))
}

/// The first line of `r`, read on a helper thread (left blocked behind if the server never
/// answers; it ends when the server closes its end).
#[cfg_attr(not(windows), allow(dead_code))]
fn read_reply(r: impl io::Read + Send + 'static, timeout: Duration) -> io::Result<String> {
    use std::io::BufRead;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().name("shima-control-reply".into()).spawn(move || {
        let mut reply = String::new();
        let _ = tx.send(io::BufReader::new(r.take(MAX_REPLY)).read_line(&mut reply).map(|_| reply));
    })?;
    match rx.recv_timeout(timeout) {
        Ok(r) => r.map(|s| s.trim().to_owned()),
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "island busy: no answer in 3 s")),
    }
}

/// The island is Windows-only.
#[cfg(not(windows))]
pub fn request(_line: &str) -> io::Result<Option<String>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pipe_name_is_per_user_and_matches_the_scripts() {
        // tools/pc_daily.ps1 derives the same name: SHA-256 of the SID text, 16 hex digits.
        assert_eq!(pipe_name_for("S-1-5-21-1000"), r"\\.\pipe\shima-control-f051b5cbf3c10c7c");
        assert_ne!(pipe_name_for("S-1-5-21-1000"), pipe_name_for("S-1-5-21-1001"));
    }

    #[test]
    fn notices_round_trip_and_anything_else_is_refused() {
        for n in [Notice::Reload("hello".into()), Notice::SettingsChanged("a.b-2".into()), Notice::IslandSettings, Notice::Rescan] {
            assert_eq!(Notice::parse(&format!("{}\r\n", n.line())), Some(n));
        }
        for bad in ["reload", "reload ../x", "reload Hello", "reload a b", "settings-changed", "island-settings now", "quit"] {
            assert_eq!(Notice::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_silent_or_endless_answer_never_holds_the_window() {
        struct Silent;
        impl io::Read for Silent {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_secs(5));
                Ok(0)
            }
        }
        let t = std::time::Instant::now();
        assert_eq!(read_reply(Silent, Duration::from_millis(100)).unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(1));
        let endless = io::Cursor::new(vec![b'x'; 2 * MAX_REPLY as usize]);
        assert_eq!(read_reply(endless, REPLY_TIMEOUT).unwrap().len() as u64, MAX_REPLY);
    }
}

//! `shima --plugin-check <dir>`: conformance run of one plugin against protocol v1, on any OS.
//! A scripted fake host (plain `std::process`, no Job) drives the plugin through the handshake
//! (with the schema's default settings), waits for a valid `ui/update` (and, up to the same 10 s,
//! an `alert/raise` when it declares `alerts`: every one sent during the run must be valid, none
//! at all is a SKIP, since a plugin may alert only on real conditions), answers `secrets/*` like the host (from an empty in-memory store), sends
//! `settings/changed` when the plugin declares `settingsHotReload` and `host/visibility` when it
//! declares `hostVisibility`, checks that `action/invoke` is answered, ping, cancel,
//! `MethodNotFound`, a clean shutdown and the version-mismatch answer. One
//! `PASS|FAIL|SKIP <check> <detail>` line per check, then `RESULT PASS|FAIL`. Writes to the
//! plugin go through a writer thread and every wait is cut at one global deadline, after which
//! the plugin is killed: a plugin that stops reading or answering can't hang the run.

use crate::host::{SecretStore, answer_alert, answer_secret, load_manifest};
use serde_json::{Value, json};
use shima_core::alerts::Raise;
use shima_core::manifest::Manifest;
use shima_core::protocol::{self as p, Code, Frame, Incoming, Msg, RpcError};
use shima_core::validate;
use shima_store::Zeroizing;
use shima_store::program::resolve_program;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

const WAIT_FIRST_CALLS: Duration = Duration::from_secs(10);
/// The whole run (both plugin processes); every check fits well within it.
const DEADLINE: Duration = Duration::from_secs(60);
/// Lines waiting for the writer thread.
const STDIN_QUEUE: usize = 256;

/// Secrets kept in memory: the conformance run (and the host's tests) never touch DPAPI.
#[derive(Default)]
pub struct MemorySecrets(RefCell<HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> std::io::Result<Option<Zeroizing<String>>> {
        Ok(self.0.borrow().get(key).cloned().map(Zeroizing::new))
    }

    fn set(&self, key: &str, value: Option<&str>) -> std::io::Result<()> {
        match value {
            Some(v) => self.0.borrow_mut().insert(key.into(), v.into()),
            None => self.0.borrow_mut().remove(key),
        };
        Ok(())
    }
}

/// One plugin process seen from the fake host.
struct Conn {
    child: Child,
    /// Lines for the writer thread; dropping it closes the plugin's stdin.
    stdin: Option<SyncSender<String>>,
    rx: Receiver<Incoming>,
    manifest: Manifest,
    deadline: Instant,
    responses: Vec<(Value, Result<Value, RpcError>)>,
    views: Vec<Result<u64, String>>,
    alerts: Vec<Result<(), String>>,
    secrets: Vec<Result<String, String>>,
    store: MemorySecrets,
    bad_lines: Vec<String>,
    eof: bool,
}

impl Conn {
    fn spawn(m: &Manifest, dir: &Path, deadline: Instant) -> Result<Conn, String> {
        let program = resolve_program(m, dir).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&program);
        cmd.args(&m.entry.args).current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        // shima.exe has no console: without this a console plugin would open a window.
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", program.display()))?;
        let (tx, rx) = mpsc::channel();
        let out = child.stdout.take().ok_or("stdout not piped")?;
        p::spawn_reader("plugin-check-stdout", out, move |i| tx.send(i).is_ok()).map_err(|e| e.to_string())?;
        let mut w = child.stdin.take().ok_or("stdin not piped")?;
        let (stdin, lines) = mpsc::sync_channel::<String>(STDIN_QUEUE);
        std::thread::Builder::new()
            .name("plugin-check-stdin".into())
            .spawn(move || {
                for l in lines {
                    if w.write_all(l.as_bytes()).and_then(|_| w.write_all(b"\n")).and_then(|_| w.flush()).is_err() {
                        return;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Conn {
            child,
            stdin: Some(stdin),
            rx,
            manifest: m.clone(),
            deadline,
            responses: Vec::new(),
            views: Vec::new(),
            alerts: Vec::new(),
            secrets: Vec::new(),
            store: MemorySecrets::default(),
            bad_lines: Vec::new(),
            eof: false,
        })
    }

    fn send(&mut self, line: &str) {
        // A plugin that stops reading loses lines here instead of growing our memory; its
        // checks then fail on the missing answers.
        if let Some(w) = &self.stdin {
            let _ = w.try_send(line.to_owned());
        }
    }

    /// Record what the plugin sends and answer its requests like the host does.
    fn observe(&mut self, line: &[u8]) {
        match p::parse(line) {
            Err((_, e)) => self.bad_lines.push(e.message),
            Ok(Msg::Response { id, result }) => self.responses.push((id, result)),
            Ok(Msg::Notification { method, params }) => match method.as_str() {
                "ui/update" => {
                    let bytes = serde_json::to_vec(&params).unwrap_or_default();
                    self.views.push(validate::parse_view(&bytes, Some(&self.manifest.schemes())).map(|v| v.view.rev).map_err(|e| e.to_string()));
                }
                "alert/clear" | "log" => {}
                other => self.bad_lines.push(format!("unexpected notification {other}")),
            },
            Ok(Msg::Request { id, method, params }) => {
                let result = match method.as_str() {
                    "ping" => Ok(json!({})),
                    // The host's own answer, minus its queue (rate limits and mutes need a session).
                    "alert/raise" => {
                        let answer = answer_alert(&self.manifest, &params, |_| Raise::Queued);
                        self.alerts.push(answer.as_ref().map(|_| ()).map_err(|e| format!("{} {}", e.code, e.message)));
                        answer
                    }
                    "secrets/get" | "secrets/set" => {
                        let answer = answer_secret(&self.manifest, &method, &params, &self.store);
                        let key = params.get("key").and_then(Value::as_str).unwrap_or_default();
                        self.secrets.push(answer.as_ref().map(|_| format!("{method} key={key}")).map_err(|e| format!("{method}: {} {}", e.code, e.message)));
                        answer
                    }
                    other => Err(RpcError::new(Code::MethodNotFound, format!("method not found: {other}"))),
                };
                self.send(&p::response(&id, result));
            }
        }
    }

    /// Pump input until `done` holds or `max` (cut at the global deadline) elapses.
    fn wait(&mut self, max: Duration, done: impl Fn(&Conn) -> bool) -> bool {
        let end = (Instant::now() + max).min(self.deadline);
        while !done(self) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || self.eof {
                return false;
            }
            match self.rx.recv_timeout(left) {
                Ok(Incoming::Frame(Frame::Line(l))) => self.observe(&l),
                Ok(Incoming::Frame(Frame::Oversize)) => self.bad_lines.push(format!("line over {} bytes", p::MAX_LINE)),
                Ok(Incoming::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => self.eof = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        true
    }

    fn answers(&self, id: i64) -> Vec<&Result<Value, RpcError>> {
        self.responses.iter().filter(|(i, _)| i.as_i64() == Some(id)).map(|(_, r)| r).collect()
    }

    /// Send a request and wait for its answer.
    fn call(&mut self, id: i64, method: &str, params: Value, max: Duration) -> Option<Result<Value, RpcError>> {
        self.send(&p::request(id, method, params));
        self.wait(max, |c| !c.answers(id).is_empty());
        self.answers(id).first().map(|r| (*r).clone())
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The schema's defaults, like a fresh install (none when a required setting has no default).
fn default_settings(m: &Manifest) -> Value {
    shima_core::settings::PluginSettings::default().for_plugin(&m.settings, 0).unwrap_or_else(|_| json!({}))
}

fn initialize(version: u32, m: &Manifest) -> Value {
    json!({"protocolVersion": version, "host": {"name": "shima-plugin-check", "version": env!("CARGO_PKG_VERSION")},
        "plugin": {"id": m.id}, "capabilities": {"alerts": {}, "secrets": {}}, "locale": crate::host::LOCALE, "theme": crate::host::THEME,
        "settings": default_settings(m)})
}

struct Report {
    failed: bool,
}

impl Report {
    fn line(&mut self, ok: Option<bool>, check: &str, detail: impl std::fmt::Display) {
        let tag = match ok {
            Some(true) => "PASS",
            Some(false) => {
                self.failed = true;
                "FAIL"
            }
            None => "SKIP",
        };
        println!("{tag} {check} {detail}");
    }
}

/// Run every check; returns the exit code (0 = all PASS/SKIP).
pub fn run(dir: &Path) -> i32 {
    let mut r = Report { failed: false };
    let m = match load_manifest(dir) {
        Ok(m) => m,
        Err(e) => {
            r.line(Some(false), "manifest", e);
            println!("RESULT FAIL");
            return 1;
        }
    };
    r.line(Some(true), "manifest", format!("id={} entry={:?} args={:?}", m.id, m.entry.program, m.entry.args));
    let deadline = Instant::now() + DEADLINE;
    checks(&m, dir, deadline, &mut r);
    if Instant::now() >= deadline {
        r.line(Some(false), "deadline", format!("run cut at {} s, plugin killed", DEADLINE.as_secs()));
    }
    println!("RESULT {}", if r.failed { "FAIL" } else { "PASS" });
    i32::from(r.failed)
}

fn checks(m: &Manifest, dir: &Path, deadline: Instant, r: &mut Report) {
    let mut c = match Conn::spawn(m, dir, deadline) {
        Ok(c) => c,
        Err(e) => return r.line(Some(false), "spawn", e),
    };
    r.line(Some(true), "spawn", format!("pid={}", c.child.id()));

    let t = Instant::now();
    let init = c.call(1, "initialize", initialize(p::PROTOCOL_VERSION, m), Duration::from_millis(p::INITIALIZE_TIMEOUT_MS as u64));
    let cap = |c: &str| init.as_ref().and_then(|a| a.as_ref().ok()).and_then(|v| v.pointer(&format!("/capabilities/{c}"))).and_then(Value::as_bool) == Some(true);
    let (hot_reload, visibility) = (cap("settingsHotReload"), cap("hostVisibility"));
    let version = init.as_ref().and_then(|a| a.as_ref().ok()).and_then(|v| v.get("protocolVersion")).and_then(Value::as_u64);
    r.line(Some(version == Some(1)), "handshake", format!("protocolVersion={version:?} {} ms", t.elapsed().as_millis()));
    if version != Some(1) {
        return;
    }
    c.send(&p::notification("initialized", json!({})));

    let alerts = m.allows("alerts");
    c.wait(WAIT_FIRST_CALLS, |c| !c.views.is_empty() && (!alerts || !c.alerts.is_empty()));
    match c.views.first() {
        Some(Ok(rev)) => r.line(Some(true), "ui-update", format!("first rev={rev} views={}", c.views.len())),
        Some(Err(e)) => r.line(Some(false), "ui-update", e),
        None => r.line(Some(false), "ui-update", "none within 10 s"),
    }

    // Plugins that read a secret at start have asked by now; the fake store is empty.
    match (m.allows("secrets"), c.secrets.iter().find(|s| s.is_err()), c.secrets.first()) {
        (false, ..) => r.line(None, "secrets", "no secrets permission"),
        (true, Some(Err(e)), _) => r.line(Some(false), "secrets", e),
        (true, None, Some(Ok(first))) => r.line(Some(true), "secrets", format!("{first} answered ({} calls)", c.secrets.len())),
        (true, ..) => r.line(None, "secrets", "no secrets/* call within 10 s"),
    }
    if hot_reload {
        c.send(&p::notification("settings/changed", json!({"settings": default_settings(m)})));
        let alive = c.call(6, "ping", json!({}), Duration::from_millis(p::PING_TIMEOUT_MS as u64)).is_some_and(|a| a.is_ok());
        r.line(Some(alive), "settings-changed", format!("plugin answers after settings/changed: {alive}"));
    } else {
        r.line(None, "settings-changed", "no settingsHotReload capability (the host restarts it on changes)");
    }

    if visibility {
        c.send(&p::notification("host/visibility", json!({"visible": true})));
        let alive = c.call(8, "ping", json!({}), Duration::from_millis(p::PING_TIMEOUT_MS as u64)).is_some_and(|a| a.is_ok());
        r.line(Some(alive), "host-visibility", format!("plugin answers after host/visibility: {alive}"));
    } else {
        r.line(None, "host-visibility", "no hostVisibility capability");
    }
    // A command id the plugin never published: any answer (result or error) is conformant.
    let invoke = c.call(7, "action/invoke", json!({"id": "shima-check"}), Duration::from_millis(p::REQUEST_TIMEOUT_MS as u64));
    let detail = invoke.as_ref().map_or("no answer".into(), |a| a.as_ref().map_or_else(|e| format!("error {}", e.code), |_| "result".into()));
    r.line(Some(invoke.is_some()), "action-invoke", detail);

    let t = Instant::now();
    let ping = c.call(2, "ping", json!({}), Duration::from_millis(p::PING_TIMEOUT_MS as u64));
    r.line(Some(ping.as_ref().is_some_and(|a| a.as_ref().is_ok_and(|v| v == &json!({})))), "ping", format!("{} ms", t.elapsed().as_millis()));

    // The receiver of `$/cancel` still answers the request exactly once: result or -32800.
    c.send(&p::request(3, "ping", json!({})));
    c.send(&p::notification("$/cancel", json!({"id": 3})));
    c.wait(Duration::from_millis(p::PING_TIMEOUT_MS as u64), |c| !c.answers(3).is_empty());
    c.wait(Duration::from_millis(300), |_| false);
    let n = c.answers(3).len();
    let ok = n == 1 && c.answers(3)[0].as_ref().map_or_else(|e| e.is(Code::RequestCancelled), |_| true);
    r.line(Some(ok), "cancel", format!("answers={n}"));

    let unknown = c.call(4, "shima/unknown", json!({}), Duration::from_millis(p::PING_TIMEOUT_MS as u64));
    let code = unknown.as_ref().and_then(|a| a.as_ref().err()).map(|e| e.code);
    r.line(Some(code == Some(Code::MethodNotFound as i64)), "unknown-method", format!("code={code:?}"));

    // Judged on every alert of the run: one raised in answer to the checks counts too.
    let (ok, detail) = alert_verdict(alerts, &c.alerts);
    r.line(ok, "alert", detail);

    let t = Instant::now();
    let bye = c.call(5, "shutdown", json!({}), Duration::from_millis(p::SHUTDOWN_TIMEOUT_MS as u64));
    let answered = bye.as_ref().is_some_and(|a| a.as_ref().is_ok_and(Value::is_null));
    c.stdin = None;
    let end = Instant::now() + Duration::from_millis(crate::host::EXIT_GRACE_MS as u64);
    let mut status = None;
    while status.is_none() && Instant::now() < end {
        status = c.child.try_wait().ok().flatten();
        std::thread::sleep(Duration::from_millis(20));
    }
    let code = status.and_then(|s| s.code());
    r.line(Some(answered && code == Some(0)), "shutdown", format!("answered={answered} exit={code:?} {} ms", t.elapsed().as_millis()));
    r.line(Some(c.bad_lines.is_empty()), "stdout-protocol-only", format!("bad_lines={:?}", c.bad_lines));
    drop(c);

    let mut c = match Conn::spawn(m, dir, deadline) {
        Ok(c) => c,
        Err(e) => return r.line(Some(false), "version-mismatch", e),
    };
    let a = c.call(1, "initialize", initialize(99, m), Duration::from_millis(p::INITIALIZE_TIMEOUT_MS as u64));
    let e = a.and_then(Result::err);
    let ok = e.as_ref().is_some_and(|e| e.is(Code::InvalidParams) && e.data.as_ref().is_some_and(|d| d["supported"] == json!([1])));
    let detail = e.map_or("no error answer".into(), |e| format!("code={} data={}", e.code, e.data.unwrap_or_default()));
    r.line(Some(ok), "version-mismatch", detail);
}

/// The `alert` line. A plugin that alerts only on real conditions may raise none during the run:
/// that is a SKIP, not a failure; every `alert/raise` it did send must be valid.
fn alert_verdict(allowed: bool, alerts: &[Result<(), String>]) -> (Option<bool>, String) {
    match (allowed, alerts.iter().find_map(|a| a.as_ref().err())) {
        (false, _) => (None, "no alerts permission".into()),
        (true, Some(e)) => (Some(false), e.clone()),
        (true, None) if alerts.is_empty() => {
            (None, format!("no alert/raise during the run (first {} s waited); raise one to have it checked", WAIT_FIRST_CALLS.as_secs()))
        }
        (true, None) => (Some(true), format!("{} alert/raise valid", alerts.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_that_raises_no_alert_is_skipped_and_any_invalid_one_fails() {
        assert_eq!(alert_verdict(true, &[]).0, None);
        assert_eq!(alert_verdict(false, &[Err("x".into())]).0, None);
        assert_eq!(alert_verdict(true, &[Ok(()), Ok(())]), (Some(true), "2 alert/raise valid".into()));
        assert_eq!(alert_verdict(true, &[Ok(()), Err("-32602 bad".into())]), (Some(false), "-32602 bad".into()));
    }

    #[cfg(not(windows))]
    #[test]
    fn a_plugin_that_never_reads_stdin_cannot_hang_the_check() {
        let dir = std::env::temp_dir().join(format!("shima-check-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello-py");
        std::fs::copy(example.join("main.py"), dir.join("main.py")).unwrap();
        let m = json!({"id": "flood", "name": "flood", "version": "0.1.0", "shimaApi": 1, "entry": {"command": "python", "args": ["main.py", "--flood"]}});
        std::fs::write(dir.join(shima_core::manifest::FILE_NAME), m.to_string()).unwrap();
        let t = Instant::now();
        let code = run(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, 1);
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
    }
}

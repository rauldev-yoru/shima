//! Rust SDK for Shima plugins: the stdio loop of protocol v1 (handshake, ping, cancel, shutdown,
//! `settings/changed`, `action/invoke`, `host/visibility`) with typed views and alerts from
//! `shima-core` and helpers for `secrets/get` / `secrets/set`. No async runtime: one thread reads stdin, the plugin's own code
//! runs on the caller's thread between timer ticks.
//!
//! ```no_run
//! use shima_plugin::{Host, Plugin, InitializeParams};
//! use std::time::Duration;
//! struct P;
//! impl Plugin for P {
//!     fn start(&mut self, _host: &mut Host, _init: &InitializeParams) -> Option<Duration> { None }
//!     fn tick(&mut self, _host: &mut Host) -> Option<Duration> { None }
//! }
//! std::process::exit(shima_plugin::run("demo", "0.1.0", P));
//! ```

pub use serde_json::Value;
pub use shima_core::protocol::{InitializeParams, RpcError};
pub use shima_core::view;

use serde_json::json;
use shima_core::protocol::{self as p, Code, Frame, Incoming, Info, InitializeResult, Msg};
use shima_core::view::{AlertSpec, VIEW_SCHEMA, View};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// What a plugin implements. Every callback runs on the thread that called [`run`].
pub trait Plugin {
    /// After the handshake. Returns when to call [`Plugin::tick`] first (`None` = never).
    fn start(&mut self, host: &mut Host, init: &InitializeParams) -> Option<Duration>;
    /// Timer callback; returns the delay to the next tick.
    fn tick(&mut self, host: &mut Host) -> Option<Duration>;
    /// The host is stopping the plugin; the process exits when stdin closes right after.
    fn shutdown(&mut self, _host: &mut Host) {}
    /// `true` = the plugin applies [`Plugin::settings_changed`] live (capability
    /// `settingsHotReload`); `false` = the host restarts it when its settings change.
    fn hot_reload(&self) -> bool {
        false
    }
    /// New settings (same shape as `InitializeParams::settings`: values plus `muted`); only
    /// called when [`Plugin::hot_reload`] is true. A secret may have changed too.
    fn settings_changed(&mut self, _host: &mut Host, _settings: &Value) {}
    /// The user clicked a `command` action of the plugin's view: `id` is its opaque id, all the
    /// host sends. `false` = not one of ours (the host gets `-32602`).
    fn action(&mut self, _host: &mut Host, _id: &str) -> bool {
        false
    }
    /// `true` = tell the plugin when its page shows or hides (capability `hostVisibility`), so
    /// it can publish less while nobody looks. Hidden until the first [`Plugin::visibility`].
    fn wants_visibility(&self) -> bool {
        false
    }
    /// Its page was shown or hidden; returns the delay to the next [`Plugin::tick`] from now
    /// (`None` = no ticks until something else asks).
    fn visibility(&mut self, _host: &mut Host, _visible: bool) -> Option<Duration> {
        None
    }
}

/// The plugin's handle to Shima.
pub struct Host {
    rx: Receiver<Incoming>,
    /// Input read while waiting for a response, handled by the main loop afterwards.
    deferred: VecDeque<Incoming>,
    next_id: i64,
    rev: u64,
    /// The newest view not sent yet: updates go out at most every [`UPDATE_INTERVAL`].
    pending_view: Option<View>,
    last_update: Option<Instant>,
}

/// The host applies at most 4 `ui/update` per second and coalesces the rest; sending more only
/// costs both sides parsing.
pub const UPDATE_INTERVAL: Duration = Duration::from_millis(250);

/// Views are full snapshots; `null` fields add nothing but bytes.
fn strip_nulls(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|_, x| !x.is_null());
            m.values_mut().for_each(strip_nulls);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_nulls),
        _ => {}
    }
}

fn send(line: &str) {
    // A closed stdout means the host is gone; stdin's EOF ends the loop right after.
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(line.as_bytes()).and_then(|_| out.write_all(b"\n")).and_then(|_| out.flush());
}

fn to_params<T: serde::Serialize>(t: &T) -> Value {
    let mut v = serde_json::to_value(t).unwrap_or_default();
    strip_nulls(&mut v);
    v
}

impl Host {
    fn new(rx: Receiver<Incoming>) -> Self {
        Host { rx, deferred: VecDeque::new(), next_id: 0, rev: 0, pending_view: None, last_update: None }
    }

    /// Publish the whole view (`ui/update`); the SDK fills `shima` and an increasing `rev`.
    /// Calls closer than [`UPDATE_INTERVAL`] are coalesced: the newest view goes out when the
    /// interval ends.
    pub fn update(&mut self, view: View) {
        self.pending_view = Some(view);
        self.flush_update();
    }

    /// When the held view is due.
    fn update_due(&self) -> Option<Instant> {
        self.pending_view.as_ref().map(|_| self.last_update.map_or_else(Instant::now, |t| t + UPDATE_INTERVAL))
    }

    fn flush_update(&mut self) {
        if self.update_due().is_none_or(|t| Instant::now() < t) {
            return;
        }
        let Some(mut view) = self.pending_view.take() else { return };
        self.rev += 1;
        view.shima = VIEW_SCHEMA.into();
        view.rev = self.rev;
        self.last_update = Some(Instant::now());
        send(&p::notification("ui/update", to_params(&view)));
    }

    /// `alert/raise`: `Ok(false)` when the user muted the key. Waits for the answer (at most
    /// [`p::REQUEST_TIMEOUT_MS`], then the request is cancelled).
    pub fn raise(&mut self, alert: &AlertSpec) -> Result<bool, RpcError> {
        let r = self.call("alert/raise", to_params(alert))?;
        Ok(r.get("accepted").and_then(Value::as_bool).unwrap_or(false))
    }

    /// `secrets/get`: the value the user stored for a `writeOnly` setting of the manifest
    /// (`Ok(None)` when unset). Needs the `secrets` permission.
    pub fn get_secret(&mut self, key: &str) -> Result<Option<String>, RpcError> {
        let r = self.call("secrets/get", json!({ "key": key }))?;
        Ok(r.get("value").and_then(Value::as_str).map(String::from))
    }

    /// `secrets/set` (e.g. a refreshed token); `None` deletes it. Needs `secrets.write`.
    pub fn set_secret(&mut self, key: &str, value: Option<&str>) -> Result<(), RpcError> {
        self.call("secrets/set", json!({ "key": key, "value": value })).map(|_| ())
    }

    pub fn clear(&mut self, key: &str) {
        send(&p::notification("alert/clear", json!({ "key": key })));
    }

    /// A line in the host's log for this plugin (`level`: debug, info, warn, error).
    pub fn log(&mut self, level: &str, message: &str) {
        send(&p::notification("log", json!({ "level": level, "message": message })));
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.next_id += 1;
        let id = self.next_id;
        send(&p::request(id, method, params));
        let deadline = Instant::now() + Duration::from_millis(p::REQUEST_TIMEOUT_MS as u64);
        loop {
            let input = match self.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(i) => i,
                Err(RecvTimeoutError::Timeout) => {
                    send(&p::notification("$/cancel", json!({ "id": id })));
                    return Err(RpcError::new(Code::RequestCancelled, format!("{method}: no answer in time")));
                }
                Err(RecvTimeoutError::Disconnected) => Incoming::Eof,
            };
            if let Incoming::Frame(Frame::Line(l)) = &input
                && let Ok(Msg::Response { id: rid, result }) = p::parse(l)
                && rid.as_i64() == Some(id)
            {
                return result;
            }
            let eof = matches!(input, Incoming::Eof);
            self.deferred.push_back(input);
            if eof {
                return Err(RpcError::new(Code::RequestCancelled, "host closed the connection"));
            }
        }
    }

    fn next_input(&mut self, timeout: Option<Duration>) -> Option<Incoming> {
        if let Some(i) = self.deferred.pop_front() {
            return Some(i);
        }
        match timeout {
            Some(t) => match self.rx.recv_timeout(t) {
                Ok(i) => Some(i),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Incoming::Eof),
            },
            None => Some(self.rx.recv().unwrap_or(Incoming::Eof)),
        }
    }
}

/// What the main loop does after one message.
enum Step {
    Continue,
    Start(InitializeParams),
    Settings(Value),
    Visibility(bool),
    /// Answered after the plugin ran it.
    Action(Value, String),
    /// Answered after the plugin's own cleanup.
    Shutdown(Value),
}

/// The capabilities a plugin declares in its `initialize` answer.
struct Caps {
    hot_reload: bool,
    visibility: bool,
}

/// Answer one host message (requests the SDK owns, `MethodNotFound` for the rest).
fn handle(line: &[u8], name: &str, version: &str, caps: Caps) -> Step {
    let msg = match p::parse(line) {
        Ok(m) => m,
        Err((id, e)) => {
            send(&p::response(&id, Err(e)));
            return Step::Continue;
        }
    };
    // Other notifications (`initialized`, `$/cancel` of a request already answered: the loop
    // answers in order) and stray responses need nothing.
    let (id, method, params) = match msg {
        Msg::Request { id, method, params } => (id, method, params),
        Msg::Notification { method, mut params } if method == "settings/changed" => return Step::Settings(params["settings"].take()),
        Msg::Notification { method, params } if method == "host/visibility" => return Step::Visibility(params["visible"].as_bool() == Some(true)),
        _ => return Step::Continue,
    };
    let (result, step) = match method.as_str() {
        "ping" => (Ok(json!({})), Step::Continue),
        "shutdown" => return Step::Shutdown(id),
        "action/invoke" => match params.get("id").and_then(Value::as_str) {
            Some(cmd) => return Step::Action(id, cmd.to_owned()),
            None => (Err(RpcError::new(Code::InvalidParams, "id missing")), Step::Continue),
        },
        "initialize" => match serde_json::from_value::<InitializeParams>(params) {
            Ok(init) if init.protocol_version == p::PROTOCOL_VERSION => {
                let r = InitializeResult {
                    protocol_version: p::PROTOCOL_VERSION,
                    capabilities: json!({ "settingsHotReload": caps.hot_reload, "hostVisibility": caps.visibility }),
                    plugin_info: Info { name: name.into(), version: version.into() },
                };
                (Ok(json!(r)), Step::Start(init))
            }
            Ok(init) => (Err(p::version_mismatch(init.protocol_version.into())), Step::Continue),
            Err(e) => (Err(RpcError::new(Code::InvalidParams, e.to_string())), Step::Continue),
        },
        other => (Err(RpcError::new(Code::MethodNotFound, format!("method not found: {other}"))), Step::Continue),
    };
    send(&p::response(&id, result));
    step
}

/// Serve the plugin until the host closes stdin. Returns the process exit code.
pub fn run<P: Plugin>(name: &str, version: &str, mut plugin: P) -> i32 {
    let (tx, rx) = mpsc::channel();
    if p::spawn_reader("shima-plugin-stdin", std::io::stdin(), move |i| tx.send(i).is_ok()).is_err() {
        return 1;
    }
    let mut host = Host::new(rx);
    let (mut next_tick, mut started) = (None::<Instant>, false);
    loop {
        host.flush_update();
        let wake = [next_tick, host.update_due()].into_iter().flatten().min();
        let Some(input) = host.next_input(wake.map(|t| t.saturating_duration_since(Instant::now()))) else {
            if next_tick.is_some_and(|t| Instant::now() >= t) {
                next_tick = plugin.tick(&mut host).map(|d| Instant::now() + d);
            }
            continue;
        };
        match input {
            Incoming::Eof => return 0,
            Incoming::Frame(Frame::Oversize) => host.log("warn", "host line over the size cap dropped"),
            Incoming::Frame(Frame::Line(l)) => match handle(&l, name, version, Caps { hot_reload: plugin.hot_reload(), visibility: plugin.wants_visibility() }) {
                Step::Continue => {}
                Step::Settings(s) => {
                    if started {
                        plugin.settings_changed(&mut host, &s);
                    }
                }
                Step::Visibility(v) => {
                    if started {
                        next_tick = plugin.visibility(&mut host, v).map(|d| Instant::now() + d);
                    }
                }
                Step::Action(id, cmd) => {
                    let known = started && plugin.action(&mut host, &cmd);
                    let r = if known { Ok(json!({})) } else { Err(RpcError::new(Code::InvalidParams, format!("unknown command {cmd:?}"))) };
                    send(&p::response(&id, r));
                }
                // A repeated `initialize` is answered but starts nothing.
                Step::Start(init) => {
                    if !std::mem::replace(&mut started, true) && wait_initialized(&mut host) {
                        next_tick = plugin.start(&mut host, &init).map(|d| Instant::now() + d);
                    }
                }
                Step::Shutdown(id) => {
                    plugin.shutdown(&mut host);
                    next_tick = None;
                    send(&p::response(&id, Ok(Value::Null)));
                }
            },
        }
    }
}

/// Hold the plugin's first call until the host's `initialized`; whatever arrives before it is
/// handled in order afterwards. `false` when it never came (EOF or timeout): the plugin must not
/// start, the host is stopping it.
fn wait_initialized(host: &mut Host) -> bool {
    let mut held = VecDeque::new();
    let mut initialized = false;
    while let Some(input) = host.next_input(Some(Duration::from_millis(p::INITIALIZE_TIMEOUT_MS as u64))) {
        if matches!(&input, Incoming::Frame(Frame::Line(l)) if matches!(p::parse(l), Ok(Msg::Notification { method, .. }) if method == "initialized")) {
            initialized = true;
            break;
        }
        let eof = matches!(input, Incoming::Eof);
        held.push_back(input);
        if eof {
            break;
        }
    }
    host.deferred.extend(held);
    initialized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_start_when_the_host_hangs_up_before_initialized() {
        let (tx, rx) = mpsc::channel();
        tx.send(Incoming::Frame(Frame::Line(br#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#.to_vec()))).unwrap();
        tx.send(Incoming::Eof).unwrap();
        let mut host = Host::new(rx);
        assert!(!wait_initialized(&mut host));
        assert_eq!(host.deferred.len(), 2, "held input still reaches the main loop");
    }
}

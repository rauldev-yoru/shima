//! Rust SDK for Shima plugins: the loop of protocol v1 (handshake, ping, cancel, shutdown,
//! `settings/changed`, `action/invoke`, `host/visibility`) with typed views and alerts from
//! `shima-core` and helpers for `secrets/get` / `secrets/set`. No async runtime: input arrives on
//! a channel, the plugin's own code runs on the caller's thread between timer ticks and wake-ups.
//!
//! A plugin process calls [`run`] (stdin/stdout). Shima's built-in plugins call [`serve`] on a
//! thread of the island with an in-process [`Link`]: the same messages, framing and caps, so the
//! host treats them like any other plugin. Threads of the plugin's own (e.g. a system event
//! source) call [`Waker::wake`] to get [`Plugin::woken`] on the plugin's thread. Any callback
//! may (re)arm the timer with [`Host::tick_in`].
//!
//! Built-ins share the island's process across restarts, so two rules apply to them: every
//! thread of their own watches [`Host::stop`] and ends once it is set (the host sets it when it
//! kills or abandons the run, the SDK when [`serve`] returns), and no state lives in a `static`
//! (an `Arc<Mutex<_>>` there outlives the run, and a panic poisons it for every later one):
//! keep it in the [`Plugin`] value, which each run builds afresh.
//!
//! For hosts only: [`link`], [`Feed`] and [`FEED_CAP`] are the island's end of an in-process
//! plugin. A plugin binary needs none of them, just [`run`].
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
use shima_core::protocol::{self as p, Code, Frame, Incoming, Info, InitializeResult, LineBuf, Msg};
use shima_core::view::{AlertSpec, VIEW_SCHEMA, View};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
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
    /// The user clicked a `command` action of the plugin's view or alerts: `id` is its opaque id,
    /// all the host sends. `false` = not one of ours (the host gets `-32602`). To (re)arm the
    /// timer from here, call [`Host::tick_in`].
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
    /// A [`Waker`] of this plugin fired (once per burst of wakes); returns the delay to the next
    /// [`Plugin::tick`] from now (`None` = no ticks until something else asks).
    fn woken(&mut self, _host: &mut Host) -> Option<Duration> {
        None
    }
}

/// What the plugin's loop receives: a line (or EOF) from the host, or a wake-up.
enum In {
    Host(Incoming),
    Wake,
}

/// Calls [`Plugin::woken`] on the plugin's thread from any other thread.
#[derive(Clone)]
pub struct Waker {
    tx: Sender<In>,
    pending: Arc<AtomicBool>,
}

impl Waker {
    pub fn wake(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            let _ = self.tx.send(In::Wake);
        }
    }
}

/// Set once the plugin is over: by [`serve`] when it returns (or unwinds) and, for a built-in, by
/// the host when it kills or abandons it or the island exits. Every thread a plugin starts must
/// end once it is set: a built-in's restart is a new [`serve`] in the same process, and the old
/// run's threads (holding a [`Waker`] of a dead loop) would otherwise live on. Wait on it with
/// [`Stop::wait`], or on Windows with [`Stop::event`] beside the thread's own handles.
#[derive(Clone)]
pub struct Stop(Arc<StopState>);

/// Called once when a [`Stop`] is set (see [`Stop::on_set`]).
type Hook = Box<dyn FnOnce() + Send>;

struct StopState {
    set: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
    hooks: Mutex<Vec<Hook>>,
    #[cfg(windows)]
    event: Option<Event>,
}

/// A manual-reset event owned by its [`Stop`].
#[cfg(windows)]
struct Event(windows::Win32::Foundation::HANDLE);

// A kernel event handle may be waited on and signalled from any thread.
#[cfg(windows)]
unsafe impl Send for Event {}
#[cfg(windows)]
unsafe impl Sync for Event {}

#[cfg(windows)]
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

impl Stop {
    fn new() -> Stop {
        #[cfg(windows)]
        let event = unsafe { windows::Win32::System::Threading::CreateEventW(None, true, false, None) }.ok().map(Event);
        Stop(Arc::new(StopState {
            set: AtomicBool::new(false),
            lock: Mutex::new(()),
            cv: Condvar::new(),
            hooks: Mutex::new(Vec::new()),
            #[cfg(windows)]
            event,
        }))
    }

    pub fn is_set(&self) -> bool {
        self.0.set.load(Ordering::Acquire)
    }

    /// Wait up to `timeout` for it; `true` once set.
    pub fn wait(&self, timeout: Duration) -> bool {
        let g = self.0.lock.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.0.cv.wait_timeout_while(g, timeout, |_| !self.is_set()).unwrap_or_else(PoisonError::into_inner));
        self.is_set()
    }

    /// Run `f` once the token is set (at once if it already is): for a thread that sleeps on a
    /// wait of its own (a `Condvar`, a channel) and must be woken to end.
    pub fn on_set(&self, f: impl FnOnce() + Send + 'static) {
        let mut hooks = self.0.hooks.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_set() {
            drop(hooks);
            return f();
        }
        hooks.push(Box::new(f));
    }

    /// Signalled with the token (manual reset, never reset): for `WaitForMultipleObjects` next to
    /// the thread's own handles. Valid while any clone of this `Stop` lives; `None` if Windows
    /// refused to create it (then [`Stop::wait`] still works).
    #[cfg(windows)]
    pub fn event(&self) -> Option<windows::Win32::Foundation::HANDLE> {
        self.0.event.as_ref().map(|e| e.0)
    }

    fn set(&self) {
        if self.0.set.swap(true, Ordering::AcqRel) {
            return;
        }
        // Taking the lock orders this after a waiter's check: its wait can't miss the notify.
        drop(self.0.lock.lock().unwrap_or_else(PoisonError::into_inner));
        self.0.cv.notify_all();
        // Taken under the hooks' lock: a hook added from now on runs at once instead.
        let hooks = std::mem::take(&mut *self.0.hooks.lock().unwrap_or_else(PoisonError::into_inner));
        hooks.into_iter().for_each(|f| f());
        #[cfg(windows)]
        if let Some(e) = &self.0.event {
            unsafe {
                let _ = windows::Win32::System::Threading::SetEvent(e.0);
            }
        }
    }
}

/// Sets the run's [`Stop`] however [`serve`] ends.
struct StopOnExit(Stop);

impl Drop for StopOnExit {
    fn drop(&mut self) {
        self.0.set();
    }
}

/// What the host may leave unread in an in-process [`Link`], like the out-buffer of a plugin's
/// stdin pipe: past it [`Feed::send`] answers `WouldBlock` and the host's write timeout applies.
pub const FEED_CAP: usize = 64 * 1024;

/// The plugin's end of a connection: input from the host and where its lines go.
pub struct Link {
    rx: Receiver<In>,
    tx: Sender<In>,
    /// Bytes the host sent and the plugin hasn't taken yet (in-process links only).
    queued: Option<Arc<AtomicUsize>>,
    out: Box<dyn Write + Send>,
    stop: Stop,
}

/// The host's end of an in-process [`Link`]: lines framed and capped exactly as on stdin.
pub struct Feed {
    tx: Sender<In>,
    queued: Arc<AtomicUsize>,
    framing: LineBuf,
    stop: Stop,
}

impl Feed {
    /// One line from the host. `WouldBlock` while the plugin leaves [`FEED_CAP`] bytes unread,
    /// `BrokenPipe` once it is gone.
    pub fn send(&mut self, line: &[u8]) -> io::Result<()> {
        let queued = self.queued.load(Ordering::Acquire);
        if queued > 0 && queued + line.len() > FEED_CAP {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut frames = Vec::new();
        self.framing.push(line, &mut frames);
        self.framing.push(b"\n", &mut frames);
        for f in frames {
            if let Frame::Line(l) = &f {
                self.queued.fetch_add(l.len(), Ordering::AcqRel);
            }
            self.tx.send(In::Host(Incoming::Frame(f))).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        }
        Ok(())
    }

    /// EOF on the plugin's input: [`serve`] returns once it has read what came before.
    pub fn close(&self) {
        let _ = self.tx.send(In::Host(Incoming::Eof));
    }

    /// Set the plugin's [`Stop`]: the host gave up on this run (killed, abandoned, exiting), so
    /// the plugin's own threads end even while its loop is stuck.
    pub fn stop(&self) {
        self.stop.set();
    }
}

/// An in-process connection whose plugin lines go to `out`.
pub fn link(out: Box<dyn Write + Send>) -> (Feed, Link) {
    let (tx, rx) = mpsc::channel();
    let (queued, stop) = (Arc::new(AtomicUsize::new(0)), Stop::new());
    (Feed { tx: tx.clone(), queued: queued.clone(), framing: LineBuf::default(), stop: stop.clone() }, Link { rx, tx, queued: Some(queued), out, stop })
}

/// The plugin's handle to Shima.
pub struct Host {
    link: Link,
    wake: Arc<AtomicBool>,
    /// Input read while waiting for a response, handled by the main loop afterwards.
    deferred: VecDeque<In>,
    next_id: i64,
    rev: u64,
    /// The newest view not sent yet: updates go out at most every [`UPDATE_INTERVAL`].
    pending_view: Option<View>,
    last_update: Option<Instant>,
    /// Set by [`Host::tick_in`]; the loop applies it after the callback that made it.
    scheduled: Option<Option<Instant>>,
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

fn to_params<T: serde::Serialize>(t: &T) -> Value {
    let mut v = serde_json::to_value(t).unwrap_or_default();
    strip_nulls(&mut v);
    v
}

impl Host {
    fn new(link: Link) -> Self {
        Host { link, wake: Arc::default(), deferred: VecDeque::new(), next_id: 0, rev: 0, pending_view: None, last_update: None, scheduled: None }
    }

    fn send(&mut self, line: &str) {
        // A closed output means the host is gone; the input's EOF ends the loop right after.
        let out = &mut self.link.out;
        let _ = out.write_all(format!("{line}\n").as_bytes()).and_then(|_| out.flush());
    }

    /// For a thread of the plugin's own: its [`Waker::wake`] calls [`Plugin::woken`] here.
    pub fn waker(&self) -> Waker {
        Waker { tx: self.link.tx.clone(), pending: self.wake.clone() }
    }

    /// The next [`Plugin::tick`] runs `delay` from now (`None` = no tick until something else
    /// asks), from any callback: for those that return no delay ([`Plugin::action`],
    /// [`Plugin::settings_changed`]) and, in the others, over the delay they return.
    pub fn tick_in(&mut self, delay: Option<Duration>) {
        self.scheduled = Some(delay.map(|d| Instant::now() + d));
    }

    /// For a thread of the plugin's own: it must end once this is set (see [`Stop`]).
    pub fn stop(&self) -> Stop {
        self.link.stop.clone()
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
        self.send(&p::notification("ui/update", to_params(&view)));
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

    /// `settings/set` (built-in plugins only): store one of its own settings as the user's, like
    /// a change saved in shima-settings; a hot-reloading plugin then gets `settings/changed`.
    /// For a choice the user makes in the plugin's own view (an in-context opt-in).
    pub fn set_setting(&mut self, key: &str, value: Value) -> Result<(), RpcError> {
        self.call("settings/set", json!({ "key": key, "value": value })).map(|_| ())
    }

    pub fn clear(&mut self, key: &str) {
        self.send(&p::notification("alert/clear", json!({ "key": key })));
    }

    /// A line in the host's log for this plugin (`level`: debug, info, warn, error).
    pub fn log(&mut self, level: &str, message: &str) {
        self.send(&p::notification("log", json!({ "level": level, "message": message })));
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&p::request(id, method, params));
        let deadline = Instant::now() + Duration::from_millis(p::REQUEST_TIMEOUT_MS as u64);
        loop {
            let Some(input) = self.recv(Some(deadline.saturating_duration_since(Instant::now()))) else {
                self.send(&p::notification("$/cancel", json!({ "id": id })));
                return Err(RpcError::new(Code::RequestCancelled, format!("{method}: no answer in time")));
            };
            if let In::Host(Incoming::Frame(Frame::Line(l))) = &input
                && let Ok(Msg::Response { id: rid, result }) = p::parse(l)
                && rid.as_i64() == Some(id)
            {
                return result;
            }
            let eof = matches!(input, In::Host(Incoming::Eof));
            self.deferred.push_back(input);
            if eof {
                return Err(RpcError::new(Code::RequestCancelled, "host closed the connection"));
            }
        }
    }

    /// The next input from the channel (`None` = `timeout` passed; `None` timeout = wait).
    fn recv(&mut self, timeout: Option<Duration>) -> Option<In> {
        let got = match timeout {
            Some(t) => match self.link.rx.recv_timeout(t) {
                Ok(i) => i,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => In::Host(Incoming::Eof),
            },
            None => self.link.rx.recv().unwrap_or(In::Host(Incoming::Eof)),
        };
        if let (In::Host(Incoming::Frame(Frame::Line(l))), Some(q)) = (&got, &self.link.queued) {
            q.fetch_sub(l.len(), Ordering::AcqRel);
        }
        Some(got)
    }

    fn next_input(&mut self, timeout: Option<Duration>) -> Option<In> {
        if let Some(i) = self.deferred.pop_front() {
            return Some(i);
        }
        self.recv(timeout)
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
fn handle(host: &mut Host, line: &[u8], name: &str, version: &str, caps: Caps) -> Step {
    let msg = match p::parse(line) {
        Ok(m) => m,
        Err((id, e)) => {
            host.send(&p::response(&id, Err(e)));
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
    host.send(&p::response(&id, result));
    step
}

/// Serve the plugin over stdin/stdout until the host closes stdin. Returns the process exit code.
pub fn run<P: Plugin>(name: &str, version: &str, plugin: P) -> i32 {
    let (tx, rx) = mpsc::channel();
    let input = tx.clone();
    if p::spawn_reader("shima-plugin-stdin", std::io::stdin(), move |i| input.send(In::Host(i)).is_ok()).is_err() {
        return 1;
    }
    serve(name, version, plugin, Link { rx, tx, queued: None, out: Box::new(io::stdout()), stop: Stop::new() })
}

/// Serve the plugin over `link` until the host closes it (EOF). Returns the exit code. Sets the
/// link's [`Stop`] on the way out, panics included.
pub fn serve<P: Plugin>(name: &str, version: &str, mut plugin: P, link: Link) -> i32 {
    serve_dyn(name, version, &mut plugin, link)
}

/// One copy of the loop for every plugin type: each built-in in shima.exe would otherwise add its
/// own monomorphized loop (~12 KB each in the shipped build).
fn serve_dyn(name: &str, version: &str, plugin: &mut dyn Plugin, link: Link) -> i32 {
    let _stop = StopOnExit(link.stop.clone());
    let mut host = Host::new(link);
    let (mut next_tick, mut started) = (None::<Instant>, false);
    loop {
        if let Some(t) = host.scheduled.take() {
            next_tick = t;
        }
        host.flush_update();
        let wake = [next_tick, host.update_due()].into_iter().flatten().min();
        let Some(input) = host.next_input(wake.map(|t| t.saturating_duration_since(Instant::now()))) else {
            if next_tick.is_some_and(|t| Instant::now() >= t) {
                next_tick = plugin.tick(&mut host).map(|d| Instant::now() + d);
            }
            continue;
        };
        let line = match input {
            In::Wake => {
                host.wake.store(false, Ordering::Release);
                if started {
                    next_tick = plugin.woken(&mut host).map(|d| Instant::now() + d);
                }
                continue;
            }
            In::Host(Incoming::Eof) => return 0,
            In::Host(Incoming::Frame(Frame::Oversize)) => {
                host.log("warn", "host line over the size cap dropped");
                continue;
            }
            In::Host(Incoming::Frame(Frame::Line(l))) => l,
        };
        let caps = Caps { hot_reload: plugin.hot_reload(), visibility: plugin.wants_visibility() };
        match handle(&mut host, &line, name, version, caps) {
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
                host.send(&p::response(&id, r));
            }
            // A repeated `initialize` is answered but starts nothing.
            Step::Start(init) => {
                if !std::mem::replace(&mut started, true) && wait_initialized(&mut host) {
                    next_tick = plugin.start(&mut host, &init).map(|d| Instant::now() + d);
                }
            }
            Step::Shutdown(id) => {
                plugin.shutdown(&mut host);
                (next_tick, host.scheduled) = (None, None);
                host.send(&p::response(&id, Ok(Value::Null)));
            }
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
        if matches!(&input, In::Host(Incoming::Frame(Frame::Line(l))) if matches!(p::parse(l), Ok(Msg::Notification { method, .. }) if method == "initialized")) {
            initialized = true;
            break;
        }
        let eof = matches!(input, In::Host(Incoming::Eof));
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
    use std::sync::Mutex;

    /// Lines the plugin wrote.
    #[derive(Clone, Default)]
    struct Out(Arc<Mutex<Vec<u8>>>);

    impl Write for Out {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn no_start_when_the_host_hangs_up_before_initialized() {
        let (mut feed, link) = link(Box::new(Out::default()));
        feed.send(br#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#).unwrap();
        feed.close();
        let mut host = Host::new(link);
        assert!(!wait_initialized(&mut host));
        assert_eq!(host.deferred.len(), 2, "held input still reaches the main loop");
    }

    #[test]
    fn an_in_process_link_caps_unread_input_and_a_waker_reaches_the_plugin_thread() {
        struct Woken(Arc<AtomicUsize>);
        impl Plugin for Woken {
            fn start(&mut self, host: &mut Host, _: &InitializeParams) -> Option<Duration> {
                let w = host.waker();
                std::thread::spawn(move || (0..3).for_each(|_| w.wake()));
                None
            }
            fn tick(&mut self, _: &mut Host) -> Option<Duration> {
                None
            }
            fn woken(&mut self, _: &mut Host) -> Option<Duration> {
                self.0.fetch_add(1, Ordering::AcqRel);
                None
            }
        }
        let (out, woken) = (Out::default(), Arc::new(AtomicUsize::new(0)));
        let (mut feed, link) = link(Box::new(out.clone()));
        let big = vec![b'x'; FEED_CAP - 10];
        feed.send(&big).unwrap();
        assert_eq!(feed.send(&[b'y'; 16]).unwrap_err().kind(), io::ErrorKind::WouldBlock, "the plugin left 64 KiB unread");
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": 1, "host": {"name": "t", "version": "0"},
            "plugin": {"id": "t"}, "capabilities": {}, "locale": "es-PE", "theme": "dark"}});
        let w = woken.clone();
        let t = std::thread::spawn(move || serve("t", "0.1.0", Woken(w), link));
        let end = Instant::now() + Duration::from_secs(5);
        while feed.send(init.to_string().as_bytes()).is_err() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        feed.send(br#"{"jsonrpc":"2.0","method":"initialized"}"#).unwrap();
        while woken.load(Ordering::Acquire) == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        feed.close();
        assert_eq!(t.join().unwrap(), 0);
        assert!((1..=3).contains(&woken.load(Ordering::Acquire)), "wakes in a burst coalesce");
        assert!(String::from_utf8_lossy(&out.0.lock().unwrap()).contains(r#""protocolVersion":1"#));
    }

    #[test]
    fn stop_wakes_a_waiting_thread_when_the_host_gives_up_and_when_serve_returns() {
        let (feed, abandoned) = link(Box::new(Out::default()));
        let stop = abandoned.stop.clone();
        let waiter = std::thread::spawn(move || stop.wait(Duration::from_secs(10)));
        feed.stop();
        assert!(waiter.join().unwrap(), "woken by the host, not by the timeout");
        let (feed, ended) = link(Box::new(Out::default()));
        let stop = ended.stop.clone();
        feed.close();
        assert_eq!(serve("t", "0.1.0", Idle, ended), 0);
        assert!(stop.is_set());
    }

    #[test]
    fn a_stop_hook_runs_once_when_set_or_at_once_when_already_set() {
        let (feed, link) = link(Box::new(Out::default()));
        let runs = Arc::new(AtomicUsize::new(0));
        let r = runs.clone();
        link.stop.on_set(move || {
            r.fetch_add(1, Ordering::AcqRel);
        });
        assert_eq!(runs.load(Ordering::Acquire), 0);
        feed.stop();
        feed.stop();
        let r = runs.clone();
        link.stop.on_set(move || {
            r.fetch_add(10, Ordering::AcqRel);
        });
        assert_eq!(runs.load(Ordering::Acquire), 11);
    }

    #[test]
    fn an_action_arms_the_next_tick_with_tick_in() {
        struct Timer(Arc<AtomicUsize>);
        impl Plugin for Timer {
            fn start(&mut self, _: &mut Host, _: &InitializeParams) -> Option<Duration> {
                None
            }
            fn tick(&mut self, _: &mut Host) -> Option<Duration> {
                self.0.fetch_add(1, Ordering::AcqRel);
                None
            }
            fn action(&mut self, host: &mut Host, id: &str) -> bool {
                host.tick_in(Some(Duration::from_millis(10)));
                id == "start"
            }
        }
        let (out, ticks) = (Out::default(), Arc::new(AtomicUsize::new(0)));
        let (mut feed, link) = link(Box::new(out.clone()));
        let t = ticks.clone();
        let th = std::thread::spawn(move || serve("t", "0.1.0", Timer(t), link));
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": 1, "host": {"name": "t", "version": "0"},
            "plugin": {"id": "t"}, "capabilities": {}, "locale": "es-PE", "theme": "dark"}});
        feed.send(init.to_string().as_bytes()).unwrap();
        feed.send(br#"{"jsonrpc":"2.0","method":"initialized"}"#).unwrap();
        feed.send(br#"{"jsonrpc":"2.0","id":2,"method":"action/invoke","params":{"id":"start"}}"#).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while ticks.load(Ordering::Acquire) == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        feed.close();
        assert_eq!(th.join().unwrap(), 0);
        assert_eq!(ticks.load(Ordering::Acquire), 1, "one tick, then none: tick returned None");
        assert!(String::from_utf8_lossy(&out.0.lock().unwrap()).contains(r#""result":{}"#), "the action was answered as ours");
    }

    struct Idle;
    impl Plugin for Idle {
        fn start(&mut self, _: &mut Host, _: &InitializeParams) -> Option<Duration> {
            None
        }
        fn tick(&mut self, _: &mut Host) -> Option<Duration> {
            None
        }
    }
}

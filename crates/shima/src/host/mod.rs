//! Plugin host: loads plugins from explicit folders, runs each in its own process through a
//! [`Backend`] (Windows: Job Object per plugin; elsewhere: the `std::process` stand-in used by the
//! tests), speaks protocol v1 through `shima_core::session`, applies `ui/update` / `alert/*`, and
//! supervises (restart backoff, Failed after a crash loop, hang kill, ordered shutdown).
//!
//! Single-threaded by design: the UI thread owns the [`Host`]; per plugin two reader threads
//! (stdout, stderr), on Windows one shared IOCP thread and one exit wait per process only push
//! [`Event`]s into the [`Inbox`], so an idle host costs no CPU. Readers enforce a per-plugin
//! input [`Budget`] and the UI thread drains the inbox in bounded batches, so a plugin can't
//! starve input, paint or timers. Plugin identity always comes from the slot (the transport),
//! never from anything the plugin sends.

pub mod log;
#[cfg(not(windows))]
pub mod spawn_std;
#[cfg(windows)]
pub mod spawn_win;

use log::SharedLog;
use serde_json::{json, Value};
use shima_core::alerts::{AlertQueue, QueueConfig, Raise};
use shima_core::diff::ViewSlot;
pub use shima_core::manifest::command_line;
use shima_core::manifest::{self, command_line_units, Activation, Interpreter, Limits, Manifest, Program, MAX_COMMAND_LINE};
use shima_core::protocol::{self as p, Code, Frame, Incoming, InitializeParams, RpcError};
use shima_core::rate::UpdateLimiter;
use shima_core::session::{Event as SessionEvent, Session, Timeouts};
use shima_core::supervise::{Next, Policy, Supervisor};
use shima_core::validate::{self, Invalid, MAX_VIEW_BYTES};
use shima_core::view::{AlertSpec, View};
use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// After stdin is closed (shutdown answered or timed out), how long the process gets to exit
/// before its Job is terminated.
pub const EXIT_GRACE_MS: i64 = 3_000;
pub const LOCALE: &str = "es-PE";
pub const THEME: &str = "dark";
/// Longest a write to a plugin's stdin may wait for pipe space. The UI thread does these writes,
/// so a plugin that stops reading must not hold it: past this it counts as hung.
pub const WRITE_TIMEOUT_MS: u32 = 100;
/// How long the UI thread waits for the exit code of a plugin whose stdout just closed or whose
/// process just ended (it is exiting anyway). Every other kill waits for nothing.
pub const EXIT_CODE_WAIT_MS: u32 = 100;
/// Envelope (`jsonrpc`, `method`, `params` keys) allowed on top of a `ui/update`'s 32 KiB view.
const UPDATE_ENVELOPE_BYTES: usize = 256;
/// Plugin events handled per drain of the [`Inbox`]; the rest wait for the next turn of the UI
/// thread's loop.
pub const DRAIN_BATCH: usize = 64;

/// Monotonic ms for protocol timers and supervision, wall ms (Unix) for the alert queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    pub mono: i64,
    pub wall: i64,
}

pub struct Clock(Instant);

impl Default for Clock {
    fn default() -> Self {
        Clock(Instant::now())
    }
}

impl Clock {
    pub fn now(&self) -> Now {
        let wall = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        Now { mono: self.0.elapsed().as_millis() as i64, wall }
    }
}

/// Which process an event belongs to: plugin slot + start number (events of a killed process
/// are dropped).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub slot: usize,
    pub run: u32,
}

#[derive(Debug)]
pub enum Input {
    Stdout(Incoming),
    /// The plugin's process ended; Windows only (a wait on the process handle, which, unlike the
    /// Job's IOCP messages, is guaranteed).
    Exited,
    /// The Job's memory limit (whole plugin) was hit; Windows only.
    MemoryLimit,
    /// stdout stayed over the [`Budget`] for its `flood_after_ms`; the reader stopped.
    Flooding,
}

#[derive(Debug)]
pub struct Event {
    pub key: Key,
    pub input: Input,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// What one plugin may send per second on stdout (and, separately, on stderr), enforced in the
/// reader thread: past it the reader sleeps instead of reading, so the plugin blocks on its own
/// pipe and neither the UI thread nor the host's memory pays for a flood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub lines_per_sec: u32,
    pub bytes_per_sec: u32,
    /// Over budget this long without recovering (back to half its line bucket) = flooding: the
    /// plugin is restarted like a crash. Long enough for a legitimate burst (a full view per
    /// line still fits 32 per second), short enough that a stuck loop goes within seconds.
    pub flood_after_ms: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Budget { lines_per_sec: 200, bytes_per_sec: 1 << 20, flood_after_ms: 10_000 }
    }
}

/// Token buckets with one second of burst for a [`Budget`].
struct Throttle {
    budget: Budget,
    lines: f64,
    bytes: f64,
    last: Instant,
    over_since: Option<Instant>,
}

impl Throttle {
    fn new(budget: Budget) -> Self {
        Throttle { budget, lines: budget.lines_per_sec.into(), bytes: budget.bytes_per_sec.into(), last: Instant::now(), over_since: None }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        let (lps, bps) = (f64::from(self.budget.lines_per_sec), f64::from(self.budget.bytes_per_sec));
        self.lines = (self.lines + dt * lps).min(lps);
        self.bytes = (self.bytes + dt * bps).min(bps);
    }

    /// Account one line of `n` bytes, sleeping until the budget covers it. `false` (without
    /// sleeping) once the plugin has been over budget for `flood_after_ms`.
    fn take(&mut self, n: usize) -> bool {
        self.refill();
        let (lps, bps) = (f64::from(self.budget.lines_per_sec), f64::from(self.budget.bytes_per_sec));
        // A line larger than one second of bytes waits for a full bucket, not forever.
        let n = (n as f64).min(bps);
        let wait = ((1.0 - self.lines) / lps).max((n - self.bytes) / bps);
        if wait > 0.0 {
            let since = *self.over_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(self.budget.flood_after_ms) {
                return false;
            }
            std::thread::sleep(Duration::from_secs_f64(wait));
            self.refill();
        } else if self.lines >= lps / 2.0 {
            self.over_since = None;
        }
        self.lines -= 1.0;
        self.bytes -= n;
        true
    }
}

/// The UI thread's end of the plugin events. Producers push through the [`Sink`]; only the first
/// event after a drain calls `wake` (on Windows one `PostMessage` per batch, so a chatty plugin
/// can't fill the thread's message queue, whose posted messages outrank input and paint).
pub struct Inbox {
    rx: Receiver<Event>,
    pending: Arc<AtomicBool>,
    queued: Arc<AtomicUsize>,
}

impl Inbox {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> (Inbox, Sink) {
        let (tx, rx) = mpsc::channel();
        let (pending, queued) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (p, q) = (pending.clone(), queued.clone());
        let sink: Sink = Arc::new(move |e| {
            q.fetch_add(1, Ordering::AcqRel);
            if tx.send(e).is_ok() && !p.swap(true, Ordering::AcqRel) {
                wake();
            }
        });
        (Inbox { rx, pending, queued }, sink)
    }

    /// Handle up to [`DRAIN_BATCH`] events; `true` when more may be waiting (drain again after
    /// input and paint had their turn).
    pub fn drain<B: Backend>(&self, host: &mut Host<B>, clock: &Clock) -> bool {
        // Cleared first: an event sent from here on wakes the UI thread again, none is stranded.
        self.pending.store(false, Ordering::Release);
        for _ in 0..DRAIN_BATCH {
            let Ok(ev) = self.rx.try_recv() else { return false };
            self.queued.fetch_sub(1, Ordering::AcqRel);
            host.on_event(ev, clock.now());
        }
        true
    }

    /// Events sent and not drained yet.
    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::Acquire)
    }
}

pub struct SpawnSpec<'a> {
    pub program: &'a Path,
    pub args: &'a [String],
    pub dir: &'a Path,
    pub limits: Limits,
    pub budget: Budget,
}

pub trait Backend {
    type Child: Child;
    fn spawn(&mut self, key: Key, spec: &SpawnSpec, sink: &Sink, log: &SharedLog) -> std::io::Result<Self::Child>;
}

pub trait Child {
    fn pid(&self) -> u32;
    /// Write one line, waiting at most [`WRITE_TIMEOUT_MS`] for pipe space
    /// (`ErrorKind::TimedOut` past it).
    fn send(&mut self, line: &str) -> std::io::Result<()>;
    fn close_stdin(&mut self);
    /// End the process tree. Waits up to `wait_ms` only for a process that is already exiting,
    /// to report its own exit code; a killed one reports `None`.
    fn kill(&mut self, wait_ms: u32) -> Option<i64>;
}

/// stdout -> framed events, stderr -> the plugin log, each on its own small thread and each
/// under its own [`Budget`]. stdout over budget for too long sends [`Input::Flooding`] and stops
/// reading; stderr only ever slows down.
pub fn spawn_readers(key: Key, stdout: impl Read + Send + 'static, stderr: impl Read + Send + 'static, budget: Budget, sink: &Sink, log: &SharedLog) -> std::io::Result<()> {
    let sink = sink.clone();
    let mut throttle = Throttle::new(budget);
    p::spawn_reader("plugin-stdout", stdout, move |i| {
        let bytes = match &i {
            Incoming::Frame(Frame::Line(l)) => l.len(),
            Incoming::Frame(Frame::Oversize) => p::MAX_LINE,
            Incoming::Eof => 0,
        };
        if bytes > 0 && !throttle.take(bytes) {
            sink(Event { key, input: Input::Flooding });
            return false;
        }
        sink(Event { key, input: Input::Stdout(i) });
        true
    })?;
    let log = log.clone();
    let mut throttle = Throttle::new(Budget { flood_after_ms: u64::MAX, ..budget });
    p::spawn_reader("plugin-stderr", stderr, move |i| {
        match i {
            Incoming::Frame(Frame::Line(l)) => {
                throttle.take(l.len());
                log::write(&log, "stderr", &String::from_utf8_lossy(&l));
            }
            Incoming::Frame(Frame::Oversize) => {
                throttle.take(p::MAX_LINE);
                log::write(&log, "stderr", "[line over 256 KiB dropped]");
            }
            Incoming::Eof => {}
        }
        true
    })
}

/// First `<name>[.exe]` in the directories of `path` (names in order), never inside `skip`
/// (compared without case or trailing separator).
fn find_on_path(names: &[&str], path: &OsStr, skip: Option<&Path>) -> Option<PathBuf> {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['/', '\\']).to_lowercase();
    let skip = skip.map(norm);
    names.iter().find_map(|n| {
        std::env::split_paths(path)
            .filter(|d| skip.as_ref() != Some(&norm(d)))
            .map(|d| d.join(format!("{n}{}", std::env::consts::EXE_SUFFIX)))
            .find(|f| f.is_file())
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

fn alerts_denied() -> RpcError {
    RpcError::new(Code::PermissionDenied, "permission alerts not declared").with_data(json!({"permission": "alerts"}))
}

/// The answer to `alert/raise`, shared by the host and `--plugin-check` so both reply alike:
/// permission (`-32001`), payload (`-32004` too large, `-32602` invalid), then `enqueue` (the
/// alert queue) decides between `{accepted}` and `-32003`.
pub fn answer_alert(m: &Manifest, params: &Value, enqueue: impl FnOnce(AlertSpec) -> Raise) -> Result<Value, RpcError> {
    if !m.allows("alerts") {
        return Err(alerts_denied());
    }
    let bytes = serde_json::to_vec(params).unwrap_or_default();
    let spec = validate::parse_alert(&bytes, Some(&m.schemes())).map_err(|e| match e {
        Invalid::TooLarge { .. } => RpcError::new(Code::PayloadTooLarge, e.to_string()),
        e => RpcError::new(Code::InvalidParams, e.to_string()),
    })?;
    match enqueue(spec) {
        Raise::RateLimited => Err(RpcError::new(Code::RateLimited, "more than 10 alerts per minute")),
        Raise::Muted => Ok(json!({"accepted": false})),
        _ => Ok(json!({"accepted": true})),
    }
}

/// The program to start for a manifest's entry. Off Windows, `x.exe` means the native `x`.
/// An exe entry must resolve (junctions and symlinks followed) inside the plugin folder; the
/// unresolved path is returned (no `\\?\` prefix for `CreateProcessW`). Interpreter args are not
/// confined: `python -c ...` or an absolute script path is what the consent screen shows.
pub fn resolve_program(m: &Manifest, dir: &Path) -> Result<PathBuf, String> {
    match &m.entry.program {
        Program::Interpreter(i) => which(*i).ok_or_else(|| format!("{i:?} not found on PATH").to_lowercase()),
        Program::Exe(rel) => {
            let rel = if cfg!(windows) { rel.as_str() } else { &rel[..rel.len() - 4] };
            let exe = rel.split(['/', '\\']).fold(dir.to_path_buf(), |p, s| p.join(s));
            if !exe.is_file() {
                return Err(format!("{} not found", exe.display()));
            }
            let (root, real) = (dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?, exe.canonicalize().map_err(|e| format!("{}: {e}", exe.display()))?);
            if !real.starts_with(&root) {
                return Err(format!("{} resolves outside the plugin folder ({})", exe.display(), real.display()));
            }
            Ok(exe)
        }
    }
}

/// Load and validate `<dir>/shima-plugin.json`.
pub fn load_manifest(dir: &Path) -> Result<Manifest, String> {
    let bytes = std::fs::read(dir.join(manifest::FILE_NAME)).map_err(|e| format!("{}: {e}", dir.join(manifest::FILE_NAME).display()))?;
    manifest::parse(&bytes, env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Not running: `onDemand` before its first demand, or after a clean shutdown.
    Stopped,
    Starting,
    Running,
    /// Waiting out the backoff before the next start.
    Restarting,
    Stopping,
    Failed,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Stopped => "Stopped",
            State::Starting => "Starting",
            State::Running => "Running",
            State::Restarting => "Restarting",
            State::Stopping => "Stopping",
            State::Failed => "Failed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub timeouts: Timeouts,
    pub policy: Policy,
    pub budget: Budget,
    pub log_dir: PathBuf,
}

impl Default for Options {
    fn default() -> Self {
        Options { timeouts: Timeouts::default(), policy: Policy::default(), budget: Budget::default(), log_dir: log::default_dir() }
    }
}

struct Slot<C> {
    dir: PathBuf,
    manifest: Manifest,
    state: State,
    run: u32,
    child: Option<C>,
    session: Option<Session>,
    view: ViewSlot,
    limiter: UpdateLimiter<View>,
    sup: Supervisor,
    restart_at: Option<i64>,
    /// Kill the Job at this instant (stdin already closed).
    kill_at: Option<i64>,
    demanded: bool,
    last_error: Option<String>,
    log: SharedLog,
}

pub struct Host<B: Backend> {
    backend: B,
    sink: Sink,
    opts: Options,
    slots: Vec<Slot<B::Child>>,
    /// Alerts of every plugin, keyed by the slot's plugin id (F2d draws the banner from it).
    pub alerts: AlertQueue,
}

impl<B: Backend> Host<B> {
    pub fn new(backend: B, sink: Sink, opts: Options) -> Self {
        Host { backend, sink, opts, slots: Vec::new(), alerts: AlertQueue::new(QueueConfig::default()) }
    }

    /// Load the plugin in `dir`; `startup` plugins start now, `onDemand` ones on [`Self::demand`].
    pub fn add(&mut self, dir: &Path, now: Now) -> Result<(), String> {
        let manifest = load_manifest(dir)?;
        if self.slots.iter().any(|s| s.manifest.id == manifest.id) {
            return Err(format!("plugin id {:?} loaded twice", manifest.id));
        }
        let log = log::RotatingLog::open(&self.opts.log_dir, &manifest.id);
        let startup = manifest.activation == Activation::Startup;
        self.slots.push(Slot {
            dir: dir.to_path_buf(),
            manifest,
            state: State::Stopped,
            run: 0,
            child: None,
            session: None,
            view: ViewSlot::default(),
            limiter: UpdateLimiter::new(now.mono),
            sup: Supervisor::new(self.opts.policy),
            restart_at: None,
            kill_at: None,
            demanded: startup,
            last_error: None,
            log,
        });
        if startup {
            self.start(self.slots.len() - 1, now);
        }
        Ok(())
    }

    /// The user opened the island: start `onDemand` plugins that never ran.
    pub fn demand(&mut self, now: Now) {
        for i in 0..self.slots.len() {
            if !self.slots[i].demanded {
                self.slots[i].demanded = true;
                self.start(i, now);
            }
        }
    }

    fn start(&mut self, i: usize, now: Now) {
        let s = &mut self.slots[i];
        s.run += 1;
        s.restart_at = None;
        let program = match resolve_program(&s.manifest, &s.dir) {
            Ok(p) => p,
            Err(e) => return self.fail(i, e),
        };
        let units = command_line_units(&program.to_string_lossy(), &s.manifest.entry.args);
        if units > MAX_COMMAND_LINE {
            return self.fail(i, format!("command line of {units} UTF-16 units with {} (Windows allows {MAX_COMMAND_LINE})", program.display()));
        }
        let spec = SpawnSpec { program: &program, args: &s.manifest.entry.args, dir: &s.dir, limits: s.manifest.limits, budget: self.opts.budget };
        match self.backend.spawn(Key { slot: i, run: s.run }, &spec, &self.sink, &s.log) {
            Ok(child) => {
                log::write(&s.log, "host", &format!("started pid {} ({})", child.pid(), program.display()));
                s.child = Some(child);
            }
            Err(e) => return self.crashed(i, format!("spawn failed: {e}"), now, 0),
        }
        let caps = if s.manifest.allows("alerts") { json!({"alerts": {}}) } else { json!({}) };
        let params = InitializeParams {
            protocol_version: p::PROTOCOL_VERSION,
            host: p::Info { name: "shima".into(), version: env!("CARGO_PKG_VERSION").into() },
            plugin: p::PluginRef { id: s.manifest.id.clone() },
            capabilities: caps,
            locale: LOCALE.into(),
            theme: THEME.into(),
        };
        let (session, events) = Session::start(&params, self.opts.timeouts, now.mono);
        s.session = Some(session);
        // A restarted plugin counts `rev` from 1 again.
        s.view.reset();
        s.limiter = UpdateLimiter::new(now.mono);
        s.state = State::Starting;
        s.sup.started(now.mono);
        self.apply(i, events, now);
    }

    /// Never retried (missing program, incompatible protocol, crash loop).
    fn fail(&mut self, i: usize, why: String) {
        let s = &mut self.slots[i];
        if let Some(mut c) = s.child.take() {
            c.kill(0);
        }
        log::write(&s.log, "host", &format!("failed: {why}"));
        (s.session, s.restart_at, s.kill_at, s.state, s.last_error) = (None, None, None, State::Failed, Some(why));
    }

    /// The plugin went down (or is taken down); restart after the backoff unless it crash-loops.
    /// `wait_ms`: see [`Child::kill`].
    fn crashed(&mut self, i: usize, why: String, now: Now, wait_ms: u32) {
        // Whatever goes wrong while stopping ends in Stopped, never in a restart.
        if self.slots[i].state == State::Stopping {
            return self.stopped(i, wait_ms);
        }
        let s = &mut self.slots[i];
        let code = s.child.take().and_then(|mut c| c.kill(wait_ms));
        let why = match code {
            Some(c) => format!("{why} (exit code {c})"),
            None => why,
        };
        s.session = None;
        match s.sup.crashed(now.mono) {
            Next::RestartAt(t) => {
                log::write(&s.log, "host", &format!("{why}; restart in {} ms", t - now.mono));
                (s.state, s.restart_at, s.last_error) = (State::Restarting, Some(t), Some(why));
            }
            Next::Failed => {
                let why = format!("{why}; {} crashes within {} s", s.sup.policy.max_crashes, s.sup.policy.window_ms / 1000);
                self.fail(i, why);
            }
        }
    }

    /// Write one line to the plugin; `false` when the write timed out and the plugin was taken
    /// down as hung (restarted through the normal supervision).
    fn send(&mut self, i: usize, line: &str, now: Now) -> bool {
        let Some(c) = self.slots[i].child.as_mut() else { return true };
        match c.send(line) {
            Ok(()) => true,
            Err(e) if e.kind() == ErrorKind::TimedOut => {
                self.crashed(i, format!("Hung (stdin not read for {WRITE_TIMEOUT_MS} ms)"), now, 0);
                false
            }
            // A closed pipe: the reader's EOF or the exit event takes the plugin down.
            Err(e) => {
                log::write(&self.slots[i].log, "host", &format!("write to stdin failed: {e}"));
                true
            }
        }
    }

    fn apply(&mut self, i: usize, events: Vec<SessionEvent>, now: Now) {
        for ev in events {
            let s = &mut self.slots[i];
            match ev {
                SessionEvent::Send(line) => {
                    if !self.send(i, &line, now) {
                        return;
                    }
                }
                SessionEvent::Ready(r) => {
                    log::write(&s.log, "host", &format!("ready: {} {}", r.plugin_info.name, r.plugin_info.version));
                    // Never back from Stopping: the slot only goes to Running from Starting.
                    if s.state == State::Starting {
                        s.state = State::Running;
                    }
                }
                SessionEvent::Call { id, method, params, bytes } => {
                    let result = self.call(i, &method, params, bytes, now);
                    let s = &mut self.slots[i];
                    match (id, result) {
                        (Some(id), r) => {
                            if !self.send(i, &p::response(&id, r), now) {
                                return;
                            }
                        }
                        (None, Err(e)) => log::write(&s.log, "host", &format!("{method} rejected: {}", e.message)),
                        (None, Ok(_)) => {}
                    }
                }
                SessionEvent::Warn(w) => log::write(&s.log, "host", &w),
                SessionEvent::Failed(f) if f.retryable() => return self.crashed(i, format!("{f:?}"), now, 0),
                SessionEvent::Failed(f) => return self.fail(i, format!("{f:?}")),
                SessionEvent::Closed => {
                    if let Some(c) = &mut s.child {
                        c.close_stdin();
                    }
                    s.kill_at = Some(now.mono + EXIT_GRACE_MS);
                }
            }
        }
    }

    /// A plugin -> host method. Identity is the slot's manifest id, whatever the payload says.
    /// `bytes`: the raw line's length.
    fn call(&mut self, i: usize, method: &str, params: Value, bytes: usize, now: Now) -> Result<Value, RpcError> {
        let s = &mut self.slots[i];
        let id = s.manifest.id.clone();
        match method {
            // Refused before re-serializing: a plugin can't make the UI thread copy 256 KiB lines.
            "ui/update" if bytes > MAX_VIEW_BYTES + UPDATE_ENVELOPE_BYTES => Err(RpcError::new(Code::PayloadTooLarge, format!("ui/update line of {bytes} bytes (view max {MAX_VIEW_BYTES})"))),
            "ui/update" => {
                let json = serde_json::to_vec(&params).unwrap_or_default();
                let mut v = validate::parse_view(&json, Some(&s.manifest.schemes())).map_err(|e| RpcError::new(Code::InvalidParams, e.to_string()))?;
                for w in &v.warnings {
                    log::write(&s.log, "host", &format!("ui/update: {w}"));
                }
                v.view.plugin = id;
                if let Some(view) = s.limiter.offer(v.view, now.mono) {
                    self.apply_view(i, view, now);
                }
                Ok(Value::Null)
            }
            "alert/raise" => answer_alert(&s.manifest, &params, |spec| self.alerts.raise(&id, 0, spec, &[], now.wall)),
            "alert/clear" if !s.manifest.allows("alerts") => Err(alerts_denied()),
            "alert/clear" => {
                let key = params.get("key").and_then(Value::as_str).ok_or_else(|| RpcError::new(Code::InvalidParams, "key missing"))?;
                self.alerts.clear(&id, key);
                Ok(Value::Null)
            }
            // `log`: the session forwards only HOST_METHODS.
            _ => {
                let level = params.get("level").and_then(Value::as_str).unwrap_or("info");
                let msg = params.get("message").and_then(Value::as_str).unwrap_or_default();
                log::write(&s.log, &format!("plugin:{}", level.chars().filter(char::is_ascii_alphabetic).take(8).collect::<String>()), msg);
                Ok(Value::Null)
            }
        }
    }

    fn apply_view(&mut self, i: usize, view: View, now: Now) {
        let s = &mut self.slots[i];
        if let Err(e) = s.view.apply(view, now.wall) {
            log::write(&s.log, "host", &format!("ui/update dropped: {e:?}"));
        }
    }

    /// Output of a reader, of the process exit wait or of the Job's IOCP.
    pub fn on_event(&mut self, ev: Event, now: Now) {
        let Some(s) = self.slots.get_mut(ev.key.slot) else { return };
        if ev.key.run != s.run || s.child.is_none() {
            return;
        }
        let events = match (ev.input, &mut s.session) {
            (Input::Stdout(Incoming::Frame(Frame::Line(l))), Some(ses)) => ses.on_line(&l, now.mono),
            (Input::Stdout(Incoming::Frame(Frame::Oversize)), Some(ses)) => ses.on_oversize(),
            (Input::Stdout(Incoming::Frame(_)), None) => Vec::new(),
            // The process is exiting or gone: its own exit code is worth a short wait.
            (Input::Stdout(Incoming::Eof), _) => return self.crashed(ev.key.slot, "stdout closed".into(), now, EXIT_CODE_WAIT_MS),
            (Input::Exited, _) => return self.crashed(ev.key.slot, "process exited".into(), now, EXIT_CODE_WAIT_MS),
            // All its processes together went over the Job's limit: the plugin restarts.
            (Input::MemoryLimit, _) => {
                let why = format!("memory limit of {} MB reached", s.manifest.limits.memory_mb);
                return self.crashed(ev.key.slot, why, now, 0);
            }
            (Input::Flooding, _) => {
                let b = self.opts.budget;
                let why = format!("Flooding (stdout over {} lines/s or {} KiB/s for {} s)", b.lines_per_sec, b.bytes_per_sec / 1024, b.flood_after_ms / 1000);
                return self.crashed(ev.key.slot, why, now, 0);
            }
        };
        self.apply(ev.key.slot, events, now);
    }

    fn stopped(&mut self, i: usize, wait_ms: u32) {
        let s = &mut self.slots[i];
        let code = s.child.take().and_then(|mut c| c.kill(wait_ms));
        log::write(&s.log, "host", &format!("stopped (exit code {})", code.map_or("?".into(), |c| c.to_string())));
        (s.session, s.kill_at, s.restart_at, s.state) = (None, None, None, State::Stopped);
    }

    /// Timers: protocol timeouts and pings, held views, restarts, kills after the grace period.
    pub fn on_timer(&mut self, now: Now) {
        for i in 0..self.slots.len() {
            let s = &mut self.slots[i];
            if s.kill_at.is_some_and(|t| now.mono >= t) {
                self.stopped(i, 0);
                continue;
            }
            if s.restart_at.is_some_and(|t| now.mono >= t) {
                self.start(i, now);
                continue;
            }
            if let Some(view) = s.limiter.take_due(now.mono) {
                self.apply_view(i, view, now);
            }
            if let Some(events) = self.slots[i].session.as_mut().map(|ses| ses.on_tick(now.mono)) {
                self.apply(i, events, now);
            }
        }
    }

    /// When [`Self::on_timer`] must run next (monotonic ms).
    pub fn next_deadline(&mut self, now: Now) -> Option<i64> {
        self.slots
            .iter_mut()
            .flat_map(|s| [s.kill_at, s.restart_at, s.limiter.due_at(now.mono), s.session.as_ref().and_then(Session::next_deadline)])
            .flatten()
            .min()
    }

    /// Begin stopping every plugin: `shutdown` request, then stdin closed, then the Job killed.
    pub fn shutdown(&mut self, now: Now) {
        for i in 0..self.slots.len() {
            let s = &mut self.slots[i];
            s.restart_at = None;
            s.demanded = true;
            if s.state == State::Restarting {
                s.state = State::Stopped;
            }
            if let Some(events) = s.session.as_mut().map(|ses| ses.shutdown(now.mono)) {
                s.state = State::Stopping;
                self.apply(i, events, now);
            }
        }
    }

    /// No plugin process left.
    pub fn all_stopped(&self) -> bool {
        self.slots.iter().all(|s| s.child.is_none())
    }

    /// The debug pipe's `plugins` answer.
    pub fn status_json(&self) -> String {
        let list: Vec<Value> = self
            .slots
            .iter()
            .map(|s| {
                let alerts: Vec<&str> = self.alerts.live().iter().filter(|l| l.plugin == s.manifest.id).map(|l| l.spec.key.as_str()).collect();
                json!({
                    "id": s.manifest.id,
                    "name": s.manifest.name,
                    "version": s.manifest.version,
                    "state": s.state.as_str(),
                    "pid": s.child.as_ref().map(|c| c.pid()),
                    "restarts": s.sup.restarts,
                    "last_backoff_ms": s.sup.last_backoff_ms,
                    "last_error": s.last_error,
                    "view_rev": s.view.view.as_ref().map(|v| v.rev),
                    "alerts": alerts,
                })
            })
            .collect();
        Value::Array(list).to_string()
    }
}

#[cfg(all(test, not(windows)))]
mod tests;

//! Plugin host: discovers the installed plugins (`shima_store`), runs the ones the user approved
//! (consent bound to the manifest's hash; `--plugin <dir>` loads a dev plugin without consent)
//! each in its own process through a [`Backend`] (Windows: Job Object per plugin; elsewhere: the
//! `std::process` stand-in used by the tests), and the built-in plugins on threads of their own
//! ([`inproc`], same messages and rules), speaks protocol v1 through `shima_core::session`,
//! applies `ui/update` / `alert/*`, answers `secrets/*` for declared keys, hands settings over in
//! `initialize` and `settings/changed`, and supervises (restart backoff, Failed after a crash
//! loop, hang kill, ordered shutdown, reload when consent or settings change).
//!
//! Single-threaded by design: the UI thread owns the [`Host`]; per plugin two reader threads
//! (stdout, stderr), on Windows one shared IOCP thread and one exit wait per process, and one
//! spawner thread (the antivirus may hold a new exe inside `CreateProcessW` for seconds) only
//! push [`Event`]s into the [`Inbox`], so an idle host costs no CPU. Readers enforce a per-plugin
//! input [`Budget`] and the UI thread drains the inbox in bounded batches, so a plugin can't
//! starve input, paint or timers. Plugin identity always comes from the slot (the transport),
//! never from anything the plugin sends.

pub mod images;
pub mod inproc;
pub mod log;
#[cfg(not(windows))]
pub mod spawn_std;
#[cfg(windows)]
pub mod spawn_win;

use crate::strings;
use inproc::{BuiltinChild, Run};
use log::SharedLog;
use serde_json::{Value, json};
use shima_core::alerts::{AlertQueue, MuteFor, MuteRule, Raise};
use shima_core::consent::Consent;
use shima_core::diff::{Dirty, ViewSlot};
pub use shima_core::manifest::command_line;
use shima_core::manifest::{Activation, Limits, MAX_COMMAND_LINE, Manifest, command_line_units};
use shima_core::pill::{Owner, PillBoard};
use shima_core::protocol::{self as p, Code, Frame, Incoming, InitializeParams, RpcError};
use shima_core::rate::{SECRET_WRITES_PER_MINUTE, TokenBucket, UpdateLimiter, secret_write_bucket};
use shima_core::session::{Event as SessionEvent, Session, Timeouts};
use shima_core::settings::{IslandSettings, MAX_SECRET_BYTES, PluginSettings, rank_in};
use shima_core::supervise::{Next, Policy, Supervisor};
use shima_core::validate::{self, Invalid, MAX_VIEW_BYTES};
use shima_core::view::{Action, AlertSpec, IconRef, Severity, Tone, View};
pub use shima_store::load_manifest;
use shima_store::program::resolve_program;
use shima_store::{Store, Zeroizing};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
/// A plugin's monochrome icon in its folder, drawn tinted in its tab.
pub const ICON_FILE: &str = "icon.svg";
pub const MAX_ICON_BYTES: u64 = 8 * 1024;

/// A hung built-in's thread can't be killed, only left behind: with this many of them still
/// running it is Failed and never started again (each retry would leave one more).
pub const MAX_HUNG_THREADS: usize = 2;

/// Source of the host's own alerts (a plugin failed or needs settings). Not a valid plugin id, so
/// no plugin can raise or clear them.
pub const HOST_SOURCE: &str = "@shima";

/// A plugin's state as its tab shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Starting,
    Running,
    Restarting,
    Stopped,
    Failed,
    NeedsSettings,
}

/// One approved plugin as the island draws it: one tab each.
#[derive(Clone, Debug)]
pub struct Face<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub health: Health,
    pub view: Option<&'a View>,
    pub received_ms: i64,
    pub svg: Option<Arc<[u8]>>,
}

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
        Now { mono: self.0.elapsed().as_millis() as i64, wall: shima_core::time::wall_ms() }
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
    /// The spawner thread finished this start; the child (or the error) waits in its queue.
    Spawned,
    /// A loader thread read `plugin://` image files of this run.
    Images(images::Loaded),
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

/// Starts plugin processes; runs on the spawner thread.
pub trait Backend: Send + 'static {
    type Child: Child + Send + 'static;
    fn spawn(&self, key: Key, spec: &SpawnSpec, sink: &Sink, log: &SharedLog) -> std::io::Result<Self::Child>;
}

/// What a start runs: a plugin's program, or a built-in's body.
enum Launch {
    Program { program: PathBuf, args: Vec<String>, dir: PathBuf, limits: Limits },
    Builtin { id: String, run: Run },
}

/// One start for the spawner thread.
struct Job {
    key: Key,
    launch: Launch,
    budget: Budget,
    log: SharedLog,
}

/// A running plugin: a process from the [`Backend`], or a built-in on its own thread.
pub enum Proc<C> {
    Process(C),
    Builtin(BuiltinChild),
}

impl<C: Child> Proc<C> {
    fn inner(&mut self) -> &mut dyn Child {
        match self {
            Proc::Process(c) => c,
            Proc::Builtin(b) => b,
        }
    }
}

impl<C: Child> Child for Proc<C> {
    fn pid(&self) -> Option<u32> {
        match self {
            Proc::Process(c) => c.pid(),
            Proc::Builtin(b) => b.pid(),
        }
    }

    fn send(&mut self, line: &str) -> std::io::Result<()> {
        self.inner().send(line)
    }

    fn close_stdin(&mut self) {
        self.inner().close_stdin();
    }

    fn kill(&mut self, wait_ms: u32) -> Option<i64> {
        self.inner().kill(wait_ms)
    }
}

type Spawned<C> = Arc<Mutex<Vec<(Key, std::io::Result<Proc<C>>)>>>;

/// Starts run on their own thread so a held `CreateProcessW` never freezes the island; each
/// result waits in `done` and is announced by one [`Input::Spawned`]. Built-ins start there too,
/// so they reach the host by the same path as any plugin.
struct Spawner<C> {
    jobs: mpsc::Sender<Job>,
    done: Spawned<C>,
}

impl<C: Send + 'static> Spawner<C> {
    fn new<B: Backend<Child = C>>(backend: B, sink: Sink) -> Self {
        let (jobs, rx) = mpsc::channel::<Job>();
        let done: Spawned<C> = Arc::default();
        let out = done.clone();
        // Without the thread every send fails and each start ends as a failed spawn.
        let _ = std::thread::Builder::new().name("plugin-spawner".into()).spawn(move || {
            for j in rx {
                let r = match &j.launch {
                    Launch::Program { program, args, dir, limits } => {
                        let spec = SpawnSpec { program, args, dir, limits: *limits, budget: j.budget };
                        backend.spawn(j.key, &spec, &sink, &j.log).map(Proc::Process)
                    }
                    Launch::Builtin { id, run } => inproc::spawn(j.key, id, *run, j.budget, &sink, &j.log).map(Proc::Builtin),
                };
                if let Ok(mut d) = out.lock() {
                    d.push((j.key, r));
                }
                sink(Event { key: j.key, input: Input::Spawned });
            }
        });
        Spawner { jobs, done }
    }

    fn take(&self, key: Key) -> Option<std::io::Result<Proc<C>>> {
        let mut d = self.done.lock().ok()?;
        let i = d.iter().position(|(k, _)| *k == key)?;
        Some(d.remove(i).1)
    }
}

pub trait Child {
    /// The plugin's own process; `None` for a built-in (it runs in the island's process).
    fn pid(&self) -> Option<u32>;
    /// Write one line, waiting at most [`WRITE_TIMEOUT_MS`] for pipe space
    /// (`ErrorKind::TimedOut` past it).
    fn send(&mut self, line: &str) -> std::io::Result<()>;
    fn close_stdin(&mut self);
    /// End the process tree. Waits up to `wait_ms` only for a process that is already exiting,
    /// to report its own exit code; a killed one reports `None`.
    fn kill(&mut self, wait_ms: u32) -> Option<i64>;
}

/// What a plugin writes on its way to the UI thread (a process's stdout reader, a built-in's
/// output): its [`Budget`], then the [`Inbox`].
pub struct Gate {
    key: Key,
    sink: Sink,
    throttle: Throttle,
}

impl Gate {
    pub fn new(key: Key, sink: &Sink, budget: Budget) -> Self {
        Gate { key, sink: sink.clone(), throttle: Throttle::new(budget) }
    }

    /// Hand one frame (or the end) over, sleeping while over budget; `false` once the plugin
    /// stayed over it for too long ([`Input::Flooding`] sent): stop reading it.
    pub fn pass(&mut self, i: Incoming) -> bool {
        let bytes = match &i {
            Incoming::Frame(Frame::Line(l)) => l.len(),
            Incoming::Frame(Frame::Oversize) => p::MAX_LINE,
            Incoming::Eof => 0,
        };
        if bytes > 0 && !self.throttle.take(bytes) {
            (self.sink)(Event { key: self.key, input: Input::Flooding });
            return false;
        }
        (self.sink)(Event { key: self.key, input: Input::Stdout(i) });
        true
    }
}

/// stdout -> framed events, stderr -> the plugin log, each on its own small thread and each
/// under its own [`Budget`]. stdout over budget for too long sends [`Input::Flooding`] and stops
/// reading; stderr only ever slows down.
pub fn spawn_readers(
    key: Key,
    stdout: impl Read + Send + 'static,
    stderr: impl Read + Send + 'static,
    budget: Budget,
    sink: &Sink,
    log: &SharedLog,
) -> std::io::Result<()> {
    let mut gate = Gate::new(key, sink, budget);
    p::spawn_reader("plugin-stdout", stdout, move |i| gate.pass(i))?;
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

fn denied(permission: &str) -> RpcError {
    RpcError::new(Code::PermissionDenied, format!("permission {permission} not declared")).with_data(json!({"permission": permission}))
}

/// The answer to `alert/raise`, shared by the host and `--plugin-check` so both reply alike:
/// permission (`-32001`), payload (`-32004` too large, `-32602` invalid), then `enqueue` (the
/// alert queue) decides between `{accepted}` and `-32003`.
pub fn answer_alert(m: &Manifest, params: &Value, enqueue: impl FnOnce(AlertSpec) -> Raise) -> Result<Value, RpcError> {
    if !m.allows("alerts") {
        return Err(denied("alerts"));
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

/// Where `secrets/*` read and write: the DPAPI store on the host, a map in `--plugin-check`.
pub trait SecretStore {
    fn get(&self, key: &str) -> std::io::Result<Option<Zeroizing<String>>>;
    fn set(&self, key: &str, value: Option<&str>) -> std::io::Result<()>;
}

impl SecretStore for shima_store::secrets::Secrets {
    fn get(&self, key: &str) -> std::io::Result<Option<Zeroizing<String>>> {
        shima_store::secrets::Secrets::get(self, key)
    }

    fn set(&self, key: &str, value: Option<&str>) -> std::io::Result<()> {
        shima_store::secrets::Secrets::set(self, key, value)
    }
}

/// The answer to `secrets/get` `{key}` → `{value}` (`null` when unset) and `secrets/set`
/// `{key, value}` → `{}` (`value: null` deletes), shared by the host and `--plugin-check`:
/// permission `secrets` / `secrets.write` (`-32001` with `data.permission`), a key the manifest
/// declares as a `writeOnly` setting (`-32001` with `data.key`), a value of at most 16 KiB
/// (`-32004`), the store working (`-32005`).
pub fn answer_secret(m: &Manifest, method: &str, params: &Value, store: &impl SecretStore) -> Result<Value, RpcError> {
    let write = method == "secrets/set";
    let permission = if write { "secrets.write" } else { "secrets" };
    if !m.allows(permission) {
        return Err(denied(permission));
    }
    let key = params.get("key").and_then(Value::as_str).ok_or_else(|| RpcError::new(Code::InvalidParams, "key missing"))?;
    if !m.settings.secret_keys().any(|k| k == key) {
        return Err(RpcError::new(Code::PermissionDenied, format!("secret {key:?} not declared in the manifest")).with_data(json!({"key": key})));
    }
    let unavailable = |e: std::io::Error| RpcError::new(Code::Unavailable, format!("secret store: {e}"));
    if !write {
        return store.get(key).map(|v| json!({"value": v.as_deref()})).map_err(unavailable);
    }
    let value = match params.get("value") {
        Some(Value::String(v)) if v.len() > MAX_SECRET_BYTES => return Err(RpcError::new(Code::PayloadTooLarge, format!("secret over {MAX_SECRET_BYTES} bytes"))),
        Some(Value::String(v)) => Some(v.as_str()),
        None | Some(Value::Null) => None,
        Some(_) => return Err(RpcError::new(Code::InvalidParams, "value must be a string or null")),
    };
    store.set(key, value).map(|()| json!({})).map_err(unavailable)
}

/// The answer to `settings/set` `{key, value}` → `{}`: built-in plugins only (an installed plugin
/// changing its own settings would bypass the user's choices in shima-settings: `-32001`), a
/// non-secret setting its manifest declares with a valid value (`-32602`), saved where
/// shima-settings saves it (`-32005` when that fails).
fn answer_set_setting(m: &Manifest, builtin: bool, store: &Store, key: &str, value: Value) -> Result<Value, RpcError> {
    if !builtin {
        return Err(RpcError::new(Code::PermissionDenied, "settings/set is reserved to built-in plugins"));
    }
    if !m.settings.fields.iter().any(|f| f.key == key && f.kind != shima_core::settings::Kind::Secret) {
        return Err(RpcError::new(Code::InvalidParams, format!("setting {key:?} not declared in the manifest")));
    }
    let mut stored = store.plugin_settings(&m.id);
    stored.values.insert(key.to_owned(), value);
    if let Err(e) = m.settings.effective(&stored.values) {
        return Err(RpcError::new(Code::InvalidParams, format!("{e:?}")));
    }
    store.save_plugin_settings(&m.id, &stored).map(|()| json!({})).map_err(|e| RpcError::new(Code::Unavailable, format!("settings: {e}")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Installed but not approved (or what it may do changed since): never runs.
    Pending,
    /// Approved, turned off by the user (or its folder is gone).
    Disabled,
    /// Not running: `onDemand` before its first demand, or after a clean shutdown.
    Stopped,
    Starting,
    Running,
    /// Waiting out the backoff before the next start.
    Restarting,
    Stopping,
    /// Approved, but a required setting or secret is missing or a stored value is invalid: it
    /// starts as soon as shima-settings saves what it needs (no backoff, not a crash).
    NeedsSettings,
    Failed,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Pending => "Pending",
            State::Disabled => "Disabled",
            State::Stopped => "Stopped",
            State::Starting => "Starting",
            State::Running => "Running",
            State::Restarting => "Restarting",
            State::Stopping => "Stopping",
            State::NeedsSettings => "NeedsSettings",
            State::Failed => "Failed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub timeouts: Timeouts,
    pub policy: Policy,
    pub budget: Budget,
    /// Plugins, consent, settings, secrets and logs.
    pub store: Store,
    /// Plugins compiled into Shima, loaded by [`Host::discover`] (the island passes
    /// `crate::builtin::all()`).
    pub builtins: Vec<Builtin>,
}

impl Default for Options {
    fn default() -> Self {
        Options { timeouts: Timeouts::default(), policy: Policy::default(), budget: Budget::default(), store: Store::from_env(), builtins: Vec::new() }
    }
}

/// A plugin compiled into Shima: its embedded manifest and the body its thread runs.
#[derive(Clone, Debug)]
pub struct Builtin {
    pub manifest: Manifest,
    pub run: Run,
}

/// How a plugin's consent stands; `Dev` = loaded with `--plugin`, which bypasses consent;
/// `Builtin` = part of Shima (no consent), on unless the user turned it off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trust {
    Dev,
    Builtin { enabled: bool },
    Installed(Consent),
}

impl Trust {
    fn runs(self) -> bool {
        matches!(self, Trust::Dev | Trust::Builtin { enabled: true } | Trust::Installed(Consent::Approved))
    }

    fn as_str(self) -> &'static str {
        match self {
            Trust::Dev => "dev",
            Trust::Builtin { enabled: true } => "builtin",
            Trust::Builtin { enabled: false } => "disabled",
            Trust::Installed(Consent::Pending) => "pending",
            Trust::Installed(Consent::Changed) => "changed",
            Trust::Installed(Consent::Disabled) => "disabled",
            Trust::Installed(Consent::Approved) => "approved",
        }
    }
}

struct Slot<C> {
    /// The plugin folder (empty for a built-in).
    dir: PathBuf,
    /// A built-in's body (runs on a thread of the island instead of a process).
    builtin: Option<Run>,
    manifest: Manifest,
    trust: Trust,
    /// Stored values and mutes (`settings.json`).
    settings: PluginSettings,
    /// The plugin declared `settingsHotReload` in its `initialize` answer.
    hot_reload: bool,
    /// What the slot becomes once the running process has stopped (reload or restart).
    after_stop: Option<(Manifest, Trust)>,
    state: State,
    run: u32,
    child: Option<C>,
    session: Option<Session>,
    view: ViewSlot,
    limiter: UpdateLimiter<View>,
    /// `secrets/set` per minute (each one is DPAPI + a file write on the UI thread).
    secret_writes: TokenBucket,
    sup: Supervisor,
    restart_at: Option<i64>,
    /// Kill the Job at this instant (stdin already closed).
    kill_at: Option<i64>,
    demanded: bool,
    last_error: Option<String>,
    log: SharedLog,
    /// A start is on the spawner thread; its process's events wait in `early` until it lands.
    spawning: bool,
    early: Vec<Input>,
    /// Its page is on screen, and it asked to hear about that (`hostVisibility`).
    visible: bool,
    wants_visibility: bool,
    svg: Option<Arc<[u8]>>,
    /// This run's `plugin://` image files.
    images: images::Images,
    /// `open_uri` schemes confirmed for a dev plugin (installed ones keep them in consent.json).
    dev_schemes: Vec<String>,
    /// A built-in's threads that outlived their kill.
    hung: Vec<std::thread::JoinHandle<i32>>,
}

impl<C: Child> Slot<Proc<C>> {
    /// Kill `c` (see [`Child::kill`]), keeping a built-in's thread that is still running.
    fn end(&mut self, mut c: Proc<C>, wait_ms: u32) -> Option<i64> {
        let code = c.kill(wait_ms);
        if let Proc::Builtin(b) = &mut c
            && let Some(t) = b.left_running()
        {
            self.hung.push(t);
        }
        code
    }

    /// Kill the running plugin, if any.
    fn end_child(&mut self, wait_ms: u32) -> Option<i64> {
        let c = self.child.take()?;
        self.end(c, wait_ms)
    }

    /// This built-in's threads still running after their kill.
    fn hung_threads(&mut self) -> usize {
        self.hung.retain(|t| !t.is_finished());
        self.hung.len()
    }
}

impl<C> Slot<C> {
    fn health(&self) -> Health {
        match self.state {
            State::Starting => Health::Starting,
            State::Running => Health::Running,
            State::Restarting => Health::Restarting,
            State::Failed => Health::Failed,
            State::NeedsSettings => Health::NeedsSettings,
            State::Pending | State::Disabled | State::Stopped | State::Stopping => Health::Stopped,
        }
    }
}

/// What changed since the island last looked: views (with what they dirtied) and `epoch`, which
/// moves with anything else it draws (states, alerts, the pill's owner).
#[derive(Debug, Default)]
pub struct Changes {
    pub views: Vec<(String, Dirty)>,
    pub epoch: u64,
}

pub struct Host<B: Backend> {
    spawner: Spawner<B::Child>,
    /// For the `plugin://` image loaders.
    sink: Sink,
    opts: Options,
    slots: Vec<Slot<Proc<B::Child>>>,
    /// Alerts of every plugin, keyed by the slot's plugin id, plus the host's own.
    pub alerts: AlertQueue,
    pills: PillBoard,
    changes: Changes,
    /// Every loaded plugin in the user's order (island settings, as shima-settings shows it).
    order: Vec<String>,
}

impl<B: Backend> Host<B> {
    /// The alert queue starts with the island's quiet hours.
    pub fn new(backend: B, sink: Sink, opts: Options) -> Self {
        let alerts = AlertQueue::new(opts.store.island_settings().queue_config());
        let spawner = Spawner::new(backend, sink.clone());
        Host { spawner, sink, opts, slots: Vec::new(), alerts, pills: PillBoard::default(), changes: Changes::default(), order: Vec::new() }
    }

    /// A plugin's place in the user's order (1 = first): it breaks ties on the pill and, at the
    /// same severity, on the banner. The host's own alerts (and the dev pipe's) are 0.
    pub fn rank(&self, plugin: &str) -> u32 {
        rank_in(&self.order, plugin)
    }

    /// Read the user's order again (after a plugin was added or the island settings changed)
    /// and apply it to the pill and to the live alerts.
    fn reorder(&mut self) {
        let (installed, builtins) = shima_core::settings::split_builtins(self.slots.iter().map(|s| (s.manifest.id.as_str(), s.builtin.is_some())));
        let order = self.opts.store.island_settings().order(&installed, &builtins);
        if order == self.order {
            return;
        }
        self.order = order;
        self.pills.set_order(&self.order);
        let order = &self.order;
        self.alerts.rerank(|p| rank_in(order, p));
        self.touch();
    }

    /// Something the island draws changed (besides a view).
    fn touch(&mut self) {
        self.changes.epoch += 1;
    }

    pub fn take_changes(&mut self) -> Changes {
        Changes { views: std::mem::take(&mut self.changes.views), epoch: self.changes.epoch }
    }

    /// Dev path (`--plugin <dir>`): load the plugin in `dir` WITHOUT consent; `startup` plugins
    /// start now, `onDemand` ones on [`Self::demand`].
    pub fn add(&mut self, dir: &Path, now: Now) -> Result<(), String> {
        let manifest = load_manifest(dir)?;
        self.add_slot(dir, None, manifest, Trust::Dev, now)
    }

    /// The built-in plugins (on unless the user turned them off) and every installed plugin;
    /// only the approved ones start. Returns the unusable folders.
    pub fn discover(&mut self, now: Now) -> Vec<String> {
        for b in self.opts.builtins.clone() {
            let trust = self.builtin_trust(&b.manifest.id);
            // Ids are unique among built-ins: this can't fail.
            let _ = self.add_slot(Path::new(""), Some(b.run), b.manifest, trust, now);
        }
        let consent = self.opts.store.consent();
        let mut errors = Vec::new();
        for d in self.opts.store.discover() {
            let added = d.manifest.and_then(|m| {
                let trust = Trust::Installed(consent.decide(&m, d.folder.as_deref()));
                self.add_slot(&d.dir, None, m, trust, now)
            });
            if let Err(e) = added {
                errors.push(format!("{}: {e}", d.dir.display()));
            }
        }
        errors
    }

    fn builtin_trust(&self, id: &str) -> Trust {
        Trust::Builtin { enabled: !self.opts.store.island_settings().disabled_builtins.iter().any(|d| d == id) }
    }

    /// `rescan` from shima-settings ("Buscar plugins"): plugin folders added since the island
    /// started are loaded (Pending until approved) and loaded ones whose folder is gone stop (their
    /// records stay, listed as orphans by shima-settings).
    pub fn rescan(&mut self, now: Now) -> Result<(), String> {
        let found: Vec<String> = self.opts.store.discover().into_iter().filter_map(|d| d.manifest.ok().map(|m| m.id)).collect();
        let gone = self.slots.iter().filter(|s| matches!(s.trust, Trust::Installed(_)) && !found.contains(&s.manifest.id)).map(|s| s.manifest.id.clone());
        let new = found.iter().filter(|id| !self.loaded(id)).cloned();
        let ids: Vec<String> = gone.chain(new).collect();
        let errors: Vec<String> = ids.iter().filter_map(|id| self.reload(id, now).err()).collect();
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    fn add_slot(&mut self, dir: &Path, builtin: Option<Run>, manifest: Manifest, trust: Trust, now: Now) -> Result<(), String> {
        if self.slots.iter().any(|s| s.manifest.id == manifest.id) {
            return Err(format!("plugin id {:?} loaded twice", manifest.id));
        }
        let log = log::RotatingLog::open(&self.opts.store.logs_dir(), &manifest.id);
        let startup = manifest.activation == Activation::Startup;
        let settings = self.opts.store.plugin_settings(&manifest.id);
        let svg = builtin.is_none().then(|| load_icon(dir)).flatten();
        self.slots.push(Slot {
            dir: dir.to_path_buf(),
            builtin,
            manifest,
            trust,
            settings,
            hot_reload: false,
            after_stop: None,
            state: State::Stopped,
            run: 0,
            child: None,
            session: None,
            view: ViewSlot::default(),
            limiter: UpdateLimiter::new(now.mono),
            secret_writes: secret_write_bucket(now.mono),
            sup: Supervisor::new(self.opts.policy),
            restart_at: None,
            kill_at: None,
            demanded: startup,
            last_error: None,
            log,
            spawning: false,
            early: Vec::new(),
            visible: false,
            wants_visibility: false,
            svg,
            images: images::Images::default(),
            dev_schemes: Vec::new(),
            hung: Vec::new(),
        });
        self.settle(self.slots.len() - 1, now);
        self.reorder();
        self.touch();
        Ok(())
    }

    /// A slot that is not running takes the state its trust gives it: Pending / Disabled, or
    /// started (`startup`, or `onDemand` already demanded), or Stopped until demanded.
    fn settle(&mut self, i: usize, now: Now) {
        let s = &self.slots[i];
        let state = match s.trust {
            Trust::Installed(Consent::Pending | Consent::Changed) => State::Pending,
            Trust::Installed(Consent::Disabled) | Trust::Builtin { enabled: false } => State::Disabled,
            _ if s.demanded => return self.start(i, now),
            _ => State::Stopped,
        };
        self.slots[i].state = state;
    }

    /// The user opened the island: start `onDemand` plugins that never ran.
    pub fn demand(&mut self, now: Now) {
        for i in 0..self.slots.len() {
            if !self.slots[i].demanded && self.slots[i].trust.runs() {
                self.slots[i].demanded = true;
                self.start(i, now);
            }
        }
    }

    fn start(&mut self, i: usize, now: Now) {
        if self.hung_out(i, None, now) {
            return;
        }
        let store = self.opts.store.clone();
        let s = &mut self.slots[i];
        s.run += 1;
        s.restart_at = None;
        s.hot_reload = false;
        // Settings first: a plugin missing what it needs waits for them (the user fills them in
        // shima-settings, which sends `settings-changed`).
        if let Err(why) = settings_for(s, &store, now) {
            log::write(&s.log, "host", &format!("waiting for settings: {why}"));
            (s.state, s.last_error) = (State::NeedsSettings, Some(why));
            let l = strings::lang();
            let (title, body) = (strings::needs_settings(l, &s.manifest.name), strings::open_settings(l));
            return self.host_alert(i, "settings", "Settings", (title, body), now);
        }
        let launch = match s.builtin {
            Some(run) => Launch::Builtin { id: s.manifest.id.clone(), run },
            None => {
                let program = match resolve_program(&s.manifest, &s.dir) {
                    Ok(p) => p,
                    Err(e) => return self.fail(i, e.to_string(), now),
                };
                let units = command_line_units(&program.to_string_lossy(), &s.manifest.entry.args);
                if units > MAX_COMMAND_LINE {
                    return self.fail(i, format!("command line of {units} UTF-16 units with {} (Windows allows {MAX_COMMAND_LINE})", program.display()), now);
                }
                Launch::Program { program, args: s.manifest.entry.args.clone(), dir: s.dir.clone(), limits: s.manifest.limits }
            }
        };
        // Known secrets never reach the log: set before the stderr reader starts (in spawn).
        for v in store.secrets(&s.manifest.id).values(s.manifest.settings.secret_keys()) {
            log::add_secret(&s.log, &v);
        }
        let key = Key { slot: i, run: s.run };
        let what = match &launch {
            Launch::Program { program, .. } => program.display().to_string(),
            Launch::Builtin { id, .. } => format!("built-in {id}"),
        };
        log::write(&s.log, "host", &format!("spawning {what}"));
        let job = Job { key, launch, budget: self.opts.budget, log: s.log.clone() };
        (s.spawning, s.state) = (true, State::Starting);
        s.early.clear();
        self.touch();
        if self.spawner.jobs.send(job).is_err() {
            self.slots[i].spawning = false;
            self.crashed(i, "spawn failed: no spawner thread".into(), now, 0);
        }
    }

    /// The spawner thread's result for `key`. The plugin's clocks, `initialize`'s timeout
    /// included, start only now: the antivirus may have held the exe for seconds (measured ~13 s).
    fn on_spawned(&mut self, key: Key, now: Now) {
        let Some(result) = self.spawner.take(key) else { return };
        let i = key.slot;
        let s = &mut self.slots[i];
        if key.run != s.run || !s.spawning {
            // Stopped or restarted while it was being created: that process is not wanted.
            if let Ok(c) = result {
                s.end(c, 0);
            }
            return;
        }
        s.spawning = false;
        match result {
            Ok(child) => {
                let at = child.pid().map_or_else(|| "on its thread".into(), |pid| format!("pid {pid}"));
                log::write(&s.log, "host", &format!("started {at}"));
                s.child = Some(child);
            }
            Err(e) => return self.crashed(i, format!("spawn failed: {e}"), now, 0),
        }
        let store = self.opts.store.clone();
        let settings = settings_for(s, &store, now).unwrap_or_default();
        let mut caps = serde_json::Map::new();
        for c in ["alerts", "secrets"].into_iter().filter(|c| s.manifest.allows(c)) {
            caps.insert(c.into(), json!({}));
        }
        let params = InitializeParams {
            protocol_version: p::PROTOCOL_VERSION,
            host: p::Info { name: "shima".into(), version: env!("CARGO_PKG_VERSION").into() },
            plugin: p::PluginRef { id: s.manifest.id.clone(), data_dir: store.plugin_data_dir(&s.manifest.id).ok().map(|d| d.display().to_string()) },
            capabilities: Value::Object(caps),
            locale: LOCALE.into(),
            theme: THEME.into(),
            settings,
        };
        let (session, events) = Session::start(&params, self.opts.timeouts, now.mono);
        s.session = Some(session);
        // A restarted plugin counts `rev` from 1 again, and reads its image files again.
        s.view.reset();
        s.images = images::Images::default();
        s.limiter = UpdateLimiter::new(now.mono);
        s.sup.started(now.mono);
        let early = std::mem::take(&mut s.early);
        self.apply(i, events, now);
        for input in early {
            self.on_event(Event { key, input }, now);
        }
    }

    /// Everything the plugin put on screen goes once it is down for good (Failed, Stopped,
    /// revoked): its alerts (stale now), its claim on the pill. A restart keeps them (D22): a crit
    /// must not vanish with one crash and pop up again when the plugin is back.
    fn lost(&mut self, i: usize, now: Now) {
        let id = self.slots[i].manifest.id.clone();
        self.alerts.clear_plugin(&id);
        self.pills.set(&id, None, now.wall);
        self.touch();
    }

    /// The host's own warn alert about plugin `i` (one per kind and plugin: raised again it only
    /// updates in place); it goes when the plugin runs again.
    fn host_alert(&mut self, i: usize, kind: &str, glyph: &str, (title, body): (String, String), now: Now) {
        let key = format!("{kind}.{}", self.slots[i].manifest.id);
        let spec = AlertSpec {
            shima: None,
            key,
            severity: Severity::Warn,
            since: None,
            ttl_s: None,
            sticky: None,
            cooldown_s: None,
            icon: Some(IconRef { glyph: glyph.into(), tone: Tone::Warn }),
            title,
            body: Some(body),
            label: None,
            actions: Vec::new(),
        };
        self.alerts.raise(HOST_SOURCE, 0, spec, &[], now.wall);
        self.touch();
    }

    fn clear_host_alerts(&mut self, i: usize) {
        let id = &self.slots[i].manifest.id;
        for kind in ["failed", "settings"] {
            self.alerts.clear(HOST_SOURCE, &format!("{kind}.{id}"));
        }
        self.touch();
    }

    /// Never retried (missing program, incompatible protocol, crash loop).
    fn fail(&mut self, i: usize, why: String, now: Now) {
        let s = &mut self.slots[i];
        s.end_child(0);
        log::write(&s.log, "host", &format!("failed: {why}"));
        (s.session, s.restart_at, s.kill_at, s.state, s.last_error) = (None, None, None, State::Failed, Some(why));
        let l = strings::lang();
        let text = (strings::plugin_failed(l, &s.manifest.name), strings::see_plugin(l));
        self.lost(i, now);
        // warn (it doesn't interrupt the user's work), with the glyph that reads as a failure.
        self.host_alert(i, "failed", "Error", text, now);
    }

    /// The plugin went down (or is taken down); restart after the backoff unless it crash-loops.
    /// `wait_ms`: see [`Child::kill`].
    fn crashed(&mut self, i: usize, why: String, now: Now, wait_ms: u32) {
        // Whatever goes wrong while stopping ends in Stopped, never in a restart.
        if self.slots[i].state == State::Stopping {
            return self.stopped(i, wait_ms, now);
        }
        let s = &mut self.slots[i];
        let code = s.end_child(wait_ms);
        let why = match code {
            Some(c) => format!("{why} (exit code {c})"),
            None => why,
        };
        s.session = None;
        if self.hung_out(i, Some(&why), now) {
            return;
        }
        let s = &mut self.slots[i];
        match s.sup.crashed(now.mono) {
            Next::RestartAt(t) => {
                log::write(&s.log, "host", &format!("{why}; restart in {} ms", t - now.mono));
                (s.state, s.restart_at, s.last_error) = (State::Restarting, Some(t), Some(why));
                self.touch();
            }
            Next::Failed => {
                let why = format!("{why}; {} crashes within {} s", s.sup.policy.max_crashes, s.sup.policy.window_ms / 1000);
                self.fail(i, why, now);
            }
        }
    }

    /// A built-in with [`MAX_HUNG_THREADS`] threads still running goes Failed instead of
    /// starting again (`why`: what just took it down); `true` when it did.
    fn hung_out(&mut self, i: usize, why: Option<&str>, now: Now) -> bool {
        let n = self.slots[i].hung_threads();
        if n < MAX_HUNG_THREADS {
            return false;
        }
        let hung = format!("built-in hung: {n} of its threads never ended");
        self.fail(i, why.map_or_else(|| hung.clone(), |w| format!("{w}; {hung}")), now);
        true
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

    /// A notification to plugin `i` once its session is ready; `false` when the write found it
    /// hung (it was taken down).
    fn notify(&mut self, i: usize, method: &str, params: Value, now: Now) -> bool {
        match self.slots[i].session.as_ref().and_then(|ses| ses.notify(method, params)) {
            Some(SessionEvent::Send(line)) => self.send(i, &line, now),
            _ => true,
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
                    let cap = |c: &str| r.capabilities.get(c).and_then(Value::as_bool) == Some(true);
                    (s.hot_reload, s.wants_visibility) = (cap("settingsHotReload"), cap("hostVisibility"));
                    // Never back from Stopping: the slot only goes to Running from Starting.
                    if s.state == State::Starting {
                        s.state = State::Running;
                    }
                    let shown = s.wants_visibility && s.visible;
                    self.clear_host_alerts(i);
                    if shown && !self.notify(i, "host/visibility", json!({"visible": true}), now) {
                        return;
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
                SessionEvent::Failed(f) => return self.fail(i, format!("{f:?}"), now),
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
            "ui/update" if bytes > MAX_VIEW_BYTES + UPDATE_ENVELOPE_BYTES => {
                Err(RpcError::new(Code::PayloadTooLarge, format!("ui/update line of {bytes} bytes (view max {MAX_VIEW_BYTES})")))
            }
            "ui/update" => {
                let json = serde_json::to_vec(&params).unwrap_or_default();
                let mut v = validate::parse_view(&json, Some(&s.manifest.schemes())).map_err(|e| RpcError::new(Code::InvalidParams, e.to_string()))?;
                for w in &v.warnings {
                    log::write(&s.log, "host", &format!("ui/update: {w}"));
                }
                v.view.plugin = id;
                let coalesced = s.limiter.coalesced;
                let offered = s.limiter.offer(v.view, now.mono);
                crate::diag::add(&crate::diag::HOST_VIEWS_COALESCED, s.limiter.coalesced - coalesced);
                if let Some(view) = offered {
                    self.apply_view(i, view, now);
                }
                Ok(Value::Null)
            }
            "alert/raise" => {
                let mutes = s.settings.live_mutes(now.wall);
                let rank = rank_in(&self.order, &id);
                let r = answer_alert(&s.manifest, &params, |spec| self.alerts.raise(&id, rank, spec, &mutes, now.wall));
                self.touch();
                r
            }
            "alert/clear" if !s.manifest.allows("alerts") => Err(denied("alerts")),
            "alert/clear" => {
                let key = params.get("key").and_then(Value::as_str).ok_or_else(|| RpcError::new(Code::InvalidParams, "key missing"))?;
                if self.alerts.clear(&id, key) {
                    self.touch();
                }
                Ok(Value::Null)
            }
            "secrets/get" | "secrets/set" => {
                // Only writes the plugin may do spend the budget (answer_secret refuses the rest).
                if method == "secrets/set" && s.manifest.allows("secrets.write") && !s.secret_writes.try_take(now.mono) {
                    return Err(RpcError::new(Code::RateLimited, format!("more than {SECRET_WRITES_PER_MINUTE} secrets/set per minute")));
                }
                let r = answer_secret(&s.manifest, method, &params, &self.opts.store.secrets(&id))?;
                // Whatever the plugin holds from now on is kept out of its log.
                let value = if method == "secrets/get" { r.get("value") } else { params.get("value") };
                if let Some(v) = value.and_then(Value::as_str) {
                    log::add_secret(&s.log, v);
                }
                Ok(r)
            }
            "settings/set" => {
                let (key, value) = (params.get("key").and_then(Value::as_str).unwrap_or_default(), params.get("value").cloned().unwrap_or_default());
                let r = answer_set_setting(&s.manifest, s.builtin.is_some(), &self.opts.store, key, value);
                // From here on as if shima-settings had saved it: a hot-reloading plugin gets
                // `settings/changed`, any other restarts.
                r.and_then(|v| self.settings_changed(&id, now).map(|()| v).map_err(|e| RpcError::new(Code::Unavailable, e)))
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

    fn apply_view(&mut self, i: usize, mut view: View, now: Now) {
        crate::diag::bump(&crate::diag::HOST_VIEWS_APPLIED);
        self.load_images(i, &mut view);
        let s = &mut self.slots[i];
        let relevance = view.pill.as_ref().map(|p| p.relevance);
        match s.view.apply(view, now.wall) {
            Ok(dirty) => {
                let id = s.manifest.id.clone();
                let before = self.pills.owner().plugin.map(str::to_owned).zip(Some(self.pills.owner().others));
                self.pills.set(&id, relevance, now.wall);
                if self.pills.owner().plugin.map(str::to_owned).zip(Some(self.pills.owner().others)) != before {
                    self.touch();
                }
                self.changes.views.push((id, dirty));
            }
            Err(e) => log::write(&s.log, "host", &format!("ui/update dropped: {e:?}")),
        }
    }

    /// Swap in the `plugin://` files already read and send the new ones to a loader thread: the
    /// UI thread never waits on the disk for them.
    fn load_images(&mut self, i: usize, view: &mut View) {
        let s = &mut self.slots[i];
        let srcs = s.images.apply(view, s.builtin.is_none());
        if srcs.is_empty() {
            return;
        }
        let (dir, key, sink) = (s.dir.clone(), Key { slot: i, run: s.run }, self.sink.clone());
        let spawned = std::thread::Builder::new().name("plugin-images".into()).stack_size(64 * 1024).spawn(move || {
            sink(Event { key, input: Input::Images(images::load_all(&dir, srcs)) });
        });
        if let Err(e) = spawned {
            log::write(&s.log, "host", &format!("plugin:// images not loaded: {e}"));
        }
    }

    /// A loader's files: the view on screen takes those that are ready, under the same `rev`.
    fn images_loaded(&mut self, i: usize, files: images::Loaded) {
        let s = &mut self.slots[i];
        for (src, why) in s.images.loaded(files) {
            log::write(&s.log, "host", &format!("{src}: {why}"));
        }
        let Some(mut view) = s.view.view.clone() else { return };
        s.images.apply(&mut view, false);
        if s.view.view.as_ref() != Some(&view) {
            let dirty = s.view.refresh(view);
            self.changes.views.push((s.manifest.id.clone(), dirty));
        }
    }

    /// Output of a reader, of the process exit wait or of the Job's IOCP.
    pub fn on_event(&mut self, ev: Event, now: Now) {
        let Some(s) = self.slots.get_mut(ev.key.slot) else { return };
        if matches!(ev.input, Input::Spawned) {
            return self.on_spawned(ev.key, now);
        }
        if ev.key.run != s.run {
            return;
        }
        let input = match ev.input {
            Input::Images(files) => return self.images_loaded(ev.key.slot, files),
            input => input,
        };
        let s = &mut self.slots[ev.key.slot];
        // Readers and the exit wait start inside the spawn: their first events can beat it.
        if s.spawning {
            return s.early.push(input);
        }
        if s.child.is_none() {
            return;
        }
        let events = match (input, &mut s.session) {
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
            (Input::Spawned | Input::Images(_), _) => return,
        };
        self.apply(ev.key.slot, events, now);
    }

    fn stopped(&mut self, i: usize, wait_ms: u32, now: Now) {
        let s = &mut self.slots[i];
        let code = s.end_child(wait_ms);
        log::write(&s.log, "host", &format!("stopped (exit code {})", code.map_or("?".into(), |c| c.to_string())));
        (s.session, s.kill_at, s.restart_at, s.state) = (None, None, None, State::Stopped);
        let after = s.after_stop.take();
        self.lost(i, now);
        if let Some((m, trust)) = after {
            self.replace(i, m, trust, now);
        }
    }

    /// Timers: protocol timeouts and pings, held views, restarts, kills after the grace period.
    pub fn on_timer(&mut self, now: Now) {
        for i in 0..self.slots.len() {
            let s = &mut self.slots[i];
            if s.kill_at.is_some_and(|t| now.mono >= t) {
                self.stopped(i, 0, now);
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
        self.slots.iter_mut().flat_map(|s| [s.kill_at, s.restart_at, s.limiter.due_at(now.mono), s.session.as_ref().and_then(Session::next_deadline)]).flatten().min()
    }

    /// Begin stopping every plugin: `shutdown` request, then stdin closed, then the Job killed.
    pub fn shutdown(&mut self, now: Now) {
        for i in 0..self.slots.len() {
            self.slots[i].after_stop = None;
            self.slots[i].demanded = true;
            self.stop(i, now);
        }
    }

    /// The session ends (WM_ENDSESSION): Windows ends the island right after, so every plugin is
    /// stopped now (its Job killed) instead of after the shutdown request's grace.
    pub fn stop_now(&mut self, now: Now) {
        self.shutdown(now);
        for i in 0..self.slots.len() {
            if self.slots[i].child.is_some() {
                self.stopped(i, 0, now);
            }
        }
    }

    /// Begin stopping one plugin (see [`Self::shutdown`]); `false` when no process runs (a
    /// pending restart is cancelled).
    fn stop(&mut self, i: usize, now: Now) -> bool {
        let s = &mut self.slots[i];
        s.restart_at = None;
        if s.state == State::Restarting || s.spawning {
            // A start still on the spawner thread: its process is killed when it lands.
            (s.state, s.spawning) = (State::Stopped, false);
        }
        match s.session.as_mut().map(|ses| ses.shutdown(now.mono)) {
            Some(events) => {
                s.state = State::Stopping;
                self.apply(i, events, now);
                true
            }
            None => false,
        }
    }

    /// Become `m` with `trust` (stopped): new manifest, fresh supervision and settings.
    fn replace(&mut self, i: usize, m: Manifest, trust: Trust, now: Now) {
        let settings = self.opts.store.plugin_settings(&m.id);
        let s = &mut self.slots[i];
        (s.manifest, s.trust, s.settings, s.last_error) = (m, trust, settings, None);
        s.sup = Supervisor::new(self.opts.policy);
        s.svg = s.builtin.is_none().then(|| load_icon(&s.dir)).flatten();
        s.dev_schemes.clear();
        // Failed or waiting for settings no more (it gets a fresh try, or doesn't run at all).
        self.clear_host_alerts(i);
        if self.slots[i].state != State::Stopping {
            self.settle(i, now);
        }
    }

    /// Stop the slot's process if one runs, then become `m` with `trust`. The new trust counts
    /// at once: while the old process stops, nothing (a `settings-changed`, a demand) can start
    /// the plugin under the consent it just lost.
    fn replace_after_stop(&mut self, i: usize, m: Manifest, trust: Trust, now: Now) {
        self.slots[i].trust = trust;
        self.slots[i].after_stop = Some((m, trust));
        if !self.stop(i, now) {
            let (m, trust) = self.slots[i].after_stop.take().expect("set above");
            self.slots[i].state = State::Stopped;
            // A plugin restarting from a crash still holds its alerts and pill: they go now.
            self.lost(i, now);
            self.replace(i, m, trust, now);
        }
    }

    /// `reload <id>` from shima-settings: the plugin's folder, consent or enabled state changed.
    /// It is re-read and stopped, started or restarted to match; a Failed one gets a fresh try.
    /// Dev plugins (`--plugin`) are not managed this way.
    pub fn reload(&mut self, id: &str, now: Now) -> Result<(), String> {
        let found = self.opts.store.find(id);
        let i = self.slots.iter().position(|s| s.manifest.id == id);
        match (i, found) {
            (Some(i), _) if self.slots[i].trust == Trust::Dev => Err(format!("{id} is a dev plugin (--plugin)")),
            (Some(i), _) if self.slots[i].builtin.is_some() => {
                let trust = self.builtin_trust(id);
                log::write(&self.slots[i].log, "host", &format!("reload: {}", trust.as_str()));
                let m = self.slots[i].manifest.clone();
                self.replace_after_stop(i, m, trust, now);
                Ok(())
            }
            (None, None) => Err(format!("{id} is not installed")),
            (None, Some(d)) => {
                let m = d.manifest?;
                let trust = Trust::Installed(self.opts.store.consent().decide(&m, d.folder.as_deref()));
                self.add_slot(&d.dir, None, m, trust, now)
            }
            (Some(i), found) => {
                let (m, trust, why) = match found.map(|d| (d.manifest, d.folder)) {
                    Some((Ok(m), folder)) => {
                        let trust = Trust::Installed(self.opts.store.consent().decide(&m, folder.as_deref()));
                        (m, trust, None)
                    }
                    Some((Err(e), _)) => (self.slots[i].manifest.clone(), Trust::Installed(Consent::Disabled), Some(e)),
                    None => (self.slots[i].manifest.clone(), Trust::Installed(Consent::Disabled), Some("plugin folder removed".into())),
                };
                log::write(&self.slots[i].log, "host", &format!("reload: {}{}", trust.as_str(), why.as_deref().map(|w| format!(" ({w})")).unwrap_or_default()));
                self.replace_after_stop(i, m, trust, now);
                if why.is_some() {
                    self.slots[i].last_error = why;
                }
                Ok(())
            }
        }
    }

    /// `settings-changed <id>` from shima-settings: settings, mutes or secrets changed. Matching
    /// live alerts go, then a running plugin that declared `settingsHotReload` gets
    /// `settings/changed`; any other is restarted (one waiting for its settings, or Failed, too).
    pub fn settings_changed(&mut self, id: &str, now: Now) -> Result<(), String> {
        let i = self.slots.iter().position(|s| s.manifest.id == id).ok_or_else(|| format!("{id} is not loaded"))?;
        let store = self.opts.store.clone();
        let s = &mut self.slots[i];
        s.settings = store.plugin_settings(id);
        for rule in s.settings.live_mutes(now.wall) {
            self.alerts.mute(id, &rule, now.wall);
        }
        let s = &mut self.slots[i];
        for v in store.secrets(id).values(s.manifest.settings.secret_keys()) {
            log::add_secret(&s.log, &v);
        }
        // Stopping: a reload (or the island's shutdown) already decides what runs once the
        // process is gone, and replace() reads these settings then. Restarting it from here
        // would bring back a plugin that was just disabled or revoked.
        if !s.trust.runs() || s.state == State::Stopping {
            return Ok(());
        }
        if s.state == State::Running && s.hot_reload {
            match settings_for(s, &store, now) {
                Ok(settings) => {
                    self.send(i, &p::notification("settings/changed", json!({"settings": settings})), now);
                    return Ok(());
                }
                // Restarting it ends in NeedsSettings with the reason.
                Err(e) => log::write(&s.log, "host", &e),
            }
        }
        let (m, trust) = (s.manifest.clone(), s.trust);
        self.replace_after_stop(i, m, trust, now);
        Ok(())
    }

    /// `island-settings`: the island's own settings (quiet hours, the plugin order, the style)
    /// changed. Returns them for what the window itself applies (the style).
    pub fn island_settings(&mut self) -> IslandSettings {
        let s = self.opts.store.island_settings();
        self.alerts.config = s.queue_config();
        self.reorder();
        s
    }

    /// The approved (or dev) plugins and the enabled built-ins as the island draws them: one tab
    /// each, in the user's order.
    pub fn faces(&self) -> Vec<Face<'_>> {
        let mut shown: Vec<&Slot<_>> = self.slots.iter().filter(|s| s.trust.runs()).collect();
        shown.sort_by_key(|s| self.rank(&s.manifest.id));
        shown
            .into_iter()
            .map(|s| Face {
                id: &s.manifest.id,
                name: &s.manifest.name,
                health: s.health(),
                view: s.view.view.as_ref(),
                received_ms: s.view.received_ms,
                svg: s.svg.clone(),
            })
            .collect()
    }

    /// Who owns the closed pill.
    pub fn owner(&self) -> Owner<'_> {
        self.pills.owner()
    }

    fn running(&self, plugin: &str) -> Option<usize> {
        self.slots.iter().position(|s| s.manifest.id == plugin && s.state == State::Running)
    }

    /// The user clicked a `command`: the plugin gets only its opaque id (`action/invoke`).
    pub fn invoke(&mut self, plugin: &str, id: &str, now: Now) -> Result<(), String> {
        let i = self.running(plugin).ok_or_else(|| format!("{plugin} is not running"))?;
        let events = self.slots[i].session.as_mut().map(|ses| ses.invoke(id, now.mono)).unwrap_or_default();
        self.apply(i, events, now);
        Ok(())
    }

    /// `plugin`'s page is the one on screen (`None`: no page is). Plugins that declared
    /// `hostVisibility` hear about every change, so they can publish less while hidden.
    pub fn set_visible(&mut self, plugin: Option<&str>, now: Now) {
        for i in 0..self.slots.len() {
            let shown = plugin == Some(self.slots[i].manifest.id.as_str());
            let s = &mut self.slots[i];
            if s.visible == shown {
                continue;
            }
            s.visible = shown;
            if s.wants_visibility {
                self.notify(i, "host/visibility", json!({"visible": shown}), now);
            }
        }
    }

    /// The user already let `plugin` open `scheme` (decision Q6), under its current approval.
    pub fn scheme_confirmed(&self, plugin: &str, scheme: &str) -> bool {
        match self.slots.iter().find(|s| s.manifest.id == plugin) {
            Some(s) if s.trust == Trust::Dev => s.dev_schemes.iter().any(|x| x.eq_ignore_ascii_case(scheme)),
            Some(_) => self.opts.store.consent().plugins.get(plugin).is_some_and(|r| self.opts.store.schemes().confirmed(plugin, r, scheme)),
            None => false,
        }
    }

    /// Remember the user's yes in the island's own `schemes.json`, bound to the plugin's current
    /// approval (a revoke or a new approval forgets it). consent.json stays shima-settings' alone.
    pub fn confirm_scheme(&mut self, plugin: &str, scheme: &str) -> Result<(), String> {
        let i = self.slots.iter().position(|s| s.manifest.id == plugin).ok_or_else(|| format!("{plugin} is not loaded"))?;
        if self.slots[i].trust == Trust::Dev {
            self.slots[i].dev_schemes.push(scheme.to_ascii_lowercase());
            return Ok(());
        }
        let consent = self.opts.store.consent();
        let r = consent.plugins.get(plugin).ok_or_else(|| format!("{plugin} has no consent record"))?;
        let mut s = self.opts.store.schemes();
        s.confirm(plugin, r, scheme);
        self.opts.store.save_schemes(&s).map_err(|e| e.to_string())
    }

    /// An action the user clicked could not be carried out (no handler for the link, the
    /// clipboard held by another app): a short host alert says so, about `plugin`.
    pub fn action_failed(&mut self, plugin: &str, title: String, now: Now) {
        let spec = AlertSpec {
            shima: None,
            key: format!("action.{plugin}"),
            severity: Severity::Warn,
            since: None,
            ttl_s: None,
            sticky: None,
            cooldown_s: None,
            icon: Some(IconRef { glyph: "Error".into(), tone: Tone::Warn }),
            title,
            body: None,
            label: None,
            actions: Vec::new(),
        };
        self.alerts.raise(HOST_SOURCE, 0, spec, &[], now.wall);
        self.touch();
    }

    /// May `plugin` do `a` now (a click)? The same validation as its view, with its manifest's
    /// schemes; `copy` also needs `clipboard.write`. The host's own alerts carry no actions.
    pub fn allow(&self, plugin: &str, a: &Action) -> Result<(), String> {
        let s = self.slots.iter().find(|s| s.manifest.id == plugin && s.trust.runs()).ok_or_else(|| format!("{plugin} may not act"))?;
        validate::check_action(a, Some(&s.manifest.schemes())).map_err(|e| e.to_string())?;
        match a {
            Action::Copy { .. } if !s.manifest.allows("clipboard.write") => Err("permission clipboard.write not declared".into()),
            _ => Ok(()),
        }
    }

    pub fn dismiss(&mut self, plugin: &str, key: &str, now: Now) {
        self.alerts.dismiss(plugin, key, now.wall);
        self.touch();
    }

    pub fn snooze(&mut self, plugin: &str, key: &str, until_ms: i64) {
        self.alerts.snooze(plugin, key, until_ms);
        self.touch();
    }

    /// The user muted `key` from the banner: live matches go, and the rule joins the plugin's
    /// `muted` list (its settings), which a hot-reload plugin hears at once. Only a plugin's
    /// alerts offer it: the host and the dev pipe have no settings to keep the rule in.
    pub fn mute(&mut self, plugin: &str, key: &str, f: MuteFor, now: Now) -> Result<(), String> {
        let rule = MuteRule::new(key, f, now.wall);
        self.alerts.mute(plugin, &rule, now.wall);
        self.touch();
        let Some(i) = self.slots.iter().position(|s| s.manifest.id == plugin) else { return Ok(()) };
        let mut settings = self.opts.store.plugin_settings(plugin);
        if !settings.add_mute(rule, now.wall) {
            return Err("the mute list is full".into());
        }
        self.opts.store.save_plugin_settings(plugin, &settings).map_err(|e| e.to_string())?;
        self.slots[i].settings = settings;
        let s = &self.slots[i];
        if s.state == State::Running && s.hot_reload {
            let store = self.opts.store.clone();
            if let Ok(values) = settings_for(s, &store, now) {
                self.notify(i, "settings/changed", json!({"settings": values}), now);
            }
        }
        Ok(())
    }

    pub fn loaded(&self, plugin: &str) -> bool {
        self.slots.iter().any(|s| s.manifest.id == plugin)
    }

    /// The plugin's last applied view (control pipe `view <id>`, a debugging command).
    pub fn view_json(&self, id: &str) -> Option<String> {
        let s = self.slots.iter().find(|s| s.manifest.id == id)?;
        s.view.view.as_ref().and_then(|v| serde_json::to_string(v).ok())
    }

    /// No plugin process left.
    pub fn all_stopped(&self) -> bool {
        self.slots.iter().all(|s| s.child.is_none())
    }

    /// The control pipe's `plugins` answer.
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
                    "consent": s.trust.as_str(),
                    "builtin": s.builtin.is_some(),
                    "rank": self.rank(&s.manifest.id),
                    "state": s.state.as_str(),
                    "pid": s.child.as_ref().and_then(Child::pid),
                    "restarts": s.sup.restarts,
                    "last_backoff_ms": s.sup.last_backoff_ms,
                    "last_error": s.last_error,
                    "view_rev": s.view.view.as_ref().map(|v| v.rev),
                    "hot_reload": s.hot_reload,
                    "visible": s.visible,
                    "alerts": alerts,
                })
            })
            .collect();
        Value::Array(list).to_string()
    }
}

/// `icon.svg` from the plugin folder when it is a small file without markup D2D could be made
/// to work hard on (see [`validate::icon_svg`]); the tab draws a glyph otherwise. Read with a
/// cap, not after a size check: a file growing in between is still cut at the cap.
pub fn load_icon(dir: &Path) -> Option<Arc<[u8]>> {
    let mut b = Vec::new();
    std::fs::File::open(dir.join(ICON_FILE)).ok()?.take(MAX_ICON_BYTES + 1).read_to_end(&mut b).ok()?;
    (b.len() as u64 <= MAX_ICON_BYTES && validate::icon_svg(&b)).then(|| Arc::from(b))
}

/// The settings the plugin gets, or (for its log and `last_error`) the fields still to fill in.
fn settings_for<C>(s: &Slot<C>, store: &Store, now: Now) -> Result<Value, String> {
    store.plugin_config(&s.manifest, &s.settings, now.wall).map_err(|errs| errs.iter().map(|(k, e)| format!("{k}: {e:?}")).collect::<Vec<_>>().join(", "))
}

#[cfg(all(test, not(windows)))]
mod tests;

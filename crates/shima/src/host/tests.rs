//! The host against real child processes (the `std::process` stand-in) running the stdlib-only
//! Python example, with short timers so supervision fits in a test. Events go through the same
//! [`Inbox`] as in the island; a channel stands in for its posted message.

use super::spawn_std::StdBackend;
use super::*;
use std::sync::mpsc::Receiver;

/// A temporary folder removed on drop, whatever the test's outcome.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("shima-host-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `<tmp>/<name>`: hello-py with these args.
fn plugin_dir(tmp: &TempDir, name: &str, args: &[&str], activation: &str) -> PathBuf {
    let dir = tmp.0.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello-py");
    std::fs::copy(example.join("main.py"), dir.join("main.py")).unwrap();
    let args: Vec<&str> = ["main.py"].into_iter().chain(args.iter().copied()).collect();
    let m = json!({"id": name, "name": name, "version": "0.1.0", "shimaApi": 1, "permissions": ["alerts"], "entry": {"command": "python", "args": args}, "activation": activation});
    std::fs::write(dir.join(manifest::FILE_NAME), m.to_string()).unwrap();
    dir
}

struct Rig {
    host: Host<StdBackend>,
    inbox: Inbox,
    /// The island's posted message: one per batch.
    wake: Receiver<()>,
    clock: Clock,
    tmp: TempDir,
}

fn rig(name: &str, opts: Options) -> Rig {
    let tmp = TempDir::new(name);
    let (tx, wake) = mpsc::channel();
    let (inbox, sink) = Inbox::new(move || {
        let _ = tx.send(());
    });
    let host = Host::new(StdBackend, sink, Options { log_dir: tmp.0.join("logs"), ..opts });
    Rig { host, inbox, wake, clock: Clock::default(), tmp }
}

impl Rig {
    fn status(&self) -> Value {
        serde_json::from_str::<Value>(&self.host.status_json()).unwrap()[0].clone()
    }

    /// The island's loop: timers when due, else wait for a wake-up and drain one batch. Runs
    /// until `done(status of the only plugin)` or `max`. `on_turn` sees every turn.
    fn pump_with(&mut self, max: Duration, done: impl Fn(&Value) -> bool, mut on_turn: impl FnMut(&Self, Option<i64>)) -> Value {
        let end = Instant::now() + max;
        let mut more = false;
        loop {
            let now = self.clock.now();
            let due = self.host.next_deadline(now);
            self.host.on_timer(now);
            on_turn(self, due.map(|t| now.mono - t));
            let st = self.status();
            if done(&st) || Instant::now() >= end {
                return st;
            }
            let wait = self.host.next_deadline(now).map_or(50, |t| (t - now.mono).clamp(1, 50));
            if more || self.wake.recv_timeout(Duration::from_millis(wait as u64)).is_ok() {
                more = self.inbox.drain(&mut self.host, &self.clock);
            }
        }
    }

    fn pump(&mut self, max: Duration, done: impl Fn(&Value) -> bool) -> Value {
        self.pump_with(max, done, |_, _| {})
    }
}

fn alive(pid: u64) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn an_on_demand_plugin_runs_once_demanded_applies_its_view_and_alert_then_shuts_down() {
    let mut r = rig("ok", Options::default());
    let dir = plugin_dir(&r.tmp, "ok", &[], "onDemand");
    r.host.add(&dir, r.clock.now()).unwrap();
    let st = r.status();
    assert_eq!((&st["state"], &st["pid"]), (&json!("Stopped"), &Value::Null));
    r.host.demand(r.clock.now());
    let st = r.pump(Duration::from_secs(10), |s| s["state"] == "Running" && s["view_rev"] == 1 && s["alerts"] == json!(["hello-py"]));
    assert_eq!((&st["state"], &st["view_rev"], &st["alerts"]), (&json!("Running"), &json!(1), &json!(["hello-py"])), "{st}");
    let pid = st["pid"].as_u64().unwrap();
    r.host.shutdown(r.clock.now());
    let st = r.pump(Duration::from_secs(10), |s| s["state"] == "Stopped");
    assert_eq!(st["state"], "Stopped");
    assert!(r.host.all_stopped() && !alive(pid));
}

#[test]
fn a_crash_loop_ends_failed_with_the_exit_code() {
    let policy = Policy { backoff_min_ms: 20, ..Policy::default() };
    let mut r = rig("crashy", Options { policy, ..Options::default() });
    let dir = plugin_dir(&r.tmp, "crashy", &["--crash-after", "0"], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    let st = r.pump(Duration::from_secs(20), |s| s["state"] == "Failed");
    assert_eq!(st["state"], "Failed", "{st}");
    assert!(st["last_error"].as_str().unwrap().contains("exit code 3"), "{st}");
}

#[test]
fn a_hung_plugin_is_killed_after_three_missed_pings() {
    let timeouts = Timeouts { ping_idle_ms: 100, ping_ms: 150, ..Timeouts::default() };
    let mut r = rig("hung", Options { timeouts, ..Options::default() });
    let dir = plugin_dir(&r.tmp, "hung", &["--hang-after", "0"], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    let st = r.pump(Duration::from_secs(10), |s| s["state"] == "Running");
    let pid = st["pid"].as_u64().unwrap();
    let st = r.pump(Duration::from_secs(10), |s| s["restarts"] == 1);
    assert_eq!(st["restarts"], 1, "{st}");
    assert!(st["last_error"].as_str().unwrap().starts_with("Hung"), "{st}");
    assert!(!alive(pid));
}

#[test]
fn a_plugin_that_never_reads_stdin_cannot_block_the_host_and_is_restarted_as_hung() {
    let policy = Policy { backoff_min_ms: 20, ..Policy::default() };
    let mut r = rig("flood", Options { policy, ..Options::default() });
    let dir = plugin_dir(&r.tmp, "flood", &["--flood"], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    let pid = r.pump(Duration::from_secs(5), |s| s["pid"].is_u64())["pid"].as_u64().unwrap();
    let (end, mut slowest) = (Instant::now() + Duration::from_secs(10), Duration::ZERO);
    let mut st = Value::Null;
    while Instant::now() < end && st["restarts"] != 1 {
        if r.wake.recv_timeout(Duration::from_millis(50)).is_ok() {
            let t = Instant::now();
            while r.inbox.drain(&mut r.host, &r.clock) {}
            slowest = slowest.max(t.elapsed());
        }
        r.host.on_timer(r.clock.now());
        st = r.status();
    }
    assert!(st["last_error"].as_str().unwrap().starts_with("Hung (stdin"), "{st}");
    assert_eq!(st["restarts"], 1, "{st}");
    // One timed-out write plus a kill that doesn't wait, far from a blocked UI thread.
    assert!(slowest < Duration::from_millis(u64::from(WRITE_TIMEOUT_MS) + 200), "{slowest:?}");
    assert!(!alive(pid));
}

#[test]
fn a_plugin_flooding_notifications_is_throttled_then_restarted_while_timers_keep_running() {
    let budget = Budget { lines_per_sec: 50, bytes_per_sec: 1 << 20, flood_after_ms: 1_000 };
    let policy = Policy { backoff_min_ms: 20, ..Policy::default() };
    let mut r = rig("spam", Options { budget, policy, ..Options::default() });
    let dir = plugin_dir(&r.tmp, "spam", &["--spam"], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    let (mut max_queued, mut max_late) = (0, 0);
    // Restarted after the flood and running again: the restart only happens in `on_timer`.
    let st = r.pump_with(
        Duration::from_secs(15),
        |s| s["restarts"] == 1 && s["state"] == "Running",
        |r, late| {
            max_queued = max_queued.max(r.inbox.queued());
            max_late = max_late.max(late.unwrap_or(0));
        },
    );
    assert_eq!((&st["restarts"], &st["state"]), (&json!(1), &json!("Running")), "{st}");
    assert!(st["last_error"].as_str().unwrap().starts_with("Flooding"), "{st}");
    // Unthrottled, the plugin writes tens of thousands of lines per second.
    assert!(max_queued <= DRAIN_BATCH, "queue peaked at {max_queued}");
    assert!(max_late < 100, "a timer ran {max_late} ms late");
}

#[test]
fn a_view_line_over_the_cap_is_refused_before_parsing_the_view() {
    let mut r = rig("big", Options::default());
    let dir = plugin_dir(&r.tmp, "big", &[], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    let st = r.pump(Duration::from_secs(10), |s| s["view_rev"] == 1);
    let pad = "x".repeat(MAX_VIEW_BYTES + UPDATE_ENVELOPE_BYTES);
    let line = json!({"jsonrpc": "2.0", "method": "ui/update", "params": {"shima": "view/1", "rev": 99, "pad": pad}}).to_string();
    r.host.on_event(Event { key: Key { slot: 0, run: 1 }, input: Input::Stdout(Incoming::Frame(Frame::Line(line.into_bytes()))) }, r.clock.now());
    assert_eq!(r.status()["view_rev"], st["view_rev"]);
    let log = std::fs::read_to_string(r.tmp.0.join("logs").join("big.log")).unwrap();
    assert!(log.contains("ui/update rejected: ui/update line of"), "{log}");
}

#[test]
fn a_job_memory_limit_restarts_the_plugin() {
    let mut r = rig("hungry", Options::default());
    let dir = plugin_dir(&r.tmp, "hungry", &[], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    r.pump(Duration::from_secs(10), |s| s["state"] == "Running");
    r.host.on_event(Event { key: Key { slot: 0, run: 1 }, input: Input::MemoryLimit }, r.clock.now());
    let st = r.status();
    assert_eq!((&st["state"], &st["restarts"]), (&json!("Restarting"), &json!(1)), "{st}");
    assert!(st["last_error"].as_str().unwrap().starts_with("memory limit of 256 MB"), "{st}");
}

#[test]
fn an_exe_entry_must_resolve_inside_the_plugin_folder() {
    let tmp = TempDir::new("escape");
    let (dir, outside) = (tmp.0.join("plugin"), tmp.0.join("outside"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("x"), "").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("bin")).unwrap();
    let m = manifest::parse(br#"{"id": "esc", "name": "esc", "version": "0.1.0", "shimaApi": 1, "entry": "bin/x.exe"}"#, "0.1.0").unwrap();
    let err = resolve_program(&m, &dir).unwrap_err();
    assert!(err.contains("resolves outside the plugin folder"), "{err}");
}

#[test]
fn python_resolution_skips_the_store_alias_folder() {
    let tmp = TempDir::new("path");
    let (store, real) = (tmp.0.join("WindowsApps"), tmp.0.join("py"));
    for d in [&store, &real] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join(format!("python{}", std::env::consts::EXE_SUFFIX)), "").unwrap();
    }
    let path = std::env::join_paths([&store, &real]).unwrap();
    let store_spelled_otherwise = PathBuf::from(format!("{}{}", store.display().to_string().to_uppercase(), std::path::MAIN_SEPARATOR));
    assert_eq!(find_on_path(&["python"], &path, Some(&store_spelled_otherwise)), Some(real.join(format!("python{}", std::env::consts::EXE_SUFFIX))));
    assert_eq!(find_on_path(&["python"], &path, None), Some(store.join(format!("python{}", std::env::consts::EXE_SUFFIX))));
}

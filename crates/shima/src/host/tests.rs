//! The host against real child processes (the `std::process` stand-in) running the stdlib-only
//! Python example, with short timers so supervision fits in a test. Events go through the same
//! [`Inbox`] as in the island; a channel stands in for its posted message.

use super::spawn_std::StdBackend;
use super::*;
use shima_core::manifest;
use shima_store::testing::TempStore;
use std::sync::mpsc::Receiver;

/// `<tmp>/<name>`: hello-py with these args.
fn plugin_dir(tmp: &TempStore, name: &str, args: &[&str], activation: &str) -> PathBuf {
    let dir = tmp.root.join(name);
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
    tmp: TempStore,
    sink: Sink,
}

fn rig(name: &str, opts: Options) -> Rig {
    rig_with(name, opts, StdBackend::default())
}

fn rig_with(name: &str, opts: Options, backend: StdBackend) -> Rig {
    let tmp = TempStore::new(&format!("host-{name}"));
    let (tx, wake) = mpsc::channel();
    let (inbox, sink) = Inbox::new(move || {
        let _ = tx.send(());
    });
    let host = Host::new(backend, sink.clone(), Options { store: tmp.store.clone(), ..opts });
    Rig { host, inbox, wake, clock: Clock::default(), tmp, sink }
}

impl Rig {
    fn status(&self) -> Value {
        serde_json::from_str::<Value>(&self.host.status_json()).unwrap()[0].clone()
    }

    fn store(&self) -> Store {
        self.tmp.store.clone()
    }

    fn view(&self, id: &str) -> String {
        self.host.view_json(id).unwrap_or_default()
    }

    fn log(&self, id: &str) -> String {
        std::fs::read_to_string(self.store().logs_dir().join(format!("{id}.log"))).unwrap_or_default()
    }

    /// Live alerts as `source/key`.
    fn alerts(&self) -> Vec<String> {
        self.host.alerts.live().iter().map(|l| format!("{}/{}", l.plugin, l.spec.key)).collect()
    }

    /// Pump until the view of `id` contains every needle (10 s at most); returns the view.
    fn pump_until_view(&mut self, id: &str, needles: &[&str]) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && !needles.iter().all(|n| self.view(id).contains(n)) {
            self.pump(Duration::from_millis(50), |_| false);
        }
        self.view(id)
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

    fn status_of(&self, id: &str) -> Value {
        let all: Value = serde_json::from_str(&self.host.status_json()).unwrap();
        all.as_array().unwrap().iter().find(|p| p["id"] == id).cloned().unwrap_or_default()
    }

    /// Pump until `done` (several plugins), `max` at most.
    fn pump_until(&mut self, max: Duration, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + max;
        while Instant::now() < end && !done(self) {
            self.pump(Duration::from_millis(50), |_| false);
        }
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
    assert!(r.alerts().is_empty(), "a stopped plugin's alerts are stale: {:?}", r.alerts());
}

#[test]
fn the_session_ending_stops_every_plugin_at_once() {
    let mut r = rig("end", Options::default());
    let dir = plugin_dir(&r.tmp, "end", &[], "onDemand");
    r.host.add(&dir, r.clock.now()).unwrap();
    r.host.demand(r.clock.now());
    let pid = r.pump(Duration::from_secs(10), |s| s["state"] == "Running")["pid"].as_u64().unwrap();
    r.host.stop_now(r.clock.now());
    assert!(r.host.all_stopped(), "no process left without waiting for the shutdown grace");
    assert_eq!(r.status()["state"], "Stopped");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!alive(pid));
}

#[test]
fn a_spawn_held_by_the_antivirus_never_blocks_the_ui_thread() {
    let held = Duration::from_millis(1500);
    let mut r = rig_with("held", Options::default(), StdBackend { delay: held });
    let dir = plugin_dir(&r.tmp, "held", &[], "startup");
    let t = Instant::now();
    r.host.add(&dir, r.clock.now()).unwrap();
    assert!(t.elapsed() < Duration::from_millis(200), "add returned after {:?}", t.elapsed());
    assert_eq!((&r.status()["state"], &r.status()["pid"]), (&json!("Starting"), &Value::Null));
    let (mut last, mut worst) = (Instant::now(), Duration::ZERO);
    let st = r.pump_with(
        Duration::from_secs(10),
        |s| s["state"] == "Running",
        |_, _| {
            worst = worst.max(last.elapsed());
            last = Instant::now();
        },
    );
    assert_eq!((&st["state"], &st["restarts"]), (&json!("Running"), &json!(0)), "{st}");
    assert!(t.elapsed() >= held && worst < Duration::from_millis(300), "a loop turn took {worst:?}");
}

#[test]
fn the_page_on_screen_reaches_a_plugin_that_asked_and_a_command_carries_only_its_id() {
    let mut r = rig("vis", Options::default());
    let dir = plugin_dir(&r.tmp, "vis", &[], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    r.pump(Duration::from_secs(10), |s| s["state"] == "Running");
    r.host.set_visible(Some("vis"), r.clock.now());
    r.host.invoke("vis", "reset", r.clock.now()).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !r.log("vis").contains("invoked reset") {
        r.pump(Duration::from_millis(50), |_| false);
    }
    let log = r.log("vis");
    assert!(log.contains("visible True") && log.contains("invoked reset"), "{log}");
    assert!(r.host.invoke("nope", "reset", r.clock.now()).is_err());
}

#[test]
fn a_command_action_of_an_alert_reaches_the_plugin_that_raised_it() {
    let mut r = rig("alertcmd", Options::default());
    let dir = plugin_dir(&r.tmp, "alertcmd", &[], "startup");
    r.host.add(&dir, r.clock.now()).unwrap();
    r.pump_until(Duration::from_secs(10), |r| !r.alerts().is_empty());
    let live = r.host.alerts.live().first().expect("hello-py raised its alert").clone();
    let Some(Action::Command { id }) = live.spec.actions.first().map(|a| a.action.clone()) else { panic!("{:?}", live.spec.actions) };
    r.host.invoke(&live.plugin, &id, r.clock.now()).unwrap();
    r.pump_until(Duration::from_secs(5), |r| r.log("alertcmd").contains("invoked reset"));
    assert!(r.log("alertcmd").contains("invoked reset"), "{}", r.log("alertcmd"));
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
    assert_eq!(r.alerts(), [format!("{HOST_SOURCE}/failed.crashy")], "one host alert says so");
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
    let log = std::fs::read_to_string(r.store().logs_dir().join("big.log")).unwrap();
    assert!(log.contains("ui/update rejected: ui/update line of"), "{log}");
}

#[test]
fn a_restarting_plugin_keeps_its_alerts_and_pill_until_it_is_revoked() {
    let mut r = rig("hungry", Options::default());
    let store = r.store();
    let m = install(&store, "hp", &[]);
    approve(&store, &m);
    r.host.discover(r.clock.now());
    r.pump(Duration::from_secs(10), |s| s["state"] == "Running" && s["alerts"] == json!(["hello-py"]));
    r.host.on_event(Event { key: Key { slot: 0, run: 1 }, input: Input::MemoryLimit }, r.clock.now());
    let st = r.status();
    assert_eq!((&st["state"], &st["restarts"]), (&json!("Restarting"), &json!(1)), "{st}");
    assert!(st["last_error"].as_str().unwrap().starts_with("memory limit of 256 MB"), "{st}");
    assert_eq!((&st["alerts"], r.host.owner().plugin), (&json!(["hello-py"]), Some("hp")), "one crash must not drop them");
    revoke(&store, "hp");
    r.host.reload("hp", r.clock.now()).unwrap();
    assert_eq!((r.alerts(), r.host.owner().plugin), (vec![], None), "revoked while it waited to restart");
}

/// hello-py installed in the rig's store as `id` (its example manifest: a `greeting` setting and
/// a `token` secret), plus `extra` permissions.
fn install(store: &Store, id: &str, extra: &[&str]) -> Manifest {
    let dir = store.plugins_dir().join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello-py");
    std::fs::copy(example.join("main.py"), dir.join("main.py")).unwrap();
    let mut m: Value = serde_json::from_slice(&std::fs::read(example.join(manifest::FILE_NAME)).unwrap()).unwrap();
    m["id"] = json!(id);
    m["permissions"].as_array_mut().unwrap().extend(extra.iter().map(|p| json!(p)));
    std::fs::write(dir.join(manifest::FILE_NAME), m.to_string()).unwrap();
    load_manifest(&dir).unwrap()
}

fn approve(store: &Store, m: &Manifest) {
    let folder = store.find(&m.id).and_then(|d| d.folder).unwrap();
    let mut c = store.consent();
    c.approve(m, &folder, 0);
    store.save_consent(&c).unwrap();
}

fn revoke(store: &Store, id: &str) {
    let mut c = store.consent();
    c.revoke(id);
    store.save_consent(&c).unwrap();
}

#[test]
fn an_installed_plugin_runs_only_once_approved_and_a_revoke_takes_it_back() {
    let mut r = rig("consent", Options::default());
    let store = r.store();
    let m = install(&store, "hp", &[]);
    assert!(r.host.discover(r.clock.now()).is_empty());
    let st = r.status();
    assert_eq!((&st["state"], &st["consent"], &st["pid"]), (&json!("Pending"), &json!("pending"), &Value::Null));
    approve(&store, &m);
    r.host.reload("hp", r.clock.now()).unwrap();
    let pid = r.pump(Duration::from_secs(10), |s| s["state"] == "Running")["pid"].as_u64().unwrap();
    revoke(&store, "hp");
    r.host.reload("hp", r.clock.now()).unwrap();
    let st = r.pump(Duration::from_secs(10), |s| s["state"] == "Pending");
    assert_eq!((&st["state"], &st["pid"]), (&json!("Pending"), &Value::Null), "{st}");
    assert!(!alive(pid));
}

#[test]
fn a_settings_change_while_a_revoked_plugin_stops_does_not_bring_it_back() {
    let mut r = rig("revoke-race", Options::default());
    let store = r.store();
    let m = install(&store, "hp", &[]);
    approve(&store, &m);
    r.host.discover(r.clock.now());
    let pid = r.pump(Duration::from_secs(10), |s| s["state"] == "Running")["pid"].as_u64().unwrap();
    revoke(&store, "hp");
    r.host.reload("hp", r.clock.now()).unwrap();
    // Before the old process is gone (the plugin itself can send this over the control pipe).
    r.host.settings_changed("hp", r.clock.now()).unwrap();
    r.pump(Duration::from_secs(10), |s| s["state"] == "Pending" && !alive(pid));
    // Long enough for the old bug to show: the process came back as soon as the old one exited.
    let st = r.pump(Duration::from_millis(500), |_| false);
    assert_eq!((&st["state"], &st["consent"], &st["pid"]), (&json!("Pending"), &json!("pending"), &Value::Null), "{st}");
}

#[test]
fn secret_writes_are_rate_limited_per_plugin() {
    let mut r = rig("secret-rate", Options::default());
    let store = r.store();
    install(&store, "hp", &["secrets.write"]);
    r.host.discover(r.clock.now());
    let now = r.clock.now();
    let set = |h: &mut Host<StdBackend>| h.call(0, "secrets/set", json!({"key": "token", "value": "v-1234"}), 0, now).map_err(|e| e.code);
    for _ in 0..shima_core::rate::SECRET_WRITES_PER_MINUTE {
        assert_eq!(set(&mut r.host), Ok(json!({})));
    }
    assert_eq!(set(&mut r.host), Err(Code::RateLimited as i64));
}

#[test]
fn a_plugin_missing_a_required_secret_waits_without_restarts_and_starts_once_it_is_set() {
    let mut r = rig("needs", Options::default());
    let store = r.store();
    let dir = store.plugins_dir().join("hp");
    install(&store, "hp", &[]);
    let mut doc: Value = serde_json::from_slice(&std::fs::read(dir.join(manifest::FILE_NAME)).unwrap()).unwrap();
    doc["settings"]["required"] = json!(["token"]);
    std::fs::write(dir.join(manifest::FILE_NAME), doc.to_string()).unwrap();
    approve(&store, &load_manifest(&dir).unwrap());
    r.host.discover(r.clock.now());
    let st = r.pump(Duration::from_millis(500), |_| false);
    assert_eq!((&st["state"], &st["pid"], &st["restarts"], &st["last_error"]), (&json!("NeedsSettings"), &Value::Null, &json!(0), &json!("token: Required")), "{st}");
    assert_eq!(r.host.next_deadline(r.clock.now()), None, "no backoff timer");
    assert_eq!(r.alerts(), [format!("{HOST_SOURCE}/settings.hp")]);
    store.secrets("hp").set("token", Some("tok-12345")).unwrap();
    r.host.settings_changed("hp", r.clock.now()).unwrap();
    let st = r.pump(Duration::from_secs(10), |s| s["state"] == "Running");
    assert_eq!((&st["state"], &st["restarts"]), (&json!("Running"), &json!(0)), "{st}");
    assert!(!r.alerts().iter().any(|a| a.starts_with(HOST_SOURCE)), "running again: {:?}", r.alerts());
}

#[test]
fn settings_and_the_secret_reach_the_plugin_and_a_change_is_hot_reloaded() {
    let mut r = rig("settings", Options::default());
    let store = r.store();
    let m = install(&store, "hp", &[]);
    approve(&store, &m);
    store.secrets("hp").set("token", Some("tok-12345")).unwrap();
    let mut s = store.plugin_settings("hp");
    s.values.insert("greeting".into(), json!("Buenas"));
    store.save_plugin_settings("hp", &s).unwrap();
    r.host.discover(r.clock.now());
    let v = r.pump_until_view("hp", &["Buenas · ", "\"v\":\"sí\""]);
    assert!(v.contains("Buenas · ") && v.contains("\"v\":\"sí\""), "{v}");
    assert!(!v.contains("tok-12345"));
    let pid = r.status()["pid"].clone();
    s.values.insert("greeting".into(), json!("Otra"));
    store.save_plugin_settings("hp", &s).unwrap();
    r.host.settings_changed("hp", r.clock.now()).unwrap();
    let v = r.pump_until_view("hp", &["Otra · "]);
    assert!(v.contains("Otra · "), "{v}");
    let st = r.status();
    assert_eq!((&st["pid"], &st["restarts"], &st["hot_reload"]), (&pid, &json!(0), &json!(true)), "hot reload, no restart: {st}");
}

#[test]
fn secrets_are_answered_only_for_declared_keys_with_the_permission() {
    let store = crate::check::MemorySecrets::default();
    let manifest = |perms: Value| {
        let m = json!({"id": "s", "name": "s", "version": "0.1.0", "shimaApi": 1, "entry": "s.exe", "permissions": perms,
            "settings": {"type": "object", "properties": {"token": {"type": "string", "writeOnly": true}}}});
        manifest::parse(m.to_string().as_bytes(), "0.1.0").unwrap()
    };
    let (read, write) = (manifest(json!(["secrets"])), manifest(json!(["secrets", "secrets.write"])));
    let code = |r: Result<Value, RpcError>| r.map_err(|e| (e.code, e.data)).map(|_| ());
    assert_eq!(answer_secret(&read, "secrets/get", &json!({"key": "token"}), &store), Ok(json!({"value": null})));
    assert_eq!(code(answer_secret(&read, "secrets/get", &json!({"key": "other"}), &store)), Err((Code::PermissionDenied as i64, Some(json!({"key": "other"})))));
    assert_eq!(
        code(answer_secret(&read, "secrets/set", &json!({"key": "token", "value": "x"}), &store)),
        Err((Code::PermissionDenied as i64, Some(json!({"permission": "secrets.write"}))))
    );
    let big = "x".repeat(MAX_SECRET_BYTES + 1);
    assert_eq!(code(answer_secret(&write, "secrets/set", &json!({"key": "token", "value": big}), &store)).unwrap_err().0, Code::PayloadTooLarge as i64);
    assert_eq!(answer_secret(&write, "secrets/set", &json!({"key": "token", "value": "v1"}), &store), Ok(json!({})));
    assert_eq!(answer_secret(&read, "secrets/get", &json!({"key": "token"}), &store), Ok(json!({"value": "v1"})));
}

#[test]
fn the_users_mutes_and_quiet_hours_reach_the_alert_queue() {
    let mut r = rig("mutes", Options::default());
    let store = r.store();
    let m = install(&store, "hp", &[]);
    approve(&store, &m);
    let mut s = store.plugin_settings("hp");
    s.muted.push(shima_core::alerts::MuteRule { pattern: "hello-*".into(), until_ms: None });
    store.save_plugin_settings("hp", &s).unwrap();
    let quiet = shima_core::settings::QuietSpan { start: "22:00".into(), end: "07:00".into() };
    store.save_island_settings(&shima_core::settings::IslandSettings { quiet_hours: Some(quiet), crit_bypasses_quiet: false, ..Default::default() }).unwrap();
    // The island reads its settings when the host is created.
    r.host = Host::new(StdBackend::default(), r.sink.clone(), Options { store, ..Options::default() });
    assert_eq!((r.host.alerts.config.quiet.map(|q| q.start_min), r.host.alerts.config.crit_bypasses_quiet), (Some(22 * 60), false));
    r.host.discover(r.clock.now());
    // hello-py raises its `hello-py` alert right after its first view: the prefix mute drops it.
    let st = r.pump(Duration::from_secs(10), |s| s["view_rev"].as_u64() >= Some(2));
    assert_eq!((&st["state"], &st["alerts"]), (&json!("Running"), &json!([])), "{st}");
}

fn builtin(id: &str, run: Run) -> Builtin {
    let m = json!({"id": id, "name": id, "shimaApi": 1, "entry": "builtin"});
    Builtin { manifest: manifest::parse_builtin(m.to_string().as_bytes(), "0.1.0").unwrap(), run }
}

#[test]
fn a_built_in_runs_in_process_like_any_plugin_and_a_panicking_one_ends_failed() {
    struct Boom;
    impl shima_plugin::Plugin for Boom {
        fn start(&mut self, _: &mut shima_plugin::Host, _: &shima_plugin::InitializeParams) -> Option<Duration> {
            panic!("boom")
        }
        fn tick(&mut self, _: &mut shima_plugin::Host) -> Option<Duration> {
            None
        }
    }
    fn boom(link: shima_plugin::Link) -> i32 {
        shima_plugin::serve("boom", "0.1.0", Boom, link)
    }
    let policy = Policy { backoff_min_ms: 20, ..Policy::default() };
    let clock = crate::builtin::all().into_iter().find(|b| b.manifest.id == "clock").unwrap();
    let mut r = rig("builtin", Options { policy, builtins: vec![clock, builtin("boom", boom)], ..Options::default() });
    r.host.discover(r.clock.now());
    r.pump_until(Duration::from_secs(20), |r| r.status_of("clock")["view_rev"] == 1 && r.status_of("boom")["state"] == "Failed");
    let (c, b) = (r.status_of("clock"), r.status_of("boom"));
    assert_eq!((&c["state"], &c["consent"], &c["builtin"], &c["pid"]), (&json!("Running"), &json!("builtin"), &json!(true), &Value::Null), "{c}");
    assert_eq!(r.host.owner().plugin, Some("clock"), "relevance 0 owns the pill while nobody else claims it");
    assert_eq!((&b["state"], &b["restarts"]), (&json!("Failed"), &json!(4)), "{b}");
    assert!(b["last_error"].as_str().unwrap().contains("exit code 101") && r.log("boom").contains("panicked: boom"), "{b}");
    let mut s = r.store().island_settings();
    s.disabled_builtins.push("clock".into());
    r.store().save_island_settings(&s).unwrap();
    r.host.reload("clock", r.clock.now()).unwrap();
    r.pump_until(Duration::from_secs(5), |r| r.status_of("clock")["state"] == "Disabled");
    assert_eq!((&r.status_of("clock")["state"], r.host.owner().plugin), (&json!("Disabled"), None), "turned off: the empty pill");
}

#[test]
fn a_built_in_stores_its_own_setting_like_shima_settings_and_gets_it_back_live() {
    use shima_core::view::{Kind, Node, Page, Text, View};
    /// Turns its `on` setting on at start (a user's in-context opt-in) and shows what it gets.
    struct OptIn;
    impl shima_plugin::Plugin for OptIn {
        fn start(&mut self, host: &mut shima_plugin::Host, init: &shima_plugin::InitializeParams) -> Option<Duration> {
            assert_eq!(init.settings["on"], json!(false));
            host.set_setting("on", json!(true)).unwrap();
            assert!(host.set_setting("on", json!("yes")).is_err(), "a value the schema refuses");
            None
        }
        fn tick(&mut self, _: &mut shima_plugin::Host) -> Option<Duration> {
            None
        }
        fn hot_reload(&self) -> bool {
            true
        }
        fn settings_changed(&mut self, host: &mut shima_plugin::Host, s: &Value) {
            let text = Text {
                text: format!("on={}", s["on"]),
                style: Default::default(),
                tone: Default::default(),
                weight: Default::default(),
                max_lines: 1,
                align: Default::default(),
                max_chars: None,
            };
            let page = Page { id: "p".into(), title: "p".into(), icon: None, attention: false, body: vec![Node { id: None, kind: Kind::Text(text) }] };
            host.update(View { shima: String::new(), plugin: String::new(), rev: 0, locale: None, stale_after_s: None, pill: None, pages: vec![page] });
        }
    }
    fn opt_in(link: shima_plugin::Link) -> i32 {
        shima_plugin::serve("opt", "0.1.0", OptIn, link)
    }
    let m = json!({"id": "opt", "name": "opt", "shimaApi": 1, "entry": "builtin", "settings": {"type": "object", "properties": {"on": {"type": "boolean", "default": false}}}});
    let b = Builtin { manifest: manifest::parse_builtin(m.to_string().as_bytes(), "0.1.0").unwrap(), run: opt_in };
    let mut r = rig("opt-in", Options { builtins: vec![b.clone()], ..Options::default() });
    r.host.discover(r.clock.now());
    let v = r.pump_until_view("opt", &["on=true"]);
    assert!(v.contains("on=true"), "{v}");
    assert_eq!(r.store().plugin_settings("opt").values["on"], json!(true), "saved where shima-settings saves it");
    assert_eq!(r.status()["restarts"], json!(0), "applied live");
    // Not for an installed plugin: it would bypass the user's own choices.
    let err = answer_set_setting(&b.manifest, false, &r.store(), "on", json!(true)).unwrap_err();
    assert_eq!(err.code, Code::PermissionDenied as i64);
    assert_eq!(answer_set_setting(&b.manifest, true, &r.store(), "other", json!(1)).unwrap_err().code, Code::InvalidParams as i64);
}

#[test]
fn a_built_in_that_stops_answering_pings_ends_failed_once_two_of_its_threads_are_left_hung() {
    static RELEASE: AtomicBool = AtomicBool::new(false);
    struct Stuck;
    impl shima_plugin::Plugin for Stuck {
        fn start(&mut self, _: &mut shima_plugin::Host, _: &shima_plugin::InitializeParams) -> Option<Duration> {
            Some(Duration::ZERO)
        }
        fn tick(&mut self, _: &mut shima_plugin::Host) -> Option<Duration> {
            while !RELEASE.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        }
    }
    fn stuck(link: shima_plugin::Link) -> i32 {
        shima_plugin::serve("stuck", "0.1.0", Stuck, link)
    }
    let timeouts = Timeouts { ping_idle_ms: 100, ping_ms: 150, ..Timeouts::default() };
    let policy = Policy { backoff_min_ms: 20, ..Policy::default() };
    let mut r = rig("stuck", Options { timeouts, policy, builtins: vec![builtin("stuck", stuck)], ..Options::default() });
    r.host.discover(r.clock.now());
    let st = r.pump(Duration::from_secs(20), |s| s["state"] == "Failed");
    assert_eq!((&st["state"], &st["restarts"]), (&json!("Failed"), &json!(1)), "{st}");
    assert!(st["last_error"].as_str().unwrap().ends_with("built-in hung: 2 of its threads never ended"), "{st}");
    RELEASE.store(true, Ordering::Release);
}

#[test]
fn the_users_order_ranks_alerts_and_pill_ties_live_and_a_rescan_finds_added_and_removed_plugins() {
    let mut r = rig("order", Options::default());
    let store = r.store();
    for id in ["a", "b"] {
        let m = install(&store, id, &[]);
        approve(&store, &m);
    }
    r.host.discover(r.clock.now());
    r.pump_until(Duration::from_secs(10), |r| ["a", "b"].iter().all(|id| r.status_of(id)["view_rev"].as_u64() >= Some(1)));
    let now = r.clock.now();
    for slot in [0, 1] {
        r.host.call(slot, "alert/raise", json!({"key": "k", "severity": "warn", "title": "t"}), 0, now).unwrap();
    }
    let banner = |r: &mut Rig| r.host.alerts.banner(now.wall, 12 * 60, shima_core::alerts::Presence::Free).map(|(l, _)| l.plugin.clone());
    assert_eq!((banner(&mut r).as_deref(), r.host.owner().plugin), (Some("a"), Some("a")), "installed order first");
    let mut s = store.island_settings();
    assert!(s.move_plugin("b", true, &["a", "b"], &[]));
    store.save_island_settings(&s).unwrap();
    r.host.island_settings();
    assert_eq!((banner(&mut r).as_deref(), r.host.owner().plugin), (Some("b"), Some("b")), "moved up, no restart");
    install(&store, "c", &[]);
    std::fs::remove_dir_all(store.plugins_dir().join("a")).unwrap();
    r.host.rescan(r.clock.now()).unwrap();
    r.pump_until(Duration::from_secs(10), |r| r.status_of("a")["state"] == "Disabled");
    assert_eq!((&r.status_of("c")["state"], &r.status_of("a")["state"]), (&json!("Pending"), &json!("Disabled")));
}

#[test]
fn a_plugin_found_after_start_ranks_like_the_settings_window_shows_it() {
    let mut r = rig("order-late", Options::default());
    let store = r.store();
    install(&store, "hello", &[]);
    r.host.discover(r.clock.now());
    install(&store, "alpha", &[]);
    r.host.rescan(r.clock.now()).unwrap();
    assert_eq!((r.host.rank("alpha"), r.host.rank("hello")), (1, 2), "sorted by id like Store::discover, not appended");
}

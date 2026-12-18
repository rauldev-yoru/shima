//! Example plugin on the `shima-plugin` SDK: a pill + page with a counter that changes every 2 s,
//! and one alert raised at start and cleared three ticks later.
//!
//! `hello [--crash-after <s>] [--hang-after <s>]` exercises the host's supervision: exit with
//! code 3, or stop answering (the host's pings then time out), at the first tick (or at start,
//! for 0) at least that many seconds after start.

use shima_plugin::view::*;
use shima_plugin::{Host, InitializeParams, Plugin};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_secs(2);

struct Hello {
    count: u64,
    started: Instant,
    crash_after: Option<Duration>,
    hang_after: Option<Duration>,
    alert_raised: bool,
}

fn text(s: String) -> Node {
    let t = Text { text: s, style: TextStyle::Body, tone: Tone::Neutral, weight: Weight::Regular, max_lines: 1, align: Align::Start, max_chars: None };
    Node { id: None, kind: Kind::Text(t) }
}

impl Hello {
    fn publish(&self, host: &mut Host) {
        let kv = Kv { items: vec![KvItem { k: "Contador".into(), v: self.count.to_string(), tone: Tone::Neutral, accessory: None }] };
        let pill = Pill { relevance: 10, leading: None, center: Some(text(format!("Hola · {}", self.count))), trailing: None, minimal: None, action: None };
        let page = Page { id: "main".into(), title: "Hello".into(), icon: None, attention: false, body: vec![Node { id: Some("count".into()), kind: Kind::Kv(kv) }] };
        // `shima` and `rev` are filled by the SDK; `plugin` comes from the transport.
        host.update(View { shima: String::new(), plugin: String::new(), rev: 0, locale: None, stale_after_s: None, pill: Some(pill), pages: vec![page] });
    }

    /// The supervision flags: exit, or block this thread so nothing answers the host any more.
    fn misbehave(&self) {
        let up = self.started.elapsed();
        if self.crash_after.is_some_and(|d| up >= d) {
            eprintln!("hello: crashing on purpose (--crash-after)");
            std::process::exit(3);
        }
        if self.hang_after.is_some_and(|d| up >= d) {
            eprintln!("hello: hanging on purpose (--hang-after)");
            loop {
                std::thread::park();
            }
        }
    }
}

impl Plugin for Hello {
    fn start(&mut self, host: &mut Host, init: &InitializeParams) -> Option<Duration> {
        host.log("info", &format!("started by {} {} (locale {})", init.host.name, init.host.version, init.locale));
        self.misbehave();
        let alert = AlertSpec {
            shima: None,
            key: "hello".into(),
            severity: Severity::Warn,
            since: None,
            ttl_s: Some(6),
            sticky: None,
            cooldown_s: None,
            icon: None,
            title: "Hola desde el plugin hello".into(),
            body: None,
            label: None,
            actions: Vec::new(),
        };
        match host.raise(&alert) {
            Ok(accepted) => self.alert_raised = accepted,
            Err(e) => host.log("warn", &format!("alert/raise failed: {}", e.message)),
        }
        self.publish(host);
        Some(TICK)
    }

    fn tick(&mut self, host: &mut Host) -> Option<Duration> {
        self.misbehave();
        self.count += 1;
        if self.alert_raised && self.count == 3 {
            host.clear("hello");
            self.alert_raised = false;
        }
        self.publish(host);
        Some(TICK)
    }
}

fn secs(args: &[String], flag: &str) -> Option<Duration> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1)?.parse::<f64>().ok().map(Duration::from_secs_f64)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let hello = Hello { count: 0, started: Instant::now(), crash_after: secs(&args, "--crash-after"), hang_after: secs(&args, "--hang-after"), alert_raised: false };
    std::process::exit(shima_plugin::run(env!("CARGO_BIN_NAME"), env!("CARGO_PKG_VERSION"), hello));
}

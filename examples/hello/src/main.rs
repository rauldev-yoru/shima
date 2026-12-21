//! Example plugin on the `shima-plugin` SDK: a pill with the `greeting` setting (applied live:
//! `settingsHotReload`) and a page with a counter that moves every 2 s while the page is on screen
//! (`hostVisibility`: hidden, it doesn't tick at all), whether the `token` secret is set (never its
//! value) and three buttons: a `command` that resets the counter, an `open_uri` of its declared
//! `shima-demo` scheme and a `copy`. One alert is raised at start and cleared at the 3rd tick.
//!
//! `hello [--crash-after <s>] [--hang-after <s>]` exercises the host's supervision: exit with
//! code 3, or stop answering (the host's pings then time out), at the first tick (or at start,
//! for 0) at least that many seconds after start.

use shima_plugin::view::*;
use shima_plugin::{Host, InitializeParams, Plugin, Value};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_secs(2);
/// The opaque id of the "Reiniciar" button's `command`.
const RESET: &str = "hello.reset";

struct Hello {
    count: u64,
    started: Instant,
    crash_after: Option<Duration>,
    hang_after: Option<Duration>,
    alert_raised: bool,
    greeting: String,
    has_token: bool,
}

fn text(s: String) -> Node {
    let t = Text { text: s, style: TextStyle::Body, tone: Tone::Neutral, weight: Weight::Regular, max_lines: 1, align: Align::Start, max_chars: None };
    Node { id: None, kind: Kind::Text(t) }
}

impl Hello {
    fn publish(&self, host: &mut Host) {
        let item = |k: &str, v: String| KvItem { k: k.into(), v, tone: Tone::Neutral, accessory: None };
        let token = if self.has_token { "sí" } else { "no" };
        let kv = Kv { items: vec![item("Contador", self.count.to_string()), item("Saludo", self.greeting.clone()), item("Secreto configurado", token.into())] };
        let pill = Pill { relevance: 10, leading: None, center: Some(text(self.greeting.clone())), trailing: None, minimal: None, action: None };
        let button = |id: &str, label: &str, action| {
            let b = Button { text: Some(label.into()), icon: None, action, style: ButtonStyle::Neutral, label: None };
            Node { id: Some(id.into()), kind: Kind::Button(b) }
        };
        let buttons = Stack {
            dir: Dir::H,
            gap: Gap::S,
            align: Align::Start,
            children: vec![
                button("reset", "Reiniciar", Action::Command { id: RESET.into() }),
                button("demo", "Abrir demo", Action::OpenUri { uri: "shima-demo://hello".into() }),
                button("copy", "Copiar", Action::Copy { text_to_copy: self.greeting.clone(), sensitive: false }),
            ],
        };
        let body = vec![Node { id: Some("count".into()), kind: Kind::Kv(kv) }, Node { id: Some("buttons".into()), kind: Kind::Stack(buttons) }];
        let page = Page { id: "main".into(), title: "Hello".into(), icon: None, attention: false, body };
        // `shima` and `rev` are filled by the SDK; `plugin` comes from the transport.
        host.update(View { shima: String::new(), plugin: String::new(), rev: 0, locale: None, stale_after_s: None, pill: Some(pill), pages: vec![page] });
    }

    /// Settings as `initialize` / `settings/changed` carry them, and whether the secret is set
    /// (asked again each time: the user may have just stored or cleared it).
    fn apply_settings(&mut self, host: &mut Host, settings: &Value) {
        if let Some(g) = settings.get("greeting").and_then(Value::as_str) {
            self.greeting = g.to_owned();
        }
        match host.get_secret("token") {
            Ok(v) => self.has_token = v.is_some(),
            Err(e) => host.log("warn", &format!("secrets/get failed: {}", e.message)),
        }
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
        self.apply_settings(host, &init.settings);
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
        // Hidden until the host says otherwise: nothing to count for.
        None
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

    fn hot_reload(&self) -> bool {
        true
    }

    fn action(&mut self, host: &mut Host, id: &str) -> bool {
        if id != RESET {
            return false;
        }
        self.count = 0;
        self.publish(host);
        true
    }

    fn wants_visibility(&self) -> bool {
        true
    }

    fn visibility(&mut self, _host: &mut Host, visible: bool) -> Option<Duration> {
        visible.then_some(TICK)
    }

    fn settings_changed(&mut self, host: &mut Host, settings: &Value) {
        self.apply_settings(host, settings);
        self.publish(host);
    }
}

fn secs(args: &[String], flag: &str) -> Option<Duration> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1)?.parse::<f64>().ok().map(Duration::from_secs_f64)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let hello = Hello {
        count: 0,
        started: Instant::now(),
        crash_after: secs(&args, "--crash-after"),
        hang_after: secs(&args, "--hang-after"),
        alert_raised: false,
        greeting: "Hola".into(),
        has_token: false,
    };
    std::process::exit(shima_plugin::run(env!("CARGO_BIN_NAME"), env!("CARGO_PKG_VERSION"), hello));
}

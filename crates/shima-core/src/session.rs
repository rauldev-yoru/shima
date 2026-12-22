//! Host side of one plugin connection: handshake, ping after silence (re-pinged at once after a
//! miss, so a hung plugin goes after idle + 3 ping timeouts), request timeouts, cancel,
//! shutdown and malformed input. Pure state machine on an injected millisecond clock (monotonic):
//! the caller feeds it lines and ticks and performs the [`Event`]s it returns.

use crate::protocol::{self as p, Code, InitializeParams, InitializeResult, Msg, RpcError};
use serde_json::{Value, json};

/// Plugin -> host methods the session hands to its owner. Every other method gets
/// `MethodNotFound` (later phases add theirs here).
pub const HOST_METHODS: [&str; 7] = ["ui/update", "alert/raise", "alert/clear", "secrets/get", "secrets/set", "settings/set", "log"];
/// Consecutive unanswered pings before the plugin counts as hung.
pub const PING_FAILURES: u32 = 3;
/// Oversized lines tolerated before the plugin is restarted.
pub const OVERSIZE_LIMIT: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    pub initialize_ms: i64,
    pub ping_ms: i64,
    pub shutdown_ms: i64,
    /// Silence before the host pings.
    pub ping_idle_ms: i64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self { initialize_ms: p::INITIALIZE_TIMEOUT_MS, ping_ms: p::PING_TIMEOUT_MS, shutdown_ms: p::SHUTDOWN_TIMEOUT_MS, ping_idle_ms: p::PING_IDLE_MS }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Initializing,
    Ready,
    ShuttingDown,
    Closed,
}

/// Why the connection is over and the plugin must go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    InitTimeout,
    /// No common protocol version: never retried.
    Incompatible(String),
    BadHandshake(String),
    Hung,
    Oversize,
}

impl Failure {
    pub fn retryable(&self) -> bool {
        !matches!(self, Failure::Incompatible(_))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Write this line to the plugin's stdin.
    Send(String),
    /// Handshake done (`initialized` already queued).
    Ready(InitializeResult),
    /// A [`HOST_METHODS`] call for the owner; requests (`id` set) are answered with
    /// [`p::response`]. `bytes` = length of the raw line, so the owner can refuse an oversized
    /// payload before re-serializing it.
    Call {
        id: Option<Value>,
        method: String,
        params: Value,
        bytes: usize,
    },
    /// Protocol noise worth a line in the plugin's log.
    Warn(String),
    Failed(Failure),
    /// `shutdown` answered or timed out: close stdin next.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Initialize,
    Ping,
    Shutdown,
    /// `action/invoke`: answered or not, it never takes the plugin down.
    Invoke,
}

#[derive(Debug)]
struct Pending {
    id: i64,
    kind: Kind,
    deadline: i64,
}

#[derive(Debug)]
pub struct Session {
    phase: Phase,
    timeouts: Timeouts,
    next_id: i64,
    pending: Vec<Pending>,
    last_rx: i64,
    last_ping: i64,
    ping_failures: u32,
    oversize: u32,
}

impl Session {
    /// Start a connection: the returned events send `initialize`.
    pub fn start(params: &InitializeParams, timeouts: Timeouts, now: i64) -> (Self, Vec<Event>) {
        let mut s = Session { phase: Phase::Initializing, timeouts, next_id: 0, pending: Vec::new(), last_rx: now, last_ping: now, ping_failures: 0, oversize: 0 };
        let line = s.request(Kind::Initialize, "initialize", json!(params), now);
        (s, vec![Event::Send(line)])
    }

    fn request(&mut self, kind: Kind, method: &str, params: Value, now: i64) -> String {
        self.next_id += 1;
        let deadline = now
            + match kind {
                Kind::Initialize => self.timeouts.initialize_ms,
                Kind::Ping => self.timeouts.ping_ms,
                Kind::Shutdown => self.timeouts.shutdown_ms,
                Kind::Invoke => p::REQUEST_TIMEOUT_MS,
            };
        self.pending.push(Pending { id: self.next_id, kind, deadline });
        p::request(self.next_id, method, params)
    }

    fn fail(&mut self, f: Failure) -> Vec<Event> {
        self.phase = Phase::Closed;
        self.pending.clear();
        vec![Event::Failed(f)]
    }

    pub fn on_line(&mut self, line: &[u8], now: i64) -> Vec<Event> {
        if self.phase == Phase::Closed {
            return Vec::new();
        }
        self.last_rx = now;
        self.ping_failures = 0;
        match p::parse(line) {
            Err((id, e)) => {
                let warn = Event::Warn(format!("bad line: {}", e.message));
                vec![warn, Event::Send(p::response(&id, Err(e)))]
            }
            Ok(Msg::Response { id, result }) => self.on_response(&id, result, now),
            Ok(Msg::Request { id, method, params }) => self.on_call(Some(id), method, params, line.len()),
            Ok(Msg::Notification { method, params }) => self.on_call(None, method, params, line.len()),
        }
    }

    fn on_call(&mut self, id: Option<Value>, method: String, params: Value, bytes: usize) -> Vec<Event> {
        let reply = |e: RpcError| id.as_ref().map(|id| Event::Send(p::response(id, Err(e))));
        // The plugin pinging us; its `$/cancel` has nothing to stop: calls are answered at once.
        match method.as_str() {
            "ping" => return id.map(|id| Event::Send(p::response(&id, Ok(json!({}))))).into_iter().collect(),
            "$/cancel" => return Vec::new(),
            _ => {}
        }
        if !HOST_METHODS.contains(&method.as_str()) {
            return reply(RpcError::new(Code::MethodNotFound, format!("method not found: {method}"))).into_iter().collect();
        }
        // Before `initialized` (and while shutting down) only ping and log flow (MCP lifecycle rule).
        if self.phase != Phase::Ready && method != "log" {
            let warn = Event::Warn(format!("{method} outside the ready phase dropped"));
            return std::iter::once(warn).chain(reply(RpcError::new(Code::NotInitialized, "not initialized"))).collect();
        }
        vec![Event::Call { id, method, params, bytes }]
    }

    fn on_response(&mut self, id: &Value, result: Result<Value, RpcError>, now: i64) -> Vec<Event> {
        let Some(i) = id.as_i64().and_then(|id| self.pending.iter().position(|q| q.id == id)) else {
            return Vec::new(); // late answer to a timed-out or cancelled request
        };
        match self.pending.remove(i).kind {
            Kind::Ping => Vec::new(),
            Kind::Invoke => result.err().map(|e| Event::Warn(format!("action/invoke failed: {} {}", e.code, e.message))).into_iter().collect(),
            Kind::Shutdown => {
                self.phase = Phase::Closed;
                vec![Event::Closed]
            }
            // Shutdown overtook the handshake: a late answer must not bring the plugin back.
            Kind::Initialize if self.phase != Phase::Initializing => Vec::new(),
            Kind::Initialize => match result {
                Err(e) if e.is(Code::InvalidParams) => self.fail(Failure::Incompatible(format!("{} {}", e.message, e.data.unwrap_or_default()))),
                Err(e) => self.fail(Failure::BadHandshake(e.message)),
                Ok(v) => match serde_json::from_value::<InitializeResult>(v) {
                    Ok(r) if r.protocol_version == p::PROTOCOL_VERSION => {
                        self.phase = Phase::Ready;
                        self.last_ping = now;
                        vec![Event::Send(p::notification("initialized", json!({}))), Event::Ready(r)]
                    }
                    Ok(r) => self.fail(Failure::Incompatible(format!("plugin answered protocolVersion {}", r.protocol_version))),
                    Err(e) => self.fail(Failure::BadHandshake(e.to_string())),
                },
            },
        }
    }

    /// A line over [`p::MAX_LINE`] was dropped.
    pub fn on_oversize(&mut self) -> Vec<Event> {
        self.oversize += 1;
        if self.oversize >= OVERSIZE_LIMIT {
            return self.fail(Failure::Oversize);
        }
        vec![Event::Warn(format!("line over {} bytes dropped", p::MAX_LINE))]
    }

    /// Timeouts and the idle ping; call when [`Self::next_deadline`] passes.
    pub fn on_tick(&mut self, now: i64) -> Vec<Event> {
        let mut out = Vec::new();
        for q in self.pending.iter().filter(|q| now >= q.deadline).map(|q| (q.id, q.kind)).collect::<Vec<_>>() {
            self.pending.retain(|x| x.id != q.0);
            match q.1 {
                Kind::Initialize => return self.fail(Failure::InitTimeout),
                Kind::Shutdown => {
                    self.phase = Phase::Closed;
                    out.push(Event::Closed);
                    return out;
                }
                Kind::Invoke => {
                    out.push(Event::Warn("action/invoke unanswered in 15 s".into()));
                    out.push(Event::Send(p::notification("$/cancel", json!({"id": q.0}))));
                }
                Kind::Ping => {
                    self.ping_failures += 1;
                    out.push(Event::Send(p::notification("$/cancel", json!({"id": q.0}))));
                    if self.ping_failures >= PING_FAILURES {
                        return self.fail(Failure::Hung);
                    }
                }
            }
        }
        if self.ping_due().is_some_and(|t| now >= t) {
            self.last_ping = now;
            out.push(Event::Send(self.request(Kind::Ping, "ping", json!({}), now)));
        }
        out
    }

    /// After silence; right away after a missed ping (any received line resets the misses).
    fn ping_due(&self) -> Option<i64> {
        let in_flight = self.pending.iter().any(|q| q.kind == Kind::Ping);
        let due = if self.ping_failures > 0 { self.last_ping } else { self.last_rx.max(self.last_ping) + self.timeouts.ping_idle_ms };
        (self.phase == Phase::Ready && !in_flight).then_some(due)
    }

    pub fn next_deadline(&self) -> Option<i64> {
        self.pending.iter().map(|q| q.deadline).chain(self.ping_due()).min()
    }

    /// `action/invoke {id}`: the opaque id of a `command` the user clicked (only once ready).
    pub fn invoke(&mut self, id: &str, now: i64) -> Vec<Event> {
        if self.phase != Phase::Ready {
            return Vec::new();
        }
        vec![Event::Send(self.request(Kind::Invoke, "action/invoke", json!({"id": id}), now))]
    }

    /// A host notification (`settings/changed`, `host/visibility`), only once ready.
    pub fn notify(&self, method: &str, params: Value) -> Option<Event> {
        (self.phase == Phase::Ready).then(|| Event::Send(p::notification(method, params)))
    }

    /// Ask the plugin to stop; [`Event::Closed`] follows on the answer or the timeout.
    pub fn shutdown(&mut self, now: i64) -> Vec<Event> {
        if self.phase == Phase::Closed {
            return vec![Event::Closed];
        }
        self.phase = Phase::ShuttingDown;
        self.pending.retain(|q| q.kind != Kind::Ping);
        vec![Event::Send(self.request(Kind::Shutdown, "shutdown", json!({}), now))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Info;

    fn params() -> InitializeParams {
        InitializeParams {
            protocol_version: 1,
            host: Info { name: "shima".into(), version: "0.1.0".into() },
            plugin: p::PluginRef { id: "demo".into(), data_dir: None },
            capabilities: json!({}),
            locale: "es-PE".into(),
            theme: "dark".into(),
            settings: json!({}),
        }
    }

    fn sent(ev: &[Event]) -> Vec<Value> {
        ev.iter().filter_map(|e| if let Event::Send(s) = e { serde_json::from_str(s).ok() } else { None }).collect()
    }

    fn ready() -> Session {
        let (mut s, _) = Session::start(&params(), Timeouts::default(), 0);
        let ev = s.on_line(br#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"pluginInfo":{"name":"d","version":"1"}}}"#, 10);
        assert_eq!(sent(&ev)[0]["method"], "initialized");
        assert!(matches!(ev[1], Event::Ready(_)));
        s
    }

    #[test]
    fn handshake_sends_initialized_and_gates_calls_until_then() {
        let (mut s, ev) = Session::start(&params(), Timeouts::default(), 0);
        assert_eq!(sent(&ev)[0]["params"]["locale"], "es-PE");
        let early = s.on_line(br#"{"jsonrpc":"2.0","id":"a","method":"alert/raise","params":{}}"#, 1);
        assert_eq!(sent(&early)[0]["error"]["code"], Code::NotInitialized as i64);
        let mut s = ready();
        let ev = s.on_line(br#"{"jsonrpc":"2.0","method":"ui/update","params":{"rev":1}}"#, 20);
        assert!(matches!(&ev[0], Event::Call { id: None, method, .. } if method == "ui/update"));
    }

    #[test]
    fn version_mismatch_is_incompatible_and_silence_is_a_timeout() {
        let (mut s, _) = Session::start(&params(), Timeouts::default(), 0);
        let e = json!({"jsonrpc":"2.0","id":1,"error":p::version_mismatch(1)}).to_string();
        assert!(matches!(&s.on_line(e.as_bytes(), 5)[0], Event::Failed(f) if !f.retryable()));
        let (mut s, _) = Session::start(&params(), Timeouts::default(), 0);
        assert_eq!(s.next_deadline(), Some(p::INITIALIZE_TIMEOUT_MS));
        assert!(s.on_tick(p::INITIALIZE_TIMEOUT_MS - 1).is_empty());
        assert_eq!(s.on_tick(p::INITIALIZE_TIMEOUT_MS), [Event::Failed(Failure::InitTimeout)]);
    }

    #[test]
    fn pings_after_silence_then_at_once_after_a_miss_and_three_misses_mean_hung() {
        let mut s = ready();
        assert_eq!(s.next_deadline(), Some(10 + p::PING_IDLE_MS), "traffic at t=10 moves the first ping");
        assert!(s.on_tick(p::PING_IDLE_MS).is_empty());
        let mut t = 10 + p::PING_IDLE_MS;
        let mut ping = sent(&s.on_tick(t));
        for _ in 1..PING_FAILURES {
            t += p::PING_TIMEOUT_MS;
            let ev = sent(&s.on_tick(t));
            assert_eq!(ev[0], json!({"jsonrpc":"2.0","method":"$/cancel","params":{"id":ping[0]["id"]}}));
            assert_eq!(ev[1]["method"], "ping", "re-ping right after a miss");
            ping = vec![ev[1].clone()];
        }
        assert_eq!(s.on_tick(t + p::PING_TIMEOUT_MS), [Event::Failed(Failure::Hung)], "hung at idle + 3 ping timeouts");
        let mut s = ready();
        let t = 10 + p::PING_IDLE_MS;
        s.on_tick(t);
        s.on_tick(t + p::PING_TIMEOUT_MS);
        s.on_line(br#"{"jsonrpc":"2.0","method":"log","params":{}}"#, t + p::PING_TIMEOUT_MS + 1);
        s.on_tick(t + 2 * p::PING_TIMEOUT_MS);
        assert!(!s.on_tick(t + 3 * p::PING_TIMEOUT_MS).contains(&Event::Failed(Failure::Hung)), "a received line resets the misses");
    }

    #[test]
    fn unknown_methods_malformed_lines_and_oversize() {
        let mut s = ready();
        let ev = s.on_line(br#"{"jsonrpc":"2.0","id":4,"method":"clipboard/writeText","params":{}}"#, 20);
        assert_eq!(sent(&ev)[0]["error"]["code"], Code::MethodNotFound as i64);
        let ev = s.on_line(b"hello from print()", 21);
        assert_eq!(sent(&ev)[0]["error"]["code"], Code::Parse as i64);
        let ev = s.on_line(br#"{"jsonrpc":"2.0","method":"log","params":{}}"#, 22);
        assert!(matches!(&ev[0], Event::Call { .. }), "a bad line doesn't end the session");
        s.on_oversize();
        s.on_oversize();
        assert_eq!(s.on_oversize(), [Event::Failed(Failure::Oversize)]);
    }

    #[test]
    fn shutdown_closes_on_answer_or_timeout() {
        let mut s = ready();
        let id = sent(&s.shutdown(100))[0]["id"].clone();
        let answer = json!({"jsonrpc":"2.0","id":id,"result":null}).to_string();
        assert_eq!(s.on_line(answer.as_bytes(), 150), [Event::Closed]);
        let mut s = ready();
        s.shutdown(100);
        assert_eq!(s.on_tick(100 + p::SHUTDOWN_TIMEOUT_MS), [Event::Closed]);
    }

    #[test]
    fn an_invoke_carries_only_the_id_and_its_error_or_silence_is_a_warning() {
        let (mut s, _) = Session::start(&params(), Timeouts::default(), 0);
        assert!(s.invoke("reset", 1).is_empty(), "not before the handshake");
        let mut s = ready();
        let req = sent(&s.invoke("reset", 100))[0].clone();
        assert_eq!((&req["method"], &req["params"]), (&json!("action/invoke"), &json!({"id": "reset"})));
        let err = json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32602,"message":"unknown"}}).to_string();
        assert!(matches!(&s.on_line(err.as_bytes(), 110)[..], [Event::Warn(w)] if w.contains("-32602")));
        s.invoke("reset", 200);
        let ev = s.on_tick(200 + p::REQUEST_TIMEOUT_MS);
        assert!(matches!(&ev[..], [Event::Warn(_), Event::Send(c)] if c.contains("$/cancel")), "{ev:?}");
    }

    #[test]
    fn an_initialize_answer_after_shutdown_starts_nothing() {
        let (mut s, _) = Session::start(&params(), Timeouts::default(), 0);
        s.shutdown(5);
        let late = s.on_line(br#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"pluginInfo":{"name":"d","version":"1"}}}"#, 10);
        assert!(late.is_empty(), "{late:?}");
    }
}

# Getting started: a plugin in five minutes

You will build **Tea timer**: a page with a *Start 3 min* button; while it runs, the pill shows a
countdown that Shima advances by itself, and when it ends a `warn` alert pops. First in plain
Python (standard library only), then the same plugin with the Rust SDK.

Both versions below pass `shima.exe --plugin-check` as written.

## 1. The folder

```
tea-timer\
├── shima-plugin.json   the manifest: who you are, what runs, what you may do
└── main.py             the program (or tea-timer.exe for the Rust version)
```

The folder name must be the plugin's `id` once installed.

## 2. The manifest

```json
{
  "id": "tea-timer",
  "name": "Tea timer",
  "version": "0.1.0",
  "shimaApi": 1,
  "entry": {"command": "python", "args": ["main.py"]},
  "permissions": ["alerts"]
}
```

`entry` runs `python main.py` in the plugin folder (`python` comes from `PATH`; the Microsoft
Store alias is skipped). `alerts` is the only permission this plugin needs. Every field is
explained in [manifest.md](manifest.md).

## 3. The program (Python, stdlib only)

The protocol is JSON-RPC 2.0, **one compact JSON message per line**: Shima writes requests and
notifications to your stdin, you write yours to stdout. stdout carries protocol only; anything for
humans goes to stderr (it ends up in the plugin's log).

```python
"""Tea timer: a Shima plugin in plain Python (stdlib only). Protocol: docs/plugin-protocol.md."""
import json, queue, sys, threading
from datetime import datetime, timedelta, timezone

sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8", newline="\n")  # stdout carries protocol lines only


def send(msg):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", **msg}, separators=(",", ":")) + "\n")
    sys.stdout.flush()


rev, ends, next_id = 0, None, 0  # ends: when the tea is ready (UTC), None while idle


def request(method, params):
    """A request of ours (its answer arrives later on stdin; we don't need it here)."""
    global next_id
    next_id += 1
    send({"id": next_id, "method": method, "params": params})


def publish():
    """Send the WHOLE view; `rev` must grow with every update."""
    global rev
    rev += 1
    if ends:
        until = ends.isoformat(timespec="seconds")  # the host counts down by itself
        pill = {"relevance": 30,
                "leading": {"type": "icon", "glyph": "Stopwatch", "label": "Tea timer"},
                "center": {"type": "time", "until": until, "format": "countdown"}}
        body = [{"type": "time", "until": until, "format": "countdown", "style": "title"},
                {"type": "button", "id": "stop", "text": "Stop", "action": {"kind": "command", "id": "stop"}}]
    else:
        pill = None  # nothing to say: leave the pill to others
        body = [{"type": "text", "text": "Ready when you are."},
                {"type": "button", "id": "start", "text": "Start 3 min", "style": "primary",
                 "action": {"kind": "command", "id": "start"}}]
    view = {"shima": "view/1", "rev": rev, "pages": [{"id": "main", "title": "Tea", "body": body}]}
    if pill:
        view["pill"] = pill
    send({"method": "ui/update", "params": view})


def reader():  # stdin on its own thread, so the main loop can wait with a timeout
    for line in sys.stdin:
        inbox.put(line)
    inbox.put(None)


inbox = queue.Queue()
threading.Thread(target=reader, daemon=True).start()

while True:
    wait = None if ends is None else max(0, (ends - datetime.now(timezone.utc)).total_seconds())
    try:
        line = inbox.get(timeout=wait)
    except queue.Empty:  # the timer ran out
        ends = None
        # A `command` action on the banner: its `id` is also the command id sent back.
        again = {"id": "start", "text": "Another cup", "kind": "command"}
        request("alert/raise", {"key": "ready", "severity": "warn", "title": "Your tea is ready", "ttl_s": 30, "actions": [again]})
        publish()
        continue
    if line is None:  # stdin closed: Shima is done with us
        break
    msg = json.loads(line)
    method, mid = msg.get("method"), msg.get("id")
    if method == "initialize":
        version = msg["params"]["protocolVersion"]
        if version != 1:  # a newer Shima speaking a protocol we don't know
            send({"id": mid, "error": {"code": -32602, "message": "unsupported protocol version",
                                       "data": {"supported": [1], "requested": version}}})
            continue
        send({"id": mid, "result": {"protocolVersion": 1, "capabilities": {},
                                    "pluginInfo": {"name": "tea-timer", "version": "0.1.0"}}})
    elif method == "initialized":
        publish()
    elif method == "action/invoke":
        command = msg["params"]["id"]  # the opaque id of the clicked `command` action
        if command not in ("start", "stop"):
            send({"id": mid, "error": {"code": -32602, "message": f"unknown command {command}"}})
            continue
        ends = datetime.now(timezone.utc) + timedelta(minutes=3) if command == "start" else None
        send({"id": mid, "result": {}})
        send({"method": "alert/clear", "params": {"key": "ready"}})
        publish()
    elif method == "ping":
        send({"id": mid, "result": {}})
    elif method == "shutdown":
        send({"id": mid, "result": None})
    elif method is not None and mid is not None:  # a request we don't know
        send({"id": mid, "error": {"code": -32601, "message": f"method not found: {method}"}})
    # anything else: notifications we ignore and answers to our own requests
```

What happens, in order:

1. Shima sends `initialize` (protocol version, your settings, locale, theme); you answer with your
   protocol version and capabilities. A protocol you don't speak gets `-32602` with
   `data.supported`.
2. `initialized` tells you to start: publish your first view (`ui/update`). Every update is the
   **whole** view and its `rev` must grow.
3. The user clicks a button whose action is `command` (on the page, or *Another cup* on the
   alert's banner): you receive `action/invoke` with its command id and answer it.
4. `ping` (after a minute of silence) and `shutdown` get answered; when stdin closes, exit.

The countdown is a [`time` node](components.md#time) with `until`: the plugin publishes **once**
and Shima redraws the seconds itself, only while they are on screen.

## 4. Run it (dev mode)

On the Windows PC, with `shima.exe` built ([README](../../README.md#build-from-source)):

```powershell
# A dev island can't start while another Shima runs: quit the installed one first
# (tray icon > Salir).
$env:SHIMA_DEV = "1"
.\shima.exe --plugin C:\path\to\tea-timer
```

`--plugin` loads the folder **without the consent dialog**, which is why it only works with
`SHIMA_DEV=1`. Rest the mouse on the pill to open the island: *Tea timer* has its own tab. Click
**Start 3 min** and the pill counts down.

<p align="center"><img src="../images/island/hello-page.png" width="396" alt="The example plugin hello in the expanded island: a Hello tab with a counter, a greeting and three buttons, next to tabs of other plugins and the settings gear"><br>
<sub>What a plugin page looks like in the island — here the <a href="../../examples/hello">hello</a> example.</sub></p>

Before going further, run the conformance check (it works on Linux too):

```powershell
.\shima.exe --plugin-check C:\path\to\tea-timer | Out-Host
```

Every line should be `PASS` or `SKIP` and the last one `RESULT PASS`. See [testing.md](testing.md).

## 5. Install it for real and approve it

1. Copy the folder to `%LOCALAPPDATA%\Shima\plugins\tea-timer\` (the folder name is the `id`).
2. Open the settings (tray icon > *Abrir ajustes*, or `shima.exe --settings`) and click
   **Buscar plugins**. Tea timer appears as *Pendiente de aprobar*.
3. Select it: the consent dialog shows the exact program that will run (the resolved
   `python.exe` path and its arguments), the permissions and the limits. Click **Aprobar**.

<p align="center"><img src="../images/settings-consent.png" width="507" alt="Consent dialog in shima-settings for a plugin named Hello: id, version, scheme, secret, limits, the resolved program path, a warning that a native program runs with the user's rights, its permissions and the Aprobar and Cancelar buttons"></p>

The island starts it at once. From now on it starts with the island. If a later version of the
manifest asks for more (another permission, a new secret, different limits or program), it is
*Pending* again until you approve it again.

## 6. The same plugin with the Rust SDK

The optional SDK (`crates/shima-plugin`) runs the protocol loop for you: handshake, pings,
cancel, shutdown, `action/invoke` and update pacing (at most one view per 250 ms, coalesced).

```toml
# Cargo.toml
[package]
name = "tea-timer"
version = "0.1.0"
edition = "2024"

[dependencies]
shima-plugin = { git = "https://github.com/rauldev-yoru/shima" }
serde_json = "1"
```

```rust
//! Tea timer: the Rust SDK version of the getting-started plugin.
use serde_json::{Value, json};
use shima_plugin::view::{AlertSpec, View};
use shima_plugin::{Host, InitializeParams, Plugin};
use std::time::{Duration, SystemTime};

const STEEP: Duration = Duration::from_secs(3 * 60);

#[derive(Default)]
struct Tea {
    ends: Option<SystemTime>,
}

impl Tea {
    fn publish(&self, host: &mut Host) {
        let (pill, body) = match self.ends {
            Some(t) => {
                let until = rfc3339(t); // the host counts down by itself
                let pill = json!({"relevance": 30,
                    "leading": {"type": "icon", "glyph": "Stopwatch", "label": "Tea timer"},
                    "center": {"type": "time", "until": until, "format": "countdown"}});
                let body = json!([{"type": "time", "until": until, "format": "countdown", "style": "title"},
                    {"type": "button", "id": "stop", "text": "Stop", "action": {"kind": "command", "id": "stop"}}]);
                (pill, body)
            }
            None => (Value::Null, json!([{"type": "text", "text": "Ready when you are."},
                {"type": "button", "id": "start", "text": "Start 3 min", "style": "primary",
                 "action": {"kind": "command", "id": "start"}}])),
        };
        // `shima` and `rev` are filled in by the SDK.
        let v = json!({"shima": "view/1", "rev": 0, "pill": pill,
                       "pages": [{"id": "main", "title": "Tea", "body": body}]});
        match serde_json::from_value::<View>(v) {
            Ok(view) => host.update(view),
            Err(e) => host.log("error", &format!("bad view: {e}")),
        }
    }

    /// Time left, if the timer runs.
    fn left(&self) -> Option<Duration> {
        self.ends.map(|t| t.duration_since(SystemTime::now()).unwrap_or_default())
    }
}

impl Plugin for Tea {
    fn start(&mut self, host: &mut Host, _: &InitializeParams) -> Option<Duration> {
        self.publish(host);
        None // no tick until the timer runs
    }

    fn action(&mut self, host: &mut Host, id: &str) -> bool {
        match id {
            "start" => self.ends = Some(SystemTime::now() + STEEP),
            "stop" => self.ends = None,
            _ => return false, // not ours: the host gets an error
        }
        host.clear("ready");
        self.publish(host);
        host.tick_in(self.left()); // the tick when the tea is ready (`None` after Stop: no tick)
        true
    }

    fn tick(&mut self, host: &mut Host) -> Option<Duration> {
        self.ends = None;
        // A `command` action on the banner: its `id` is also the command id sent back.
        raise(host, json!({"key": "ready", "severity": "warn", "title": "Your tea is ready", "ttl_s": 30,
            "actions": [{"id": "start", "text": "Another cup", "kind": "command"}]}));
        self.publish(host);
        None
    }
}

fn raise(host: &mut Host, alert: Value) {
    match serde_json::from_value::<AlertSpec>(alert) {
        Ok(a) => {
            let _ = host.raise(&a); // Ok(false): the user muted it
        }
        Err(e) => host.log("error", &format!("bad alert: {e}")),
    }
}

/// `SystemTime` as RFC 3339 UTC (`2026-12-17T19:40:51Z`) without a date crate.
fn rfc3339(t: SystemTime) -> String {
    let s = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, secs) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

fn main() {
    std::process::exit(shima_plugin::run("tea-timer", "0.1.0", Tea::default()));
}
```

Build it for Windows (`cargo xwin build --release --target x86_64-pc-windows-msvc`, or
`cargo build --release` on Windows), put `tea-timer.exe` next to the manifest and change the
entry to `"entry": "tea-timer.exe"`.

Notes on the SDK:

- `start` and `tick` return when to tick next (`None` = never). Callbacks without a return value
  (`action`, `settings_changed`) set it with `host.tick_in(..)`, as `action` does here; called in
  any callback it overrides what that callback returns.
- `host.raise` waits for the host's answer: `Ok(true)` queued, `Ok(false)` muted by the user.
- Views can be typed structs (`shima_plugin::view::*`, as in [`examples/hello`](../../examples/hello/src/main.rs))
  or JSON deserialized into `View`, as here. The full API is in the
  [spec](../plugin-protocol.md#rust-sdk).

## Next

- Show more: the [component gallery](components.md).
- Settings, secrets, network hosts, limits, an `icon.svg`: [manifest.md](manifest.md).
- Alert keys, mutes, `open_url` / `copy` actions, the pill rules: [alerts-and-actions.md](alerts-and-actions.md).

# Shima plugin protocol v1

A plugin is a separate process. Shima starts it, talks **JSON-RPC 2.0** over its **stdin/stdout**
(one JSON message per line) and supervises it. Any language works: the Rust SDK
(`crates/shima-plugin`) is optional, `examples/hello-py/main.py` is about 90 lines of stdlib Python.
Machine-readable: [`schemas/shima-plugin.schema.json`](../schemas/shima-plugin.schema.json)
(manifest) and [`schemas/protocol-v1.schema.json`](../schemas/protocol-v1.schema.json) (messages).

## Transport

| Rule | Value |
|---|---|
| Framing | UTF-8 JSON, one message per line, `\n` (a trailing `\r` is tolerated). No newline inside a message (compact JSON) |
| stdout | protocol only. A line that is not JSON-RPC gets `-32700`/`-32600` back and a log entry |
| stderr | free-form logs → `%LOCALAPPDATA%\Shima\logs\plugins\<id>.log` (1 MiB × 3, lines cut at 8 KiB) |
| Max line | 256 KiB both ways; longer lines are dropped, the 3rd one restarts the plugin |
| Batches | not supported (`-32600`) |
| Ids | integers or strings; each side numbers its own requests |
| Notifications | never answered |

## Manifest — `shima-plugin.json` (plugin folder root)

| Field | Type | Rule |
|---|---|---|
| `id` | string | `^[a-z][a-z0-9.-]{0,63}$` — key for logs, settings, alerts |
| `name` | string | 1–64 characters, not only whitespace |
| `description` | string? | ≤ 1024 characters |
| `version` | string | `major.minor.patch` |
| `shimaApi` | integer | protocol major the plugin speaks; must be ≤ the host's (`1`) |
| `minShimaVersion` | string? | refused on an older Shima |
| `entry` | string \| object | `"bin/plugin.exe"` (relative, no `..`, no drive; must also resolve inside the folder once junctions/symlinks are followed) or `{"command": "python" \| "node" \| "uv" \| "<rel>.exe", "args": [...]}` (≤ 16 args, each ≤ 1024 characters, no NUL, the quoted command line within Windows' 32767 with room for the program path) |
| `activation` | `startup` \| `onDemand` | default `startup`; `onDemand` starts the first time the island expands |
| `permissions` | string[] | `alerts` (enforced now), `secrets`, `secrets.write`, `notifications.read`, `media`, `openUrl`, `clipboard.write`, `network`, `files.read`, `files.write` (stored; enforced by the phase that adds them) |
| `uriSchemes` | string[] | custom schemes `open_uri` actions may use (no `http(s)`, `file`, `ms-*`, `shell`, …) |
| `limits` | object? | Job Object caps for the whole plugin (all its processes together), range (default): `memoryMB` 16–1024 (256), `cpuPercent` 1–50 (10) of the whole machine, hard cap, `processes` 1–16 (8) active at once |

Unknown fields are rejected. Example:

```json
{"id": "hello-py", "name": "Hello (Python)", "version": "0.1.0", "shimaApi": 1,
 "entry": {"command": "python", "args": ["main.py"]}, "permissions": ["alerts"]}
```

`python` / `node` / `uv` come from `PATH`; for `python` the Microsoft Store alias folder
(`%LOCALAPPDATA%\Microsoft\WindowsApps`) is skipped, its `python.exe` only opens the Store.
The working directory is the plugin folder. Interpreter args are not confined to the folder
(`python -c ...` or an absolute script path runs as given): the consent screen shows them.
Secrets never come through args or the environment (command lines are visible to every process).

## Lifecycle

```
host                                   plugin
 | spawn (Job Object, pipes)  ------->  |
 | initialize {protocolVersion:1,...} ->|
 |<- result {protocolVersion:1, pluginInfo}
 | initialized ---------------------->  |   only ping/log before this point
 |<- ui/update, alert/raise, alert/clear, log
 | ping (after 60 s of silence) ----->  |   unanswered in 5 s → re-ping at once; 3 in a row = hung → killed (~75 s)
 | shutdown ------------------------->  |
 |<- result null                        |
 | stdin closed (EOF) -> exit           |   not gone after 3 s → Job terminated
```

| Timeout | Value | On expiry |
|---|---|---|
| `initialize` | 10 s | restart (backoff) |
| plugin → host request | 15 s | caller cancels (`$/cancel`) |
| `ping` | 5 s | `$/cancel`, counts a miss, next ping at once (any line from the plugin clears the misses) |
| host write to stdin | 100 ms waiting for pipe space | the plugin is hung (it stopped reading): killed and restarted |
| `shutdown` | 2 s | stdin closed anyway |
| exit after EOF | 3 s | `TerminateJobObject` |

Version mismatch: the plugin answers `initialize` with
`{"code": -32602, "data": {"supported": [1], "requested": 2}}`; the host marks it Failed
(no retry).

## Methods (v1)

| Method | Dir | Kind | Params → result | Permission |
|---|---|---|---|---|
| `initialize` | H→P | request | `{protocolVersion, host:{name,version}, plugin:{id}, capabilities, locale, theme}` → `{protocolVersion, capabilities, pluginInfo:{name,version}}` | — |
| `initialized` | H→P | notification | `{}` | — |
| `shutdown` | H→P | request | `{}` → `null` | — |
| `ping` | both | request | `{}` → `{}` | — |
| `$/cancel` | both | notification | `{id}`; the receiver still answers the request (result or `-32800`) | — |
| `ui/update` | P→H | notification | full `view/1` snapshot (below) | — |
| `alert/raise` | P→H | request | `alert/1` (below) → `{accepted}` (`false` = muted by the user) | `alerts` |
| `alert/clear` | P→H | notification | `{key}` | `alerts` |
| `log` | P→H | notification | `{level, message}` | — |

Any other method gets `-32601`. Reserved for later phases (also `-32601` today):
`secrets/get`, `secrets/set`, `settings/changed`, `action/invoke`, `shell/openUrl`,
`clipboard/writeText`, `notifications/posted`, `media/changed`, `host/visibility`.

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"host":{"name":"shima","version":"0.1.0"},"plugin":{"id":"hello"},"capabilities":{"alerts":{}},"locale":"es-PE","theme":"dark"}}
{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"capabilities":{},"pluginInfo":{"name":"hello","version":"0.1.0"}}}
{"jsonrpc":"2.0","method":"initialized","params":{}}
{"jsonrpc":"2.0","method":"ui/update","params":{"shima":"view/1","rev":4,"pill":{"relevance":10,"center":{"type":"text","text":"Hola · 3"}},"pages":[{"id":"main","title":"Hello","body":[{"type":"kv","id":"count","items":[{"k":"Contador","v":"3"}]}]}]}}
{"jsonrpc":"2.0","id":7,"method":"alert/raise","params":{"key":"disk-full","severity":"warn","title":"Disco casi lleno","ttl_s":60}}
{"jsonrpc":"2.0","id":7,"result":{"accepted":true}}
{"jsonrpc":"2.0","method":"alert/clear","params":{"key":"disk-full"}}
{"jsonrpc":"2.0","id":9,"method":"ping","params":{}}
{"jsonrpc":"2.0","method":"$/cancel","params":{"id":9}}
{"jsonrpc":"2.0","id":9,"error":{"code":-32800,"message":"cancelled"}}
```

## Views and alerts

| Payload | Rules (validated by the host; an invalid snapshot is dropped whole) |
|---|---|
| `ui/update` = `view/1` | `{"shima":"view/1", "rev", "pill"?, "pages"?}`. Every update is the **whole** view; `rev` must grow (it restarts at 1 after a restart). ≤ 32 KiB, 200 nodes, depth 4, 3 pages, 12 rows / 3 buttons per page. 13 components (`text icon badge dot progress ring time row kv button now_playing image empty`) + layout (`stack section spacer divider`); non-text elements need a `label`. ≤ 4 updates/s (burst 8): extra ones are coalesced, the newest wins |
| `alert/raise` = `alert/1` | `{key, severity: info\|warn\|crit, title, body?, ttl_s?, sticky?, cooldown_s?, since?, icon?, label?, actions?}`; `key` without `/`; ≤ 4 KiB, ≤ 3 actions; ≤ 10 per minute (`-32003`), an escalation of a live key always passes |
| identity | the host keys views and alerts by the manifest `id` of the process that sent them; a `plugin` field in the payload is ignored |

## Errors

| Code | Name | When |
|---|---|---|
| -32700 | Parse error | line is not JSON |
| -32600 | Invalid request | batch, `jsonrpc` ≠ `"2.0"`, bad id |
| -32601 | Method not found | unknown or not-yet-available method |
| -32602 | Invalid params | bad payload; protocol version mismatch (with `data.supported`) |
| -32800 | Request cancelled | answer to a cancelled request |
| -32001 | Permission denied | method needs a permission the manifest lacks (`data.permission` names it) |
| -32002 | Not initialized | call before `initialized` (or while shutting down) |
| -32003 | Rate limited | `alert/raise` over 10/min |
| -32004 | Payload too large | `alert/raise` over 4 KiB |

## What the host does

| Topic | Behaviour |
|---|---|
| Isolation (Windows) | one Job Object per plugin, the process is created inside it (`PROC_THREAD_ATTRIBUTE_JOB_LIST`), inherits only its 3 pipes, no window. Limits: kill on close, no crash dialog, memory of the whole Job, hard CPU cap, process count. stdin is a named pipe with a random 128-bit name and a current-user-only DACL |
| Crash | restart after 1, 2, 4 … 60 s; the backoff resets after 10 min running; **5 crashes within 180 s → Failed** (no more restarts). Exit is detected by a wait on the process handle (Job IOCP messages are not guaranteed) or stdout's EOF |
| Hang | 3 missed pings in a row (~75 s after the last line from the plugin), or stdin not drained (a write waits at most 100 ms) → killed and restarted like a crash |
| Input budget | per plugin, stdout and stderr separately: 200 lines/s and 1 MiB/s (one second of burst). Past it the host stops reading, so the plugin blocks on its own pipe; stdout over budget for 10 s without recovering = `Flooding` → restarted like a crash. A `ui/update` line over 32 KiB + 256 B is refused (`-32004`) before its view is parsed |
| UI thread | never blocks on a plugin: one stdin write waits at most 100 ms; a kill doesn't wait (the Job ends the tree), except up to 100 ms for the exit code of a process that is already exiting; plugin events are handled in batches of 64 between input, paint and timers |
| Memory | the plugin's processes together over the Job's limit → the plugin is restarted |
| States (debug pipe `plugins`) | `Stopped`, `Starting`, `Running`, `Restarting`, `Stopping`, `Failed` + pid, restarts, last error, view rev, live alert keys |
| Honesty | the manifest does not sandbox a native process: it runs with the user's rights. Shima enforces only what passes through Shima |

## Checking a plugin

```
shima --plugin-check <plugin folder>
PASS manifest id=hello-py ...
PASS handshake protocolVersion=Some(1) 20 ms
PASS ui-update first rev=1 views=1
PASS alert alert/raise valid
PASS ping / cancel / unknown-method / shutdown / stdout-protocol-only / version-mismatch
RESULT PASS
```

Runs on Linux and Windows; on Linux `x.exe` entries run the native `x`. It answers `alert/raise`
with the host's own code (same errors), only without the per-minute rate limit.

## Rust SDK

```rust
use shima_plugin::{view::*, Host, InitializeParams, Plugin};
use std::time::Duration;

struct Counter(u64);
impl Plugin for Counter {
    fn start(&mut self, host: &mut Host, _: &InitializeParams) -> Option<Duration> { self.tick(host) }
    fn tick(&mut self, host: &mut Host) -> Option<Duration> {
        self.0 += 1;
        // host.update(View { pages: vec![...], .. }) — shima/rev are filled in by the SDK
        Some(Duration::from_secs(2))
    }
}
fn main() { std::process::exit(shima_plugin::run("counter", "0.1.0", Counter(0))) }
```

`Host`: `update(View)`, `raise(&AlertSpec) -> Result<bool>`, `clear(key)`, `log(level, msg)`.
`update` sends at most one view per 250 ms (the host's 4/s); closer calls are coalesced and the
newest goes out when the interval ends.
The SDK answers `initialize` / `ping` / `shutdown` / unknown methods itself. Full example:
`examples/hello` (`--crash-after <s>` / `--hang-after <s>` exercise supervision).

# Shima plugin protocol v1

> This is the normative spec. New to plugins? Start with the [plugin guide](plugins/README.md)
> (a five-minute tutorial, the component gallery with pictures, alerts, testing).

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
| `name` | string | 1–64 characters, not only whitespace, no control or bidirectional-override characters (it is shown in the consent dialog) |
| `description` | string? | ≤ 1024 characters |
| `version` | string | `major.minor.patch` with an optional `-pre` / `+build` suffix, at most 64 characters of `0-9 A-Z a-z . + -` |
| `shimaApi` | integer | protocol major the plugin speaks; must be ≤ the host's (`1`) |
| `minShimaVersion` | string? | refused on an older Shima |
| `entry` | string \| object | `"bin/plugin.exe"` (relative, no `..`, no drive; must also resolve inside the folder once junctions/symlinks are followed) or `{"command": "python" \| "node" \| "uv" \| "<rel>.exe", "args": [...]}` (≤ 16 args, each ≤ 1024 characters, no NUL, the quoted command line within Windows' 32767 with room for the program path) |
| `activation` | `startup` \| `onDemand` | default `startup`; `onDemand` starts the first time the island expands |
| `permissions` | string[] | enforced by the host: `alerts`, `secrets`, `secrets.write`, `clipboard.write` (the `copy` action); consented now, their methods come later: `notifications.read`, `media`, `openUrl`; declarative only (a native process can't be held to them): `network`, `files.read`, `files.write` |
| `network` | `{"hosts": [...]}` | where the plugin says it connects: up to 16 bare DNS names (`api.example.org`: no scheme, port, path or wildcard; no IP address: the last label can't be all digits), only with the `network` permission. Declarative like `network` itself; shown in shima-settings (details and the consent dialog) and part of the consent hash when declared (a manifest without hosts keeps the hash it had) |
| `uriSchemes` | string[] | custom schemes `open_uri` actions may use (no `http(s)`, `file`, `ms-*`, `shell`, …). Consented with the plugin, and confirmed once more in the island the first time each is used |
| `limits` | object? | Job Object caps for the whole plugin (all its processes together), range (default): `memoryMB` 16–1024 (256), `cpuPercent` 1–50 (10) of the whole machine, hard cap, `processes` 1–16 (8) active at once |
| `settings` | object? | settings schema ([Settings](#settings)); its `writeOnly` properties are the secrets the plugin may read (they need the `secrets` permission) |

Unknown fields are rejected. An optional `icon.svg` (monochrome, at most 8 KiB, UTF-8) in the
plugin folder is the plugin's tab icon: the host draws it with Direct2D's SVG renderer and tints
it with the theme (only its shape counts). It is refused (read with the cap, never past it) when
it contains `<!DOCTYPE`, `<!ENTITY`, `<use`, `<image`, `href`, `url(`, `<style`, `<foreignObject`
or `<script`: plain paths and shapes only. Without it, refused, or if Direct2D can't draw it, the
tab uses the first page's glyph, else no icon (`Puzzle` where tabs shrink to their icon). Example:

```json
{"id": "hello-py", "name": "Hello (Python)", "version": "0.1.0", "shimaApi": 1,
 "entry": {"command": "python", "args": ["main.py"]}, "permissions": ["alerts"]}
```

`python` / `node` / `uv` come from `PATH`; for `python` the Microsoft Store alias folder
(`%LOCALAPPDATA%\Microsoft\WindowsApps`) is skipped, its `python.exe` only opens the Store.
The consent dialog resolves the interpreter with the settings window's `PATH` and the island
resolves it again with its own when it starts the plugin; if the two `PATH`s differ (e.g. the
island was started before an install changed it) they may find different interpreters, which
the dialog says.
The working directory is the plugin folder. Interpreter args are not confined to the folder
(`python -c ...` or an absolute script path runs as given): the consent screen shows them.
Secrets never come through args or the environment (command lines are visible to every process).

## Install and consent

| Rule | Value |
|---|---|
| Where | one folder per plugin, named after its `id` (not a Windows device name such as `con`, `nul`, `com1`): `%LOCALAPPDATA%\Shima\plugins\<id>\` (no store, no signing). A folder that is a junction or symbolic link works; the consent dialog shows where it points |
| Discovery | at island start, on `reload <id>` from shima-settings, and on "Buscar plugins" (`rescan`: folders added since start are loaded, Pending until approved; removed ones stop and their records show as orphans). No folder watcher: shima-settings also reads the folder again whenever its window gets the focus back |
| Consent | a discovered plugin is **Pending** and never runs until the user approves it in `shima-settings.exe` (name, id, version, what runs as the full resolved program path + args — a warning when it doesn't resolve —, permissions, schemes, secrets, limits, that a native program runs with the user's rights and can do on its own what the permissions marked "pasa por Shima" let it do through Shima, and that approving does not pin its files). "Aprobar" approves only the manifest the dialog showed: if it changed on disk meanwhile, nothing is approved and the dialog shows the new one |
| Record | `%LOCALAPPDATA%\Shima\consent.json` (machine-local, like the plugins): per id the SHA-256 of what the plugin may do (`id`, `entry` program + args, `permissions`, `uriSchemes`, `limits`, secret keys), the identity of the plugin folder approved (volume + file index) and enabled. A manifest whose hash differs (an update that asks for more) is Pending again until re-approved. Name, version, description and the other settings don't count; neither do the program's bytes: replacing the exe or its scripts is not re-checked (hashing them would ask for a new approval on every build), and the consent dialog says so |
| Removed plugins | deleting a plugin's folder deletes nothing else: its consent record, secrets, settings and data stay, unused, and shima-settings lists them under "Registros sin plugin" with a "Limpiar" button. A built-in's settings and data are never listed there (it has no folder to remove). A folder installed again under the same id is a new folder, so the old record never approves it: it is Pending |
| User actions | approve, disable / enable, revoke (the island stops the plugin first, then its secrets are deleted; a failed delete is reported with the folder to clean by hand), clear the records of a removed plugin |
| Dev only | `shima.exe --plugin <dir>` loads a folder **without consent**: refused unless `SHIMA_DEV=1`. `shima-settings --approve / --set / --set-secret` (test CLI, same calls as the window) only work with `--data-dir <dir>` or `SHIMA_DATA_DIR` |
| Data folders | `SHIMA_DATA_DIR=<dir>` moves all of Shima's data under `<dir>\Local` and `<dir>\Roaming` (tests never touch the real one) |

## Built-in plugins

Shima's own features (the clock and music now; Windows notifications later) are plugins on this
same protocol, compiled into `shima.exe`:

| Rule | Value |
|---|---|
| Transport | each runs on its own thread of the island and speaks the same JSON-RPC lines through an in-process link instead of pipes: same framing and 256 KiB cap, same session (handshake, ping, timeouts, shutdown), same input budget and Flooding rule, same view/alert validation, rate limits and permission checks, same 100 ms write timeout (64 KiB left unread = hung). Written with the Rust SDK (`shima_plugin::serve`) |
| Manifest | embedded, same fields and checks, except `version`: always Shima's own (the embedded JSON has none); `"entry": "builtin"` (refused in any plugin folder, so nothing installed runs inside the island). An installed folder with a built-in's id is not loaded |
| Trust | part of the app: no consent dialog. They still declare their permissions; shima-settings lists them with an "Integrado" badge and they can be turned off (`disabledBuiltins` in the island settings), never revoked or removed |
| Supervision | as any plugin: a panic is caught on its thread and ends it like a crash (EOF, exit code 101): restart with backoff, Failed after 5 crashes in 180 s. No Job Object (it shares the island's process): a hung built-in (missed pings, unread input) can't be killed, only abandoned: its output is cut where it writes it (it no longer wakes the island) and its `Stop` is set; once 2 of its abandoned threads are still running it is Failed (`built-in hung`) and never started again, since each retry would leave one more thread behind (a reload or turning it on again fails the same way while they run) |
| Own threads (`Stop`) | a built-in's restart is a new run in the same process, so whatever it starts must end with the run. `host.stop()` (SDK) is a token set when the run is over: by the SDK when `serve` returns or unwinds, by the host when it kills or abandons the run or the island exits. Every thread of its own (e.g. a WinRT event thread holding a `Waker`) waits on it (`Stop::wait(timeout)`, or on Windows `Stop::event()`, a manual-reset event for `WaitForMultipleObjects` beside its own handles) and returns once it is set. No state in a `static` (an `Arc<Mutex<_>>` there outlives the run and a panic poisons it for every later one): keep it in the `Plugin` value, built afresh per run |
| `pid` | none: `null` in `plugins`. It runs in the island's process, so nothing (a kill, `job-check`, a test script) may act on a pid for it |
| Order | after the installed plugins until the user moves it (`pluginOrder`, see Island settings): a plugin the user installed was picked on purpose. Plugins `pluginOrder` doesn't name follow it (installed ones sorted by id, then built-ins), the same in the island (whenever it found them) and in shima-settings, whose list numbers only the plugins the island loads (an invalid folder shows unnumbered) |
| `clock` | the pill with relevance 0 (`time` `clock`), and a page with the time and the long date; it publishes one view and never ticks: the host draws once a minute, on the minute, while the clock owns the pill |
| `music` | permissions `media` and `network` (lyrics, below). The session Windows' media controls (SMTC/GSMTC) report: the one that started playing last, else Windows' current one, else the last active. A thread of its own (MTA) sleeps until SMTC raises an event (no polling; ~80 ms to let a burst settle; every async WinRT call bounded to 2 s and then cancelled; the synchronous AppInfo lookup waited for at most 2 s on a helper thread, at most 2 of them alive per process; synchronous getters are not bounded; should the thread end other than by the run's stop, the view says nothing plays), reads only what changed and hands the reading to the plugin, which publishes a view only when the track, state, controls, art, duration or rate change, or the position jumps more than 1.5 s from what the host shows (Windows only reports a snapshot: the position is extrapolated from `LastUpdatedTime` × rate). Pill: the album art (an image of size 24, which the pill's 28 DIP slot draws at 22 DIP, or the `MusicNote` glyph when there is none or two copies of it wouldn't fit the 32 KiB view with the lyrics window cut down to 24 lines) and the title as the app sends it (" - Topic" only is dropped from the artist; title only, no " · Artist"); while paused, a trailing `Pause` glyph (size 16, tertiary, labelled "En pausa"/"Paused"; no extra frame: the state change already republishes the view). Not playing (Paused, Changing, Stopped) shows only once it has lasted 1 s, and so does a track change while not playing: a player changing tracks passes through Changing or a short pause, so the last playing view stays and, if it plays again within that second (same or next track), the view goes straight there in one publish. A new playing track whose art the source is still looking for waits up to 300 ms for it before its first view (then it goes out with the glyph). Both waits are deadlines of the built-in's own tick on the monotonic clock (no polling, no extra thread); relevance 40 playing, 10 paused; a track this run saw pause stops claiming the pill 5 minutes after it paused (not after it was shown; monotonic clock; the view has no `pill`), so the clock comes back whatever the order, and one already paused when the run first read it (island start, built-in restart or re-enable, a switch to a session paused all along) claims none. While paused without a new timeline from the app, the page stays where the host was showing it. Never ticks: 0 frames while collapsed. Page: `now_playing` with art, title, artist, the host-advanced position (with `rate`, sent clamped to 1/16..16), and only the buttons the app enables; below, the app's name (left out when an untitled track already shows it as its title). The app's name: for a packaged app (AUMID `<family>!<app>`) the name Windows registers for it (`AppInfo.GetFromAppUserModelId(..).DisplayInfo.DisplayName`, looked up once per app on a short MTA thread, waited for at most 2 s); else a small table of browsers and players (`msedgewebview2` before `msedge`: a WebView2 host reads "WebView2", never "Edge"); else the exe's stem as it is (`player-rs.exe` → `player-rs`). No other process is ever opened for it. Controls (`prev.<n>` / `toggle.<n>` / `next.<n>`, `n` naming the session shown when the view was made, and so does the node id `np<n>` its control boxes are named after) only ever reach that session; no seek. Art: the app's thumbnail (at most 2 MB) decoded by Windows' codec for the container its first bytes name (PNG, JPEG, BMP, GIF; never by sniffing; at most 4096 px a side and 4:1, and 1536 × 1536 px unless it is a baseline JPEG or a non-interlaced PNG, which WIC decodes without holding the whole picture), scaled so its short side is 96 px (the scaler right after the decoder, so JPEG decodes at a reduced size), centre-cropped square and re-encoded as JPEG (quality 0.8, lower while over 12 KiB) into a `data:` URI; cached by a hash of the bytes; read again up to 4 times 700 ms apart after a track change (browsers send the picture late), a failed read of the properties counting as one, and at most 4 more times per track on later property events. Titles, artists and names lose control characters before the 1 KiB cut. **Synced lyrics** (permission `network`, `network.hosts: ["lrclib.net"]`; settings `lyricsOnline` "Letras en línea (lrclib.net)" off by default, `lyricsInPill` "Letras en la pastilla" on, `lyricsFolder` "Carpeta de letras (.lrc)"): sent as the page's `now_playing.lyrics` (see Media), on the pill while it plays when `lyricsInPill`. Sources, in order: a `<Artist> - <Title>.lrc` in the folder (matched after the same normalization as the lookup; UTF-8, or UTF-16 with its byte-order mark — a file in any other encoding is skipped and counted once in the log, never shown garbled; `[mm:ss.xx]`, several timestamps per line, `[offset:]`, word-level tags dropped), the cache (`%LOCALAPPDATA%\Shima\plugins\music\lyrics\`, one JSON per track key = artist + title + duration in 2 s steps, the neighbouring steps looked up too so a length read either side of a step boundary is the same song for the cache, the offset and "Letra equivocada"; synced lyrics kept until evicted, "none we trust" (lyrics without one timed line included) kept 7 days, least recently used out past 20 MB; read even with online lyrics off), then, only with `lyricsOnline`, LRCLIB (`/api/get` with title, artist, album and the duration; on 404 one `/api/v2/search` and `/api/get/{id}` of the one candidate that scores ≥ 0.85 with no different song within 0.02: same title and artist within 5 s, no remix/cover/instrumental/live mismatch; `syncedLyrics` only, plain lyrics are never shown as synced). The lookup runs on the built-in's own thread (`builtin-music-lyrics`, asleep on a condition variable until a track arrives, woken by the run's stop): 1.5 s after the track changes, one request at a time and ~250 ms apart, at most 3 per track, `Retry-After` honoured (+ up to 30 % jitter; longer than 60 s holds every lookup back that long, at most an hour), WinHTTP with the system's TLS and proxy, no redirects (a 3xx counts as no answer) and no cookies, 5/5/5/10 s timeouts and 20 s for a whole answer, User-Agent `Shima/<version> (https://github.com/rauldev-yoru/shima)` and, when the build sets `SHIMA_LRCLIB_APP_ID`, `Lrclib-App-Id`. Tracks without a duration or longer than 15 minutes are never looked up. With online lyrics off and nothing local or cached, the page offers "Activar letras" with what it sends (title, artist, album, duration and the IP, to lrclib.net); its click stores `lyricsOnline` through `settings/set`. Under lyrics shown: "−0,5 s" / "+0,5 s" (the song's offset, which also keeps that LRCLIB record for the song) and "Letra equivocada" (hidden for that song, the LRCLIB record kept with it as wrong for that song only: the same record may be right for another), kept in the plugin's data folder (`lyrics.json`). Every view carries the position of the moment it is sent, also one no reading caused (lyrics arriving, a button, a settings change, the next lyrics window): the host anchors the position at each view it receives. Over 32 KiB, the lyrics are cut to a window around the position first (down to 24 lines; published again two lines before it ends), then the pill's art becomes the glyph, then the page's art goes. The control pipe's `state` counts the process's requests to lrclib.net (`lyrics_requests`). Without online lyrics nothing leaves the PC |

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
| `initialize` | H→P | request | `{protocolVersion, host:{name,version}, plugin:{id, dataDir}, capabilities, locale, theme, settings}` → `{protocolVersion, capabilities:{settingsHotReload?, hostVisibility?}, pluginInfo:{name,version}}` | — |
| `initialized` | H→P | notification | `{}` | — |
| `shutdown` | H→P | request | `{}` → `null` | — |
| `ping` | both | request | `{}` → `{}` | — |
| `action/invoke` | H→P | request | `{id}` → anything (`{}`); the opaque id of a `command` action the user clicked, nothing else. An error answer (unknown id: `-32602`) or no answer in 15 s is logged, never a crash | — |
| `host/visibility` | H→P | notification | `{visible}`: the plugin's page went on / off screen. Only to plugins that answered `initialize` with `hostVisibility: true`; hidden until the first `{visible: true}`. Lets a plugin publish less while nobody looks | — |
| `$/cancel` | both | notification | `{id}`; the receiver still answers the request (result or `-32800`) | — |
| `ui/update` | P→H | notification | full `view/1` snapshot (below) | — |
| `alert/raise` | P→H | request | `alert/1` (below) → `{accepted}` (`false` = muted by the user) | `alerts` |
| `alert/clear` | P→H | notification | `{key}` | `alerts` |
| `log` | P→H | notification | `{level, message}` | — |
| `settings/changed` | H→P | notification | `{settings}` (only to plugins that answered `initialize` with `settingsHotReload: true`; the others are restarted) | — |
| `secrets/get` | P→H | request | `{key}` → `{value}` (`null` when unset) | `secrets` |
| `secrets/set` | P→H | request | `{key, value}` → `{}` (`value: null` deletes) | `secrets.write` |
| `settings/set` | P→H | request | `{key, value}` → `{}`: one of its own non-secret settings stored as the user's (validated against the schema, saved where shima-settings saves it); a hot-reloading plugin then gets `settings/changed`. For a choice the user makes in the plugin's own view (music's "Activar letras") | built-in plugins only (`-32001` for any installed one: it would bypass the user's choices) |

Any other method gets `-32601`. Reserved for later phases (also `-32601` today):
`shell/openUrl`, `clipboard/writeText`, `notifications/posted`, `media/changed`.

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"host":{"name":"shima","version":"0.1.0"},"plugin":{"id":"hello","dataDir":"C:\\Users\\me\\AppData\\Roaming\\Shima\\plugins\\hello\\data"},"capabilities":{"alerts":{},"secrets":{}},"locale":"es-PE","theme":"dark","settings":{"greeting":"Hola","muted":[]}}}
{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"capabilities":{"settingsHotReload":true},"pluginInfo":{"name":"hello","version":"0.1.0"}}}
{"jsonrpc":"2.0","method":"initialized","params":{}}
{"jsonrpc":"2.0","method":"ui/update","params":{"shima":"view/1","rev":4,"pill":{"relevance":10,"center":{"type":"text","text":"Hola · 3"}},"pages":[{"id":"main","title":"Hello","body":[{"type":"kv","id":"count","items":[{"k":"Contador","v":"3"}]}]}]}}
{"jsonrpc":"2.0","id":7,"method":"alert/raise","params":{"key":"disk-full","severity":"warn","title":"Disco casi lleno","ttl_s":60}}
{"jsonrpc":"2.0","id":7,"result":{"accepted":true}}
{"jsonrpc":"2.0","method":"alert/clear","params":{"key":"disk-full"}}
{"jsonrpc":"2.0","id":8,"method":"secrets/get","params":{"key":"token"}}
{"jsonrpc":"2.0","id":8,"result":{"value":null}}
{"jsonrpc":"2.0","method":"settings/changed","params":{"settings":{"greeting":"Buenas","muted":[{"pattern":"disk*","until":1800028800000}]}}}
{"jsonrpc":"2.0","id":9,"method":"ping","params":{}}
{"jsonrpc":"2.0","method":"$/cancel","params":{"id":9}}
{"jsonrpc":"2.0","id":9,"error":{"code":-32800,"message":"cancelled"}}
```

## Views and alerts

| Payload | Rules (validated by the host; an invalid snapshot is dropped whole) |
|---|---|
| `ui/update` = `view/1` | `{"shima":"view/1", "rev", "pill"?, "pages"?}`. Every update is the **whole** view; `rev` must grow (it restarts at 1 after a restart). ≤ 32 KiB, 200 nodes, depth 4, 3 pages, 12 rows / 3 buttons per page. 13 components (`text icon badge dot progress ring time row kv button now_playing image empty`) + layout (`stack section spacer divider`); non-text elements need a `label`. ≤ 4 updates/s (burst 8): extra ones are coalesced, the newest wins |
| `alert/raise` = `alert/1` | `{key, severity: info\|warn\|crit, title, body?, ttl_s?, sticky?, cooldown_s?, since?, icon?, label?, actions?}`; `key` without `/`; ≤ 4 KiB, ≤ 3 actions; ≤ 10 per minute (`-32003`), an escalation of a live key always passes. Each action is `{id, text, kind, …}` with the action's own fields beside `id` and `text`; for `kind: "command"` the opaque command id goes in `command` (any characters, 1–128 bytes) and defaults to the action's `id`: `{"id": "retry", "text": "Retry", "kind": "command"}` sends `action/invoke {"id": "retry"}` |
| identity | the host keys views and alerts by the manifest `id` of the process that sent them; a `plugin` field in the payload is ignored |
| image sources (`image.src`, `now_playing.art.src`) | PNG or JPEG, ≤ 256 KiB and ≤ 128 px a side, never a URL: `data:image/png\|jpeg;base64,…`, or `plugin://<path>`, a file of the plugin's own folder (relative, `/`-separated, no empty, `.` or `..` segments, no `\` or `:`; canonical path checked to stay inside the folder, so links and junctions can't lead out). The host reads each `plugin://` file once per run (again after a restart) on a loader thread, never on the UI thread, and then draws it like the `data:` bytes; until it is read, and when it can't be (missing, too big, not a PNG/JPEG, outside the folder; logged in the plugin's log; at most 32 distinct files per run), the image's place shows the generic glyph on a plate. Built-in plugins have no folder: their `plugin://` sources never load |

## What the island shows

| Surface | Content |
|---|---|
| Shape | the user's *Estilo* (shima-settings, applied at once): **island** (default), floating 6 DIP below the edge with all corners rounded, or **notch**, flush with the top edge of the monitor, flared top corners (they take clicks like the body) and rounded bottom corners. Same sizes and layout in both; a plugin can't tell them apart |
| Closed pill | slots: `leading`/`minimal` take icon, dot, ring or image; `center` text, time or now_playing; `trailing` badge, dot, ring, time, text or icon (icon since F3b, for a state glyph such as music's pause). The `pill` of ONE plugin, the one with the highest `relevance` (ties: the plugin higher in the user's order, then the earliest claim), and `+N` for the others. Relevance 0 (also the default when `relevance` is omitted) is a fallback claim, for any plugin: it owns the pill only while nobody claims above 0 and never counts in `+N` (the built-in clock uses it). Changed in F3a: 0 no longer means "no pill"; a plugin that doesn't want the pill omits `pill` (e.g. music paused for a while), since a 0 claim higher in the user's order would still take it from the clock. No claim at all: an empty capsule of the same size. A small dot when live alerts wait off the banner (`info` alerts only ever show there). Resting the mouse on it for the system hover time (400 ms by default) opens the expanded view on that plugin (its `pill.action` `open_page`, if any) and starts the `onDemand` plugins; a pointer that only passes over it opens and starts nothing. Leaving closes it after 300 ms, whatever was clicked on it meanwhile (a click before the hover time counts as resting); only the control pipe's `expand` stays open until the mouse has been on it |
| Expanded view | one tab per approved plugin or enabled built-in, in the user's order (its `icon.svg`, its name; a plugin with several pages names the one shown — just once when that page's title is the plugin's name, case and surrounding spaces ignored —, and a click on its open tab shows the next) and the settings gear; below, the page, up to 360 DIP tall without scrolling. A plugin that is starting, restarting, stopped, failed or waiting for settings shows that state instead (the base `empty` design); a view older than `stale_after_s` is marked "desactualizado". A view update that changes the open page's height redraws it at the new size in one frame once the page has finished opening (no spring, no fade); an identical update draws nothing |
| Alert banner | the most important alert (severity, then the plugin's place in the user's order — shima-settings' list, "Subir" / "Bajar", applied at once —, then age; Shima's own alerts, from the host or the dev pipe, rank 0 and so go first at equal severity) and `+N`; `warn` pops for its `ttl_s` (at least 6 s), `crit` stays until dismissed, `info` never pops. Default glyphs: `Warning` for warn, `Error` for crit (same size). Hovered (same intent as the pill), it shows up to 2 of its actions and the host's snooze (15 min), mute (1 h / 8 h / for ever: written to the plugin's `muted` list, sent to a hot-reload plugin with `settings/changed`; only on a plugin's alerts) and dismiss (starts `cooldown_s`). A click on it opens the plugin's tab. While the pointer rests on it its time stops (and it stays at least 3 s once the pointer leaves); a click counts only for the alert that was on screen when it was made, and for 400 ms after the banner changes under the pointer clicks on it are ignored (an open mute menu closes with the alert it belonged to) |
| A plugin's alerts and pill | stay while it restarts after a crash (backoff up to 60 s), so a `crit` does not vanish with one crash and pop again; they are cleared when it ends Failed, is stopped (island quit, disabled, reloaded, a settings change that restarts it) or its consent is revoked |
| Host alerts | when a plugin ends Failed ("El plugin «name» falló", `warn` with the `Error` glyph; a click opens its tab) or waits for settings ("Falta configurar «name»"; a click opens shima-settings on that plugin, or selects it in the settings window already open) the host raises one `warn` of its own, updated in place if raised again and cleared once the plugin runs again or its manifest is replaced. They offer no mute (the host keeps no mute rules) |
| Media | `now_playing`'s position is advanced by the host while `playing`, at `rate` (optional, `1/16 <= rate <= 16`, default 1; anything else, NaN included, refuses the view), and its bar and times are drawn only on a visible page (one frame per shown second); without `duration_s` there is no bar. When the node has an explicit `id`, its control boxes are `<id>/Previous`, `<id>/Play` or `<id>/Pause`, `<id>/Next` (else positional). `lyrics` (optional): `{"lines": [{"t_ms", "text"}], "offset_ms", "pill"}` — at most 300 lines and 16 KiB as JSON, sorted by `t_ms`, each text at most 200 bytes (UTF-8 bytes: 66 kanji, not 200) without control characters (empty = an instrumental part), `offset_ms` within ±30 s (> 0 shows the lines earlier); anything else refuses the view. The host picks the line on the same clock as the position (position anchor, `rate`, playing or paused): a line is sung from its `t_ms` until the next one, at most 8 s (then a gap). The page shows the previous line dimmed, the one being sung (up to 2 lines, centred in a band of two; `…` in a gap or before the first) and the next one dimmed, in a block of the same height for every line. With `pill: true`, while playing, the line being sung replaces the plugin's own pill `center` when it owns the pill (gaps and pauses show the `center`). Frames: one per line change (a one-shot timer to the next one), none between lines or while paused; no crossfade. Kana mark the text `ja-JP` for the renderer (any text, not only lyrics) so kanji take Japanese glyph forms |
| Time | `time` nodes are advanced by the host. Formats: `relative`, `elapsed`, `countdown` (need `since` / `until`), `clock` (the user's Windows short time, without seconds: 12 or 24 h as set in Settings > Time & language) and `date` (the user's long date); without an instant `clock` changes on the minute and `date` at midnight. A time set, a time-zone or regional-format change and a resume from sleep lay the island out again and re-arm its timer. The box of a `time` node is named by the text it shows |
| Redraws | a change is laid out again only when it touches the surface on screen, and drawn only when the result differs; time nodes, countdowns, the banner's time and staleness are advanced by the host with one one-shot timer; a `dot` with `pulse` pulses 3 times and an indeterminate `progress` sweeps (at most 30 s) only while visible and never with Windows' animations turned off; a node that changes on screen starts again (only that node, at most once a minute). High contrast uses the system colours |
| Full screen, locked, display off | while a full-screen app holds the island's monitor (a borderless or exclusive-mode game, a full-screen video, a slide show; not a maximized window, not a full-screen app on another monitor) the island is hidden; while the session is locked or the display is off it is not drawn. Plugins keep running and their views are kept; no page counts as visible (`hostVisibility` plugins are told), host-advanced values stop and catch up when the island is back; alerts wait (none pops, a `crit` included) and the most important one pops when it comes back. Windows' presentation mode, quiet time (Focus) and nobody there (screen saver, locked) still hold banners back as before |
| Clicks | resolved by the position of the press and the release (the same box under both) on the frame on screen, never by an earlier hover; explicit node, page and alert-action ids may not contain `/` or `:` (`:` names the host's own boxes, e.g. `host:settings`, `tab:<id>`) |
| Settings window | one per data folder: a second launch hands its `--open <id>` to the running window over a user-only named pipe and exits. A request from a process inside a plugin's Job is refused, and a launch only talks to a pipe served by the same `shima-settings.exe` (anything else squatting the name gets nothing; the launch opens its own window). A request for the plugin already shown keeps what is being typed; with a consent dialog open or unsaved changes the window shows "Se pidió abrir «id»" instead of switching |

| Action (always a click) | What the host does |
|---|---|
| `open_url` | checked again (https only, no `user@`, no quotes or spaces) and opened with the default browser (`ShellExecuteW`); a failure is logged with the host only and shown as a short host alert |
| `open_uri` | checked again against the manifest's `uriSchemes` (at least 2 characters — one letter is a drive for the shell —, never `ms-*`, `microsoft-*`, `shell:`, `file:`, `its:`, `mk:`, `hcp:`, `res:`, `about:`, `jar:`, `ldap:`, `telnet:`, `rlogin:`, `tn3270:`…) and, at click time, against Windows: the scheme must be a registered URL protocol (`HKCR\<scheme>` with `URL Protocol`). The first time a plugin uses a scheme the island asks "¿Abrir <scheme>: de «name»?" (`<scheme>://` when the URI has `//`; Abrir / Cancelar); the yes is kept in the island's own `%LOCALAPPDATA%\Shima\schemes.json` (`{id: {hash, approvedAt, schemes}}`, written only by the island), valid while hash and approval time match the plugin's consent record: revoked or approved again, it is asked again |
| `copy` | needs `clipboard.write`; at most 4 KiB, as text, from a helper thread (another app holding the clipboard can't freeze the island; 5 tries 20 ms apart, then a short host alert). `"sensitive": true` (a one-time code, a token) also sets `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0` and `CanUploadToCloudClipboard = 0`: kept out of Windows' clipboard history, cloud sync and clipboard monitors |
| `command` | `action/invoke {id}` to the plugin (in an alert: its `command`, else its `id`) |
| `open_page` | shows that page of the plugin |
| `host` (`dismiss` / `mute` / `snooze`) | the banner's controls |

## Settings

`settings` in the manifest is a restricted JSON Schema 2020-12 document, validated by the host
(no schema engine) and drawn by `shima-settings.exe`:

| Property | Keywords | Widget |
|---|---|---|
| `{"type": "string"}` | `minLength`, `maxLength` (≤ 8192), `format: "uri"` | text field |
| `{"type": "string", "enum": [...]}` | 1–32 options | list |
| `{"type": "string", "writeOnly": true}` | — (a **secret**: ≤ 16 KiB, never shown back) | password field |
| `{"type": "integer" \| "number"}` | `minimum`, `maximum` | text field |
| `{"type": "boolean"}` | — | checkbox |

Every property may have `title`, `description`, `default`; the object may list `required`.
Top level: `{"type": "object", "properties": {...}, "required": [...]}`, at most 32 flat
properties named `^[A-Za-z][A-Za-z0-9_-]{0,63}$` (unique ignoring case); anything else is
rejected. `muted` is reserved.

| Rule | Value |
|---|---|
| Storage | values in `%APPDATA%\Shima\plugins\<id>\settings.json`; secrets in DPAPI (below) |
| What the plugin gets | `initialize.settings` and `settings/changed`: every non-secret value (stored, else `default`) plus `muted` (the user's alert mutes still in force: `[{pattern, until}]`, `pattern` an exact key or `prefix*`, `until` Unix ms or `null` = for ever) |
| Mutes | set in shima-settings (1 h / 8 h / for ever); the host drops a muted `alert/raise` (`{accepted: false}`) and clears matching live alerts |
| Change | hot (`settings/changed`) when the plugin declared `settingsHotReload`, else a restart |
| Not runnable | an invalid stored value, a missing `required` value or a missing `required` secret: the plugin waits in `NeedsSettings` ("Falta configurar" in shima-settings; `last_error` lists the fields) without starting, and starts once shima-settings saves what it needs. Not a crash: no backoff, no restart count |
| Island settings | `%APPDATA%\Shima\settings.json`: global quiet hours (`HH:MM`–`HH:MM`) and whether `crit` alerts pass them (default yes); `pluginOrder` (the user's order; plugins it doesn't name follow it: installed ones, then built-ins); `disabledBuiltins`; `style` (`island`, the default, or `notch`; absent until the user picks one, so it follows the default; an unknown value acts as the default and is kept as written) |

## Secrets

| Rule | Value |
|---|---|
| Store | DPAPI `CryptProtectData` for the current user (never `LOCAL_MACHINE`), entropy `shima:<id>:` + a random salt per plugin (a new one after a revoke); one blob per key in `%LOCALAPPDATA%\Shima\secrets\<id>\` |
| Who writes | the user in shima-settings (shown only as "guardado"), or the plugin with `secrets/set` (at most 10 per minute, `-32003` past it) |
| Who reads | the plugin, with `secrets/get`, only for keys its manifest declares (`writeOnly` settings; never a Windows device name) |
| Never | in environment variables, command lines, `initialize` or `settings/changed` |
| Logs | every value the plugin holds (stored, read or written; ≥ 4 characters), and its JSON-escaped form, is replaced by `[redacted]` in its log, stderr included, from before the process starts. Values are only added (an old token the plugin still holds stays redacted after a new one is saved), the 64 most recent per plugin, the longest replaced first |
| Memory | decrypted values are wiped when dropped (the host's copies, the redaction list, the settings window's input) |
| Honesty | DPAPI binds the blobs to the user, not to Shima: any process of the same user could decrypt them, as it could read the plugin's memory |

## Errors

| Code | Name | When |
|---|---|---|
| -32700 | Parse error | line is not JSON |
| -32600 | Invalid request | batch, `jsonrpc` ≠ `"2.0"`, bad id |
| -32601 | Method not found | unknown or not-yet-available method |
| -32602 | Invalid params | bad payload; protocol version mismatch (with `data.supported`) |
| -32800 | Request cancelled | answer to a cancelled request |
| -32001 | Permission denied | method needs a permission the manifest lacks (`data.permission`), or a secret key it doesn't declare (`data.key`) |
| -32002 | Not initialized | call before `initialized` (or while shutting down) |
| -32003 | Rate limited | `alert/raise` over 10/min, `secrets/set` over 10/min |
| -32004 | Payload too large | `alert/raise` over 4 KiB, a secret over 16 KiB |
| -32005 | Unavailable | a host service failed (e.g. the secret store could not decrypt) |

## What the host does

| Topic | Behaviour |
|---|---|
| Isolation (Windows) | one Job Object per plugin, the process is created inside it (`PROC_THREAD_ATTRIBUTE_JOB_LIST`), inherits only its 3 pipes, no window. Limits: kill on close, no crash dialog, memory of the whole Job, hard CPU cap, process count. stdin is a named pipe with a random 128-bit name and a current-user-only DACL |
| Crash | restart after 1, 2, 4 … 60 s; the backoff resets after 10 min running; **5 crashes within 180 s → Failed** (no more restarts). Exit is detected by a wait on the process handle (Job IOCP messages are not guaranteed) or stdout's EOF |
| Hang | 3 missed pings in a row (~75 s after the last line from the plugin), or stdin not drained (a write waits at most 100 ms) → killed and restarted like a crash |
| Input budget | per plugin, stdout and stderr separately: 200 lines/s and 1 MiB/s (one second of burst). Past it the host stops reading, so the plugin blocks on its own pipe; stdout over budget for 10 s without recovering = `Flooding` → restarted like a crash. A `ui/update` line over 32 KiB + 256 B is refused (`-32004`) before its view is parsed |
| UI thread | never blocks on a plugin: processes are created on a spawner thread (the antivirus may hold a new exe inside `CreateProcessW` for seconds; starts queue behind it and the plugin's clocks start once it exists); one stdin write waits at most 100 ms; a kill doesn't wait (the Job ends the tree), except up to 100 ms for the exit code of a process that is already exiting; plugin events are handled in batches of 64 between input, paint and timers |
| Memory | the plugin's processes together over the Job's limit → the plugin is restarted |
| States (control pipe `\\.\pipe\shima-control-<hash of the user's SID>`, `plugins`; `boxes` lists what is on screen; with `SHIMA_DEV=1`, `invoke <box id>`, `tap <x> <y>` (press + release at that point of the frame, by position and behind the input guard, like the mouse), `hover on\|off` (through the hover intent: it opens after the hover time, closes after the grace), `raise <severity> <key> [<plugin>]`, `sim timechange\|resume\|intl\|workarea\|lock\|unlock\|display-off\|display-on\|endsession\|taskbar-created` (that system message posted to the island's own window, or to the tray icon's), `sim foreground <hwnd>\|off` (full screen judged on that window) and `tray settings\|hide\|show\|autostart\|quit\|menu` (the tray menu's entries) drive it like a mouse for tests; `state`'s `guard_until_ms` says until when such clicks on a banner that just changed are ignored, its `lyrics_requests` how many requests the process sent to lrclib.net; `--dev-presence free\|quiet\|busy` pins Windows' notification state; `SHIMA_DEV_MUSIC_HOLD_MS` shortens the music built-in's 5-minute hold) | `Pending` (not approved, or changed since), `Disabled`, `Stopped`, `Starting`, `Running`, `Restarting`, `Stopping`, `NeedsSettings` (approved, waiting for required settings or secrets), `Failed` + `consent` (`dev`/`builtin`/`pending`/`changed`/`disabled`/`approved`), `builtin`, `rank` (place in the user's order), pid (`null` for a built-in), restarts, last error, view rev, `hot_reload`, live alert keys. `view <id>` (the plugin's last view) is a debugging command. A client process inside any plugin's Job gets `{"ok":false,"error":"denied: …"}` for every command (a plugin runs as the user, so the pipe's DACL alone would let it quit the island or reload plugins) |
| Honesty | the manifest does not sandbox a native process: it runs with the user's rights. Shima enforces only what passes through Shima |

## Checking a plugin

```
shima --plugin-check <plugin folder>
PASS manifest id=hello-py ...
PASS handshake protocolVersion=Some(1) 20 ms
PASS ui-update first rev=1 views=1
PASS secrets secrets/get key=token answered (1 calls)
PASS settings-changed plugin answers after settings/changed: true
PASS host-visibility plugin answers after host/visibility: true
PASS action-invoke error -32601
PASS ping / cancel / unknown-method
PASS alert 1 alert/raise valid
PASS shutdown / stdout-protocol-only / version-mismatch
RESULT PASS
```

Runs on Linux and Windows; on Linux `x.exe` entries run the native `x`. It hands over the
schema's defaults as `settings`, answers `alert/raise` and `secrets/*` with the host's own code
(same errors; secrets from an empty in-memory store), only without the per-minute rate limit, and
sends `settings/changed` when the plugin declares `settingsHotReload`. With the `alerts`
permission it waits up to 10 s for a first `alert/raise`; every one sent during the run must be
valid (`FAIL` otherwise), and a plugin that raised none is a `SKIP alert`, not a failure (it may
alert only on real conditions).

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

`Host`: `update(View)`, `raise(&AlertSpec) -> Result<bool>`, `clear(key)`, `log(level, msg)`,
`get_secret(key) -> Result<Option<String>>`, `set_secret(key, Option<&str>)`,
`tick_in(Option<Duration>)` (from any callback: the next `tick` runs that long from now, `None`
= no tick; it overrides what the callback returns, e.g. an `action` that starts a timer). `Plugin` may
override `hot_reload() -> bool` (declares `settingsHotReload`) and `settings_changed(host,
&settings)`, `action(host, id) -> bool` (a clicked `command`; `false` = not ours) and
`wants_visibility() -> bool` (declares `hostVisibility`) with `visibility(host, visible) ->
Option<Duration>` (the next tick), and `woken(host) -> Option<Duration>`: a thread of the
plugin's own (a system event source, a network poller) holds `host.waker()` and calls
`Waker::wake()`; `woken` then runs on the plugin's thread (wakes in a burst coalesce). Such a
thread also holds `host.stop()` and ends once `Stop` is set (`wait(timeout)`, `is_set()`, on
Windows `event()`): `serve` sets it when it returns, and for a built-in the host sets it when it
ends the run (see Built-in plugins).
`InitializeParams::settings` has the values at start. `run` serves stdin/stdout; `serve(name,
version, plugin, link)` serves an in-process `Link` from `shima_plugin::link(out)` (what Shima's
built-ins use; the host end, `Feed`, frames and caps lines like a pipe). `link`, `Feed` and
`FEED_CAP` are for the host: a plugin binary only calls `run`.
`update` sends at most one view per 250 ms (the host's 4/s); closer calls are coalesced and the
newest goes out when the interval ends.
The SDK answers `initialize` / `ping` / `shutdown` / `action/invoke` / unknown methods itself.
Full example: `examples/hello` (a `greeting` setting applied live, whether the `token` secret is
set, a counter that only ticks while its page is on screen, a `command` / `open_uri` / `copy`
button each, an `icon.svg`; `--crash-after <s>` / `--hang-after <s>` exercise supervision).

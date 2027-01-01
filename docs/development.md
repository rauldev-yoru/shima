# Shima — development guide

Everything about building, testing and debugging Shima itself: crates, command-line modes, the
control pipe, daily-use internals, the file map and the PC test loop. For what Shima is, see the
[README](../README.md); for writing plugins, the [plugin guide](plugins/README.md) and the
normative [protocol spec](plugin-protocol.md).

## Workspace

| Crate | What |
|---|---|
| `crates/shima-core` | Portable core, no Windows code: view schema `view/1` (13 components + 4 layout primitives), strict validation with caps, layout in DIPs behind a `TextMeasure` trait, diff by node id, rate limits, alert queue, pill arbitration, host-advanced time. Selftest fixtures (`fixtures/*.json`). All unit-tested on Linux. |
| `crates/shima-store` | On-disk state shared by both exes: data folders (`SHIMA_DATA_DIR` override), plugin discovery, consent / settings files, DPAPI secrets, the island pipe client. |
| `crates/shima` | `shima.exe`, the resident island: DirectComposition + Direct2D/DirectWrite, plugin host (processes and, in-process, the built-in plugins), pipe, tray icon, `--install` / `--uninstall`, `--selftest`, `--identity-check`, `--clock-check`, `--media-check`. Does not link egui. |
| `crates/shima-settings` | `shima-settings.exe`, the on-demand settings window (egui/eframe, Spanish, every widget with an accessible name): built-in and installed plugins in the user's order ("Subir" / "Bajar", "Buscar plugins", read again when the window gets the focus back), consent dialog, settings form from the manifest schema, secrets, alert mutes, quiet hours. kittest tests + PNG snapshots. |
| `crates/shima-plugin` | Rust SDK for plugins: the loop of protocol v1 (handshake, ping, cancel, shutdown, `settings/changed`) over stdio (`run`) or an in-process link (`serve`, what built-ins use), a `Waker` for the plugin's own threads, `Host::tick_in` to arm the next tick from any callback, `secrets/get|set` helpers, typed views/alerts from `shima-core`, no async runtime. |
| `crates/shima-fs-fixture` | Dev only, never shipped: `shima-fs-fixture.exe`, test windows for the full-screen checks (borderless over a monitor, maximized, maximized over an auto-hidden taskbar, cloaked), nearly invisible, click-through, at the bottom of the z-order and never activated; scripted on stdin (`./dev.sh pc-fullscreen`). |
| `crates/shima-smtc-fixture` | Dev only, never shipped: `shima-smtc-fixture.exe`, a SILENT media session (hidden window + `ISystemMediaTransportControlsInterop::GetForWindow`) with fake metadata, a generated thumbnail and a timeline, scripted on stdin; logs the transport buttons it receives (`./dev.sh pc-music`). |
| `examples/hello`, `examples/hello-py` | Example plugins with one setting (`greeting`, applied live) and one secret (`token`: the view only says whether it is set): Rust on the SDK and about 110 lines of stdlib Python without SDK (both take `--crash-after` / `--hang-after`; hello-py also `--flood`, `--spam`, `--steady` and `--flap`, where `--flap` implies a still counter). |

Plugins: spec in [`docs/plugin-protocol.md`](plugin-protocol.md) (JSON-RPC 2.0 over stdio, one
message per line), JSON Schemas in `schemas/`.

## Modes

| Command | What |
|---|---|
| `shima.exe [--d3d warp\|hw] [--plugin <dir>]... [--dev-ping-idle-ms <ms>] [--dev-dry-effects] [--dev-presence free\|quiet\|busy]` | Resident island (topmost no-activate popup, Direct2D into DirectComposition on a WARP D3D11 device unless `--d3d hw` / `SHIMA_D3D=hw`, idle draws nothing; the clock draws once a minute, on the minute, while it owns the pill; hidden over a full-screen app on its monitor, see below) that hosts the built-in plugins (on threads, see § Built-in plugins of the protocol doc) and the installed plugins the user approved as supervised processes and paints their views: see [`docs/plugin-protocol.md`](plugin-protocol.md) § Install and consent, § What the host does, § What the island shows. Development only, refused unless `SHIMA_DEV=1`: `--plugin <dir>` loads a folder **without consent**; `--dev-dry-effects` reports `open_url` / `open_uri` / `copy` clicks instead of performing them; `--dev-presence` pins Windows' notification state instead of reading it (test runs on a used PC). |
| `shima.exe --plugin-check <dir>` | Protocol conformance run of one plugin (handshake, view, alerts sent during the run (none = `SKIP`), ping, cancel, unknown method, shutdown, version mismatch): `PASS/FAIL/SKIP` lines + `RESULT`. Any OS. |
| `shima.exe --selftest <dir>` | Offscreen PNGs via a WIC bitmap (no window): the live island's surfaces composed like the window does (pill with owner / `+N` / dot, tabs with each plugin state, hover, stale, banners incl. crit, a host alert and the mute menu, the scheme question; the built-in clock's pill and page in a 12 h (en-US) and a 24 h (de-DE) locale through Windows' own formatting, checked to read `2:40 PM` / `14:40`; the empty pill; dark and high contrast) plus every `shima-core` fixture (one per component and per surface) at 96 and 144 DPI, plus both styles' silhouettes (`styles`: notch and island, closed / banner / banner with actions / open, dark and high contrast) at 96, 120, 144 and 192 DPI on a strip that starts at the monitor's edge, checked for paint outside the drawn shape and, for the notch, a fully opaque first row (no anti-aliased seam at the edge). `selftest.json` records per case: painted pixels outside the shape, content outside its layout slots (unclipped second pass), texts that overflow the height the layout gave them, minimum text contrast (>= 4.5:1) and characters no installed UI font has; once: the SVG renderer draws, the crit glyph covers >= 60 % of warn's. Exit 0 = PASS. |
| `shima.exe --selftest <dir> --showcase <file>` | Dev only, for the documentation: the scenes of a showcase file (`crates/shima-core/fixtures/showcase/showcase.json`: made-up plugins, shots of the island composed by the same `ui` code as the live window, animations) at 96 and 144 DPI with the same checks, plus one PNG per frame of the island's shape spring between the shots of each animation in the animation's `style` (the default style, `island`, or `notch`; `showcase.json` lists them with their durations). `./dev.sh pc-docs` runs it and `tools/docs_images.py` turns the PNGs into `docs/images/`. |
| `shima.exe --identity-check <out.json>` | Package identity, notification access and toast count (no notification text). |
| `shima.exe --clock-check` | One JSON line: the clock's text now in the user's Windows formats (`short_time`, `long_date`, `short_time_picture`, `minute`). Reads only. |
| `shima.exe --media-check` | JSON lines about the media sessions Windows reports, read the way the music built-in reads them: app ids (AUMIDs) and the friendly name the island shows for each (with the lookup's ms), states, rate, enabled controls, timeline numbers sampled twice 2 s apart, whether title / artist / album are set (booleans), the thumbnail's bytes and size and whether the art pipeline decodes it, and timings. Never a title, an artist or the art itself; sends nothing to the sessions. |
| `shima.exe --settings` | Starts `shima-settings.exe` from the same folder. |
| `shima.exe --install [--yes]` | Installs (or updates) the build of its own folder for the current user, no admin (refused when run as administrator: the island and its plugins would run elevated; the island itself also exits when started elevated): quits a running Shima of that install or folder through its pipe (checking the exe of the process Windows reports as the pipe's server; after 10 s it asks before terminating it, `--yes` answers), copies both exes as `*.new` and swaps them in (retrying 3 s while the antivirus scans the copy; an exe still in use is moved aside to `*.old`, removed by the next start; a swap that fails leaves the previous exe in place), writes `HKCU\…\Run\Shima` = `"<path>\shima.exe" --autostart` on a first install (an update keeps the user's choice), a Start-menu shortcut (no AppUserModelID) and an Installed-apps entry (per user: name, version, publisher, uninstall and quiet-uninstall commands, size, icon, no modify / repair), then starts it without focus (without `SHIMA_DEV`, `SHIMA_DATA_DIR`, `SHIMA_INSTALL_*` in its environment) and waits up to 15 s for it to answer (the antivirus holds new bytes). If a step fails after the running Shima was quit, that Shima is started again. Never touches `StartupApproved` (a Startup-page disable stays) or the package identity (F4). Text (usage errors included) goes to stdout when there is one, else to message boxes. |
| `shima.exe --uninstall [--yes]` | Quits the installed island, removes the program files, then the `Run` value (only when it starts this install), the shortcut and the Installed-apps entry (a file still open keeps the entry, to try again). Run from the install folder, as Installed apps does, a copy in `%TEMP%` finishes once it ended, only on the install folder and only with the random token this uninstall left in the entry (`Uninstalling`); `--install` and every island start delete such copies whose process ended. Never `%LOCALAPPDATA%\Shima` or `%APPDATA%\Shima`, and says where they stay. Tests: `SHIMA_INSTALL_ROOT=<dir>` + `SHIMA_INSTALL_REG=Software\Shima-Test[\…]` install into a throwaway profile and registry key (both or neither). |
| `shima.exe --autostart` | The island, started by Windows' `Run`: logged; when one already runs, this start just ends. Any other second start asks the running island to open the settings (it passes its foreground right on), only when the pipe's server (as Windows reports it) runs this exe or the installed one. Any other failure to create the pipe is logged and exits with 1. |
| `shima-settings.exe [--data-dir <dir>] [--open <id>]` | The settings window, one per data folder: a second start hands its `--open` plugin to the window already open (the island's "Falta configurar" alert does this). Dev/test CLI with the same model calls: `--approve <id> [--hash <h>]` (approves only the manifest with that consent hash; default the current one), `--set <id> <key> <value>`, `--set-secret <id> <key>` (value from stdin), `--move <id> up\|down`, `--enable <id>` / `--disable <id>`, `--style notch\|island`; only on a test data folder (`--data-dir` or `SHIMA_DATA_DIR`), refused otherwise. |

Control pipe `\\.\pipe\shima-control-<first 16 hex digits of SHA-256(the user's SID)>` (one per
Windows user, so fast user switching works; DACL: current user only, remote clients rejected, clients
inside a plugin's Job answered `denied`, first
instance = single-instance guard, 2 s I/O timeout per client; a fixed allowlist of commands). One
line per connection: `plugins` → JSON array (`id`, `consent` (`builtin` for an enabled
built-in), `builtin`, `rank` (place in the user's order, 1 = first), `state`
Pending/Disabled/Starting/Running/Restarting/Stopping/Stopped/NeedsSettings/Failed, `pid` (`null`
for a built-in: it runs in the island), `restarts`, `last_backoff_ms`, `last_error`, `view_rev`,
`hot_reload`, `visible`, `alerts`); `view <id>` →
the plugin's last view (a debugging command: it shows no more than `plugins` already does to the
user's own processes); `boxes` → the surface on screen and its boxes (`id`, `label`, `clickable`,
`rect`; a `time` node's label is the text it shows, the empty pill is `pill/empty`); from
shima-settings `reload <id>` / `settings-changed <id>` / `island-settings` / `rescan` → ack after
the island applied it; `state` → JSON (`mode` = `pill|page|banner|confirm`, `animating`,
`hovering`, `window_rect`, `shape_rect`, `dpi`, `frames_rendered_total`, `frames_since_idle`,
`timer_frames`, `timer_due_ms` (when the one-shot timer fires, Unix ms), `last_frame_ms`,
`system_events` (time set / zone / resume / format messages handled), `animations_started`,
`last_anim_ms`, `last_anim_frames`, `pid`, `renderer` = `d2d-dcomp-warp|hw`, `owner`, `tab`,
`banner`, `high_contrast`, `reduced_motion`, `style` = `notch|island` (`shape_rect` is the body,
without the notch's flares), `presence` = `free|quiet|busy`, `hidden` =
`fullscreen|suspended|user|null`, `locked`, `display_off`, `fs_events` (full-screen triggers that passed
their filters), `fs_evals` (verdicts), `fs_reason` (the last verdict's reason: `covers`, `d3d`,
`over-full-screen`, `not-covering`, `maximized`, `other-monitor`, `shell`, `cloaked`, `ours`,
`no-foreground`), `fs_hook_calls` (every hook callback, before the filters), `fs_location_hook`
(the foreground window's move/resize hook is set: not while that window is on another monitor or
is the shell's), `crit_waiting` (a
critical alert held back while hidden), `window_visible`, `topmost`, `tray` = `added|failed|none`,
`tray_adds` (Explorer restarts add one), `tray_dot` (the icon shows the waiting-crit dot),
`tray_guid`); `expand` (stays open until the mouse has been on it) / `collapse` /
`quit` / `ping` → ack; `open-settings` → starts shima-settings (a second `shima.exe` start asks
this); `suspend <ms>` (at most 30 min) → `{"ok":true,"resume_event":"Local\\shima-resume-<pid>-<32 hex>"}`:
the island hides and gives up the pipe's name (so a dev build can start) until that event is set
or `ms` runs out, then takes the name back (waiting while another island holds it) and shows
again; if the name is still taken `ms` + 60 s after the pause began, it shows without its pipe
(logged once) and keeps retrying; the tray's "Mostrar isla" ends a pause at once. The PC test
harness pauses the user's daily island with it (`tools/pc_daily.ps1`). Dev only
(`SHIMA_DEV=1`, what tests use instead of the user's mouse): `invoke <box id>` (a click; answers
the effect), `hover on|off` (the mouse arriving / leaving, through the same hover intent),
`raise <info|warn|crit> <key> [<plugin>]` (a test alert, from `@dev` or on behalf of a loaded
plugin, with that plugin's rank), `sim timechange|resume|intl|workarea|lock|unlock|display-off|display-on|endsession|taskbar-created`
(posts that system message to the island's own window, `taskbar-created` to the tray icon's; the ones Windows won't let anyone post, as
a private message to the same handler), `sim foreground <hwnd>|off` (judge full screen on that
window as if it were the foreground one), `tray settings|hide|show|autostart|quit` (that tray-menu
entry, through the menu's own function; `autostart` refuses Windows' real `Run` key in a dev
island), `tray menu` (the entries as the menu would show them). `state` also has `guard_until_ms` (until when clicks on
a banner that just changed are ignored, Unix ms) so tests wait for it.
`SHIMA_DEV_MUSIC_HOLD_MS=<ms>` (only with `SHIMA_DEV=1`) shortens how long a paused track keeps the
pill (5 min), so a test sees it run out. `state`'s `lyrics_requests` counts the requests the
process sent to lrclib.net (a privacy check: 0 while online lyrics are off).

Diagnostic counters in `state` (`crates/shima/src/diag.rs`): process-wide, monotonic since the
island started unless marked as a gauge, read when `state` is answered; counts and an app class
only, never a title. They are for diagnosis, flat next to the other `state` fields, with no
stability guarantee: names may change or go when the CPU work they were added for is done.
They let a soak sample that burns CPU without drawing say what moved:
`smtc_events_media|playback|timeline|sessions` (SMTC events received, per kind: one session's
properties, playback info, timeline; the session list or the current session), `smtc_wakes` (the
SMTC thread's wake-ups), `smtc_syncs` (re-reads of the session list), `smtc_readings` (readings
handed to the music built-in), `smtc_sessions_created` (sessions the SMTC thread started tracking:
each gets handlers and a whole read) and `smtc_sessions_live` (gauge: tracked now), `art_reads` /
`art_bytes` (thumbnail reads attempted, sessions without art and timeouts included / bytes read) and `art_decodes` (pictures decoded:
art cache misses), `music_views` (the music built-in's publish calls; the SDK merges those closer than its update
interval, so the gap to `host_views_applied` includes that merging), `music_epochs` (times it
switched the session it shows), `music_sessions` (gauge: sessions in its last reading),
`music_shown_app` (gauge: the shown session's app class, a known player or browser such as `Edge`,
`Chrome`, `WebView2`, `Spotify`, else `packaged` or `exe`; `null` when none), `host_views_applied`
(`ui/update`s applied, every plugin) and `host_views_coalesced` (ones its 4/s limit replaced
unseen), `surface_timer_fires` (every surface timer that fired, drawn or not: `timer_frames` counts
only the ones that drew) and `composes` (layouts of the island). `tools/soak_sample.ps1` copies
them into its CSV next to `top_threads` (the island's 3 threads with the most CPU since the last
row, `name=ms`, by thread name: `ui`, `builtin-music`, `builtin-music-smtc`, `builtin-music-lyrics`,
`shima-control-pipe`, …; `unnamed` for Windows' pool threads, `other` for any name that is not
Shima's; empty on the first row of each island process), refuses an existing CSV whose header is
another version's, and `tools/soak_report.py` lists, for each run of samples over 3 % of a core,
the counters that moved and those threads (it stops on rows wider than the header).

Daily use:

- **Full screen** (`crates/shima/src/fullscreen.rs`, rule adapted from PixelPerch, MIT): the
  island hides (`SW_HIDE`) when the foreground window covers its whole monitor (`rcMonitor`, not
  the work area) and is not the shell's (desktop, taskbar, Start, Alt+Tab / Task View), not
  cloaked, not Shima's and not a framed maximized window; Windows' exclusive-mode Direct3D state
  hides it too when the front window is on its monitor, and a small topmost window brought over a
  full-screen app keeps it hidden. A full-screen app on another monitor leaves it alone. Event-driven
  only: WinEvent hooks (foreground and minimise/restore system-wide, move/resize of the foreground
  window's thread only) and the shell's full-screen notice trigger a 150 ms debounce and one more
  look 500 ms later; nothing runs while the PC is quiet. Hidden, it draws nothing and runs no host
  timer, plugins keep running, alerts wait (`presence` busy; a crit waits too, `crit_waiting`), and
  it comes back without activating, topmost, at its current shape. Windows' session-wide busy
  state no longer silences banners; presentation mode, quiet time and nobody there still do.
- **Locked / display off** (`WTSRegisterSessionNotification`, `GUID_SESSION_DISPLAY_STATUS`):
  nothing drawn, no host timer, caught up on unlock / display on. **Sleep**: on resume the island
  is made topmost again and full screen judged again. **Primary monitor / taskbar**: a new work area
  re-places the island (only when it really moved; DPI and display changes land in the same place).
  **Sign-out / shutdown** (`WM_ENDSESSION`): plugins stopped at once, logged, window closed.
- **Log**: `%LOCALAPPDATA%\Shima\logs\island.log` (under `SHIMA_DATA_DIR` when set), rotated at
  1 MiB into `.1` and `.2`, like the plugin logs in `logs\plugins\`; never next to the exe.
- **Tray icon** (`crates/shima/src/tray.rs`, `island/tray.rs`): `Shell_NotifyIconW` with
  `NOTIFYICON_VERSION_4` set on every add, named by a GUID of the exe's path (RFC 9562 version 8
  from the first 16 bytes of its SHA-256; an installed copy and a dev build never claim each
  other's icon), owned by a hidden top-level window of its own
  (the island stays NOACTIVATE; the menu's owner takes the foreground only while the menu is open
  after the user's click, then `WM_NULL`; a dismissed menu gives the focus back with
  `NIM_SETFOCUS`). Left click / Enter = settings; menu: Abrir ajustes · Ocultar isla / Mostrar isla
  · Iniciar con Windows (checked while the `Run` value exists; it always starts the INSTALLED
  exe, so it is greyed out while Shima is not installed; Windows' Startup page switch is never
  read or written) · Salir. "Ocultar isla" hides the island until "Mostrar isla" or the next start
  (not saved). A critical alert waiting while the island is hidden (full screen or by the user)
  puts a red dot on the icon and says so in the tooltip; it pops when the island is shown again.
  Added again when Explorer restarts (`TaskbarCreated`), its icons reloaded on DPI changes, removed
  when the island ends. Colour icons with 16-64 px images (`crates/shima/assets/*.ico`, drawn by
  `tools/make-icons.py`) loaded with `LoadIconMetric` (the manifest asks for Common Controls 6).
  Nothing runs while idle.
- **Install** (`crates/shima/src/install/`): `shima.exe --install` / `--uninstall` (see Modes):
  per user, no admin, the same command updates; user data is never removed. Dev builds and the
  PC tests use a throwaway profile and `HKCU\Software\Shima-Test\…` (`SHIMA_INSTALL_ROOT` +
  `SHIMA_INSTALL_REG`); a dev island (`SHIMA_DEV=1`) refuses to toggle Windows' real `Run` key.
- **Fast user switching**: the control pipe is named per Windows user (a hash of the SID; pipe
  names are machine-wide), so each signed-in user runs their own Shima. Every client takes the
  name from one place (`shima_store::island::pipe_name`; the PC scripts compute the same in
  `tools/pc_daily.ps1`).

LRCLIB client id: LRCLIB lets registered client apps send a public `Lrclib-App-Id` header for a
higher rate limit. Shima sends it only when the build sets it (`SHIMA_LRCLIB_APP_ID=<id>
./dev.sh build-dist`, read at compile time); registering the app needs the maintainer's LRCLIB
account, so the default build sends none (anonymous access, identified by its User-Agent).

Core rules worth knowing before F2b/F2d consume them:

- `parse_view` / `parse_alert` take the plugin manifest's `open_uri` schemes (`None` until
  manifests exist = any scheme outside a shell/browser denylist). URIs and URLs with control
  characters, whitespace, `"`, `\`, `<`, `>`, `^`, a backtick, `{`, `|` or `}` are rejected
  (ShellExecute passes them to the handler as `"%1"`).
- Plugin ids, alert keys and explicit node/page ids never contain `/` (positional ids and the
  queue's `<plugin>/<key>` use it); explicit node/page and alert-action ids not `:` either (the
  host's own boxes: `host:settings`, `tab:<id>`, `banner:*`). F2b must take the plugin identity
  from the transport, not from
  `View.plugin`.
- `AlertQueue` runs on Unix ms (plugin `since`, mutes and quiet hours are wall time); its banner and
  cooldown timers move back with a backwards clock step. Feed `UpdateLimiter` a monotonic clock.
  `next_deadline` includes the end of quiet hours while an alert waits. An escalation (same key,
  higher severity) skips both the cooldown and the per-plugin rate bucket. With
  `crit_bypasses_quiet = false`, crit also waits out Windows' Focus / quiet time (intentional).
- `ViewSlot::reset()` on every plugin (re)start: a restarted plugin counts `rev` from 1 again.
- `clock` / `date` time nodes read through a `time::LocalFormat` (Windows' short time without
  seconds and long date in the island, `HH:MM` / `YYYY-MM-DD` elsewhere); with an explicit
  instant they use today's UTC offset (no DST in Lima).
- Pill relevance 0 is a fallback claim (the built-in clock); a plugin that wants no pill omits
  `pill`. Ties go to the user's plugin order
  (`IslandSettings::order`: saved order, then installed plugins, then built-ins).

```
crates/shima-core/src/view.rs       view/1 + alert/1 types (serde), unknown types -> fallback or dropped
crates/shima-core/src/validate.rs   caps: 32 KiB, 200 nodes, depth 4, 3 pages, 12 rows/page, labels, actions, images
crates/shima-core/src/layout.rs     pill / expanded page / banner -> display list in DIPs (TextMeasure trait)
crates/shima-core/src/diff.rs       snapshot store (rev) + dirty set by node id
crates/shima-core/src/alerts.rs     dedupe, severity, ttl/sticky, cooldown, mutes, quiet hours, order, caps
crates/shima-core/src/protocol.rs   protocol v1: NDJSON framing (256 KiB cap), JSON-RPC decode/encode, initialize types, error codes
crates/shima-core/src/session.rs    host side of one connection: handshake, ping after silence, timeouts, cancel, shutdown (injected clock)
crates/shima-core/src/manifest.rs   shima-plugin.json parse + validation (entry, interpreters, permissions, schemes, limits, settings) + consent hash
crates/shima-core/src/consent.rs    consent records: pending / changed / disabled / approved
crates/shima-core/src/settings.rs   settings schema subset + validator, settings.json (values + muted), island settings (quiet hours, plugin order, built-ins turned off, style)
crates/shima-core/src/builtin.rs    the built-in plugins' embedded manifests (`builtins/*.json`, entry "builtin"), shared by both exes
crates/shima-store/src/{lib,program,secrets,island}.rs  data folders + discovery + files, program resolution, DPAPI secrets, pipe client
crates/shima-core/src/supervise.rs  restart backoff 1 s -> 60 s, Failed after 5 crashes in 180 s
crates/shima-core/src/{pill,rate,time,theme,icons,fixtures}.rs
crates/shima-core/fixtures/        one JSON per component/surface + scenes/ shared by scene-cases.json
crates/shima/src/model.rs           shapes per style (notch / island: outline, hit region, anchoring) and their spring, pipe protocol + `state` snapshot, D3D driver choice, command line
crates/shima/src/fullscreen.rs      portable full-screen rule: window facts in, hide/show + reason out (PixelPerch-derived)
crates/shima/src/ui.rs              what the island shows (pill / page with tabs / banner / scheme question), clicks -> effects, hover intent (portable)
crates/shima/src/strings.rs         the island's own words (host alerts, plugin states), per language
crates/shima/src/island/mod.rs      window, message/frame loop, hit region, DPI, input, redraw decisions (cfg(windows))
crates/shima/src/island/effects.rs  what clicks do outside the island (ShellExecute, clipboard, shima-settings) and system reads (HC, motion, hover time, busy state)
crates/shima/src/island/render.rs   D3D11 (WARP default, hw on request) + D2D device context + composition swap chain
crates/shima/src/island/paint.rs    component painter (Direct2D/DirectWrite, Segoe Fluent Icons, plugin SVG icons, WIC images) + DirectWrite TextMeasure
crates/shima/src/island/selftest.rs --selftest (live surfaces + fixture matrix, checks, PNG)
crates/shima/src/island/locale.rs   the user's short time / long date (GetTimeFormatEx, GetDateFormatEx), --clock-check
crates/shima/src/island/pipe.rs     control pipe (allowlisted commands, `suspend`: pipe given up and taken back)
crates/shima/src/island/fullscreen.rs  full-screen triggers (WinEvent hooks, appbar notice) and the read of the foreground window
crates/shima/src/tray.rs            portable tray model: menu entries, tooltip, the icon's v8 GUID from the exe path
crates/shima/src/island/tray.rs     tray icon: Shell_NotifyIconW v4, hidden owner window, popup menu, TaskbarCreated, crit dot
crates/shima/src/install/mod.rs     portable install layout: folders, Run command, test roots, CLI, leftover names
crates/shima/src/install/win.rs     --install / --uninstall: quit via the pipe, copy + swap, Run, shortcut, Installed apps, relaunch
crates/shima/assets/*.ico           tray / app icons (16-64 px, drawn by tools/make-icons.py)
crates/shima/src/host/mod.rs        plugin host: slots, spawner thread, session events -> views/alerts, supervision, host alerts, faces/pill owner for the island, `plugins` JSON
crates/shima/src/host/spawn_win.rs  CreateProcessW + STARTUPINFOEX (JOB_LIST, HANDLE_LIST), Job limits, one IOCP thread
crates/shima/src/host/spawn_std.rs  std::process stand-in (Linux tests with real child processes)
crates/shima/src/host/log.rs        rotating plugin log (1 MiB x 3, known secrets redacted)
crates/shima/src/host/inproc.rs     built-ins' transport: a thread per built-in, in-process link through the same gate, panic = crash
crates/shima/src/host/images.rs     plugin:// images: path kept inside the plugin folder, read once per run on a loader thread, swapped into the view as data:
crates/shima/src/builtin/{mod,clock}.rs  the built-in plugins (SDK plugins): the clock
crates/shima/src/builtin/music/mod.rs    built-in music: the plugin (readings in, views out, controls to the shown session), its view, Source trait
crates/shima/src/builtin/music/model.rs  portable: session pick, position extrapolation, republish rule, 5-min hold, late art, names (PixelPerch-derived parts)
crates/shima/src/builtin/music/smtc.rs   Windows' media sessions (GSMTC) on an MTA thread woken by events, bounded WinRT waits, --media-check
crates/shima/src/builtin/music/art.rs    thumbnail -> WIC (decoder by magic bytes) -> square crop -> 96 px JPEG data: URI, cached by hash
crates/shima/src/builtin/music/lyrics.rs  synced lyrics of the shown track: .lrc folder, cache, LRCLIB on its own thread
crates/shima/src/builtin/music/{lrc,matching,lrclib,cache}.rs  LRC parser, search terms + strict scoring, LRCLIB lookup, disk cache + per-song choices
crates/shima/src/builtin/music/http.rs   WinHTTP client of the lookup (system TLS and proxy)
crates/shima-core/src/lyrics.rs     the line being sung at a position and when it changes (host side)
crates/shima-smtc-fixture/src/main.rs    dev-only silent SMTC session for PC tests
crates/shima-fs-fixture/src/main.rs      dev-only full-screen / maximized / cloaked test windows for PC tests
crates/shima/src/check.rs           --plugin-check conformance runner
crates/shima/src/showcase.rs        documentation scenes for --selftest --showcase (portable: views, shots, the spring's frames)
crates/shima-core/fixtures/showcase/ made-up README / plugin-guide scenes (docs only, read at run time, not compiled in)
crates/shima-plugin/src/lib.rs      Rust SDK
crates/shima-settings/src/{lib,model,strings,cli}.rs  settings window, its model (shared with the CLI), Spanish strings, CLI
tools/pc_island.ps1                 PC check of the live island through the pipe (run by ./dev.sh pc-island)
tools/pc_page.ps1                   PC check of closing the page on leave and of republish costs (run by ./dev.sh pc-page)
tools/mask_capture.py               masks the corners of pc-island's screen captures (server side)
tools/pc_plugins.ps1                PC check of the host (run by ./dev.sh pc-plugins)
tools/pc_consent.ps1                PC check of consent, settings and secrets (run by ./dev.sh pc-consent)
tools/pc_clock.ps1                  PC check of the built-in clock, the plugin order and the empty pill (run by ./dev.sh pc-clock)
tools/pc_music.ps1                  PC check of the music built-in with the silent fixture (run by ./dev.sh pc-music)
tools/pc_lyrics.ps1                 PC check of synced lyrics with the fixture (run by ./dev.sh pc-lyrics)
tools/fixture-lyrics.lrc            made-up timed lines for pc-lyrics
tools/measure_island.ps1            PC measurement: idle and animation RAM/CPU, WARP (default) vs hardware
tools/pc_fullscreen.ps1             PC check of hiding over full screen, lock / display / work area / resume / sign-out (./dev.sh pc-fullscreen)
tools/pc_daily.ps1                  pause / resume of the user's daily Shima, dot-sourced by every PC script
tools/pc_daily_check.ps1            PC check of that pause with a fake daily copy (./dev.sh pc-daily)
tools/pc_tray.ps1                   PC check of the tray icon through the dev pipe (./dev.sh pc-tray)
tools/pc_install.ps1                PC check of install / update / uninstall in a throwaway profile (./dev.sh pc-install)
tools/make-icons.py                 draws crates/shima/assets/*.ico (stdlib only, deterministic)
tools/docs_images.py                docs/images/ from offscreen renders: palette PNGs, hero, animated GIF (Pillow; ./dev.sh pc-docs)
tools/test_pc.py                    path guard tests of tools/pc.py (run by ./dev.sh test)
```

Build (server only, never on the PC): `./dev.sh test`, `./dev.sh clippy`, `./dev.sh build-win`,
`./dev.sh plugin-check` (conformance of both examples), `./dev.sh build-dist` (what ships:
`[profile.dist]` = release + fat LTO, 1 codegen unit, `opt-level = "s"`; minutes cold, so the
PC dev loop builds the light `release` profile)
(wrap heavy builds: `systemd-run --user --scope -p MemoryMax=4G -p MemorySwapMax=512M nice -n 19 env CARGO_BUILD_JOBS=4 ./dev.sh ...`).
On the PC: `./dev.sh pc-selftest` (offscreen PNG matrix, fetched into `.pc-captures/selftest-<ts>/`),
`./dev.sh pc-docs` (offscreen too: the matrix and the showcase scenes, then `tools/docs_images.py`
rewrites `docs/images/`; nothing is shown on screen, so it needs no pause of a daily Shima),
`./dev.sh pc-plugins` (island with hello, a crash-looping hello, a hanging hello and hello-py
for ~30 s: asserts Running / Failed after backoff / hang killed / clean quit from the pipe's
`plugins`) and `./dev.sh pc-measure [warp|hw|both] [dist]` (island RAM/CPU per D3D driver with hello loaded, of a dist build with `dist`; default `warp`, started
without flags to prove the default; the island is always closed afterwards, killed if `quit`
fails), `./dev.sh pc-island` (the live island driven only through the pipe: plugin views, clicks,
hover intent, host alerts, settings hand-off, idle frames, focus; captures with the corners
masked in `.pc-captures/`, also copied to `SHIMA_CAPTURE_COPY_DIR` when set in the environment or
`.pc.env`), `./dev.sh pc-page` (a banner clicked before the hover time opens a page that closes on
leave, the pipe's `expand` stays until hovered, and with the page open an identical republish
costs 0 frames and a height change only repaints; with the user's pointer resting on the island
those last checks print SKIP; < 1 min on screen), `./dev.sh pc-clock` (the built-in clock against Windows' own short time, one frame
per minute on the minute, time/resume/format messages, hello over the clock, the plugin order
ranking alerts through the settings CLI, the empty pill; ~2.5 min on screen), `./dev.sh pc-music`
(the music built-in with the silent fixture session: shown on pill and page, 0 frames collapsed
while playing, prev/toggle/next reach only the fixture, paused hold then the clock, rate,
`--media-check`, the built-in off/on leaves no thread; the user's sessions are never sent a
command, printed or captured; the fixture may be Windows' current session for ~30 s),
`./dev.sh pc-lyrics` (synced lyrics with the fixture in a throwaway data folder: online lyrics
off sends nothing and the page offers them; a local `.lrc` advances on the pill one frame per
line and none while paused; an offset click after 8 s of steady playback keeps the position
where the host was showing it; the page's offset and "Letra equivocada" buttons, saved per song;
the offer's button turns them on and ONE live LRCLIB lookup finds the lyrics of the track named by
`SHIMA_LYRICS_CONTROL=<title>|<artist>|<album>|<seconds>` in the environment or `.pc.env`
(skipped without it), then a second play comes from the cache; skipped when the user's own
music holds the island),
`./dev.sh pc-consent` (consent, hot-reloaded setting, DPAPI secret and a manifest change,
in a throwaway `SHIMA_DATA_DIR`) and `./dev.sh pc-show-settings` (captures of the settings window,
never focused, on a throwaway data folder), `./dev.sh pc-fullscreen` (hiding over full screen
with the fixture's own windows, latency, 0 frames / ~0 CPU hidden, the crit held back, lock /
display / work area / resume / sign-out through `sim`; one bounded real-foreground try, skipped
unless Windows grants it), `./dev.sh pc-tray` (the tray icon through the dev pipe's `tray`:
added, menu, hide / crit dot / show, "start with Windows" on a test key only, Explorer restart,
settings, quit without a ghost icon), `./dev.sh pc-install` (install / update over the running
island / uninstall into a throwaway profile and `HKCU\Software\Shima-Test`, user data kept, the
real Run / Uninstall / Start menu only read) and `./dev.sh pc-daily [check|start|stop]` (the harness pausing a
"daily" copy run from another folder, and leaving one running across other commands). Every PC
script pauses a daily Shima (one running from outside the dev folder) with `suspend` and resumes
it at the end; dev.sh checks it is back (`pc-daily-restored`). `SHIMA_STYLE=notch|island` runs
`pc-island`, `pc-page`, `pc-fullscreen` and `pc-measure` in that style (saved in the run's
throwaway data folder; unset = the default) and checks the island drew it. Every command ends with
`RESULT PASS|FAIL`.

Package identity (needed to read Windows notifications): `package/content/AppxManifest.xml` is
packed on Linux by `tools/make-identity.py` (same zip layout as `makeappx`) and signed with
`osslsigncode`; `package/shima-identity.cer` is the public certificate.

Third-party attribution: `THIRD-PARTY-NOTICES.md`.

## Settings window (egui) dev loop

Generated on 2026-12-17 from the win-native-lab `gui-egui` template (`tools/new-app.py`). This
section is the template's dev-loop guide; it now applies to `crates/shima-settings`. Windows
deploy dir on the PC: `%USERPROFILE%\Projects\wnl-dev\shima`.

A 100 % Rust GUI (eframe/egui 0.38, wgpu renderer, AccessKit on) built for an agent that
works on the Linux server and validates on Raul's Windows PC: Shima's settings window.

```
crates/shima-settings/src/lib.rs      SettingsApp (state + SettingsApp::ui, the whole UI; eframe::App), dark visuals from shima-core's tokens
crates/shima-settings/src/model.rs    what the window does without egui (shared with the CLI): list, consent, settings, secrets, mutes, quiet hours; Env trait
crates/shima-settings/src/strings.rs  every Spanish string and accessible name
crates/shima-settings/src/cli.rs      command line (window flags + dev/test commands)
crates/shima-settings/src/main.rs     eframe::run_native (760x560 logical, same as the test harness), with_active(!no_activate())
crates/shima-settings/src/launch.rs   start-up: one window per data folder (later --open handed over), no-activate when started with SW_SHOWNOACTIVATE or WNL_NO_ACTIVATE=1
crates/shima-settings/tests/ui.rs     egui_kittest tests: find by accessible label, click/type, assert on disk + island notices, PNG snapshots
crates/shima-settings/tests/snapshots/ reviewed snapshots: consent_dialog, settings_form_error, mute_rules, island_quiet_hours, orphans, builtin_order, rescan
dev.sh            the agent loop (below)
```

### Rules the code follows

- Give every input widget an accessible name. kittest's accessibility check panics otherwise.
  The same names become UIA `Name`s on Windows. `strings` holds them: tests use them, and so do
  sosa `ui_snapshot` lookups. Text fields get their name through `.labelled_by(label.id)`;
  repeated buttons ("Quitar") get a unique one with `.accessible_name(...)`.
- Keep the outside world injected (`model::Env`: clock, island, file manager). Tests use a fake,
  so snapshots don't depend on the time or on a running island, and a temporary data folder.
- `system_fonts` is off. The app always uses egui's embedded fonts, so Linux and Windows render
  the same glyphs.
- The Windows dependency tree has no `cc`/C code (`cargo tree --target x86_64-pc-windows-msvc -i cc`
  prints nothing). Linking uses cargo-xwin's `lld-link` → `rust-lld`.

### Agent workflow

Toolchain: `export PATH=$HOME/.cargo/bin:$PATH`. Every `dev.sh` step prints one line,
`PASS|FAIL <step> key=value… <secs>s`, and exits non-zero on failure.

1. **Edit, then run `./dev.sh test`** (headless, about 2–8 s incremental). On failure it prints the
   failing assertions plus `DIFF <abs path>.diff.png` for each snapshot mismatch. Open those with
   `vision_analyze`.
   - Adapter: no env vars needed. egui_kittest picks a CPU adapter first (Mesa llvmpipe/lavapipe
     via Vulkan), which gives reproducible pixels. `WNL_KITTEST_GPU=1 ./dev.sh test` renders on the
     RTX 5070 (Vulkan) instead. The same snapshots pass there too.
2. **Intended visual change?** Run `./dev.sh snap-update` (`UPDATE_SNAPSHOTS=1`). It lists
   `SNAPSHOT <path>` for each PNG; look at the changed ones before committing.
3. **`./dev.sh clippy`** runs native clippy plus `cargo xwin clippy --target x86_64-pc-windows-msvc`.
   Only the second one sees `cfg(windows)` code.
4. **`./dev.sh pc-show-settings`** does the Windows check: xwin release build, push the exe and a
   throwaway data folder (hello + hello-py installed), launch it **without taking the foreground**
   on hello's consent dialog, PrintWindow PNG, approve through the CLI, launch again on hello's
   settings, PNG, stop, remove the folder. `foreground=TAKEN` turns into `FAIL pc-focus`.
5. **Interact on Windows** (background mode, no mouse or keyboard) with the windows-sosa MCP tools:
   `windows_ui_snapshot {window:{hwnd}}` shows the AccessKit tree as UIA (`[Button] "Aprobar"`,
   `[Edit] "Saludo"`, …); `windows_ui_action invoke` / `set_value` / `toggle` work without taking
   the foreground.
6. **Close:** `./dev.sh pc-stop` (exact image path), or `windows_ui_action close_window` on `e1`.

### Focus-safe launches

Test windows never take Raul's foreground. Two layers, both needed:

- **Launcher**: `pc.py launch`/`relaunch` pass `STARTUPINFO.wShowWindow = SW_SHOWNOACTIVATE`
  (WMI `Win32_ProcessStartup.ShowWindow=4`) and report `foreground=` from
  `GetForegroundWindow()` before/after.
- **App**: winit ignores the show flag (`ShowWindow(SW_SHOW)` + activation whenever Windows'
  foreground lock allows it, e.g. when the user has been idle longer than
  `ForegroundLockTimeout` = 200 s), so `src/launch.rs` reads `GetStartupInfoW` and builds the
  viewport with `with_active(false)` for `SW_SHOWNOACTIVATE`/`SW_SHOWNA`/`SW_SHOWMINNOACTIVE`.
  Explorer, the Start menu and shortcuts start apps with `SW_SHOWNORMAL`, so real users still get
  a focused window. `WNL_NO_ACTIVATE=1|0` forces either behaviour.

UIA patterns (`invoke`, `set_value`, `toggle`) work on the non-activated window.

### pc.py GUI commands (repo `tools/pc.py`)

`pc.py` needs the enishi peer and the deploy root on the PC: set `WNL_PEER` and `WNL_PC_ROOT` in the
environment or in an untracked `.pc.env` at the repo root (`KEY=value` lines, e.g.
`WNL_PC_ROOT=C:\Users\<you>\Projects\wnl-dev`).

| Command | What it does |
|---|---|
| `pc.py launch 'shima\shima.exe' [--replace] [--activate]` | `Win32_Process.Create` puts the app outside enishi's exec job, in the user's session 1, with `ShowWindow=SW_SHOWNOACTIVATE` (focus-safe; `--activate` = old `SW_SHOWNORMAL`). Waits for a visible, titled, unowned top-level window and prints `PID= HWND= SESSION= WINDOW_MS= FOREGROUND=kept\|changed\|TAKEN`. |
| `pc.py relaunch <local exe> [files…] --to shima [--capture x.png] [--activate] [--args …]` | Fast loop: tar to `<to>\.wnl-staging` (1 raw exec), then 1 PowerShell exec: stop the running copy by exact path, move the files in, launch (no-activate), wait for the window, PrintWindow → PNG. |
| `pc.py stop <pid \| subdir\exe> [--force]` | Sends WM_CLOSE (`CloseMainWindow`), waits 5 s, then kills. Matches only an exact PID or the exact image path. Refuses anything outside `PC_ROOT`. |
| `pc.py fetch <subdir\path> --out <dir> [--remove]` | `tar.exe` on the PC streams a file or folder under `PC_ROOT` back (1 raw exec); `--remove` deletes it on the PC afterwards. |
| `pc.py capture <pid> \| --hwnd N --out x.png` | `PrintWindow(PW_RENDERFULLCONTENT)` on the PC; the PNG is returned as base64 and written locally. |
| `pc.py ps` | Lists processes whose image lives under `PC_ROOT`. |

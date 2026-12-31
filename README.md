<h1 align="center">Shima (島)</h1>

<p align="center"><b>A native Dynamic Island for Windows 11.</b><br>
A small floating pill at the top of the screen (or a notch hanging from its edge, if you prefer) that
shows what matters — the song playing with its synced lyrics, the time, whatever your plugins
report — and opens into a page when you rest the mouse on it. 100 % Rust, no webview, nothing
drawn while idle.</p>

<p align="center"><img src="docs/images/hero.png" width="880" alt="The Shima island in four states on a dark wallpaper: the collapsed pill showing a synced lyric line with +2, the expanded music page with album art, controls and lyrics, an alert banner reading api-server build failed, and a plugin page listing running and failing builds"></p>

<p align="center"><img src="docs/images/island.gif" width="411" alt="Animation: the pill expands into the music page, switches to the Builds tab, collapses, then morphs into an alert banner and back"></p>

> **Status: early, in daily use.** Phases F0–F3.5 are done (core, plugin host, clock, music with
> synced lyrics, full-screen hiding, tray, per-user install). There are no release builds yet:
> [build it from source](#build-from-source). The island's own words and the settings window are
> in Spanish for now; plugin views bring their own language. Every picture on this page is an
> offscreen render of made-up content ([how](docs/development.md)).

## Features

<table>
<tr>
<td width="50%" valign="top">

**The pill.** One plugin owns it — the most relevant claim wins, ties follow your plugin order —
and `+N` counts the others. With nothing to say it falls back to the clock; a dot means alerts
are waiting.

<img src="docs/images/island/pill-music.png" width="196" alt="Pill: album art, the lyric line Wait for dawn and +2">
<img src="docs/images/island/pill-builds.png" width="196" alt="Pill: a progress ring, Deploy, a red badge 2 and +1"><br>
<img src="docs/images/island/pill-clock.png" width="196" alt="Pill with the clock, 2:40 PM">
<img src="docs/images/island/pill-alert-dot.png" width="196" alt="Pill with a small blue dot for a waiting alert">

</td>
<td width="50%" valign="top">

**The expanded page.** Rest the mouse on the pill (a pointer just passing by opens nothing): one
tab per plugin with its icon, a settings gear, and the plugin's page drawn from
[13 base components](docs/plugins/components.md).

<img src="docs/images/island/page-builds.png" width="396" alt="Expanded page of a Builds plugin: running and failing pipelines, a progress bar, Dashboard and Re-run failed buttons">

</td>
</tr>
<tr>
<td valign="top">

**Music with synced lyrics.** Whatever Windows' media controls report (any player): art, title,
progress and controls; the line being sung on the pill and the lines around it on the page. Lyrics
come from a folder of `.lrc` files or, only once you turn it on, from [LRCLIB](https://lrclib.net).

<img src="docs/images/island/page-music.png" width="396" alt="Music page: made-up track Static Radio (Demo) by The Placeholders, progress 0:28 of 3:34, three lyric lines with the current one highlighted, offset and wrong-lyrics buttons">

</td>
<td valign="top">

**Alerts.** `warn` pops for a while, `crit` stays until dismissed, `info` only lights the dot.
Hover a banner for its actions, snooze, dismiss or mute (1 h, 8 h, for ever).

<img src="docs/images/island/banner-crit.png" width="356" alt="Critical banner: Disk C: almost full, 97 % used, 6 GB left, +1">
<img src="docs/images/island/banner-warn-hover.png" width="356" alt="Hovered warning banner with Open and Copy link buttons, snooze, mute and dismiss">
<img src="docs/images/island/banner-mute.png" width="356" alt="Mute menu of a banner: Silenciar 1 h, 8 h, Siempre">

</td>
</tr>
<tr>
<td valign="top">

**Settings and consent.** `shima-settings.exe` lists the built-in and installed plugins in your
order. A new plugin never runs until you approve it: the dialog shows the exact program, its
permissions, secrets and limits.

<img src="docs/images/settings-consent.png" width="420" alt="Consent dialog for the Hello plugin: id, version, URI scheme, secret, limits, the program it runs and its permissions, Aprobar and Cancelar buttons">

</td>
<td valign="top">

**Stays out of the way.**

- Hides while a full-screen app (a game, a video, a slide show) holds its monitor; a maximized
  window or a full-screen app on another monitor leaves it alone. Alerts wait and pop when it
  is back.
- Draws nothing while the session is locked or the display is off.
- Never takes the focus; it does not touch the taskbar.
- *Estilo*: a floating island (default) or a notch flush with the top edge (its flared corners
  are part of it and take clicks too), switched in the settings without a restart.
- A tray icon: *Abrir ajustes*, *Ocultar / Mostrar isla*, *Iniciar con Windows*, *Salir*.

<img src="docs/images/settings-plugins.png" width="420" alt="Settings window: the plugin list Reloj, Hello, Música with Subir and Bajar to change their order">

</td>
</tr>
</table>

## Why Shima

- **Native.** DirectComposition + Direct2D/DirectWrite on a topmost, non-activating window. The
  settings window (egui) is a separate process that only runs while open.
- **0 frames while idle.** Frames are drawn only when something on screen changes; the host
  advances clocks, countdowns and the song position itself, so a ticking clock costs one frame a
  minute and steady playback none.
- **Small.** `shima.exe` is about 2.5 MB; it renders on WARP (Direct3D in software) by default, about
  8–10 MB of private memory in daily use — a hardware device cost ~57 MB for the same pill, most
  of it the GPU driver (`--d3d hw` if you want it anyway).
- **Private by default.** Online lyrics are off until you turn them on (zero requests before), and
  then only `lrclib.net` is asked. Shima itself sends nothing else anywhere.
- **Plugins you can trust a bit more.** Each plugin is a separate process inside a Windows Job
  Object (memory, CPU and process caps; killed with its whole tree); a crash restarts it with
  backoff, five crashes in three minutes stop it. Consent is bound to a hash of what the manifest asks for: an update that wants
  more is blocked until you approve again. Secrets are stored with DPAPI, handed over only on
  request, never in arguments or environment variables, and redacted from plugin logs. (A native
  plugin still runs with your user's rights; the consent dialog says so.)
- **One API for everything.** The clock and music are plugins on the same protocol as yours.

## Install, update, uninstall

With `shima.exe` and `shima-settings.exe` in one folder (see [Build from source](#build-from-source)):

```powershell
.\shima.exe --install     # per user, no admin; also how you update
.\shima.exe --uninstall   # or Settings > Apps > Installed apps > Shima
```

`--install` copies both programs to `%LOCALAPPDATA%\Programs\Shima`, adds a Start-menu shortcut,
an *Installed apps* entry and (on a first install) *start with Windows*, then starts the island.
Run it again from a newer build to update: it quits the running island, swaps the programs and
keeps your choices. It refuses to run as administrator. **Uninstalling never deletes your data**
(`%LOCALAPPDATA%\Shima`, `%APPDATA%\Shima`: plugins, settings, secrets, logs); it tells you where
it stays.

## Build from source

Shima is developed on Linux and cross-compiled for Windows with
[cargo-xwin](https://github.com/rust-cross/cargo-xwin); the PC only receives the programs.

```bash
rustup target add x86_64-pc-windows-msvc
cargo install --locked cargo-xwin
./dev.sh test         # core, host, settings window (kittest) — all on Linux
./dev.sh clippy       # rustfmt check + clippy for Linux and for MSVC
./dev.sh build-win    # release build of shima.exe + shima-settings.exe
./dev.sh build-dist   # what ships: fat LTO, size-optimised (minutes)
```

The programs land in `target/x86_64-pc-windows-msvc/<release|dist>/`. Copy `shima.exe` and
`shima-settings.exe` to the PC and run `shima.exe --install`. Every `dev.sh` step prints
`PASS|FAIL <step>` and ends with `RESULT PASS|FAIL`.

The [development guide](docs/development.md) covers the crates, every command-line mode, the
control pipe, the offscreen `--selftest`, the PC test loop (`./dev.sh pc-*`) and the file map.

## Architecture

```mermaid
flowchart LR
    subgraph PC["Windows PC"]
        island["shima.exe<br/>resident island"]
        settings["shima-settings.exe<br/>egui, on demand"]
        subgraph builtins["Built-in plugins, threads in shima.exe"]
            clock["Clock"]
            music["Music and lyrics"]
        end
        subgraph jobs["One Job Object per plugin"]
            plugin["Your plugin<br/>any language"]
        end
        smtc["Windows media sessions"]
        data[("Data folder<br/>consent, settings,<br/>DPAPI secrets, logs")]
    end
    lrclib[("LRCLIB<br/>opt-in")]

    island <-->|"JSON-RPC, in-process link"| builtins
    island <-->|"JSON-RPC over stdio"| plugin
    music --> smtc
    music -.->|"only when turned on"| lrclib
    settings -->|"control pipe"| island
    settings --> data
    island --> data
```

- **`shima-core`** (portable, unit-tested on Linux): the view schema and its validation, layout,
  diffing, alert queue, pill arbitration, protocol framing, manifest and settings rules.
- **`shima`**: the island window and painter, the plugin host (processes, Job Objects,
  supervision), the built-in plugins, tray, install and the offscreen selftest.
- **`shima-settings`**: consent, settings forms generated from each plugin's schema, secrets,
  alert mutes, quiet hours, plugin order.
- **`shima-plugin`**: an optional Rust SDK. Any language that reads and writes lines on stdio works.

## Writing plugins

A plugin is a folder with a `shima-plugin.json` manifest and a program that speaks
[JSON-RPC over stdio](docs/plugin-protocol.md): it sends whole views built from base
components, raises alerts and reacts to clicks; Shima draws everything.

- [Getting started](docs/plugins/getting-started.md) — a working plugin in five minutes (Python or Rust)
- [Component gallery](docs/plugins/components.md) — every component, rendered, with its JSON
- [Manifest](docs/plugins/manifest.md) · [Alerts and actions](docs/plugins/alerts-and-actions.md) · [Testing](docs/plugins/testing.md)
- [Protocol v1 spec](docs/plugin-protocol.md) (normative) and [JSON Schemas](schemas/)

## Roadmap

- **F4 — Windows notifications** mirrored into the island, as a built-in plugin (needs package
  identity through a sparse MSIX package; prototyped in F0).
- **F5 — homelab and agents plugin.** The author's own server integration is a plugin in a
  separate, private repository: Shima's core stays useful on any PC without it.
- **F6 — installer, signed updater, CI and releases** on GitHub.

## Credits

- [PixelPerch](https://github.com/Rover1218/PixelPerch) (MIT): the full-screen rule and parts of
  the media-session model are adapted from it.
- [oyenza-studio](https://github.com/lucacadalora/oyenza-studio) (MIT): the island's rendering
  approach and the `--selftest` PNG matrix.
- [LRCLIB](https://lrclib.net): the free synced-lyrics database, used only when you turn online
  lyrics on.
- Icons are Windows' own Segoe Fluent Icons (not redistributed).

Details and license texts: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.

# Third-party notices

## oyenza-studio (MIT)

Source: https://github.com/lucacadalora/oyenza-studio (crate `poni`).

Shima's island follows the approach of `poni` and re-implements it in its own code:
a topmost, non-activating tool window; Direct2D on a Direct3D 11 device (poni: hardware with a
WARP fallback; Shima: WARP by default, hardware on request) drawing into a premultiplied
flip-model swap chain shown through DirectComposition;
frames produced only while something changes; and a `--selftest` mode that renders the island's
states to PNG. The F2a renderer keeps its ideas of a page as "computed height + draw", host
tokens for colour/type and zero frames while idle (one-shot timers for the next visible change).
Files: `crates/shima/src/island/{render,paint,selftest,mod}.rs`, `crates/shima-core/src/layout.rs`.

```
MIT License

Copyright (c) 2026 Jatevo Labs

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## PixelPerch (MIT)

Source: https://github.com/Rover1218/PixelPerch (commit `c73b927`). Read as a reference for the
island architecture (and the tab row of the expanded view). The music built-in adapts some of its
code: `estimate_position`, `steady_position`, `pick_session`, `choose_art` (with its late-art
retry rule), `app_name` and `artist_and_album` from `src/music/{timeline,panel,session}.rs`,
now in `crates/shima/src/builtin/music/model.rs` (positions in Unix ms, sessions keyed by the
session object, the retries driven by the music thread's own wait instead of a thread per retry;
`app_name` checks WebView2 before Edge and keeps an exe's stem as it is). `subscribe` (the three
event tokens per session, removed when the session goes) and `read_thumbnail` (thumbnail →
`OpenReadAsync` → size cap → `DataReader`) from `src/music/session.rs` are followed by `subscribe`/
`unsubscribe` and `thumbnail` in `crates/shima/src/builtin/music/smtc.rs` (every WinRT wait bounded
and cancelled instead of blocking).
Its threading model is not used.
Hiding over full screen (F3.5) adapts `screen_state` / `is_fullscreen` and the class list of
`src/monitors.rs` into `crates/shima/src/fullscreen.rs` (judged on the foreground window only,
not on an enumeration of the screen's windows; Alt+Tab / Task View hosts added to the shell
classes; a small topmost window keeps the island hidden only while it already is), and the hook
layout of `src/window/foreground.rs` (system-wide foreground and minimise hooks, a location hook
re-scoped to the foreground app, filtered to its window) into
`crates/shima/src/island/fullscreen.rs` (scoped to the foreground window's thread, not its whole
process; one 500 ms recheck instead of six).

```
MIT License

Copyright (c) 2026 Rover1218

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Other references (no code copied)

- `days_from_civil` in `crates/shima-core/src/time.rs` implements Howard Hinnant's public-domain
  date algorithm (http://howardhinnant.github.io/date_algorithms.html).
- Icon names and codepoints in `crates/shima-core/src/icons.rs` come from Microsoft's Segoe Fluent
  Icons documentation. The font itself ships with Windows 11 and is not distributed by Shima.
- The plugin protocol (`crates/shima-core/src/{protocol,session,supervise}.rs`,
  `docs/plugin-protocol.md`) follows public specifications: JSON-RPC 2.0, the MCP stdio transport
  and lifecycle (line framing, `initialize`/`initialized`, `ping`), LSP's `$/cancelRequest` /
  `-32800` and the "5 crashes in 180 s" restart rule the LSP spec attributes to VS Code. The
  command-line quoting in `crates/shima/src/host/mod.rs` implements Microsoft's documented MSVCRT
  argument rules. fly-island (GPL-3.0) was read for ideas only (full snapshots, 256 KiB lines);
  none of its code is included.

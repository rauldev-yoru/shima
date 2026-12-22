# Component gallery

A view is a tree of these nodes. Shima ships **13 components** and **4 layout primitives**;
plugins can't draw anything else, which keeps every plugin consistent, accessible and cheap to
render. Each picture below is the selftest's render of a fixture in
[`crates/shima-core/fixtures/`](../../crates/shima-core/fixtures/) (the JSON next to it is that
fixture's page body, shortened where marked `…`). The fixtures are in Spanish; your plugin's text is
whatever you send.

Normative rules and caps: the spec's [Views and alerts](../plugin-protocol.md#views-and-alerts)
and the [message schema](../../schemas/protocol-v1.schema.json).

**Contents:** [view shape](#the-view) · [text](#text) · [icon](#icon) · [badge](#badge) ·
[dot](#dot) · [progress](#progress) · [ring](#ring) · [time](#time) · [row](#row) · [kv](#kv) ·
[button](#button) · [now_playing](#now_playing) · [image](#image) · [empty](#empty) ·
[stack, section, spacer, divider](#layout-stack-section-spacer-divider) · [the pill](#the-pill) ·
[common rules](#rules-every-node-follows)

## The view

```json
{"shima": "view/1", "rev": 7, "locale": "en-US", "stale_after_s": 600,
 "pill":  {"relevance": 30, "leading": {…}, "center": {…}, "trailing": {…}, "minimal": {…}, "action": {…}},
 "pages": [{"id": "main", "title": "Builds", "icon": {"glyph": "Package"}, "attention": false, "body": [ … ]}]}
```

- `rev` grows with every update (it restarts at 1 when the plugin restarts). Every update is the
  whole view; send at most ~4 per second (extra ones are coalesced, the newest wins).
- Up to 3 `pages`; the tab shows `icon.svg` or the first page's `icon`. A page body is a vertical
  list of nodes, up to 360 DIP tall without scrolling.
- `locale` sets how host-advanced times read (`hace 3 min` vs `3 min ago`); `stale_after_s` marks the page *stale* when no update arrived for that long:

<p align="center"><img src="../images/island/page-stale.png" width="396" alt="A Builds page with a small stale marker next to the settings gear"></p>

## text

<img src="../images/components/component-text.png" width="396" alt="Text in six styles: display, title, headline in the accent tone, a two-line body cut with an ellipsis, a secondary footnote and a Japanese caption; centred and end-aligned lines">

```json
{"type": "text", "text": "Display 26", "style": "display", "weight": "semibold"},
{"type": "text", "text": "Headline 15 en tono acento", "style": "headline", "tone": "accent"},
{"type": "text", "text": "Cuerpo 13: un texto largo…", "max_lines": 2},
{"type": "text", "text": "Footnote 12 secundario", "style": "footnote", "tone": "secondary"},
{"type": "text", "text": "Centro", "align": "center", "tone": "ok"}
```

`style`: `caption` `footnote` `body` (default) `headline` `title` `display` · `weight`: `regular`
`medium` `semibold` `bold` · `tone` (every component): `neutral` `secondary` `tertiary` `ok` `info`
`warn` `crit` `accent` · `max_lines` (default 1, then an ellipsis) · `align`: `start` `center`
`end` · `max_chars` caps the length. Japanese kana mark the text `ja-JP` so kanji
take Japanese forms.

## icon

<img src="../images/components/component-icon.png" width="396" alt="Icons at sizes 16 to 32 in several tones; an unknown glyph name falls back to a puzzle piece">

```json
{"type": "icon", "glyph": "Warning", "size": 20, "tone": "warn", "label": "Advertencia"},
{"type": "icon", "glyph": "Completed", "size": 32, "tone": "ok", "label": "Completado"},
{"type": "icon", "glyph": "NoSuchGlyph", "size": 24, "tone": "accent", "label": "Desconocido (Puzzle)"}
```

Glyphs are [Segoe Fluent Icons](https://learn.microsoft.com/windows/apps/design/style/segoe-fluent-icons-font)
by **name** from a fixed list (`Warning`, `Error`, `Info`, `Completed`, `Download`, `Package`,
`MusicNote`, `CPU`, `Robot`, `Stopwatch`…: see `crates/shima-core/src/icons.rs`); an unknown name
draws `Puzzle`. `size` defaults to 16. `label` is required (screen readers). The
`StatusCircle*` glyphs are the inner mark of a status circle and look small on their own: prefer
`Error` / `Warning` / `Completed`.

## badge

<img src="../images/components/component-badge.png" width="396" alt="Six small badges: 2 in warn, OK, NEW, 9+ in crit, Beta in accent, a dash">

```json
{"type": "badge", "text": "2", "tone": "warn"},
{"type": "badge", "text": "9+", "tone": "crit"},
{"type": "badge", "text": "Beta", "tone": "accent"}
```

At most 4 characters. Good in a pill's `trailing` slot and as a row accessory.

## dot

<img src="../images/components/component-dot.png" width="396" alt="Six status dots in the ok, info, warn, crit, accent and neutral tones">

```json
{"type": "dot", "tone": "ok", "label": "ok"},
{"type": "dot", "tone": "crit", "label": "crit", "pulse": true}
```

`pulse` breathes three times when the dot appears or changes on screen (never with Windows'
animations turned off), then holds still. `label` is required.

## progress

<img src="../images/components/component-progress.png" width="396" alt="Progress bars: empty, half in green, full in yellow, an indeterminate sweep and a bar split into five segments">

```json
{"type": "progress", "value": 0.5, "tone": "ok", "label": "Mitad"},
{"type": "progress", "value": null, "label": "Indeterminado"},
{"type": "progress", "value": 0.6, "segments": 5, "tone": "info", "label": "Segmentos"}
```

`value` 0–1, or `null` for an indeterminate sweep (at most 30 s, only while visible).

## ring

<img src="../images/components/component-ring.png" width="396" alt="Four rings: 0 %, RAM 53 %, VRAM 4,1 GB in accent, Disco 100 % in crit">

```json
{"type": "stack", "dir": "h", "children": [
  {"type": "ring", "value": 0.53, "text": "53%", "label": "RAM"},
  {"type": "ring", "value": 0.61, "text": "4,1 GB", "tone": "accent", "label": "VRAM"},
  {"type": "ring", "value": 1, "text": "100%", "tone": "crit", "label": "Disco"}]}
```

`text` up to 6 characters inside the ring; the `label` is written under it. Rings also fit the
pill's `leading` and `trailing` slots (see the [Downloads pill](#the-pill)).

## time

<img src="../images/components/component-time.png" width="396" alt="Relative time hace 3 min, elapsed 1 h 20 min, countdowns 4 min and 30 s in warn, the clock 14:40 and the date">

```json
{"type": "time", "since": "2026-12-17T14:37:40-05:00", "format": "relative"},
{"type": "time", "since": "2026-12-17T13:20:00-05:00", "format": "elapsed"},
{"type": "time", "until": "2026-12-17T14:44:30-05:00", "format": "countdown", "tone": "warn"},
{"type": "time", "format": "clock", "style": "title"},
{"type": "time", "format": "date", "style": "footnote", "tone": "secondary"}
```

**The host advances time nodes**: publish once, and the text changes on screen by itself, with one
timer for the next visible change and no frames in between. `relative` / `elapsed` need `since`,
`countdown` needs `until` (ISO 8601 with an offset or `Z`); `clock` and `date` use the user's
Windows formats. This is how a plugin stays at zero cost while a countdown runs.

## row

<img src="../images/components/component-row.png" width="396" alt="Three rows: one with a status icon, subtitle and relative time, one with a long title cut before its badge and dot, one plain">

```json
{"type": "row", "id": "r1", "title": "Agente · default", "subtitle": "Espera aprobación",
 "icon": {"glyph": "StatusCircleExclamation", "tone": "warn"},
 "accessories": [{"type": "time", "since": "2026-12-17T14:39:51-05:00", "format": "relative"}],
 "action": {"kind": "open_uri", "uri": "demo://open/demo"}},
{"type": "row", "id": "r2", "title": "Editor · un título muy largo…", "icon": {"glyph": "Code", "tone": "accent"},
 "accessories": [{"type": "badge", "text": "1", "tone": "warn"}, {"type": "dot", "tone": "crit", "label": "Error"}],
 "action": {"kind": "command", "id": "open-r2"}},
{"type": "row", "id": "r3", "title": "Sin icono ni subtítulo", "accessories": [{"type": "text", "text": "cli"}]}
```

Up to 12 rows per page and 2 accessories each (`badge`, `time`, `dot` or `text`). With an
`action` the whole row is clickable ([actions](alerts-and-actions.md#actions)). The first row's
`StatusCircleExclamation` shows why `Warning` reads better as a row icon.

## kv

<img src="../images/components/component-kv.png" width="396" alt="Key-value pairs: a green value, a yellow value, one with a GPU badge, and a long key and value both cut">

```json
{"type": "kv", "items": [
  {"k": "Servicios", "v": "25 ok", "tone": "ok"},
  {"k": "Units fallidas", "v": "backup.service", "tone": "warn"},
  {"k": "Modelo cargado", "v": "modelo-demo · 3,9 GB", "accessory": {"type": "badge", "text": "GPU", "tone": "info"}}]}
```

Up to 8 items; `tone` colours the value; one optional inline `accessory` per item.

## button

<img src="../images/components/component-button.png" width="396" alt="Three buttons: a primary Abrir with an icon, a neutral Copiar, and a red icon-only delete button">

```json
{"type": "button", "id": "b1", "text": "Abrir", "icon": {"glyph": "OpenInNewWindow"}, "style": "primary",
 "action": {"kind": "open_url", "url": "https://example.org/"}},
{"type": "button", "id": "b2", "text": "Copiar", "icon": {"glyph": "Copy"}, "action": {"kind": "copy", "text_to_copy": "demo"}},
{"type": "button", "id": "b3", "icon": {"glyph": "Delete"}, "style": "danger", "label": "Borrar", "action": {"kind": "command", "id": "del"}}
```

A button **needs an `id`** and an `action`; icon-only buttons need a `label`. `style`: `neutral`
(default), `primary`, `danger`. Up to 3 buttons per page; put them in a horizontal `stack`.

## now_playing

<img src="../images/components/component-now-playing.png" width="396" alt="A media block with album art, Japanese title and artist, a lyric line, a progress bar 1:23 of 3:24 and previous, pause and next controls; below, one without art or duration with only a play button">

```json
{"type": "now_playing", "title": "テストの曲", "artist": "アーティスト",
 "art": {"src": "data:image/png;base64,…", "alt": "Carátula"},
 "position_s": 83, "duration_s": 204, "playing": true, "lyric_line": "歌詞の一行がここに出る",
 "prev": "prev", "toggle": "toggle", "next": "next"},
{"type": "now_playing", "title": "Sin carátula ni duración", "artist": "Artista", "playing": false, "toggle": "toggle"}
```

The host advances `position_s` while `playing` (at `rate`, default 1) and draws the bar only on a
visible page. `prev` / `toggle` / `next` are command ids: a click sends `action/invoke` with them.
Optional synced `lyrics` (`{"lines": [{"t_ms", "text"}], "offset_ms", "pill"}`) are advanced by
the host too, one frame per line — this is what the built-in music page uses:

<p align="center"><img src="../images/island/page-music.png" width="396" alt="The built-in music page of a made-up track with three lyric lines, the middle one highlighted"></p>

## image

<img src="../images/components/component-image.png" width="396" alt="The same small picture at sizes 16, 32, 48 and 64 in square, rounded, circle and rounded shapes">

```json
{"type": "image", "src": "data:image/png;base64,…", "size": 32, "shape": "rounded", "alt": "32"},
{"type": "image", "src": "data:image/png;base64,…", "size": 48, "shape": "circle", "alt": "48"}
```

Local bytes only, PNG or JPEG, at most 128×128 px and 256 KiB; the host never fetches a URL:

- `data:image/png;base64,…` / `data:image/jpeg;base64,…` inside the view;
- `plugin://<path>`: a file of your plugin's own folder, e.g. `plugin://art/cover.png` for
  `<plugin folder>\art\cover.png`. The path is relative with `/` separators; `..`, `:`, absolute
  paths and links or junctions that lead out of the folder are refused. The host reads each file
  once per run on a background thread (the island never waits for the disk), so the first frame
  may show the placeholder; a file that is missing, too big or not a PNG/JPEG keeps the
  placeholder (the generic glyph on a grey plate) and logs why in your plugin's log. Changed
  files are read again when the plugin restarts. Built-in plugins have no folder: they use
  `data:`.

`size` defaults to 32; `shape`: `square`, `rounded` (default), `circle`; `alt` is required.

## empty

<img src="../images/components/component-empty.png" width="396" alt="An empty state: a cloud icon and the text Sin datos: la fuente no responde">

```json
{"type": "empty", "text": "Sin datos: la fuente no responde", "icon": {"glyph": "Cloud"}}
```

The page's "nothing here" state. The island uses the same design for its own plugin states
(starting, failed, waiting for settings).

## Layout: stack, section, spacer, divider

<img src="../images/components/layout-stack-section.png" width="396" alt="A section titled with a trailing badge, two children separated by a divider, then a horizontal stack with a headline and a vertical stack of two lines, and the fallback text of an unknown type">

```json
{"type": "section", "id": "s1", "title": "Sección con trailing", "trailing": {"type": "badge", "text": "3", "tone": "info"},
 "children": [{"type": "text", "text": "Hijo 1 de la sección"}, {"type": "divider"},
              {"type": "text", "text": "Hijo 2 tras un divider", "tone": "secondary"}]},
{"type": "spacer", "size": 4},
{"type": "stack", "dir": "h", "gap": "m", "align": "end", "children": [
  {"type": "text", "text": "Columna A", "style": "headline"},
  {"type": "stack", "children": [{"type": "text", "text": "B arriba"}, {"type": "text", "text": "B abajo", "tone": "secondary"}]}]},
{"type": "chart", "fallback": {"type": "text", "text": "Fallback de un tipo desconocido", "tone": "tertiary", "style": "caption"}}
```

- `stack`: `dir` `v` (default) or `h` (children share the width equally; nest a stack to give one
  child more), `gap` `xs` `s` (default) `m` `l`, `align` `start` `center` `end`.
- `section`: an optional `title` and `trailing` node over its children.
- `spacer` (optional `size` in DIP) and `divider`.
- Any node may carry a `fallback`: a host that doesn't know the type (a future component) draws the
  fallback instead; without one the unknown node is dropped.

## The pill

The collapsed pill has four slots. Only some types fit each:

| Slot | Allowed |
|---|---|
| `leading`, `minimal` | `icon`, `dot`, `ring`, `image` |
| `center` | `text`, `time`, `now_playing` |
| `trailing` | `badge`, `dot`, `ring`, `time`, `text`, `icon` |

<img src="../images/island/pill-builds.png" width="196" alt="Pill: progress ring, Deploy, badge 2, +1">
<img src="../images/island/pill-downloads.png" width="196" alt="Pill: download icon, 3 downloads, a small ring">
<img src="../images/island/pill-music.png" width="196" alt="Pill: album art, a lyric line, +2">

```json
"pill": {"relevance": 30,
  "leading": {"type": "ring", "value": 0.72, "tone": "accent", "label": "Deploy progress"},
  "center": {"type": "text", "text": "Deploy"},
  "trailing": {"type": "badge", "text": "2", "tone": "crit", "label": "2 failed checks"},
  "action": {"kind": "open_page", "page": "pipelines"}}
```

The pill is about 180 DIP wide: keep `center` short (around 10 characters next to a leading and a
trailing node). Who gets the pill: [relevance and +N](alerts-and-actions.md#the-pill-relevance-and-n).

## Rules every node follows

- **Accessible labels.** Non-text elements (`icon`, `dot`, `progress`, `ring`, `image` via `alt`,
  icon-only `button`) need a `label`; a view without them is refused.
- **Ids.** Give an `id` to nodes that change between updates (the host diffs by id and redraws only
  those) and to every `button`. Explicit ids may not contain `/` or `:`.
- **Caps.** A view is at most 32 KiB, 200 nodes, depth 4, 3 pages, 12 rows and 3 buttons per page.
  An invalid snapshot is dropped whole.

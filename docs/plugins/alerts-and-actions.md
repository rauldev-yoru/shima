# Alerts and actions

Plugins raise alerts; the host decides when and how they show. Plugins put actions on buttons,
rows, the pill and alerts; the host performs them, always after a user's click. Normative rules:
the spec's [Views and alerts](../plugin-protocol.md#views-and-alerts),
[What the island shows](../plugin-protocol.md#what-the-island-shows) and
[Errors](../plugin-protocol.md#errors).

## Raising and clearing

```json
{"jsonrpc":"2.0","id":7,"method":"alert/raise","params":{"key":"ci:api-server","severity":"warn","title":"api-server build failed","body":"2 checks failed on PR 128","ttl_s":60,"cooldown_s":600,"icon":{"glyph":"Package","tone":"warn"},"actions":[{"id":"open","text":"Open","kind":"open_url","url":"https://example.org/ci/api-server/128"},{"id":"copy","text":"Copy link","kind":"copy","text_to_copy":"https://example.org/ci/api-server/128"}]}}
{"jsonrpc":"2.0","id":7,"result":{"accepted":true}}
{"jsonrpc":"2.0","method":"alert/clear","params":{"key":"ci:api-server"}}
```

Both need the `alerts` permission. `accepted: false` means the user muted that key: don't retry.

| Field | Meaning |
|---|---|
| `key` | Identity of the alert inside your plugin (no `/`). Raising the same key again **updates** it in place; `alert/clear` removes it. Use stable keys per condition (`disk:c`, `ci:api-server`), not per event. |
| `severity` | `info`, `warn` or `crit` (below). Raising a live key with a **higher** severity is an escalation: it skips the cooldown and the rate limit. |
| `title`, `body` | One line each on the banner. |
| `ttl_s` | How long a `warn` stays up (at least 6 s). |
| `sticky` | Stays on the banner until dismissed (default: `true` for `crit`, `false` otherwise). |
| `cooldown_s` | After the user dismisses it, the same key stays quiet this long. |
| `since` | When the condition started (ISO 8601). |
| `icon` | `{"glyph", "tone"}`; defaults: `Warning` for warn, `Error` for crit. |
| `actions` | Up to 3 ([below](#actions)); a hovered banner shows up to 2 of them. |

Limits: 4 KiB per alert, 10 raises per minute per plugin (`-32003` past it; escalations always
pass).

## Severities

<table>
<tr><td width="34%"><b><code>info</code></b><br>Never pops. Lights a small dot on the pill while it is live.</td>
<td><img src="../images/island/pill-alert-dot.png" width="196" alt="Pill with a small blue dot at its right end"></td></tr>
<tr><td><b><code>warn</code></b><br>Pops as a banner for its <code>ttl_s</code>, then waits behind the pill's dot.</td>
<td><img src="../images/island/banner-warn.png" width="356" alt="Warning banner: api-server build failed, 2 checks failed on PR 128"></td></tr>
<tr><td><b><code>crit</code></b><br>Stays until dismissed. By default it also passes quiet hours.</td>
<td><img src="../images/island/banner-crit.png" width="356" alt="Critical banner: Disk C: almost full, 97 % used, 6 GB left, +1"></td></tr>
</table>

Only one banner shows at a time: the most important alert (severity, then the plugin's place in
the user's order, then age) with `+N` for the ones waiting. Banners wait while a full-screen app
holds the island's monitor or the session is locked, and `warn` also waits out Windows'
presentation mode, Focus/quiet time and the user's quiet hours (`crit` passes quiet hours and
Focus unless the user turns that off). The most important waiting alert pops when that ends.

## What the user can do with a banner

Hovering a banner stops its timer and shows its actions plus the host's controls: **snooze**
(15 min), **mute** and **dismiss**. A click on the banner itself opens your plugin's tab.

<img src="../images/island/banner-warn-hover.png" width="356" alt="Hovered banner with Open and Copy link buttons, then snooze, mute and dismiss icons">
<img src="../images/island/banner-mute.png" width="356" alt="The mute menu: Silenciar 1 h, 8 h, Siempre and a back arrow">

Mute writes a rule (an exact key or a `prefix*`, for 1 h, 8 h or for ever) into your plugin's
`muted` setting. The host drops muted raises (`accepted: false`) and clears matching live alerts;
you receive the list in `initialize.settings.muted` and `settings/changed`, so a plugin can also
avoid work for muted conditions. Users manage the rules in shima-settings.

Shima's own alerts (a plugin that failed, one waiting for settings) look the same but offer no
mute:

<img src="../images/island/banner-host.png" width="356" alt="Host banner: El plugin «Feeds» falló, Clic para ver el plugin, with snooze and dismiss only">

## Actions

The same `action` object works on a button, a row, the pill (`pill.action`) and, with an `id` and
a `text`, on an alert.

| `kind` | Fields | What the host does |
|---|---|---|
| `open_url` | `url` | Opens it in the default browser. `https` only, no `user@`, quotes or spaces. |
| `open_uri` | `uri` | Opens a custom scheme declared in [`uriSchemes`](manifest.md#urischemes); the island asks once per scheme the first time. |
| `copy` | `text_to_copy`, `sensitive` | Copies text (at most 4 KiB; needs `clipboard.write`). `"sensitive": true` keeps it out of Windows' clipboard history, cloud sync and clipboard monitors — for codes and tokens. |
| `command` | `id` | Sends `action/invoke {"id"}` to your plugin; answer `{}` (or `-32602` for an id that isn't yours). |
| `open_page` | `page` | Shows another page of your plugin (the pill's action opens the island on it). |

```json
{"type": "button", "id": "rerun", "text": "Re-run failed", "icon": {"glyph": "Refresh"},
 "action": {"kind": "command", "id": "rerun-failed"}}
```

Clicks are resolved by position on the frame the user saw, so a view that changes under the
pointer can't redirect a click. Ids of nodes, pages and alert actions may not contain `/` or `:`.

On an **alert**, the action's fields sit next to its `id` (which names the button) and `text`.
For `command` that would mean two `id`s, so the command id goes in `command`; without it the
button's `id` is the command id:

```json
"actions": [
  {"id": "retry", "text": "Retry", "kind": "command"},
  {"id": "logs", "text": "Logs", "kind": "command", "command": "logs:build/42"}
]
```

*Retry* sends `action/invoke {"id": "retry"}`, *Logs* sends `{"id": "logs:build/42"}` (a
`command` id is opaque: any characters, up to 128 bytes). The banner shows the first two actions
while hovered, the first one as the primary button. In the Rust SDK an `AlertAction` holds an
`Action::Command { id }` and serializes it this way.

## The pill: relevance and +N

Every plugin may claim the collapsed pill in each view (`"pill": {"relevance": …}`, 0–255):

- The **highest relevance** owns the pill; ties go to the plugin higher in the user's order, then
  the earliest claim. Every other plugin claiming above 0 counts in `+N`.
- **Relevance 0 is a fallback claim**: it owns the pill only while nobody claims above 0 and never
  counts in `+N`. The built-in clock uses 0. Omitting `relevance` means 0.
- **Don't want the pill? Omit `pill`.** A 0 claim higher in the user's order would still take it
  from the clock.
- A typical scale: music playing 40, something in progress 20–30, a calm status 10, fallback 0.

<img src="../images/island/pill-music.png" width="196" alt="Music owns the pill with +2">
<img src="../images/island/pill-builds.png" width="196" alt="Builds owns the pill with +1 once music is gone">
<img src="../images/island/pill-clock.png" width="196" alt="Nobody claims above 0: the clock">

Resting the mouse on the pill opens the island on the owner's tab (its `pill.action`
`open_page`, if any) and starts the `onDemand` plugins; a pointer that only passes over opens
nothing.

## Being told you are on screen: `host/visibility`

Answer `initialize` with `"hostVisibility": true` and the host sends
`host/visibility {"visible": true|false}` when your page goes on or off screen (hidden until the
first `true`; also hidden while the island is hidden over a full-screen app). Use it to poll or
publish only while someone looks — `examples/hello` counts only while its page is visible. Values
the host advances (time nodes, media position) need nothing of the kind.

## Plugin states on the tab

While a plugin is starting, restarting after a crash, waiting for settings or failed, its tab
shows that state instead of its page, and the island raises one host alert when it fails or needs
settings:

<img src="../images/island/page-failed.png" width="396" alt="Tab Feeds showing El plugin «Feeds» falló with an error icon">

A plugin's alerts and pill stay while it restarts after a crash (a `crit` doesn't vanish and pop
again), and are cleared when it ends *Failed*, is stopped or its consent is revoked.

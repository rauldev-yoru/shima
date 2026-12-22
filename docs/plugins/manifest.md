# The manifest: `shima-plugin.json`

The manifest sits at the root of the plugin folder. Shima reads it to know what to run, and the
user approves exactly what it asks for. Unknown fields are rejected. The normative rules (exact
patterns, lengths, ranges) are in the spec's
[Manifest section](../plugin-protocol.md#manifest--shima-pluginjson-plugin-folder-root) and the
[JSON Schema](../../schemas/shima-plugin.schema.json); this page explains what each field is for.

A complete example:

```json
{
  "id": "builds",
  "name": "Builds",
  "description": "CI pipelines of my projects: running, failing, waiting for approval.",
  "version": "1.2.0",
  "shimaApi": 1,
  "entry": {"command": "python", "args": ["main.py"]},
  "activation": "startup",
  "permissions": ["alerts", "secrets", "network", "clipboard.write"],
  "network": {"hosts": ["ci.example.org"]},
  "uriSchemes": ["myci"],
  "limits": {"memoryMB": 128, "cpuPercent": 5, "processes": 2},
  "settings": {
    "type": "object",
    "properties": {
      "server": {"type": "string", "format": "uri", "title": "Server", "default": "https://ci.example.org"},
      "branch": {"type": "string", "title": "Branch", "default": "main", "maxLength": 64},
      "interval": {"type": "integer", "title": "Refresh (s)", "minimum": 15, "maximum": 3600, "default": 60},
      "scope": {"type": "string", "title": "Show", "enum": ["mine", "all"], "default": "mine"},
      "failedOnly": {"type": "boolean", "title": "Only failed builds", "default": false},
      "token": {"type": "string", "title": "API token", "writeOnly": true}
    },
    "required": ["server", "token"]
  }
}
```

## Identity

| Field | Notes |
|---|---|
| `id` | Lowercase, starts with a letter, `a-z 0-9 . -`, up to 64 characters. It names the install folder (`%LOCALAPPDATA%\Shima\plugins\<id>\`), the log, the settings and the alert keys. Not a Windows device name (`con`, `nul`, `com1`…). |
| `name` | What the user sees: the tab, the consent dialog, host alerts ("El plugin «name» falló"). 1–64 characters. |
| `description` | Optional, shown in shima-settings. |
| `version` | `major.minor.patch` (optional `-pre` / `+build`). Not part of the consent: updating only the version asks nothing. |
| `shimaApi` | The protocol major you speak: `1`. |
| `minShimaVersion` | Optional; an older Shima refuses the plugin. |

## What runs: `entry`

Either a program inside the folder or an interpreter with arguments:

```json
"entry": "bin/builds.exe"
"entry": {"command": "python", "args": ["main.py"]}
"entry": {"command": "node", "args": ["index.js"]}
"entry": {"command": "uv", "args": ["run", "main.py"]}
```

- A relative path must stay inside the folder (also after junctions and symbolic links).
- `python`, `node` and `uv` are looked up in `PATH`; the Microsoft Store's `python.exe` alias is
  skipped (it only opens the Store). The consent dialog shows the **resolved** program, so the
  user approves the real `python.exe`, not a name.
- The working directory is the plugin folder. At most 16 arguments.
- Never pass secrets as arguments or environment variables: any process can read command lines.
  Use [secrets](#settings-and-secrets) instead.

`activation`: `startup` (default) starts with the island; `onDemand` starts the first time the
user opens the island (a resting hover, not a pointer passing by) — good for plugins that only
matter when looked at.

## Permissions

Some permissions are **enforced** (they gate what passes through Shima), others are
**declarative** (a native process could do it anyway; the consent dialog says so honestly).

| Permission | Kind | What it allows |
|---|---|---|
| `alerts` | enforced | `alert/raise`, `alert/clear` ([alerts](alerts-and-actions.md)) |
| `secrets` | enforced | `secrets/get` for the `writeOnly` keys the manifest declares |
| `secrets.write` | enforced | `secrets/set` (e.g. a token the plugin refreshes itself) |
| `clipboard.write` | enforced | `copy` actions |
| `notifications.read`, `media`, `openUrl` | consented now | methods come in later phases |
| `network`, `files.read`, `files.write` | declarative | shown to the user; not sandboxed |

### `network.hosts`

With the `network` permission you can say where you connect — up to 16 bare DNS names (no
scheme, port, path, wildcard or IP address):

```json
"permissions": ["network"],
"network": {"hosts": ["api.example.org", "status.example.org"]}
```

shima-settings shows them in the plugin's details and in the consent dialog, and they are part of
the consent hash: adding a host asks the user again. Like `network` itself they are a promise,
not a firewall.

## `limits`

Every plugin runs in its own Windows Job Object; the limits cover **all its processes together**.

| Key | Range | Default |
|---|---|---|
| `memoryMB` | 16–1024 | 256 |
| `cpuPercent` (of the whole machine, hard cap) | 1–50 | 10 |
| `processes` (alive at once) | 1–16 | 8 |

Over the memory limit the plugin is restarted. Ask for what you need: the user sees the numbers.

## Settings and secrets

`settings` is a small JSON Schema (flat, at most 32 properties). shima-settings draws the form
from it; the host validates the values.

| Property | Widget | Keywords |
|---|---|---|
| `{"type": "string"}` | text field | `minLength`, `maxLength`, `format: "uri"` |
| `{"type": "string", "enum": [...]}` | list | 1–32 options |
| `{"type": "integer"}` / `{"type": "number"}` | text field | `minimum`, `maximum` |
| `{"type": "boolean"}` | checkbox | |
| `{"type": "string", "writeOnly": true}` | password field | a **secret** |

Any property may have `title`, `description` and `default`; the object may list `required`. The
name `muted` is reserved (it carries the user's alert mutes).

- **Values** reach you in `initialize.settings` (every non-secret value, stored or default, plus
  `muted`). Answer `initialize` with `"settingsHotReload": true` and you get `settings/changed`
  live; otherwise the host restarts you when they change.
- **Secrets** (`writeOnly`) are never in `initialize` or `settings/changed`. Ask for them with
  `secrets/get {"key": "token"}` (needs the `secrets` permission); `{"value": null}` means unset.
  They are stored with DPAPI for the current user, shown back to nobody (the form says only
  "guardado"), and every value you hold is replaced by `[redacted]` in your log.
- **Missing required values** keep the plugin waiting in *Falta configurar*: it does not start
  (and does not count as a crash) until the user saves them. Its tab and a host alert say so:

<p align="center"><img src="../images/island/page-needs-settings.png" width="396" alt="A plugin tab named Weather showing Falta configurar «Weather» with a gear icon"></p>

## `uriSchemes`

Custom schemes your `open_uri` actions may open (`myci://pipelines/42`). `http(s)`, `file`,
`shell`, `ms-*`, `microsoft-*` and other dangerous schemes are refused; one-letter schemes are
drive letters to the shell. The user approves them with the plugin, and the island asks once more
the first time each scheme is used:

<p align="center"><img src="../images/island/confirm-scheme.png" width="356" alt="The island asking ¿Abrir shima-demo:// de «Builds»? with Cancelar and Abrir buttons"></p>

At click time the scheme must also be a registered URL protocol on the PC.

## The tab icon: `icon.svg`

An optional `icon.svg` in the folder becomes your tab's icon. Rules:

- Monochrome: Shima tints it with the theme; only its shape counts.
- At most 8 KiB, UTF-8.
- Plain paths and shapes: files containing `<!DOCTYPE`, `<!ENTITY`, `<use`, `<image`, `href`,
  `url(`, `<style`, `<foreignObject` or `<script` are refused.
- Without one (or when refused) the tab uses your first page's glyph.

A 16×16 viewBox works well:

```xml
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M8 1l7 3.5v7L8 15l-7-3.5v-7zm0 1.7L3.4 5 8 7.3 12.6 5zM2.5 6.2v4.4l4.8 2.4V8.6zm11 0L8.7 8.6V13l4.8-2.4z"/></svg>
```

## What the consent covers

The consent record stores a SHA-256 of what the plugin **may do**: `id`, the program and its
arguments, `permissions`, `uriSchemes`, `limits`, the secret keys and, when declared,
`network.hosts`. Change any of them and the plugin is *Pending* until the user approves again.
`name`, `version`, `description` and ordinary settings don't count, and neither do the program's
bytes: replacing the exe or the scripts is not re-checked (the dialog says so). Details:
[Install and consent](../plugin-protocol.md#install-and-consent).

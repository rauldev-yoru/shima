# Testing a plugin

## 1. The conformance check: `--plugin-check`

```powershell
.\shima.exe --plugin-check C:\path\to\my-plugin | Out-Host
```

```bash
shima --plugin-check ./my-plugin       # Linux build of shima: x.exe entries run the native x
```

It starts your plugin the way the host does (with the settings' defaults), plays the host's side
of the protocol and prints one line per check, then `RESULT PASS|FAIL`:

```
PASS manifest id=tea-timer entry=Interpreter(Python) args=["main.py"]
PASS spawn pid=1857921
PASS handshake protocolVersion=Some(1) 17 ms
PASS ui-update first rev=1 views=1
SKIP secrets no secrets permission
SKIP settings-changed no settingsHotReload capability (the host restarts it on changes)
SKIP host-visibility no hostVisibility capability
PASS action-invoke error -32602
PASS ping 0 ms
PASS cancel answers=1
PASS unknown-method code=Some(-32601)
SKIP alert no alert/raise during the run (first 10 s waited); raise one to have it checked
PASS shutdown answered=true exit=Some(0) 40 ms
PASS stdout-protocol-only bad_lines=[]
PASS version-mismatch code=-32602 data={"requested":99,"supported":[1]}
RESULT PASS
```

(`shima.exe` is a windowed program: PowerShell shows its output only when it is piped, hence
`| Out-Host`.) The check answers `alert/raise` and `secrets/*` with the host's own code (secrets
from an empty in-memory store), without the per-minute rate limits. What it expects:

| Check | Passes when |
|---|---|
| `manifest` | the manifest parses and its `entry` resolves |
| `handshake` | `initialize` is answered with `protocolVersion: 1` within 10 s |
| `ui-update` | a valid view arrives within 10 s of `initialized` |
| `alert` | with the `alerts` permission: every `alert/raise` sent during the run is valid; none at all is a `SKIP` (see below) |
| `secrets` | with `secrets`: a `secrets/get` within 10 s |
| `settings-changed`, `host-visibility` | if you declared the capability, you keep answering after the notification |
| `action-invoke` | an unknown command id gets an answer (`-32602` or a result) |
| `ping`, `cancel`, `unknown-method`, `shutdown` | answered; `-32601` for an unknown method; exit after stdin closes |
| `stdout-protocol-only` | every stdout line is JSON-RPC (logs go to stderr) |
| `version-mismatch` | `initialize` with protocol 99 gets `-32602` with `data.supported` |

> The `alert` check can't trigger your plugin's real conditions: it waits up to 10 s after
> `initialized` for an `alert/raise` and judges every one sent during the run. A plugin that
> alerts only later (the tea timer, a failing build) gets `SKIP alert`, which still ends in
> `RESULT PASS`; to have its alerts checked, test that path in a dev island (below) or raise one
> early.

## 2. Run it in a dev island

```powershell
# Quit the installed Shima first (tray > Salir): only one island runs per user.
$env:SHIMA_DEV = "1"
.\shima.exe --plugin C:\path\to\my-plugin --plugin C:\path\to\another
```

`--plugin` loads a folder without consent (dev only) and may repeat. Edit, then restart the
island to reload. Two more dev-only flags help on a PC in use:

- `--dev-dry-effects`: `open_url`, `open_uri` and `copy` clicks are not performed (the island
  only reports them as `dry:`), so testing never opens apps or overwrites your clipboard.
- `--dev-presence free`: banners pop even if Windows says you are busy (a full-screen app).

For data that must not touch your real profile, point `SHIMA_DATA_DIR` at a throwaway folder.

## 3. Logs

| What | Where |
|---|---|
| Your plugin's stderr (and the host's notes about it) | `%LOCALAPPDATA%\Shima\logs\plugins\<id>.log` (1 MiB × 3 files, lines cut at 8 KiB, secrets you hold replaced by `[redacted]`) |
| The island | `%LOCALAPPDATA%\Shima\logs\island.log` |
| `log` notifications | `{"method":"log","params":{"level":"info","message":"…"}}` land in your plugin log too |

With `SHIMA_DATA_DIR=<dir>` everything moves under `<dir>\Local` and `<dir>\Roaming`.

## 4. Ask the island what it thinks of your plugin

The island answers a few commands on a named pipe that only your Windows user can open. From
PowerShell:

```powershell
$name = 'shima-control-' + (-join ([Security.Cryptography.SHA256]::Create().ComputeHash(
  [Text.Encoding]::UTF8.GetBytes([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)) |
  Select-Object -First 8 | ForEach-Object { $_.ToString('x2') }))
function Ask-Shima($line) {
  $p = New-Object IO.Pipes.NamedPipeClientStream('.', $name, [IO.Pipes.PipeDirection]::InOut)
  try { $p.Connect(3000); $w = New-Object IO.StreamWriter($p); $w.AutoFlush = $true; $w.WriteLine($line)
        (New-Object IO.StreamReader($p, [Text.Encoding]::UTF8)).ReadLine() } finally { $p.Dispose() }
}
(Ask-Shima 'plugins') | ConvertFrom-Json | ForEach-Object { $_ } | Format-Table id, state, restarts, last_error, view_rev
Ask-Shima 'view my-plugin'      # the last view the island accepted from it
```

`state` is one of `Pending`, `Disabled`, `Starting`, `Running`, `Restarting`, `Stopping`,
`Stopped`, `NeedsSettings`, `Failed`; `last_error` says why. Processes inside a plugin's Job get
`denied` on this pipe. All commands: [development guide](../development.md#modes).

## 5. Common errors

| Symptom | Cause and fix |
|---|---|
| The plugin never shows up in shima-settings | The folder isn't directly under `%LOCALAPPDATA%\Shima\plugins\`, its name differs from the manifest `id`, or the manifest has an unknown field. Click **Buscar plugins** after copying. |
| *Pendiente de aprobar* again after an update | The manifest now asks for something else (permission, scheme, secret, limits, program or arguments, network hosts). Approve again. |
| *Falta configurar* | A `required` setting or secret is missing or invalid: open the gear. The plugin isn't started meanwhile (no crash count). |
| `python` not found / opens the Store | Install Python and put it on `PATH`; the Store alias is skipped on purpose. The consent dialog shows which `python.exe` it found. |
| Nothing on screen, log says the view was refused | Validation failed: a missing `label` on an `icon`/`dot`/`progress`/`ring`, a `button` without `id`, an `image` that isn't a small PNG/JPEG `data:` URI, too many rows (12) or buttons (3), a node type in the wrong pill slot, a `/` or `:` in an id, over 32 KiB. The whole snapshot is dropped. |
| The view doesn't update | `rev` must grow on every update. Updates faster than ~4/s are coalesced (the newest wins). |
| `-32001` permission denied | The method needs a permission the manifest lacks, or a secret key it doesn't declare (`data` says which). |
| `-32002` not initialized | You called the host before `initialized` (only `ping`/`log` are allowed earlier). |
| `-32003` rate limited | More than 10 `alert/raise` (or `secrets/set`) per minute. Raise per condition, not per poll; an escalation always passes. |
| `-32700` / `-32600` answers, log entries | Something other than one JSON-RPC message per line reached stdout (a `print`, pretty-printed JSON). Logs go to stderr. A third line over 256 KiB restarts the plugin. |
| Restarted as hung | No answer to 3 pings in a row (~75 s after your last line), or you stopped reading stdin. Read stdin on its own thread. |
| *Flooding*, then restarted | More than 200 lines/s or 1 MiB/s on stdout for 10 s. |
| *Failed* after a few crashes | 5 crashes within 3 minutes: no more restarts. Fix it, then restart the island. |
| Killed for memory | All processes of the plugin together went over `limits.memoryMB`. |
| `open_uri` does nothing | The scheme isn't in `uriSchemes`, isn't registered on this PC, or the user cancelled the first-use question. |

Full error list: [spec § Errors](../plugin-protocol.md#errors); supervision rules:
[What the host does](../plugin-protocol.md#what-the-host-does).

# Writing Shima plugins

A Shima plugin is a **folder** with a manifest (`shima-plugin.json`) and a **program in any
language** that talks to Shima over its stdin/stdout, one JSON-RPC message per line. The plugin
sends data — a whole view built from base components, alerts — and Shima draws it, supervises
the process and keeps it inside the limits the user approved.

<p align="center"><img src="../images/island/page-builds.png" width="396" alt="A plugin's page in the expanded island: rows, a progress bar and two buttons, with one tab per plugin above"></p>

| Guide | What you learn |
|---|---|
| [Getting started](getting-started.md) | A working plugin in five minutes, in plain Python or with the Rust SDK; run it, approve it, see it |
| [Manifest](manifest.md) | Every field of `shima-plugin.json`: entry, permissions, network hosts, limits, settings and secrets, URI schemes, the tab icon |
| [Components](components.md) | The visual gallery: the 13 components and the layout primitives, each rendered with its JSON |
| [Alerts and actions](alerts-and-actions.md) | Severities, keys, mutes and snooze, click actions, the pill's relevance rules, `host/visibility` |
| [Testing](testing.md) | `shima.exe --plugin-check`, logs, the dev loop and the errors you will meet |
| [Examples](examples/README.md) | `examples/hello` (Rust SDK) and `examples/hello-py` (stdlib Python) |

The normative reference is the [protocol v1 spec](../plugin-protocol.md) with its JSON Schemas
([manifest](../../schemas/shima-plugin.schema.json), [messages](../../schemas/protocol-v1.schema.json)).
These guides explain and link to it; when they seem to disagree, the spec wins.

## The model in one minute

- **Shima draws, plugins describe.** Every `ui/update` is the *whole* view (pill + up to three
  pages) as a JSON tree of [base components](components.md). Shima validates it, lays it out,
  diffs it by node id and redraws only what changed. No plugin draws pixels.
- **The host advances time.** Clocks, countdowns, elapsed times and a song's position move on
  their own: a plugin publishes once and the island updates itself (0 frames while nothing
  visible changes).
- **One pill, many plugins.** Each plugin may claim the collapsed pill with a `relevance`; the
  highest wins and the others count as `+N`. Each plugin gets a tab in the expanded view.
- **Alerts are queued by the host.** A plugin raises `info` / `warn` / `crit` alerts by key; the
  host handles the banner, mutes, snooze, quiet hours and cooldowns.
- **Consent first.** A new plugin is *Pending* until the user approves exactly what its manifest
  asks for. Change the permissions and it is Pending again.
- **Isolation.** Each plugin runs in its own Windows Job Object with memory, CPU and process caps;
  crashes restart it with backoff, a hang is detected by pings, secrets come from DPAPI on request.
  The built-in clock and music are plugins on the same protocol.

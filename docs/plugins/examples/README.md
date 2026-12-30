# Example plugins

Two complete plugins live in the repository's [`examples/`](../../../examples/) folder. Both have
one setting (`greeting`, applied live) and one secret (`token`: the view only says whether it is
set), raise an alert at start and clear it later, and handle a `command` button.

| Example | Language | Highlights |
|---|---|---|
| [`examples/hello`](../../../examples/hello/) | Rust, on the [`shima-plugin`](../../../crates/shima-plugin/) SDK | typed views (`shima_plugin::view::*`), `settingsHotReload`, `hostVisibility` (its counter only ticks while its page is on screen), `command` / `open_uri` / `copy` buttons, an [`icon.svg`](../../../examples/hello/icon.svg), a declared `uriSchemes` entry |
| [`examples/hello-py`](../../../examples/hello-py/) | Python, standard library only, no SDK (one file, [`main.py`](../../../examples/hello-py/main.py)) | the raw protocol by hand: handshake, version mismatch, a stdin reader thread, `secrets/get`, `settings/changed`, `action/invoke` (from its page button and from its alert's `command` action), `host/visibility` |

<p align="center"><img src="../../images/island/hello-pill.png" width="196" alt="The hello plugin owning the pill: a green dot and Hola, +1 and an alert dot"><br>
<img src="../../images/island/hello-page.png" width="396" alt="The hello page: Contador 7, Saludo Hola, a progress bar and the Reiniciar, Abrir demo and Copiar buttons"></p>

Both also take flags that misbehave on purpose (`--crash-after <s>`, `--hang-after <s>`; hello-py
also `--flood`, `--spam`) — Shima's own tests use them to exercise crash backoff, hang detection
and the input budget. hello-py's `--steady` (the counter stays still: every tick republishes the
same view) and `--flap` (counter still too, plus a line on every other tick, so the page's height
flips) measure what a republish costs the island.

Try them:

```bash
./dev.sh plugin-check      # builds shima + hello, runs --plugin-check on both examples
```

On the PC, copy a folder to `%LOCALAPPDATA%\Shima\plugins\<id>\` (for `hello`, with the built
`hello.exe` next to its manifest) and approve it in shima-settings, or load it in a dev island:
see [Getting started](../getting-started.md#4-run-it-dev-mode).

The smaller *Tea timer* of the [getting-started guide](../getting-started.md) shows the same
protocol in about 100 lines of Python, and its Rust SDK twin.

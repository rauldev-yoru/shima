"""Shima plugin in plain Python (stdlib only, no SDK): protocol v1 over stdio, see
docs/plugin-protocol.md. A counter view every 2 s and one alert, cleared at the 3rd tick; the
`greeting` setting (hot reload) and whether the `token` secret is set are shown in the view; its
"Reiniciar" button and its alert's action are the same `command` (`action/invoke`) and it logs
`host/visibility` on stderr.
`--crash-after S` / `--hang-after S` exit with code 3 / stop answering, `--flood` sends requests
and never reads stdin, `--spam` reads stdin normally but sends `log` notifications as fast as it
can: they exercise supervision, the stdin write timeout and the host's input budget.
`--steady` keeps the counter still (every tick republishes the same view) and `--flap` (counter
still too) adds a line on every other tick (the page's height flips, like a polled server whose
probe times out now and then): they measure what a republish costs the island.
`--probe-control-pipe` (Windows) sends `settings-changed hello` and `quit` to the island's control
pipe and `open hello` to a running shima-settings window's hand-off pipe, and logs the answers on
stderr: a plugin must be refused at both. `--swap-buttons` adds a "Cambiar orden" button that
swaps the order of its two buttons, so a click on the same spot lands on the other one."""
import itertools, json, os, queue, sys, threading, time

sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8", newline="\n")  # stdout = protocol only, "\n" framing


def flag(name):
    return float(sys.argv[sys.argv.index(name) + 1]) if name in sys.argv else None


CRASH, HANG, STARTED = flag("--crash-after"), flag("--hang-after"), time.monotonic()
FLAP = "--flap" in sys.argv
STEADY = FLAP or "--steady" in sys.argv
SECRET_ID = 2  # id of our secrets/get request; the answer says whether the token is set
greeting, has_token, rev = "Hola", False, 0
out_lock = threading.Lock()  # --spam writes from a second thread: whole lines only


def send(msg):
    with out_lock:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **msg}, separators=(",", ":")) + "\n")
        sys.stdout.flush()


def misbehave():
    up = time.monotonic() - STARTED
    if CRASH is not None and up >= CRASH:
        sys.exit(3)
    if HANG is not None and up >= HANG:
        time.sleep(1e9)


def spam():
    for n in itertools.count():
        send({"method": "log", "params": {"level": "debug", "message": f"spam {n}"}})


def probe_control_pipe():  # one command per connection; the island serves one client at a time
    # The island's pipe is named per Windows user (shima-control-<hash of the SID>).
    control = next((n for n in os.listdir("\\\\.\\pipe\\") if n.startswith("shima-control-")), "shima-control-")
    for command in ("settings-changed hello", "quit"):
        for _ in range(100):
            try:
                with open("\\\\.\\pipe\\" + control, "r+b", buffering=0) as pipe:
                    pipe.write(command.encode() + b"\n")
                    answer = pipe.readline().decode(errors="replace").strip()
                break
            except OSError:  # busy (another client) or not there yet
                time.sleep(0.05)
        else:
            answer = "no answer"
        print(f"PROBE {command} -> {answer}", file=sys.stderr, flush=True)
    # The settings window the test opened before the island: its pipe is named after the data folder.
    for _ in range(100):
        names = [n for n in os.listdir("\\\\.\\pipe\\") if n.startswith("shima-settings-")]
        if names:
            break
        time.sleep(0.05)
    for name in names:
        try:
            with open("\\\\.\\pipe\\" + name, "r+b", buffering=0) as pipe:
                pipe.write(b"open hello\n")
                answer = pipe.readline().decode(errors="replace").strip()
        except OSError as e:
            answer = f"error {e.errno}"
        print(f"PROBE settings open hello -> {answer}", file=sys.stderr, flush=True)


swapped = False  # --swap-buttons: the order of the two buttons


def publish():  # every update is the whole view; rev must grow
    global rev
    rev += 1
    send({"method": "ui/update", "params": view(count)})


def view(n):
    items = [{"k": "Contador", "v": str(n)}, {"k": "Secreto configurado", "v": "sí" if has_token else "no"}]
    reset = {"type": "button", "id": "reset", "text": "Reiniciar", "action": {"kind": "command", "id": "reset"}}
    body = [{"type": "kv", "id": "count", "items": items}, reset]
    if FLAP and ticks % 2:
        body.insert(1, {"type": "text", "id": "flap", "text": "Servicio sin respuesta", "style": "footnote", "tone": "warn"})
    if "--swap-buttons" in sys.argv:
        swap = {"type": "button", "id": "swap", "text": "Cambiar orden", "action": {"kind": "command", "id": "swap"}}
        body[1] = {"type": "stack", "id": "buttons", "dir": "h", "gap": "s", "children": [swap, reset] if swapped else [reset, swap]}
    page = {"id": "main", "title": "Hello (Python)", "body": body}
    return {"shima": "view/1", "rev": rev, "pill": {"relevance": 10, "center": {"type": "text", "text": f"{greeting} · {n}"}}, "pages": [page]}


def settings(params):  # initialize and settings/changed carry the values (never secrets)
    global greeting
    greeting = params.get("settings", {}).get("greeting", greeting)
    if SECRETS:
        send({"id": SECRET_ID, "method": "secrets/get", "params": {"key": "token"}})


def reader():
    for line in sys.stdin:
        if line.strip():
            inbox.put(line)
    inbox.put(None)


if "--flood" in sys.argv:  # the host's ~1 KiB answers (the method name comes back) fill our stdin until it gives up on us
    for n in itertools.count(): send({"id": n, "method": "flood/" + "x" * 1000})
SECRETS = False  # set from initialize: the host grants the secrets capability
inbox = queue.Queue()
threading.Thread(target=reader, daemon=True).start()
count, ticks, next_tick = 0, 0, None
while True:
    try:
        line = inbox.get(timeout=None if next_tick is None else max(0, next_tick - time.monotonic()))
    except queue.Empty:  # timer tick
        misbehave()
        ticks += 1
        count += 0 if STEADY else 1
        publish()
        if ticks == 3:
            send({"method": "alert/clear", "params": {"key": "hello-py"}})
        next_tick = time.monotonic() + 2
        continue
    if line is None:  # stdin closed: the host is done with us
        break
    try:
        msg = json.loads(line)
    except ValueError:
        send({"id": None, "error": {"code": -32700, "message": "parse error"}})
        continue
    method, mid = msg.get("method"), msg.get("id")
    if method is None and mid == SECRET_ID:
        has_token = (msg.get("result") or {}).get("value") is not None
        publish()
    elif method == "initialize":
        v = msg["params"]["protocolVersion"]
        if v == 1:
            SECRETS = "secrets" in msg["params"].get("capabilities", {})
            greeting = msg["params"].get("settings", {}).get("greeting", greeting)
            caps = {"settingsHotReload": True, "hostVisibility": True}
            send({"id": mid, "result": {"protocolVersion": 1, "capabilities": caps, "pluginInfo": {"name": "hello-py", "version": "0.1.0"}}})
        else:
            send({"id": mid, "error": {"code": -32602, "message": "unsupported protocol version", "data": {"supported": [1], "requested": v}}})
    elif method == "initialized":
        misbehave()
        publish()
        settings({})
        reset = {"id": "reset", "text": "Reiniciar", "kind": "command"}  # its id is the command id
        send({"id": 1, "method": "alert/raise", "params": {"key": "hello-py", "severity": "info", "title": "Hola desde Python", "actions": [reset]}})
        next_tick = time.monotonic() + 2
        if "--spam" in sys.argv:
            threading.Thread(target=spam, daemon=True).start()
        if "--probe-control-pipe" in sys.argv:
            threading.Thread(target=probe_control_pipe, daemon=True).start()
    elif method == "settings/changed":
        settings(msg["params"])
        publish()
    elif method == "host/visibility":
        print(f"visible {msg['params'].get('visible')}", file=sys.stderr, flush=True)
    elif method == "action/invoke" and msg["params"].get("id") == "reset":
        count = 0
        print("invoked reset", file=sys.stderr, flush=True)
        publish()
        send({"id": mid, "result": {}})
    elif method == "action/invoke" and msg["params"].get("id") == "swap":
        swapped = not swapped
        publish()
        send({"id": mid, "result": {}})
    elif method in ("ping", "shutdown"):
        send({"id": mid, "result": {} if method == "ping" else None})
    elif method is not None and mid is not None:  # unknown request; notifications and responses need nothing
        send({"id": mid, "error": {"code": -32601, "message": f"method not found: {method}"}})

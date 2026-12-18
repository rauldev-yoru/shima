"""Shima plugin in plain Python (stdlib only, no SDK): protocol v1 over stdio, see
docs/plugin-protocol.md. A counter view every 2 s and one alert, cleared at the 3rd tick.
`--crash-after S` / `--hang-after S` exit with code 3 / stop answering, `--flood` sends requests
and never reads stdin, `--spam` reads stdin normally but sends `log` notifications as fast as it
can: they exercise supervision, the stdin write timeout and the host's input budget."""
import itertools, json, queue, sys, threading, time

sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8", newline="\n")  # stdout = protocol only, "\n" framing


def flag(name):
    return float(sys.argv[sys.argv.index(name) + 1]) if name in sys.argv else None


CRASH, HANG, STARTED = flag("--crash-after"), flag("--hang-after"), time.monotonic()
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


def view(n):
    page = {"id": "main", "title": "Hello (Python)", "body": [{"type": "kv", "id": "count", "items": [{"k": "Contador", "v": str(n)}]}]}
    return {"shima": "view/1", "rev": n + 1, "pill": {"relevance": 10, "center": {"type": "text", "text": f"Py · {n}"}}, "pages": [page]}


def reader():
    for line in sys.stdin:
        if line.strip():
            inbox.put(line)
    inbox.put(None)


if "--flood" in sys.argv:  # the host's ~1 KiB answers (the method name comes back) fill our stdin until it gives up on us
    for n in itertools.count(): send({"id": n, "method": "flood/" + "x" * 1000})
inbox = queue.Queue()
threading.Thread(target=reader, daemon=True).start()
count, next_tick = 0, None
while True:
    try:
        line = inbox.get(timeout=None if next_tick is None else max(0, next_tick - time.monotonic()))
    except queue.Empty:  # timer tick
        misbehave()
        count += 1
        send({"method": "ui/update", "params": view(count)})
        if count == 3:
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
    if method == "initialize":
        v = msg["params"]["protocolVersion"]
        if v == 1:
            send({"id": mid, "result": {"protocolVersion": 1, "capabilities": {}, "pluginInfo": {"name": "hello-py", "version": "0.1.0"}}})
        else:
            send({"id": mid, "error": {"code": -32602, "message": "unsupported protocol version", "data": {"supported": [1], "requested": v}}})
    elif method == "initialized":
        misbehave()
        send({"method": "ui/update", "params": view(0)})
        send({"id": 1, "method": "alert/raise", "params": {"key": "hello-py", "severity": "info", "title": "Hola desde Python"}})
        next_tick = time.monotonic() + 2
        if "--spam" in sys.argv:
            threading.Thread(target=spam, daemon=True).start()
    elif method in ("ping", "shutdown"):
        send({"id": mid, "result": {} if method == "ping" else None})
    elif method is not None and mid is not None:  # unknown request; notifications and responses need nothing
        send({"id": mid, "error": {"code": -32601, "message": f"method not found: {method}"}})

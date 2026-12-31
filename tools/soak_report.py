"""Analyze a Shima soak CSV (tools/soak_sample.ps1): leak slopes after a warm-up and pass/fail per threshold."""
import csv
import statistics
import sys
from datetime import datetime

WARMUP_H = 1.0
LIMITS = {  # design F3.5 §5
    "private_mb": (0.5, 15.0),  # slope MB/h, max - median MB
    "handles": (5.0, 50.0),  # slope /h, growth over the run
}


def theil_sen(xs, ys):
    slopes = [(ys[j] - ys[i]) / (xs[j] - xs[i]) for i in range(len(xs)) for j in range(i + 1, len(xs)) if xs[j] != xs[i]]
    return statistics.median(slopes) if slopes else 0.0


def num(v):
    try:
        return float(v)
    except (TypeError, ValueError):
        return None


rows = list(csv.DictReader(open(sys.argv[1], encoding="ascii")))
if len(rows) < 3:
    sys.exit(f"only {len(rows)} samples")
t0 = datetime.fromisoformat(rows[0]["ts"])
for r in rows:
    r["h"] = (datetime.fromisoformat(r["ts"]) - t0).total_seconds() / 3600
span = rows[-1]["h"]
steady = [r for r in rows if r["h"] >= WARMUP_H and num(r["private_mb"]) is not None]
checks = []


def check(name, ok, detail):
    checks.append((name, ok, detail))


pids = {r["pid"] for r in rows if r["pid"]}
check("pid unchanged", len(pids) == 1, f"pids={sorted(pids)} missing_rows={sum(1 for r in rows if not r['pid'])}")
for col, (max_slope, max_spread) in LIMITS.items():
    xs = [r["h"] for r in steady]
    ys = [num(r[col]) for r in steady]
    slope = theil_sen(xs, ys)
    spread = max(ys) - statistics.median(ys) if col == "private_mb" else ys[-1] - ys[0]
    check(f"{col} slope", slope <= max_slope, f"{slope:+.3f}/h (limit {max_slope})")
    check(f"{col} {'max-median' if col == 'private_mb' else 'growth'}", spread <= max_spread, f"{spread:+.2f} (limit {max_spread})")
for col in ("gdi", "user"):
    ys = [num(r[col]) for r in steady if num(r[col]) is not None]
    check(f"{col} growth", ys[-1] - ys[0] <= 5, f"{ys[0]:.0f} -> {ys[-1]:.0f}")
threads = [num(r["threads"]) for r in steady]
xs = [r["h"] for r in steady]
# Thread-pool threads come and go with activity; a leak shows as a rising floor, not as spikes.
quarter = max(1, len(threads) // 4)
floor_growth = min(threads[-quarter:]) - min(threads[:quarter])
check("threads slope", theil_sen(xs, threads) <= 0.5, f"{theil_sen(xs, threads):+.3f}/h (limit 0.5)")
check("threads floor", floor_growth <= 3, f"idle floor {min(threads[:quarter]):.0f} -> {min(threads[-quarter:]):.0f} (limit +3)")
cpu = [num(r["cpu_ms"]) for r in steady]
avg_core_pct = (cpu[-1] - cpu[0]) / ((steady[-1]["h"] - steady[0]["h"]) * 3600 * 1000) * 100
check("avg CPU", avg_core_pct <= 0.2, f"{avg_core_pct:.3f} % of one core (limit 0.2)")
for p in sorted(c[: -len("_restarts")] for c in rows[0] if c.endswith("_restarts")):
    rs = [num(r[f"{p}_restarts"]) for r in rows if num(r[f"{p}_restarts"]) is not None]
    check(f"{p} restarts", not rs or rs[-1] - rs[0] == 0, f"{rs[0] if rs else '-'} -> {rs[-1] if rs else '-'}")
    # A plugin with its own process: the same leak rules as the island, and its share of a core.
    own = [r for r in steady if num(r.get(f"{p}_private_mb")) is not None]
    if len(own) >= 3:
        ox = [r["h"] for r in own]
        mem, hnd, pcpu = ([num(r[f"{p}_{k}"]) for r in own] for k in ("private_mb", "handles", "cpu_ms"))
        check(f"{p} private_mb slope", theil_sen(ox, mem) <= 0.5, f"{theil_sen(ox, mem):+.3f}/h, {mem[0]:.1f} -> {mem[-1]:.1f} MB (limit 0.5)")
        check(f"{p} handles growth", hnd[-1] - hnd[0] <= 50, f"{hnd[0]:.0f} -> {hnd[-1]:.0f} (limit +50)")
        span_ms = (own[-1]["h"] - own[0]["h"]) * 3600 * 1000
        print(f"info: {p} avg CPU {(pcpu[-1] - pcpu[0]) / span_ms * 100:.3f} % of one core")
logs = num(rows[-1]["logs_kb"]) or 0
check("logs size", logs <= 5 * 1024, f"{logs:.0f} KB (limit 5120)")
hooks = [num(r["fs_hook_calls"]) for r in steady if num(r["fs_hook_calls"]) is not None]
frames = [num(r["frames"]) for r in steady if num(r["frames"]) is not None]
print(f"samples={len(rows)} span_h={span:.1f} steady_from_h={WARMUP_H}")
print(f"info: frames +{frames[-1] - frames[0]:.0f}, fs_hook_calls +{hooks[-1] - hooks[0]:.0f}, private {steady[0]['private_mb']}->{steady[-1]['private_mb']} MB")
for name, ok, detail in checks:
    print(f"{'PASS' if ok else 'FAIL'} {name}: {detail}")
print("RESULT", "PASS" if all(ok for _, ok, _ in checks) else "FAIL")

#!/usr/bin/env python3
"""Compare a Windows `capture_window` PNG with a kittest snapshot.

Crops the client area out of the Windows capture (Win11 frame at 96 DPI: 8 px invisible
border left/right/bottom, 31 px title bar incl. top border) and diffs it against the
kittest PNG of the same logical size. Prints one parseable line:

  COMPARE PASS|FAIL size=WxH differing=N (P%) max_delta=D diff=<path>

Usage: compare_capture.py <windows_capture.png> <kittest.png> [--tolerance 24] [--max-pct 1.0]
       [--left 8 --top 31]  (needs Pillow + numpy)
"""
import argparse
import sys

import numpy as np
from PIL import Image


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("capture")
    ap.add_argument("snapshot")
    ap.add_argument("--left", type=int, default=8)
    ap.add_argument("--top", type=int, default=31)
    ap.add_argument("--tolerance", type=int, default=24, help="per-channel delta counted as different")
    ap.add_argument("--max-pct", type=float, default=1.0, help="FAIL above this %% of differing pixels")
    ap.add_argument("--diff", default=None, help="write a diff PNG here (default: <capture>.diff.png)")
    a = ap.parse_args()

    snap = np.asarray(Image.open(a.snapshot).convert("RGB")).astype(int)
    h, w, _ = snap.shape
    cap_img = Image.open(a.capture).convert("RGB")
    if cap_img.width < a.left + w or cap_img.height < a.top + h:
        print(f"COMPARE FAIL capture {cap_img.size} smaller than snapshot {w}x{h}+{a.left}+{a.top}")
        return 1
    cap = np.asarray(cap_img.crop((a.left, a.top, a.left + w, a.top + h))).astype(int)
    delta = np.abs(cap - snap).max(axis=2)
    bad = delta > a.tolerance
    n = int(bad.sum())
    pct = 100.0 * n / (w * h)
    out = a.diff or a.capture.rsplit(".", 1)[0] + ".diff.png"
    vis = (cap * 0.3).astype(np.uint8)
    vis[bad] = [255, 0, 255]
    Image.fromarray(vis).save(out)
    verdict = "PASS" if pct <= a.max_pct else "FAIL"
    print(f"COMPARE {verdict} size={w}x{h} differing={n} ({pct:.2f}%) max_delta={int(delta.max())} diff={out}")
    return 0 if verdict == "PASS" else 1


if __name__ == "__main__":
    sys.exit(main())

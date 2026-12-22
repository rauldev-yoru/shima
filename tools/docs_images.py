#!/usr/bin/env python3
"""Build docs/images/ from offscreen renders (run by `./dev.sh pc-docs`; needs Pillow).

Inputs, all rendered without a window or a desktop, so nothing private can be in them:
  --matrix DIR    a `shima.exe --selftest` folder: the component fixtures (the gallery)
  --showcase DIR  a `shima.exe --selftest <dir> --showcase <file>` folder: the README scenes and
                  the frames of the island's spring between them (showcase.json lists them)
  --settings DIR  shima-settings' kittest snapshots (egui renders the same pixels on Windows)

Outputs (dark theme only): palette PNGs (<= 200 KB each), `hero.png` (four island states on
a made-up wallpaper), `island.gif` (expand / tab / collapse / banner on a flat dark backdrop,
<= 1.5 MB); prints
`IMAGE <path> <bytes>` per file and `TOTAL ...`, exits 1 when a budget is exceeded.
"""
import argparse
import json
import shutil
import sys
from pathlib import Path

from PIL import Image

PNG_BUDGET = 200 * 1024
GIF_BUDGET = int(1.5 * 1024 * 1024)
TOTAL_BUDGET = int(2.5 * 1024 * 1024)
# The selftest draws every surface with an 8 DIP transparent margin; 144 DPI = 12 px.
DPI = 144

# Component gallery: fixture name -> docs file name (docs/plugins/components.md shows them).
GALLERY = [
    "component-text", "component-icon", "component-badge", "component-dot", "component-progress",
    "component-ring", "component-time", "component-row", "component-kv", "component-button",
    "component-now-playing", "component-image", "component-empty", "layout-stack-section",
]
# Showcase shots copied as they are (README features and the guide's alert pages).
SHOTS = [
    "pill-music", "pill-builds", "pill-downloads", "pill-clock", "pill-empty", "pill-alert-dot",
    "page-music", "page-builds", "page-downloads", "page-system", "page-clock",
    "page-stale", "page-needs-settings", "page-failed", "banner-warn", "banner-warn-hover",
    "banner-mute", "banner-crit", "banner-host", "confirm-scheme",
]
SETTINGS = {"consent_dialog": "settings-consent", "builtin_order": "settings-plugins"}
# The example plugin `hello` as the selftest's live cases draw it (getting-started guide).
HELLO = {"live-pill-owner": "hello-pill", "live-page-tabs": "hello-page"}


def wallpaper(w, h):
    """A made-up dark wallpaper: a diagonal blue -> violet gradient (no photo, nothing real)."""
    a, b = (18, 24, 44), (52, 30, 70)
    small = Image.new("RGB", (64, 64))
    px = small.load()
    for y in range(64):
        for x in range(64):
            t = (x + y) / 126
            px[x, y] = tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))
    return small.resize((w, h), Image.BICUBIC)


def save_png(img, path, opaque=False):
    """Palette PNG: 256 colours keep antialiased text and the alpha edge clean at this size."""
    path.parent.mkdir(parents=True, exist_ok=True)
    if opaque or img.mode == "RGB":
        q = img.convert("RGB").quantize(256, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    else:
        q = img.convert("RGBA").quantize(256, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE)
    q.save(path, optimize=True)
    return path.stat().st_size


def shot(showcase, name):
    return Image.open(showcase / f"{name}-{DPI}.png").convert("RGBA")


def hero(showcase):
    """Pill with synced lyrics, the expanded music page, an alert banner and a plugin page."""
    pill, music, banner, builds = (shot(showcase, n) for n in ("pill-music", "page-music", "banner-warn", "page-builds"))
    gap, pad = 36, 48
    col = max(music.width, builds.width)
    w = pad * 2 + col * 2 + gap
    left_h = pill.height + gap // 2 + music.height
    right_h = banner.height + gap // 2 + builds.height
    h = pad * 2 + max(left_h, right_h)
    img = wallpaper(w, h).convert("RGBA")
    x0, x1 = pad, pad + col + gap
    img.alpha_composite(pill, (x0 + (col - pill.width) // 2, pad))
    img.alpha_composite(music, (x0 + (col - music.width) // 2, pad + pill.height + gap // 2))
    img.alpha_composite(banner, (x1 + (col - banner.width) // 2, pad))
    img.alpha_composite(builds, (x1 + (col - builds.width) // 2, pad + banner.height + gap // 2))
    return img.convert("RGB")


def animation(showcase, report):
    """One GIF per animation: frames cropped to what any of them painted, on the wallpaper, one
    shared palette (no flicker between frames)."""
    out = []
    for a in report.get("animations", []):
        frames = [(Image.open(showcase / f["file"]).convert("RGBA"), f["ms"]) for f in a["frames"]]
        box = None
        for im, _ in frames:
            b = im.getchannel("A").getbbox()
            if b:
                box = b if box is None else (min(box[0], b[0]), min(box[1], b[1]), max(box[2], b[2]), max(box[3], b[3]))
        pad = 18
        w0, h0 = frames[0][0].size
        box = (max(0, box[0] - pad), 0, min(w0, box[2] + pad), min(h0, box[3] + pad))
        # A flat backdrop: a gradient bands in a 256-colour GIF.
        bg = Image.new("RGBA", (box[2] - box[0], box[3] - box[1]), (27, 29, 48, 255))
        rgb = []
        for im, ms in frames:
            f = bg.copy()
            f.alpha_composite(im.crop(box))
            f = f.convert("RGB")
            if rgb and f.tobytes() == rgb[-1][0].tobytes():
                rgb[-1] = (rgb[-1][0], rgb[-1][1] + ms)  # the spring's last sub-pixel steps
            else:
                rgb.append((f, ms))
        # Palette from a strip of every 4th frame, so all frames share it.
        sample = rgb[::4]
        strip = Image.new("RGB", (sample[0][0].width, sample[0][0].height * len(sample)))
        for i, (f, _) in enumerate(sample):
            strip.paste(f, (0, i * f.height))
        pal = strip.quantize(255, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
        q = [f.quantize(palette=pal, dither=Image.Dither.NONE) for f, _ in rgb]
        # GIF delays are 10 ms units; browsers treat < 20 ms as 100 ms.
        durations = [max(20, round(ms / 10) * 10) for _, ms in rgb]
        out.append((a["name"], q, durations))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--matrix", type=Path, required=True)
    ap.add_argument("--showcase", type=Path, required=True)
    ap.add_argument("--settings", type=Path, default=Path("crates/shima-settings/tests/snapshots"))
    ap.add_argument("--out", type=Path, default=Path("docs/images"))
    a = ap.parse_args()
    report = json.loads((a.showcase / "showcase.json").read_text(encoding="utf-8"))
    if report.get("result") != "PASS":
        print(f"showcase result {report.get('result')}: {report.get('cases_failed')}", file=sys.stderr)
        return 1
    # Start clean: the folder holds only what this run writes.
    if a.out.exists():
        shutil.rmtree(a.out)
    sizes = {}
    for name in GALLERY:
        sizes[a.out / "components" / f"{name}.png"] = save_png(Image.open(a.matrix / f"{name}-{DPI}.png"), a.out / "components" / f"{name}.png")
    for name in SHOTS:
        sizes[a.out / "island" / f"{name}.png"] = save_png(shot(a.showcase, name), a.out / "island" / f"{name}.png")
    for src, dst in HELLO.items():
        sizes[a.out / "island" / f"{dst}.png"] = save_png(Image.open(a.matrix / f"{src}-{DPI}.png"), a.out / "island" / f"{dst}.png")
    for src, dst in SETTINGS.items():
        sizes[a.out / f"{dst}.png"] = save_png(Image.open(a.settings / f"{src}.png"), a.out / f"{dst}.png", opaque=True)
    sizes[a.out / "hero.png"] = save_png(hero(a.showcase), a.out / "hero.png", opaque=True)
    ok = True
    for name, frames, durations in animation(a.showcase, report):
        path = a.out / f"{name}.gif"
        frames[0].save(path, save_all=True, append_images=frames[1:], duration=durations, loop=0, optimize=True, disposal=1)
        sizes[path] = path.stat().st_size
        ok &= sizes[path] <= GIF_BUDGET
        print(f"ANIM {path} frames={len(frames)} ms={sum(durations)} size={frames[0].size}")
    for path, n in sizes.items():
        over = path.suffix == ".png" and n > PNG_BUDGET
        ok &= not over
        print(f"IMAGE {path} {n}{' OVER' if over else ''}")
    total = sum(sizes.values())
    ok &= total <= TOTAL_BUDGET
    print(f"TOTAL images={len(sizes)} bytes={total} max_png={max(n for p, n in sizes.items() if p.suffix == '.png')} budget_ok={ok}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())

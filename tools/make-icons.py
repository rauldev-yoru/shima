#!/usr/bin/env python3
"""Draw Shima's tray / app icons (stdlib only) into crates/shima/assets/.

shima.ico        a coloured tile with the island (a dark pill) near its top edge
shima-alert.ico  the same with a red dot: a critical alert waits while the island is hidden

Each .ico holds 16, 20, 24, 32, 40, 48 and 64 px images as PNG entries (what LoadIconMetric
picks from at every scale). Shapes are signed-distance functions sampled 8x8 per pixel, so small
sizes stay crisp without a raster library. Run it again after changing a shape; the output is
deterministic.
"""
import math
import pathlib
import struct
import zlib

SIZES = (16, 20, 24, 32, 40, 48, 64)
SS = 8  # samples per pixel side
OUT = pathlib.Path(__file__).resolve().parent.parent / "crates" / "shima" / "assets"

TOP = (0x2D, 0xD4, 0xBF)  # teal
BOTTOM = (0x25, 0x63, 0xEB)  # blue
PILL = (0x0B, 0x0B, 0x0F)
DOT = (0xEF, 0x44, 0x44)
RING = (0xFF, 0xFF, 0xFF)


def rounded_box(x, y, cx, cy, hw, hh, r):
    """Signed distance to a rounded rectangle (negative inside)."""
    qx, qy = abs(x - cx) - hw + r, abs(y - cy) - hh + r
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r


def circle(x, y, cx, cy, r):
    return math.hypot(x - cx, y - cy) - r


def over(dst, src, a):
    """`src` with coverage `a` over premultiplied-free `dst` (r, g, b, alpha 0..1)."""
    r, g, b, da = dst
    out_a = a + da * (1 - a)
    if out_a <= 0:
        return (0.0, 0.0, 0.0, 0.0)
    mix = lambda s, d: (s * a + d * da * (1 - a)) / out_a
    return (mix(src[0], r), mix(src[1], g), mix(src[2], b), out_a)


def pixel(px, py, alert):
    """Average of SS x SS samples of the icon in unit coordinates (0..1)."""
    acc = [0.0, 0.0, 0.0, 0.0]
    for sy in range(SS):
        for sx in range(SS):
            x, y = px[0] + (sx + 0.5) / SS * px[1], py[0] + (sy + 0.5) / SS * py[1]
            c = (0.0, 0.0, 0.0, 0.0)
            if rounded_box(x, y, 0.5, 0.5, 0.47, 0.47, 0.22) <= 0:
                t = min(max(y, 0.0), 1.0)
                c = over(c, tuple(TOP[i] + (BOTTOM[i] - TOP[i]) * t for i in range(3)), 1.0)
            if rounded_box(x, y, 0.5, 0.34, 0.31, 0.105, 0.105) <= 0:
                c = over(c, PILL, 1.0)
            if alert:
                if circle(x, y, 0.76, 0.76, 0.235) <= 0:
                    c = over(c, RING, 1.0)
                if circle(x, y, 0.76, 0.76, 0.18) <= 0:
                    c = over(c, DOT, 1.0)
            for i in range(3):
                acc[i] += c[i] * c[3]
            acc[3] += c[3]
    n = SS * SS
    a = acc[3] / n
    if a <= 0:
        return (0, 0, 0, 0)
    return tuple(round(acc[i] / acc[3]) for i in range(3)) + (round(a * 255),)


def image(size, alert):
    """One PNG entry (8-bit RGBA, straight alpha): a third of a 32-bit DIB's bytes, and read by
    every icon API since Vista."""
    step = 1.0 / size
    raw = bytearray()
    for y in range(size):
        raw.append(0)  # PNG filter: none
        for x in range(size):
            raw += bytes(pixel((x * step, step), (y * step, step), alert))
    chunk = lambda tag, data: struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")


def ico(alert):
    images = [image(s, alert) for s in SIZES]
    out = bytearray(struct.pack("<HHH", 0, 1, len(images)))
    offset = 6 + 16 * len(images)
    for s, data in zip(SIZES, images):
        out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for data in images:
        out += data
    return bytes(out)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    for name, alert in (("shima.ico", False), ("shima-alert.ico", True)):
        path = OUT / name
        path.write_bytes(ico(alert))
        print(f"ICON {path} bytes={path.stat().st_size}")


if __name__ == "__main__":
    main()

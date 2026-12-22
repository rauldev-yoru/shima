"""Decode the `CAP|<tag>|<mode>|<dpi>|<l,t,r,b>|<base64 png>` lines of a PC island run into PNGs
with the rounded corners made transparent, so nothing of the desktop behind the island's corners
is kept. Usage: python3 tools/mask_capture.py <run log> <out dir> [copy dir] (the copy is
`<copy dir>/island-<tag>.png`). Prints one `CAPTURE <path>` per image. Needs Pillow.
"""
import base64
import io
import sys
from pathlib import Path

try:
    from PIL import Image, ImageDraw
except ImportError:
    sys.exit("mask_capture.py needs Pillow (python3 -m pip install pillow)")

# Corner radius per surface in DIPs (shima_core::layout: PAGE_R, BANNER_H / 2); the pill's is half
# its height.
RADIUS_DIP = {"page": 26.0, "banner": 24.0, "confirm": 24.0}

log, out = Path(sys.argv[1]), Path(sys.argv[2])
copy = sys.argv[3] if len(sys.argv) > 3 else None
out.mkdir(parents=True, exist_ok=True)
for line in log.read_text(errors="replace").splitlines():
    if not line.startswith("CAP|"):
        continue
    _, tag, mode, dpi, _rect, data = line.split("|", 5)
    img = Image.open(io.BytesIO(base64.b64decode(data))).convert("RGBA")
    r = img.height / 2 if mode == "pill" else RADIUS_DIP.get(mode, 0) * int(dpi) / 96
    mask = Image.new("L", img.size, 0)
    # A page's height is fractional in px (content-sized): its rect is rounded up, so the last row
    # is mostly the desktop below it. It goes too.
    bottom = img.height - (2 if mode == "page" else 1)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, img.width - 1, bottom), radius=r, fill=255)
    # Composited, not just given an alpha: a transparent pixel would still carry the desktop's colour.
    img = Image.composite(img, Image.new("RGBA", img.size, (0, 0, 0, 0)), mask)
    path = out / f"{tag}.png"
    img.save(path)
    print(f"CAPTURE {path}")
    if copy:
        dest = Path(copy).expanduser() / f"island-{tag}.png"
        dest.parent.mkdir(parents=True, exist_ok=True)
        img.save(dest)
        print(f"CAPTURE {dest}")

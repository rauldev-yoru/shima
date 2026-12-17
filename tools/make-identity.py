#!/usr/bin/env python3
"""Build Shima's sparse identity package (.msix) on Linux, without makeappx.

    tools/make-identity.py pack   [--content package/content] [--out dist/shima-identity-unsigned.msix]
    tools/make-identity.py verify <file.msix>

`pack` writes an UNSIGNED package; sign it afterwards with osslsigncode, which adds
AppxSignature.p7x. Every entry is stored (no compression, like `makeappx pack /nc`), so each
blockmap <Block> only needs its SHA-256 and no compressed Size.

`verify` re-reads any .msix (ours or one made by makeappx) and checks that each blockmap entry
matches the zip: uncompressed size, LfhSize (30 + name length + extra length) and the base64
SHA-256 of every 64 KiB block of the uncompressed data.

Format: https://learn.microsoft.com/en-us/uwp/schemas/blockmapschema/app-package-block-map
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import struct
import sys
import xml.etree.ElementTree as ET
import zipfile
import zlib
from pathlib import Path

BLOCK = 64 * 1024
BM_NS = "http://schemas.microsoft.com/appx/2010/blockmap"
SHA256 = "http://www.w3.org/2001/04/xmlenc#sha256"
FOOTER = {"AppxBlockMap.xml", "[Content_Types].xml", "AppxSignature.p7x"}
CONTENT_TYPES = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\r\n'
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
    '<Default Extension="png" ContentType="image/png"/>'
    '<Default Extension="xml" ContentType="application/vnd.ms-appx.manifest+xml"/>'
    '<Override PartName="/AppxBlockMap.xml" ContentType="application/vnd.ms-appx.blockmap+xml"/>'
    "</Types>"
)


def block_hashes(data: bytes) -> list[str]:
    chunks = [data[i : i + BLOCK] for i in range(0, len(data), BLOCK)] or [b""]
    return [base64.b64encode(hashlib.sha256(c).digest()).decode() for c in chunks]


class AppxZip:
    """Minimal zip writer with the exact layout makeappx produces (Windows' deployment reader
    rejects a plain zip with 0x87EA0003 even when the signature and blockmap are valid):
    every entry is version 4.5 with bit 3 set, the local header carries zero CRC and sizes,
    a ZIP64 data descriptor (crc + 8-byte sizes) follows the data, the central directory keeps
    sizes and offsets in a ZIP64 extra field (0xFFFFFFFF in the 32-bit fields), and the archive
    ends with ZIP64 EOCD + locator + an EOCD whose fields are all 0xFFFF/0xFFFFFFFF.
    Layout copied from a `makeappx pack /nv` output (Windows SDK 10.0.26100)."""

    VERSION = 45
    FLAGS = 0x0008
    DOS_TIME, DOS_DATE = 0, (0 << 9) | (1 << 5) | 1  # 1980-01-01 00:00

    def __init__(self, path: Path):
        self.f = open(path, "wb")
        self.entries: list[tuple[bytes, int, int, int, int, int]] = []

    def write(self, name: str, data: bytes, deflate: bool = False) -> None:
        raw_name = name.encode()
        offset = self.f.tell()
        crc = zlib.crc32(data) & 0xFFFFFFFF
        if deflate:
            co = zlib.compressobj(9, zlib.DEFLATED, -15)
            body, method = co.compress(data) + co.flush(), 8
        else:
            body, method = data, 0
        self.f.write(struct.pack("<IHHHHHIIIHH", 0x04034B50, self.VERSION, self.FLAGS, method,
                                 self.DOS_TIME, self.DOS_DATE, 0, 0, 0, len(raw_name), 0))
        self.f.write(raw_name)
        self.f.write(body)
        self.f.write(struct.pack("<IIQQ", 0x08074B50, crc, len(body), len(data)))
        self.entries.append((raw_name, method, crc, len(body), len(data), offset))

    def close(self) -> None:
        cd_start = self.f.tell()
        for raw_name, method, crc, csize, usize, offset in self.entries:
            extra = struct.pack("<HHQQQ", 0x0001, 24, usize, csize, offset)
            self.f.write(struct.pack("<IHHHHHHIIIHHHHHII", 0x02014B50, self.VERSION, self.VERSION,
                                     self.FLAGS, method, self.DOS_TIME, self.DOS_DATE, crc,
                                     0xFFFFFFFF, 0xFFFFFFFF, len(raw_name), len(extra), 0, 0, 0, 0,
                                     0xFFFFFFFF))
            self.f.write(raw_name)
            self.f.write(extra)
        cd_size = self.f.tell() - cd_start
        eocd64 = self.f.tell()
        n = len(self.entries)
        self.f.write(struct.pack("<IQHHIIQQQQ", 0x06064B50, 44, self.VERSION, self.VERSION, 0, 0,
                                 n, n, cd_size, cd_start))
        self.f.write(struct.pack("<IIQI", 0x07064B50, 0, eocd64, 1))
        self.f.write(struct.pack("<IHHHHIIH", 0x06054B50, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF,
                                 0xFFFFFFFF, 0xFFFFFFFF, 0))
        self.f.close()


def pack(content: Path, out: Path) -> None:
    files = sorted(p for p in content.rglob("*") if p.is_file())
    names = [p.relative_to(content).as_posix() for p in files]
    if "AppxManifest.xml" not in names:
        sys.exit(f"{content}/AppxManifest.xml is missing")
    # Payload first, manifest last among the payload (makeappx order), then the footer files.
    order = sorted(range(len(files)), key=lambda i: (names[i] == "AppxManifest.xml", names[i]))
    bm = ET.Element("BlockMap", {"xmlns": BM_NS, "HashMethod": SHA256})
    out.parent.mkdir(parents=True, exist_ok=True)
    z = AppxZip(out)
    for i in order:
        data, name = files[i].read_bytes(), names[i]
        f = ET.SubElement(bm, "File", {
            "Name": name.replace("/", "\\"),
            "Size": str(len(data)),
            "LfhSize": str(30 + len(name.encode())),
        })
        for h in block_hashes(data):
            ET.SubElement(f, "Block", {"Hash": h})
        z.write(name, data)
    xml = b'<?xml version="1.0" encoding="UTF-8" standalone="no"?>\r\n' + ET.tostring(bm)
    # Footer files are deflated like makeappx does: osslsigncode rewrites [Content_Types].xml
    # (adds the AppxSignature.p7x override) as deflate data, and with a STORED entry it keeps
    # the stored method flag, which leaves a corrupt entry (bad CRC). They are not in the
    # blockmap, so their compression does not matter for the block hashes.
    z.write("AppxBlockMap.xml", xml, deflate=True)
    z.write("[Content_Types].xml", CONTENT_TYPES.encode(), deflate=True)
    z.close()
    print(f"packed {len(files)} files -> {out} ({out.stat().st_size} bytes)")


def local_header_size(raw: bytes, info: zipfile.ZipInfo) -> int:
    sig, *_rest = struct.unpack_from("<IHHHHHIIIHH", raw, info.header_offset)
    assert sig == 0x04034B50, f"bad local header for {info.filename}"
    name_len, extra_len = struct.unpack_from("<HH", raw, info.header_offset + 26)
    return 30 + name_len + extra_len


def verify(path: Path) -> int:
    raw = path.read_bytes()
    errors = 0
    with zipfile.ZipFile(path) as z:
        infos = {i.filename: i for i in z.infolist()}
        bm = ET.fromstring(z.read("AppxBlockMap.xml"))
        listed = set()
        for f in bm.findall(f"{{{BM_NS}}}File"):
            name = f.get("Name", "").replace("\\", "/")
            listed.add(name)
            info = infos.get(name)
            if info is None:
                print(f"FAIL {name}: in blockmap, not in zip"); errors += 1; continue
            data = z.read(name)
            got = [b.get("Hash") for b in f.findall(f"{{{BM_NS}}}Block")]
            checks = {
                "Size": (int(f.get("Size", "-1")), len(data)),
                "LfhSize": (int(f.get("LfhSize", "-1")), local_header_size(raw, info)),
                "blocks": (got, block_hashes(data)),
            }
            bad = [k for k, (a, b) in checks.items() if a != b]
            print(("FAIL " if bad else "ok   ") + f"{name} {len(data)}B {len(got)} block(s)"
                  + (f" mismatch={bad}" if bad else ""))
            errors += bool(bad)
        extra = set(infos) - listed - FOOTER
        if extra:
            print(f"FAIL zip entries missing from blockmap: {sorted(extra)}"); errors += 1
        bad_crc = z.testzip()
        if bad_crc:
            print(f"FAIL corrupt zip entry (CRC): {bad_crc}"); errors += 1
        print("signed:", "AppxSignature.p7x" in infos)
    print("RESULT", "PASS" if not errors else "FAIL")
    return 1 if errors else 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("pack")
    p.add_argument("--content", type=Path, default=Path("package/content"))
    p.add_argument("--out", type=Path, default=Path("dist/shima-identity-unsigned.msix"))
    v = sub.add_parser("verify")
    v.add_argument("msix", type=Path)
    a = ap.parse_args()
    if a.cmd == "pack":
        pack(a.content, a.out)
        return 0
    return verify(a.msix)


if __name__ == "__main__":
    sys.exit(main())

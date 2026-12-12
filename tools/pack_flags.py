#!/usr/bin/env python3
"""Packs flag-icons' 4x3 SVGs (lipis/flag-icons, MIT) into crates/app/assets/flags-4x3.bin, the one file the app embeds.

Format: zlib (deflate) of entries `<code>
<byte length>
<svg bytes>`, code = a lowercase 2-letter ISO 3166-1 code (or
`eu`; the set's `xx`, `un` and regional flags are left out). 1.7 MB of SVG packs to about 0.5 MB.
third_party/flag-overrides replaces a code's flag (any aspect: its viewBox is centre-cropped to 4:3).
Usage: python tools/pack_flags.py <flag-icons dir>   (the unpacked release, with flags/4x3 and LICENSE)
"""
import pathlib, re, sys, zlib

root = pathlib.Path(__file__).resolve().parent.parent
src = pathlib.Path(sys.argv[1])
out = root / "crates/app/assets"


def crop_4x3(svg: bytes) -> bytes:
    """Sets the root viewBox to its centred 4:3 part, and the size to 640x480."""
    head, rest = svg.split(b">", 1)
    x, y, w, h = (float(v) for v in re.search(rb'viewBox="([^"]+)"', head).group(1).split())
    if w / h > 4 / 3:
        x, w = x + (w - h * 4 / 3) / 2, h * 4 / 3
    else:
        y, h = y + (h - w * 3 / 4) / 2, w * 3 / 4
    head = re.sub(rb'viewBox="[^"]+"', f'viewBox="{x:g} {y:g} {w:g} {h:g}"'.encode(), head)
    head = re.sub(rb' width="[^"]+"', b' width="640"', head)
    head = re.sub(rb' height="[^"]+"', b' height="480"', head)
    return head + b">" + rest


flags = {f.stem: f.read_bytes() for f in sorted((src / "flags/4x3").glob("*.svg")) if len(f.stem) == 2 and f.stem not in ("xx", "un")}
for f in (root / "third_party/flag-overrides").glob("*.svg"):
    flags[f.stem] = crop_4x3(f.read_bytes())
body = bytearray()
# only real country codes (and eu): never a placeholder or a regional flag
for code, svg in sorted(flags.items()):
    assert b"<script" not in svg.lower() and b"href=\"http" not in svg, code
    body += code.encode() + b"\n" + str(len(svg)).encode() + b"\n" + svg
(out / "flags-4x3.bin").write_bytes(zlib.compress(bytes(body), 9))
(out / "flag-icons-LICENSE.txt").write_bytes((src / "LICENSE").read_bytes())
print(len(body), "->", (out / "flags-4x3.bin").stat().st_size)

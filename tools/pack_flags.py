#!/usr/bin/env python3
"""Packs flag-icons' 4x3 SVGs (lipis/flag-icons, MIT) into crates/app/assets/flags-4x3.bin, the one file the app embeds.

Format: zlib (deflate) of entries `<code>
<byte length>
<svg bytes>`, code = a lowercase 2-letter ISO 3166-1 code (or
`eu`; the set's `xx`, `un` and regional flags are left out). 1.7 MB of SVG packs to about 0.5 MB.
Usage: python tools/pack_flags.py <flag-icons dir>   (the unpacked release, with flags/4x3 and LICENSE)
"""
import pathlib, sys, zlib

root = pathlib.Path(__file__).resolve().parent.parent
src = pathlib.Path(sys.argv[1])
out = root / "crates/app/assets"


flags = {f.stem: f.read_bytes() for f in sorted((src / "flags/4x3").glob("*.svg")) if len(f.stem) == 2 and f.stem not in ("xx", "un")}
body = bytearray()
# only real country codes (and eu): never a placeholder or a regional flag
for code, svg in sorted(flags.items()):
    assert b"<script" not in svg.lower() and b"href=\"http" not in svg, code
    body += code.encode() + b"\n" + str(len(svg)).encode() + b"\n" + svg
(out / "flags-4x3.bin").write_bytes(zlib.compress(bytes(body), 9))
(out / "flag-icons-LICENSE.txt").write_bytes((src / "LICENSE").read_bytes())
print(len(body), "->", (out / "flags-4x3.bin").stat().st_size)

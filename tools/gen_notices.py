#!/usr/bin/env python3
"""Writes crates/app/assets/notices.txt, the licence texts the About › Third-party notices page shows offline.

Reads only what is on this machine (nothing is downloaded):
  - desktop/Cargo.lock and each crate's licence files in the cargo registry (%CARGO_HOME%/registry/src),
  - engines/go/go.mod and each module's licence files in the Go module cache (GOMODCACHE or ~/go/pkg/mod),
  - the Rust toolchain's licence texts (rustup's share/doc/rust/licenses: GPL-2.0/3.0, Rust std) and the Go
    toolchain's LICENSE (GOROOT, the Go runtime linked into the engine DLL),
  - crates/app/assets/fonts/OFL.txt, crates/app/assets/flag-icons-LICENSE.txt, plus attribution notices for
    OpenStreetMap (ODbL) and the bundled geo data (CC BY-SA 4.0 / MIT).
It fails when a component's text can't be found, so a stale cache shows up instead of a silent gap.

Headings inside a body are `§- name`.
Format: an entry starts with a line `§ key<TAB>title<TAB>licence`; its body follows. A body line `§= id` stands for a
shared text (entries `§ #id`, deduplicated), `§> key` lists another entry (the Rust crates and Go modules pages).
Run from anywhere: python desktop/tools/gen_notices.py
"""
import os, re, sys, glob, tomllib
from pathlib import Path

DESKTOP = Path(__file__).resolve().parent.parent
OUT = DESKTOP / "crates/app/assets/notices.txt"
HOME = Path.home()
CARGO = Path(os.environ.get("CARGO_HOME", HOME / ".cargo"))
GOMOD = Path(os.environ.get("GOMODCACHE", HOME / "go/pkg/mod"))
RUSTDOC = Path(os.environ.get("RUSTUP_HOME", HOME / ".rustup")) / "toolchains"
GOROOT = Path(os.environ.get("GOROOT") or os.popen("go env GOROOT").read().strip())
LIC = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense|ofl)", re.I)

texts: dict[str, str] = {}  # text -> id


def ref(text: str) -> str:
    text = text.replace("\r\n", "\n").replace("\r", "\n").strip("\n")
    text = "\n".join(l.rstrip() for l in text.split("\n"))
    if any(l.startswith("§") for l in text.split("\n")):
        sys.exit("a licence line starts with §; pick another marker")
    if text not in texts:
        texts[text] = str(len(texts))
    return f"§= {texts[text]}"


def read(p: Path) -> str:
    return p.read_bytes().decode("utf-8", errors="replace")


def licence_files(d: Path) -> list[Path]:
    if not d.is_dir():
        return []
    return sorted(p for p in d.iterdir() if p.is_file() and LIC.match(p.name) and p.suffix.lower() not in (".rs", ".go", ".toml", ".json"))


def body(files: list[Path], what: str) -> list[str]:
    out = []
    for f in files:
        out += [f"§- {f.name}", ref(read(f))]
    return out or [f"({what} ships no licence file; its licence is the one named above.)"]


def need(cond, msg):
    if not cond:
        sys.exit(f"missing: {msg}")


# --- Rust crates -----------------------------------------------------------------------------------------------
lock = tomllib.loads(read(DESKTOP / "Cargo.lock"))
registries = [Path(p) for p in glob.glob(str(CARGO / "registry/src/*"))]
crates = []
for pkg in lock["package"]:
    src = pkg.get("source", "")
    if not src:
        continue  # our own workspace crates (path dependencies)
    need(src.startswith("registry+"), f"a reader for {pkg['name']}'s source {src}")
    name, ver = pkg["name"], pkg["version"]
    d = next((r / f"{name}-{ver}" for r in registries if (r / f"{name}-{ver}").is_dir()), None)
    need(d, f"crate {name} {ver} in {CARGO / 'registry/src'} (run cargo fetch once)")
    meta = tomllib.loads(read(d / "Cargo.toml")).get("package", {})
    spdx = meta.get("license", "see the files below")
    files = licence_files(d)
    crates.append((f"crate:{name}@{ver}", f"{name} {ver}", spdx, body(files, "") if files else (name, meta.get("authors", []))))
crates.sort(key=lambda c: c[1].lower())

# A crate that ships no licence file gets the standard text of each licence its SPDX expression names, taken from
# the other crates' files (MIT gets its template with the crate's authors).
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""
BSD = """Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following
disclaimer in the documentation and/or other materials provided with the distribution.
{third}
THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE."""
BSD3 = """
3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
products derived from this software without specific prior written permission.
"""
ISC = """Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby
granted, provided that the above copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF
THIS SOFTWARE."""
ZLIB = """This software is provided 'as-is', without any express or implied warranty. In no event will the authors be held
liable for any damages arising from the use of this software.

Permission is granted to anyone to use this software for any purpose, including commercial applications, and to alter
it and redistribute it freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim that you wrote the original software. If
you use this software in a product, an acknowledgment in the product documentation would be appreciated but is not
required.

2. Altered source versions must be plainly marked as such, and must not be misrepresented as being the original
software.

3. This notice may not be removed or altered from any source distribution."""
# Licences whose text names a copyright holder get a template with the crate's own authors, never another crate's.
TEMPLATES = {"MIT": MIT, "BSD-2-Clause": BSD.replace("{third}", ""), "BSD-3-Clause": BSD.replace("{third}", BSD3),
             "ISC": ISC, "Zlib": ZLIB}
MARKERS = {
    "Apache-2.0": ["Version 2.0, January 2004", "END OF TERMS AND CONDITIONS"],
    "Apache-2.0 ": ["Licensed under the Apache License, Version 2.0"],
    "MPL-2.0": ["Mozilla Public License Version 2.0"],
    "BSL-1.0": ["Boost Software License - Version 1.0"],
    "Zlib": ["This software is provided 'as-is'"],
    "ISC": ["Permission to use, copy, modify, and", "distribute this software for any purpose"],
    "ISC ": ["Permission to use, copy, modify, and distribute this software for any purpose"],
    "LGPL-3.0": ["GNU LESSER GENERAL PUBLIC LICENSE", "Version 3, 29 June 2007"],
    "LGPL-2.1": ["GNU LESSER GENERAL PUBLIC LICENSE", "Version 2.1, February 1999"],
    "AGPL-3.0": ["GNU AFFERO GENERAL PUBLIC LICENSE Version 3, 19 November 2007"],
    "MPL-2.0 ": ["Mozilla Public License, version 2.0"],
    "MIT": ["Permission is hereby granted, free of charge"],
    "BSD-3-Clause": ["Redistributions of source code must retain", "Neither the name"],
    "BSD-2-Clause": ["Redistributions of source code must retain"],
    "Unicode-3.0": ["UNICODE LICENSE V3"],
    "Unlicense": ["This is free and unencumbered software"],
    "CC0-1.0": ["CC0 1.0 Universal"],
}


def detect(found: list[str], what: str) -> str:
    """The licence ids a Go module's files read as (Go modules declare none); an unknown text fails."""
    ids = []
    for t in found:
        head = re.sub(r"\s+", " ", t[:600]).upper()
        if "GNU GENERAL PUBLIC LICENSE VERSION 3, 29 JUNE 2007" in head:
            lid = "GPL-3.0"
        elif "GNU GENERAL PUBLIC LICENSE VERSION 2, JUNE 1991" in head:
            lid = "GPL-2.0"
        elif m := re.search(r"GNU (LESSER |AFFERO )?GENERAL PUBLIC LICENSE AS PUBLISHED BY THE FREE SOFTWARE FOUNDATION, EITHER VERSION (\d)", head):
            # a notice pointing at the GPL family (sing-box style) rather than the text itself
            lid = {"LESSER ": "LGPL", "AFFERO ": "AGPL"}.get(m.group(1) or "", "GPL") + f"-{m.group(2)}.0-or-later"
        else:
            flat = re.sub(r"\s+", " ", t).lower()
            lid = next((l for l, keys in MARKERS.items() if all(k.lower() in flat for k in keys)), None)
            if lid == "BSD-2-Clause" and "neither the name" in t.lower():
                lid = "BSD-3-Clause"
        lid = lid and lid.strip()  # "X " keys are a second marker set for X
        if lid and lid not in ids:
            ids.append(lid)
    need(ids, f"a known licence in {what}'s files (add its marker)")
    return " / ".join(ids)


def standard(spdx: str, name: str, authors: list) -> list[str]:
    who = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in authors)
    holder = who or f"the {name} developers (the crate names no authors)"
    out = []
    for group in re.split(r"\s+AND\s+", spdx.replace("/", " OR ").replace("(", "").replace(")", "")):
        found = 0
        for lid in dict.fromkeys(re.findall(r"[A-Za-z0-9.\-]+", group)):
            if lid in ("OR", "WITH"):
                continue
            base = re.sub(r"-(only|or-later)$", "", lid)
            if base in TEMPLATES:
                t = f"{base} License\n\nCopyright (c) {holder}\n\n{TEMPLATES[base]}"
            else:
                m = [t for t in texts if all(k in t for k in MARKERS.get(base, ["\0"]))]
                if not m:
                    continue  # an alternative: another one in this OR group must be found
                t = min(m, key=len)
            out += [f"§- {lid} (standard text; the crate ships no licence file, holder from its Cargo.toml)", ref(t)]
            found += 1
        need(found, f"a licence text for crate {name} ({group})")
    return out


crates = [(k, title, spdx, b if isinstance(b, list) else standard(spdx, *b)) for k, title, spdx, b in crates]


def crate_dir(name: str) -> Path:
    for pkg in lock["package"]:
        if pkg["name"] == name and pkg.get("source", "").startswith("registry+"):
            return next(r / f"{name}-{pkg['version']}" for r in registries if (r / f"{name}-{pkg['version']}").is_dir())
    sys.exit(f"missing: crate {name} in Cargo.lock")


# --- Go modules ------------------------------------------------------------------------------------------------
gomod = read(DESKTOP / "engines/go/go.mod")
mods = re.findall(r"^\s*(?:require\s+)?([a-z0-9.\-]+\.[a-z]+/\S+)\s+(v\S+)", gomod, re.M)


def mod_dir(path: str, ver: str) -> Path:
    esc = re.sub(r"[A-Z]", lambda m: "!" + m.group(0).lower(), path)
    return GOMOD / f"{esc}@{ver}"


go = []
for path, ver in sorted(set(mods), key=lambda m: m[0].lower()):
    title = f"{path} {ver}"
    d = mod_dir(path, ver)
    need(d.is_dir(), f"Go module {path}@{ver} in {GOMOD} (run go mod download once)")
    files = licence_files(d)
    # a nested module (cronet-go/lib/…) carries its parent repository's licence
    while not files and "/" in path:
        path = path.rsplit("/", 1)[0]
        cands = sorted(glob.glob(str(mod_dir(path, "*"))))
        if cands:
            files = licence_files(Path(cands[-1]))
    need(files, f"a licence file for Go module {title} or its parent repository")
    go.append((f"go:{title}", title, detect([read(f) for f in files], title), body(files, "This module")))


def go_files(path: str) -> list[Path]:
    v = dict(mods)[path]
    f = licence_files(mod_dir(path, v))
    need(f, f"licence of {path}")
    return f


# --- Components (one per card, keyed by the card's name) -------------------------------------------------------
entries = [
    ("Xray-core", "MPL-2.0", body(go_files("github.com/xtls/xray-core"), "")),
    ("sing-box", "GPL-3.0-or-later", body(go_files("github.com/sagernet/sing-box"), "")),
    ("amneziawg-go", "MIT", body(go_files("github.com/amnezia-vpn/amneziawg-go"), "")),
    ("Wintun", "Prebuilt Binaries License", body(go_files("golang.zx2c4.com/wintun"), "") + ["",
        "Windows only. The Wintun driver is the prebuilt, signed one from wintun.net, used unmodified under the",
        "Prebuilt Binaries License that ships with it (https://www.wintun.net/). The text above covers the Go bindings."]),
    ("geoip.dat, geosite.dat", "CC-BY-SA-4.0 / MIT", [
        "The default routing data, unmodified as shipped in Xray-core's release (engines/geo/fetch.sh).",
        "",
        "geoip.dat: IP ranges by country, built from GeoLite2 data created by MaxMind (https://www.maxmind.com),",
        "available under the Creative Commons Attribution-ShareAlike 4.0 International licence:",
        "https://creativecommons.org/licenses/by-sa/4.0/",
        "",
        "geosite.dat: domain lists from the v2fly domain-list-community project",
        "(https://github.com/v2fly/domain-list-community), under the MIT licence.",
    ]),
    ("gpui-ce", "Apache-2.0", body(licence_files(DESKTOP / "third_party/gpui-ce/src") or licence_files(DESKTOP / "third_party/gpui-ce/src/crates/gpui"), "")),
    ("Geist, Geist Mono", "OFL-1.1", ["--- OFL.txt", ref(read(DESKTOP / "crates/app/assets/fonts/OFL.txt"))]),
    ("flag-icons 7.6.0 (lipis/flag-icons)", "MIT", ["The country flags (4x3 SVGs, packed by tools/pack_flags.py).", "",
        "--- LICENSE", ref(read(DESKTOP / "crates/app/assets/flag-icons-LICENSE.txt"))]),
    ("country-boundaries", "Apache-2.0", body(licence_files(crate_dir("country-boundaries")), "")),
    ("OpenStreetMap", "ODbL-1.0", [
        "Country boundaries on the globe: © OpenStreetMap contributors.",
        "",
        "The boundary data comes from OpenStreetMap (through the country-boundaries crate) and is available under the",
        "Open Database License 1.0 (ODbL): https://opendatacommons.org/licenses/odbl/1-0/",
        "See https://www.openstreetmap.org/copyright for how OpenStreetMap data may be used.",
    ]),
]
# Standard GPL texts and the Rust std licences come from the Rust toolchain's share/doc/rust/licenses.
lic_dirs = sorted(glob.glob(str(RUSTDOC / "stable-*" / "share/doc/rust/licenses")))
need(lic_dirs, f"the Rust toolchain's licence texts under {RUSTDOC}")
LICDIR = Path(lic_dirs[-1])
gpl3 = read(LICDIR / "GPL-3.0-or-later.txt")
entries[1] = (entries[1][0], entries[1][1], entries[1][2] + ["", "§- GPL-3.0", ref(gpl3)])
need((GOROOT / "LICENSE").is_file(), f"the Go toolchain's LICENSE (set GOROOT; looked in {GOROOT})")
entries.insert(0, ("Go runtime and standard library", "BSD-3-Clause", ["Linked into the tunnel engine library.", "", "§- LICENSE", ref(read(GOROOT / "LICENSE"))]))
entries.insert(0, ("Rust standard library", "MIT OR Apache-2.0", ["Copyright (c) The Rust Project Contributors. Linked into Foxy itself.", "",
                   "§- MIT", ref(read(LICDIR / "MIT.txt")), "§- Apache-2.0", ref(read(LICDIR / "Apache-2.0.txt"))]))

out = [f"§ Foxy\tFoxy\tGPL-3.0", "Copyright © FoxyNet contributors. Foxy is free software: you can redistribute it and/or",
       "modify it under the terms of the GNU General Public License, version 3.",
       "Source: https://github.com/foxynetapp/desktop", "", ref(gpl3)]
for key, spdx, b in entries:
    out += [f"§ {key}\t{key}\t{spdx}", *b]
out += ["§ Rust crates (Cargo.lock)\tRust crates\tMIT / Apache-2.0", *(f"§> {c[0]}" for c in crates)]
out += ["§ Go modules (go.mod)\tGo modules\tBSD / MIT / Apache / MPL / GPL", *(f"§> {g[0]}" for g in go)]
for key, title, spdx, b in crates + go:
    out += [f"§ {key}\t{title}\t{spdx}", *b]
for t, i in texts.items():
    out += [f"§ #{i}\t\t", t]
OUT.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
print(f"{OUT}: {len(crates)} crates, {len(go)} Go modules, {len(texts)} distinct texts, {OUT.stat().st_size // 1024} KB")

#!/usr/bin/env bash
# Builds Foxy-<version>-x86_64.AppImage from a release build. Nothing is installed: the first Connect of each run asks
# for root through polkit (pkexec) and starts the bundled service for that run only; it stops when the app quits.
#   make-appimage.sh [release folder (target/release)] [engine folder (engines/out)] [geo folder (engines/geo/out)] [out folder (dist)]
# Needs appimagetool on PATH, or APPIMAGETOOL set to it. APPIMAGE_RUNTIME names the type2 runtime to embed; without
# it appimagetool downloads the latest one.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
here=$(cd "$(dirname "$0")" && pwd)
from=${1:-$repo/target/release}
engines=${2:-$repo/engines/out}
geo=${3:-$repo/engines/geo/out}
out=${4:-$repo/dist}
tool=${APPIMAGETOOL:-appimagetool}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -1)
app=$(mktemp -d)/Foxy.AppDir; trap 'rm -rf "$(dirname "$app")"' EXIT
lib=$app/usr/lib/foxy
install -d "$lib/geo" "$app/usr/share/doc/foxy"
for f in foxy foxyctl foxy-service foxy-probe foxy-updater; do install -m 0755 "$from/$f" "$lib/"; done
install -m 0644 "$engines/libfoxy-engine.so" "$lib/"
[ -f "$engines/libcronet.so" ] && install -m 0644 "$engines/libcronet.so" "$lib/"
install -m 0644 "$geo/geoip.dat" "$geo/geosite.dat" "$lib/geo/"
install -m 0755 "$here/AppRun" "$app/AppRun"
install -m 0644 "$here/foxy.desktop" "$app/foxy.desktop"
install -m 0644 "$repo/crates/app/assets/logo.svg" "$app/foxy.svg"
install -m 0644 "$repo/LICENSE" "$app/usr/share/doc/foxy/LICENSE"
install -m 0644 "$repo/crates/app/assets/notices.txt" "$app/usr/share/doc/foxy/THIRD-PARTY-NOTICES"
mkdir -p "$out"
img=$out/Foxy-$version-x86_64.AppImage
ARCH=x86_64 "$tool" --no-appstream ${APPIMAGE_RUNTIME:+--runtime-file "$APPIMAGE_RUNTIME"} "$app" "$img" >/dev/null
(cd "$out" && sha256sum "$(basename "$img")" > "$(basename "$img").sha256")
echo "$img"

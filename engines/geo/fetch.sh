#!/usr/bin/env bash
# Stages Xray-core's own default geo files (geoip.dat, geosite.dat, as shipped in its release zip) in
# engines/geo/out/; packaging ships them as geo/ next to the service. The release matches the Xray-core version in
# engines/go/go.mod and the zip is pinned by SHA-256 (from the release's .dgst).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
version=v26.11.9
sha256=b651f7e1d9966ee2c1b1ee1bf8b52c72771824d3065dce96bbc8bcc19ed95f82
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
curl -sSfL -o "$tmp/xray.zip" "https://github.com/XTLS/Xray-core/releases/download/$version/Xray-linux-64.zip"
echo "$sha256  $tmp/xray.zip" | sha256sum -c --quiet - || { echo "Xray-linux-64.zip: SHA-256 mismatch" >&2; exit 1; }
mkdir -p "$here/out"
if command -v unzip >/dev/null; then
  unzip -q -o -j "$tmp/xray.zip" geoip.dat geosite.dat -d "$here/out"
else
  # Git Bash on Windows has no unzip; 7-Zip is there instead
  7z e -y -o"$here/out" "$tmp/xray.zip" geoip.dat geosite.dat >/dev/null
fi
echo "staged Xray $version geo files in $here/out"

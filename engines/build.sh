#!/usr/bin/env bash
# Builds the engine library into engines/out: foxy-engine.dll (Windows) or libfoxy-engine.so (Linux), with Xray-core,
# sing-box and amneziawg-go in one Go runtime, plus cronet's library for NaiveProxy (loaded at run time) and, on Windows,
# wintun.dll for Xray's TUN.
# Needs Go (GOTOOLCHAIN pins the version) and a C compiler for cgo: gcc on Linux, MinGW-w64 gcc on Windows (run from
# Git Bash or MSYS2 with gcc on PATH, or set CC).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-"$here/out"}
mkdir -p "$out"
export GOTOOLCHAIN=go1.27.4 CGO_ENABLED=1
go=${GO:-go}
tags=with_quic,with_gvisor,with_utls,with_wireguard,with_openvpn,with_openconnect,with_tailscale,with_naive_outbound,with_purego
case "$("$go" env GOOS)" in
  windows) lib=foxy-engine.dll; cronet=github.com/sagernet/cronet-go/lib/windows_amd64; cronet_file=libcronet.dll ;;
  linux) lib=libfoxy-engine.so; cronet=github.com/sagernet/cronet-go/lib/linux_amd64; cronet_file=libcronet.so ;;
  *) echo "unsupported GOOS" >&2; exit 1 ;;
esac
(cd "$here/go" && "$go" build -trimpath -ldflags '-s -w -buildid=' -buildmode=c-shared -tags "$tags" -o "$out/$lib" .)
rm -f "$out/${lib%.*}.h"
# nothing imports the library's module under purego, so a fresh module cache doesn't have it yet
(cd "$here/go" && "$go" mod download "$cronet")
dir=$(cd "$here/go" && "$go" list -m -f '{{.Dir}}' "$cronet")
# the module cache is read-only: a read-only copy would follow into the packages
cp -f "$dir/$cronet_file" "$out/" && chmod u+w "$out/$cronet_file"
# Xray's TUN loads wintun.dll from a file; sing-box and AWG use sing-tun's embedded copy. Same file (signed Wintun 0.14.1,
# checked by go.sum), so both copies in the process are one version.
if [ "$lib" = foxy-engine.dll ]; then
  stun=$(cd "$here/go" && "$go" list -m -f '{{.Dir}}' github.com/sagernet/sing-tun)
  cp -f "$stun/internal/wintun/amd64/wintun.dll" "$out/" && chmod u+w "$out/wintun.dll"
fi
ls -l "$out"

#!/usr/bin/env bash
# Builds foxy_<version>_amd64.deb from a release build: the four programs and the engine library in /usr/lib/foxy,
# foxy and foxyctl on the PATH, the systemd unit (enabled and started on install), the desktop entry (which also
# opens usub:// links) and the icon.
#   make-deb.sh [release folder (target/release)] [engine folder (engines/out)] [geo folder (engines/geo/out)] [out folder (dist)]
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
from=${1:-$repo/target/release}
engines=${2:-$repo/engines/out}
geo=${3:-$repo/engines/geo/out}
out=${4:-$repo/dist}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -1)
stage=$(mktemp -d); trap 'rm -rf "$stage"' EXIT
chmod 0755 "$stage"
lib=$stage/usr/lib/foxy
install -d "$lib/geo" "$stage/usr/bin" "$stage/usr/lib/systemd/system" "$stage/usr/share/applications" \
  "$stage/usr/share/icons/hicolor/scalable/apps" "$stage/usr/share/doc/foxy" "$stage/DEBIAN"
for f in foxy foxyctl foxy-service foxy-probe; do install -m 0755 "$from/$f" "$lib/"; done
install -m 0644 "$engines/libfoxy-engine.so" "$lib/"
[ -f "$engines/libcronet.so" ] && install -m 0644 "$engines/libcronet.so" "$lib/"
install -m 0644 "$geo/geoip.dat" "$geo/geosite.dat" "$lib/geo/"
ln -s ../lib/foxy/foxy "$stage/usr/bin/foxy"
ln -s ../lib/foxy/foxyctl "$stage/usr/bin/foxyctl"
here=$(dirname "$0")
install -m 0644 "$here/foxy-service.service" "$stage/usr/lib/systemd/system/"
install -m 0644 "$here/foxy.desktop" "$stage/usr/share/applications/"
install -m 0644 "$repo/crates/app/assets/logo.svg" "$stage/usr/share/icons/hicolor/scalable/apps/foxy.svg"
install -m 0644 "$repo/LICENSE" "$stage/usr/share/doc/foxy/copyright"
install -m 0644 "$repo/crates/app/assets/notices.txt" "$stage/usr/share/doc/foxy/THIRD-PARTY-NOTICES"
cat > "$stage/DEBIAN/control" <<CTRL
Package: foxy
Version: $version
Architecture: amd64
Maintainer: Foxynet.net <foxynetbot@gmail.com>
Depends: libc6, libgcc-s1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-xcb1, libxcb1, libfontconfig1, libfreetype6, libvulkan1, libdbus-1-3, libgbm1, libgtk-3-0, libayatana-appindicator3-1, nftables, iproute2, iputils-ping
Recommends: systemd-resolved, policykit-1, strongswan-swanctl, charon-systemd, libcharon-extra-plugins, libcharon-extauth-plugins, go-l2tp, xl2tpd, ppp, pptp-linux
Section: net
Priority: optional
Homepage: https://github.com/foxynetapp/desktop
Description: VPN client for V2Ray, Xray, sing-box, WireGuard, AmneziaWG, IKEv2, L2TP, SSTP and PPTP servers
 Foxy connects to servers and subscriptions (USUB) through a privileged service and a tunnel device, with a kill
 switch, system proxy and local proxy modes. IKEv2 and L2TP use the system's strongSwan (L2TP
 also go-l2tp's kl2tpd, or xl2tpd), PPTP uses pppd with pptp-linux; they are recommended, not required.
CTRL
cat > "$stage/DEBIAN/postinst" <<'SH'
#!/bin/sh
set -e
# restart, not just start: an upgrade must not leave the old service running
if [ -d /run/systemd/system ]; then systemctl daemon-reload; systemctl enable foxy-service.service; systemctl restart foxy-service.service; fi
command -v update-desktop-database >/dev/null && update-desktop-database -q /usr/share/applications || true
SH
cat > "$stage/DEBIAN/prerm" <<'SH'
#!/bin/sh
set -e
if [ -d /run/systemd/system ]; then systemctl disable --now foxy-service.service || true; fi
SH
cat > "$stage/DEBIAN/postrm" <<'SH'
#!/bin/sh
set -e
# the kill switch's table, in case the service didn't get to remove it
command -v nft >/dev/null && nft delete table inet foxy 2>/dev/null || true
if [ "$1" = purge ]; then rm -rf /var/lib/foxy /var/log/foxy; fi
SH
chmod 0755 "$stage/DEBIAN/postinst" "$stage/DEBIAN/prerm" "$stage/DEBIAN/postrm"
mkdir -p "$out"
deb=$out/foxy_${version}_amd64.deb
dpkg-deb --root-owner-group --build "$stage" "$deb" >/dev/null
(cd "$out" && sha256sum "$(basename "$deb")" > "$(basename "$deb").sha256")
echo "$deb"

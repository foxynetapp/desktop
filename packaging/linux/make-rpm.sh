#!/usr/bin/env bash
# Builds foxy-<version>-1.x86_64.rpm (Fedora) from a release build, with the .deb's layout: /usr/lib/foxy, foxy and
# foxyctl on the PATH, the systemd unit (enabled and started on install), the desktop entry and the icon. Library
# requirements come from rpmbuild's ELF scan; the IKEv2/L2TP/PPTP helpers are weak dependencies.
#   make-rpm.sh [release folder (target/release)] [engine folder (engines/out)] [geo folder (engines/geo/out)] [out folder (dist)]
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
from=${1:-$repo/target/release}
engines=${2:-$repo/engines/out}
geo=${3:-$repo/engines/geo/out}
out=${4:-$repo/dist}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -1)
here=$(cd "$(dirname "$0")" && pwd)
top=$(mktemp -d); trap 'rm -rf "$top"' EXIT
src=$top/src
mkdir -p "$src/geo" "$top/SPECS" "$top/RPMS"
for f in foxy foxyctl foxy-service foxy-probe; do install -m 0755 "$from/$f" "$src/"; done
install -m 0644 "$engines/libfoxy-engine.so" "$src/"
[ -f "$engines/libcronet.so" ] && install -m 0644 "$engines/libcronet.so" "$src/"
install -m 0644 "$geo/geoip.dat" "$geo/geosite.dat" "$src/geo/"
cp "$here/foxy-service.service" "$here/foxy.desktop" "$repo/crates/app/assets/logo.svg" "$repo/LICENSE" "$repo/crates/app/assets/notices.txt" "$src/"
cat > "$top/SPECS/foxy.spec" <<SPEC
%global debug_package %{nil}
%global __brp_strip %{nil}
%global _build_id_links none
Name: foxy
Version: $version
Release: 1
Summary: VPN client for V2Ray, Xray, sing-box, WireGuard, AmneziaWG, IKEv2, L2TP, SSTP and PPTP servers
License: GPL-3.0-or-later
URL: https://github.com/foxynetapp/desktop
ExclusiveArch: x86_64
# loaded at run time, so the ELF scan misses them
Requires: nftables, iproute, iputils, polkit, libxkbcommon, libxkbcommon-x11, vulkan-loader, libayatana-appindicator-gtk3
Requires(post): policycoreutils-python-utils
Requires(postun): policycoreutils-python-utils
Recommends: systemd-resolved, strongswan, go-l2tp, xl2tpd, ppp, pptp
# the engine libraries are private to /usr/lib/foxy
%global __provides_exclude_from ^/usr/lib/foxy/.*\$
%global __requires_exclude ^(libfoxy-engine|libcronet)\\\\.so.*\$

%description
Foxy connects to servers and subscriptions (USUB) through a privileged service and a tunnel device, with a kill
switch, system proxy and local proxy modes. IKEv2 and L2TP use the system's strongSwan (L2TP also go-l2tp's kl2tpd, or xl2tpd), PPTP
uses pppd with pptp; they are recommended, not required.

%install
s=$src
install -d %{buildroot}/usr/lib/foxy/geo %{buildroot}/usr/bin %{buildroot}/usr/lib/systemd/system \\
  %{buildroot}/usr/share/applications %{buildroot}/usr/share/icons/hicolor/scalable/apps %{buildroot}/usr/share/doc/foxy
for f in foxy foxyctl foxy-service foxy-probe; do install -m 0755 \$s/\$f %{buildroot}/usr/lib/foxy/; done
install -m 0755 \$s/*.so %{buildroot}/usr/lib/foxy/
install -m 0644 \$s/geo/*.dat %{buildroot}/usr/lib/foxy/geo/
ln -s ../lib/foxy/foxy %{buildroot}/usr/bin/foxy
ln -s ../lib/foxy/foxyctl %{buildroot}/usr/bin/foxyctl
install -m 0644 \$s/foxy-service.service %{buildroot}/usr/lib/systemd/system/
install -m 0644 \$s/foxy.desktop %{buildroot}/usr/share/applications/
install -m 0644 \$s/logo.svg %{buildroot}/usr/share/icons/hicolor/scalable/apps/foxy.svg
install -m 0644 \$s/LICENSE \$s/notices.txt %{buildroot}/usr/share/doc/foxy/

%post
# /usr/lib is lib_t, and systemd would run the service as init_t, which may not open /dev/net/tun: label the
# programs bin_t so it runs as unconfined_service_t, like any packaged daemon without its own policy
if command -v selinuxenabled >/dev/null && selinuxenabled; then
  semanage fcontext -a -t bin_t '/usr/lib/foxy/foxy(ctl|-service|-probe)?' 2>/dev/null || :
  restorecon -F /usr/lib/foxy/foxy /usr/lib/foxy/foxyctl /usr/lib/foxy/foxy-service /usr/lib/foxy/foxy-probe || :
fi
# restart, not just start: an upgrade or reinstall must not leave the old service running
if [ -d /run/systemd/system ]; then systemctl daemon-reload; systemctl enable foxy-service.service || true; systemctl restart foxy-service.service || true; fi

%preun
if [ \$1 -eq 0 ] && [ -d /run/systemd/system ]; then systemctl disable --now foxy-service.service || true; fi

%postun
if [ \$1 -eq 0 ]; then
  command -v selinuxenabled >/dev/null && selinuxenabled && { semanage fcontext -d '/usr/lib/foxy/foxy(ctl|-service|-probe)?' 2>/dev/null || :; }
  command -v nft >/dev/null && nft delete table inet foxy 2>/dev/null || true
  rm -rf /var/lib/foxy /var/log/foxy
fi

%files
/usr/lib/foxy
/usr/bin/foxy
/usr/bin/foxyctl
/usr/lib/systemd/system/foxy-service.service
/usr/share/applications/foxy.desktop
/usr/share/icons/hicolor/scalable/apps/foxy.svg
%doc /usr/share/doc/foxy
SPEC
rpmbuild --quiet -bb --define "_topdir $top" "$top/SPECS/foxy.spec"
mkdir -p "$out"
rpm=$(find "$top/RPMS" -name '*.rpm' | head -1)
cp "$rpm" "$out/"
(cd "$out" && sha256sum "$(basename "$rpm")" > "$(basename "$rpm").sha256")
echo "$out/$(basename "$rpm")"

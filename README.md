# Foxy for Windows and Linux

Foxy is a VPN client for the servers and subscriptions you already have. It runs 24 protocols on one tunnel engine
and imports USUB subscriptions ([the format](https://github.com/foxynetapp/usub)), share links, `.conf` / `.ovpn`
files and QR codes. It has a kill switch, split routing by rule set, and three traffic modes: a TUN device, the system
proxy, or a local SOCKS/HTTP proxy.

This is the desktop app: one Rust code base with a GPUI interface that builds for Windows (x64) and Linux (x86_64).
It does the same things as the Android app, and the protocol logic, subscription handling, routing and settings
live in the shared core library.

## Protocols

| Kind | Protocols | Engine |
|---|---|---|
| Proxy | VLESS, VMess, Trojan, Shadowsocks, Hysteria2, Hysteria, TUIC, AnyTLS, Snell, NaiveProxy, SOCKS5, HTTP(S), SSH, MASQUE | sing-box, or Xray where only Xray supports the transport |
| VPN | WireGuard, OpenVPN, OpenConnect, Tailscale, Tailcat | sing-box |
| VPN | AmneziaWG | amneziawg-go |
| System VPN | IKEv2, L2TP/IPsec, SSTP, PPTP | Windows: the OS's own (RAS). Linux: SSTP in userspace; IKEv2 and L2TP through the system's strongSwan (L2TP also go-l2tp's kl2tpd, or xl2tpd), PPTP through pppd and pptp-linux |

Core picks the engine for each server.

## What's in it

- One 400×800 panel: connect, the server list in a sheet, the live speed and data use, and a globe of where you exit.
- Subscriptions: USUB status pills, load gauges, account limits and expiry, login subscriptions, provider routing,
  and geo files delivered by the provider.
- Server editor for every protocol, with typed fields (never raw JSON), chained proxies and per-server overrides.
- Latency tests (TCP, real delay), a speed test, and "Fetch through" checks before you connect.
- Kill switch: WFP on Windows, nftables on Linux.
- Share as a link, QR code or file. Receive from a phone on the same network. Scan a QR code from the screen or a
  camera.
- `foxyctl`: the same commands from a terminal.
- Dark and light themes, English and Persian (right to left), keyboard first, screen reader labels.
- No telemetry. The only network requests are the ones you trigger (connect, refresh, tests) and the public IP check on the main screen
  (`cloudflare.com/cdn-cgi/trace`).

## Install

Releases are on the [releases page](https://github.com/foxynetapp/desktop/releases):

- **Windows:** the setup program (`foxy-setup-<version>-win-x64.exe`), which installs Foxy and its Windows service
  for all users; or the portable zip: unpack it anywhere and run `foxy.exe`. The portable version's first Connect of
  each run asks for administrator permission.
- **Linux:** a `.deb` (Debian, Ubuntu) or `.rpm` (Fedora), which install the `foxy-service` systemd unit; the AUR
  package `foxy-bin` (Arch; `systemctl enable --now foxy-service` after installing); or an AppImage, which asks for root through
  polkit on the first Connect of each run. IKEv2, L2TP and PPTP need the system packages for them (strongSwan
  with swanctl and its EAP plugins, go-l2tp or xl2tpd, ppp, pptp-linux); the `.deb` recommends them, and a connect that's missing one names the
  package to install. L2TP/IPsec also needs a strongSwan built with IKEv1, which some distributions leave out.
  The Linux builds need glibc 2.39 or newer (Ubuntu 24.04, Debian 13, Fedora 40 or later).

Settings › Check for updates looks for a newer release when you press it. It installs only files signed for that
release, and updates the setup program, portable and AppImage versions in place; package installs update through
their package manager.

To build it yourself, see [docs/building.md](docs/building.md).

## Documentation

- [docs/design.md](docs/design.md): how the interface is meant to look and behave.
- [docs/architecture.md](docs/architecture.md): the processes, how they talk, and what each OS layer does.
- [docs/building.md](docs/building.md): toolchains, the engine library, packaging, tests and CI.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to send a change.

## Licence

GPL-3.0-or-later ([LICENSE](LICENSE)). Third-party licences are listed in the app under Settings › About › Third-party
notices, and in [crates/app/assets/notices.txt](crates/app/assets/notices.txt).

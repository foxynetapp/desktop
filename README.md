# Foxy: one VPN app for Windows and Linux

![Foxy on the desktop, connected to a server in Frankfurt, next to the server list](docs/images/desktop-hero.png)

Foxy is a free, open-source VPN client for the servers and subscriptions you already have. Paste a link from your
provider, check the preview and connect. It speaks 24 protocols, so WireGuard, OpenVPN, VLESS and Hysteria2 servers all
live in one small window.

**[Download for Windows or Linux](https://github.com/foxynetapp/desktop/releases/latest)** · Windows x64, or Linux
x86_64 as `.deb`, `.rpm`, AUR package or AppImage · [Which file do I need?](#install)

> Foxy is an app, not a VPN service. It doesn't include or sell servers: you bring a server or a subscription from
> any provider, or your own.

## Add a server in seconds

![Three steps: choose how to add, check the preview, connect](docs/images/desktop-add.png)

Paste a link, scan a QR code from your screen or camera, open a `.conf` or `.ovpn` file, sign in to a provider, or
receive a server from your phone on the same network. Foxy shows what it found before it saves anything.

## You decide what goes through the VPN

![Settings, routing rules and the server editor](docs/images/desktop-control.png)

- **Kill switch:** blocks all traffic if the VPN drops (WFP on Windows, nftables on Linux).
- **Split routing:** send domains, IP ranges, apps or whole rule sets through the proxy, directly, or block them.
- **Three traffic modes:** the whole device (TUN), the system proxy, or a local SOCKS/HTTP proxy.
- **Latency and speed tests:** find the fastest server before you connect.
- **Chained proxies and per-server settings,** all in native forms. You never edit raw JSON.
- **Keyboard first:** a command palette, shortcuts you can change, and `foxyctl` for the terminal.
- **English and Persian,** dark and light themes, screen-reader labels.
- **No telemetry.** [What Foxy requests from the network](#privacy) is a short list.

## 24 protocols

![All 24 protocols next to Foxy's protocol picker](docs/images/desktop-protocols.png)

| Kind | Protocols | Engine |
|---|---|---|
| Proxy | VLESS, VMess, Trojan, Shadowsocks, Hysteria2, Hysteria, TUIC, AnyTLS, Snell, NaiveProxy, SOCKS5, HTTP(S), SSH, MASQUE | sing-box, or Xray where only Xray supports the transport |
| VPN | WireGuard, OpenVPN, OpenConnect, Tailscale, Tailcat | sing-box |
| VPN | AmneziaWG | amneziawg-go |
| System VPN | IKEv2, L2TP/IPsec, SSTP, PPTP | Windows: the OS's own (RAS). Linux: SSTP in userspace; IKEv2 and L2TP through the system's strongSwan (L2TP also go-l2tp's kl2tpd, or xl2tpd), PPTP through pppd and pptp-linux |

Core picks the engine for each server.

## Questions

**Is Foxy free?** Yes. The app is free and open source. Your VPN provider may charge for its servers.

**Does Foxy come with servers?** No. You add your own server or a subscription from any provider.

**Do I need administrator rights?** The Windows installer sets up a service once. The portable version asks for
permission on the first Connect of each run.

**Is there a phone version?** Yes, for [Android](https://github.com/foxynetapp/android).

## Privacy

No telemetry. The only network requests are the ones you trigger (connect, refresh, tests) and the public IP check on
the main screen (`cloudflare.com/cdn-cgi/trace`).

## Install

Releases are on the [releases page](https://github.com/foxynetapp/desktop/releases):

- **Windows:** the Windows installer (`foxy-setup-<version>-win-x64.exe`), which installs Foxy and its Windows service
  for all users; or the Windows portable zip: unpack it anywhere and run `foxy.exe`. The portable version's first Connect of
  each run asks for administrator permission.
- **Linux:** a `.deb` (Debian, Ubuntu), an `.rpm` (Fedora) and the AUR
  package `foxy-bin` (Arch), which install and start the `foxy-service` systemd unit; or an AppImage, which asks for root through
  polkit on the first Connect of each run. IKEv2, L2TP and PPTP need the system packages for them (strongSwan
  with swanctl and its EAP plugins, go-l2tp or xl2tpd, ppp, pptp-linux); the `.deb` recommends them, and a connect that's missing one names the
  package to install. L2TP/IPsec also needs a strongSwan built with IKEv1, which some distributions leave out.
  The Linux builds need glibc 2.39 or newer (Ubuntu 24.04, Debian 13, Fedora 40 or later).

Settings › Check for updates looks for a newer release when you press it. It installs only files signed for that
release, and updates the setup program, portable and AppImage versions in place; package installs update through
their package manager.

To build it yourself, see [docs/building.md](docs/building.md).

## For developers

One Rust code base with a GPUI interface builds both the Windows and the Linux app. The protocol logic, subscription
handling, routing and settings live in [foxy-core](https://github.com/foxynetapp/core), shared with the Android app.

### Documentation

- [docs/design.md](docs/design.md): how the interface is meant to look and behave.
- [docs/architecture.md](docs/architecture.md): the processes, how they talk, and what each OS layer does.
- [docs/building.md](docs/building.md): toolchains, the engine library, packaging, tests and CI.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to send a change.

## Licence

GPL-3.0-or-later ([LICENSE](LICENSE)). Third-party licences are listed in the app under Settings › About › Third-party
notices, and in [crates/app/assets/notices.txt](crates/app/assets/notices.txt).

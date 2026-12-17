# Architecture

## Processes

| Program | Runs as | Does |
|---|---|---|
| `foxy` (crates/app) | the user | The window, tray and `foxyctl` endpoint. Owns the core library: servers, subscriptions, settings, routing, and the session state machine's decisions. Never touches the network configuration. |
| `foxy-service` (crates/service) | SYSTEM (Windows service) / root (systemd) | Receives a typed connect plan, generates the engine configs with core, runs the engines in-process, and applies routes, DNS, the TUN device and the kill switch. |
| `foxy-probe` (crates/probe) | the user | Latency tests and "Fetch through" for servers that aren't connected: a short-lived engine per batch, so a crash or hang takes nothing else with it. |
| `foxy-updater` (crates/updater) | the user | Started by Settings › Check for updates: downloads a release file, checks it against the release's signed `SHA256SUMS`, and puts it in place once the app has quit (the setup program elevates through UAC). |
| `foxyctl` (crates/ctl) | the user | The command line. It talks only to the running app (starting it in the tray when needed), so the window always shows what it did. |

The engines (Xray-core, sing-box, amneziawg-go and the userspace SSTP client) are one Go library, `foxy-engine.dll` /
`libfoxy-engine.so`, loaded with `libloading` by the service and the probe (crates/engine).

The core library is a separate repository, built from `../core`. It holds the protocol modules (parsing, sharing,
editor schemas), USUB, routing, settings, the plan generator and the session driver. The desktop crates are its
platform layer.

## IPC

- **App ↔ service** (crates/ipc): a named pipe, `\\.\pipe\foxy-service`, on Windows; a Unix socket,
  `/run/foxy-service.sock`, on Linux. Each frame is a u32 length followed by a postcard body, at most 256 KiB, and
  each side's first frame is `Hello` with `PROTOCOL_VERSION`. Every request gets exactly one answer. Only typed data
  crosses, never config text, paths or commands. Postcard isn't self-describing, so any change to a type bumps the
  version.
- **The service checks its caller.** Plans carry secrets, so the service serves only its own app: on Windows, the
  executable path of the pipe client's process; on Linux, `SO_PEERCRED`'s pid, whose `/proc/<pid>/exe` must be
  `<service folder>/foxy`. The app checks the server in turn: on Windows the pipe's server runs in session 0; on Linux
  it runs as root.
- **foxyctl → app** (`foxy_ipc::ctl`): a per-user pipe, or a 0600 socket in `$XDG_RUNTIME_DIR`, named from a hash of
  the app's path. foxyctl talks only to a server whose executable is the `foxy` next to it.
- **App → probe**: frames on stdin and stdout. Stdout carries only frames: the engines log to stderr (Xray's console
  log included), which the app adds to its log.

## A connect

1. The app asks core for a plan for the chosen server: the server's data, resolved settings and the routing.
2. The service validates the plan. It stores the geo assets the plan needs, which the app sends as hash-checked
   chunks, and lets core's session driver run. Core decides the steps (resolve the server, start, check, fail over);
   the service carries them out.
3. Core picks the engine for each server. sing-box runs most protocols, behind a TUN with `auto_route` in TUN mode or
   as a local proxy. Xray runs the transports only Xray has, behind sing-box's TUN. AmneziaWG runs on its own TUN
   device. The system VPN types run on RAS (Windows) or the userspace PPP device (Linux).
4. The service reports status about once a second: state, tunnel interface, byte counters, and the local proxy and
   LAN ports. The app shows them, and sets or restores the system proxy itself, because that is a per-user setting.

## The OS layer

`crates/service/src` holds the shared session, plan and runner code. The OS-facing modules have one file per OS,
picked with `#[cfg_attr(not(windows), path = "linux/…")]`:

| Module | Windows | Linux |
|---|---|---|
| `pipe` | named pipe with a DACL, caller checked by image path | Unix socket, caller checked by `SO_PEERCRED` and `/proc` |
| `net` | IP Helper: the physical interface, interface changes | `/proc/net/route`, `/sys/class/net`, `ip monitor` |
| `routes` | IP Helper routes, DNS per interface | `ip route`; DNS through `resolvectl` (systemd-resolved) |
| `awg` | amneziawg-go on Wintun | amneziawg-go on `/dev/net/tun` |
| `sysvpn` | RAS phonebook entries (IKEv2, L2TP, SSTP, PPTP) | SSTP over TLS + PPP in userspace; IKEv2 on the system's charon through `swanctl`, bound to an XFRM interface; L2TP's IPsec the same way, in transport mode; L2TP through go-l2tp's kl2tpd (kernel L2TP) when installed, else xl2tpd, and pppd; PPTP through pppd and pptp-linux |
| `killswitch` | WFP filters (persistent; dynamic session for portable and the Store package) | one nftables table, `inet foxy` |
| `portable` | UAC-started service, hash-checked DLL copies | pkexec-started service from the AppImage |

The app's OS parts (crates/app/src/infrastructure) are `os.rs` (theme, LAN address, start on login),
`system_proxy.rs` (registry + WinINet; GNOME gsettings and KDE kwriteconfig), `instance.rs` (single instance), `tray.rs`
(tray-icon: core's tray menu with flag icons, a status dot on the icon; GTK on Linux), `scan.rs` (screen capture; Media Foundation or V4L2 cameras) and `service_client.rs`.

## Install and portable

- **Installed:** on Windows by the setup program; on Linux by the `.deb`, `.rpm` or AUR package. The service is
  registered with the OS (`FoxyService` / `foxy-service.service`) and serves every local user's app. Assets go to `%ProgramData%\Foxy\assets` or `/var/lib/foxy/assets`, and logs to
  `<install folder>\logs` or `/var/log/foxy`. Both are writable only by the service. The service grants the app's
  user read access to the logs (an ACL, or `setfacl` on Linux).
- **Portable:** the Windows zip (a `portable` file next to `foxy.exe`) or the Linux AppImage. The first Connect
  starts the bundled service elevated for this run only. It serves only the app process that started it, and it
  stops when that process exits. On Windows its data stays in `data` next to the exe, and the service loads only
  engine DLLs whose SHA-256 is built into it.

## Kill switch

While on, only these leave the machine: loopback, private and link-local networks, DHCP, the service and its
engines, and traffic through the tunnel interface. Windows uses WFP filters that outlive a service crash and an
update (the service started next reports them, and the app reconnects through them or lifts them). Linux uses
an nftables `output` chain in its own table, so turning it off is one delete.

Limitation: nftables can't match a program by path, so on Linux the service's exception is "processes running as
root". That covers charon, kl2tpd or xl2tpd, and pppd. Kernel IPsec keeps the sending program's uid, so the Linux table also
lets through traffic on an IPsec policy route, ESP, and NAT-T (UDP 4500).

## Limitations

- Linux IKEv2, L2TP and PPTP depend on optional system packages. A connect that needs a missing one fails and names
  the package. strongSwan 6.1 and later build IKEv1 only when the distribution enables it; without it, L2TP/IPsec
  fails with that reason. IKEv2 logins with a username need charon's eap-identity and eap-mschapv2 plugins
  (Debian and Ubuntu ship them in libcharon-extra-plugins and libcharon-extauth-plugins); without them the connect
  says so.
- Linux IKEv2 and L2TP load Foxy's connection into the system's charon with `swanctl --load-all`, which replaces
  the connections charon had loaded while Foxy is connected. Disconnecting loads the system's `/etc/swanctl`
  config again. Foxy's own config (`foxy.conf`, root-only) and its copies of the system CAs (`x509ca/foxy-*`) sit
  in the system's swanctl folder (`/etc/swanctl`, or `/etc/strongswan/swanctl` on Fedora) because Ubuntu's AppArmor
  profile lets swanctl read nothing else; they're removed on disconnect.
- Linux IKEv2 binds its SAs to an XFRM interface (`foxy-ppp`, `if_id`), which needs the kernel's `xfrm_interface`
  module. The server's DNS comes through charon's resolve plugin; the plan's DNS servers are applied on top when no
  TUN is in front.
- Linux tunnel DNS needs systemd-resolved running (Arch doesn't enable it by default); without it, DNS is left to
  the system. A TUN in front still answers port 53 itself.
- Linux tray icons need a desktop that shows StatusNotifier items (GNOME needs the AppIndicator extension).
  Without one, starting `foxy` again shows the window. StatusNotifier sends no clicks and shows no tooltip, so
  Show/Hide is in the tray menu.

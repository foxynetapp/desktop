# Building

## Layout

```
core/       the core library (a separate repository), next to this one
desktop/    this repository
  crates/app       foxy: the window (GPUI)
  crates/service   foxy-service: the privileged runner (OS layers in src/ and src/linux/)
  crates/probe     foxy-probe: latency tests
  crates/ctl       foxyctl: the command line
  crates/ipc       the app/service/foxyctl messages
  crates/updater   foxy-updater: Settings › Check for updates downloads, verifies and installs through it
  crates/engine    loads the Go engine library
  engines/go       the engine library: Xray-core, sing-box, amneziawg-go, SSTP/PPP
  engines/geo      fetch.sh: Xray-core's default geoip.dat / geosite.dat
  packaging        Windows (PowerShell) and Linux (deb, rpm, Arch PKGBUILD, AppImage, systemd) packaging
  tests/e2e        foxy-e2e: real connects through the service's own code
  third_party      vendored code we patch (see below)
  tools            gen_notices.py, pack_flags.py
```

Cargo finds core at `../core/crates/core`. Clone the core repository next to this one, at the tag that
`CORE_REF` names in `.github/workflows/release.yml`.

## Toolchains

- Rust stable (edition 2024).
- Go: the version `engines/go/go.mod` asks for. `engines/build.sh` pins it with `GOTOOLCHAIN`, so any recent Go
  fetches it.
- A C compiler for cgo: gcc on Linux, MinGW-w64 gcc on Windows (run `engines/build.sh` from Git Bash or MSYS2).
- Windows: the MSVC build tools (for the Rust side).
- Linux (Debian/Ubuntu names): `pkg-config clang cmake libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev
  libx11-dev libx11-xcb-dev libxcb1-dev libxcb-randr0-dev libxcb-xkb-dev libfontconfig-dev libfreetype-dev
  libvulkan-dev libssl-dev libdbus-1-dev libasound2-dev libgtk-3-dev libxdo-dev libayatana-appindicator3-dev
  libpipewire-0.3-dev libgbm-dev libegl-dev libudev-dev`. To run the service, also `nftables iproute2`, and
  systemd-resolved for tunnel DNS.

## Build

```
./engines/build.sh            # engines/out: foxy-engine.dll or libfoxy-engine.so, plus cronet's library
./engines/geo/fetch.sh        # engines/geo/out: geoip.dat, geosite.dat
cargo build --release         # target/release: foxy, foxy-service, foxy-probe, foxyctl, foxy-updater
```

The engine library and the geo files go next to the programs: the library beside them, the `.dat` files in `geo/`.
Cronet's library (`libcronet.dll`, NaiveProxy) goes beside the engine library; on Windows the engine loads it from
its own folder only. Wintun needs no file: every TUN (sing-box's, Xray's, AmneziaWG's) uses the one copy sing-tun
embeds, since Windows allows only one Wintun copy per process.
`foxy-service`'s build embeds the SHA-256 of each engine DLL in `FOXY_ENGINES_DIR` (default `engines/out`). The
portable Windows service refuses any other DLL, so build the service after the engines you ship.

## Run while developing

- **Windows:** `packaging/dev-install.ps1` (administrator) copies a release build to `Program Files\Foxy` and
  registers the service. `packaging/dev-update-ui.ps1` replaces only the user-side programs. For a foreground
  service, run `foxy-service console` as administrator and start `foxy` with `FOXY_DEV_SERVICE=1`.
- **Linux:** `sudo ./target/debug/foxy-service console`, then `FOXY_DEV_SERVICE=1 ./target/debug/foxy`. The service
  only serves the `foxy` in its own folder.

The `fixtures` feature replaces core and the service with sample data, for working on the interface without a VPN.
Run `cargo run -p foxy --features fixtures`, then pick a state with environment variables: `FOXY_FIXTURE` (`connected`,
`disconnected`, `connecting`, `error`, `empty`), `FOXY_THEME` (`light`, `dark`), `FOXY_LANG=fa`, `FOXY_SHEET=servers`,
`FOXY_USUB=1` (subscription extras), `FOXY_LAN=1` (the LAN proxy card), `FOXY_SCROLL=<px>`. Others are listed where
they're read: `crates/app/src/infrastructure/fixture.rs` and the presentation modules (grep `FOXY_`). Never ship a
fixtures build.

## Tests

- `cargo test --workspace --exclude foxy-e2e`: the unit tests, on both OSes.
- `sudo cargo test -p foxy-service -- --ignored nft_applies` (Linux): applies and removes the real nftables kill
  switch table.
- `go test ./...` in `engines/go`: the SSTP, PPP, MS-CHAPv2 and latency code.
- `foxy-e2e tun <file>` (administrator or root): imports a subscription body and connects to each server through the
  service's own generator and runner, with the TUN capture narrowed to the test host. Then it checks the public IP
  through the tunnel, and that the direct path is back afterwards. `foxy-e2e proxy <file>` does the same in local
  proxy mode, without privileges.
  - On Linux it runs in a container with `--cap-add NET_ADMIN --device /dev/net/tun`.
  - The engine library and `geo/` go next to the `foxy-e2e` binary.

## Packaging

- **Windows setup program:** `packaging/make-setup.ps1` builds `foxy-setup-<version>-win-x64.exe` from
  `packaging/windows/foxy.iss` with Inno Setup 7 (`-Iscc` names `ISCC.exe`). It installs per machine to
  `Program Files\Foxy`, registers the service and, on uninstall, removes the service, its firewall rules and WFP
  filters. `/VERYSILENT /SUPPRESSMSGBOXES` installs or uninstalls without questions. An upgrade over a running Foxy
  keeps the kill switch's block while it replaces the files (see Updates) and starts the app again; the app
  doesn't start again with `/NOLAUNCH=1`. Uninstall asks whether to remove the settings too: that removes the
  `Foxy` folder in Local AppData of the user signed in to the session, never the elevated account's; a silent
  uninstall keeps it.
- **Windows portable zip:** `packaging/make-portable.ps1`. It checks the DLLs against the hashes built into
  `foxy-service.exe`.
- **Microsoft Store package:** `packaging/make-msix.ps1 -Name <Identity Name> -Publisher <CN=…>
  -PublisherDisplayName <name>` (needs the Windows SDK's `makeappx.exe`) makes `foxy-<version>-win-x64.msix` from
  `packaging/windows/AppxManifest.xml`, unsigned (the Store signs it), and the `.msixupload` Partner Center takes.
  The three values come from the app's reservation in Partner Center (Product identity). The release workflow
  doesn't build it: the Store package goes to Partner Center, not to the GitHub release.
  - The service is a packaged service (`FoxyService`, LocalSystem, Windows 10 2004 or later). The manifest asks for
    the restricted capabilities `runFullTrust`, `packagedServices`, `localSystemServices` and `unvirtualizedResources`
    (the system proxy writes the user's real Internet Settings). The Store submission must justify each one.
  - In the package, Settings has no Check for updates (the Store updates it) and no Start on login. The service logs to
    `%ProgramData%\Foxy\logs`, and its kill switch is a dynamic WFP session, as in the portable build: a package's
    uninstall runs nothing of ours, so nothing may outlive the service. It also removes sing-tun's firewall rule
    whenever it stops. The app's data lives in the package's own copy of Local AppData and goes with it.
  - Limitation: uninstalling leaves `%ProgramData%\Foxy` (downloaded assets, logs). A package can't be installed
    next to the setup program's Foxy (both register `FoxyService`).
  - To try a package outside the Store, sign it with a certificate whose subject is the `-Publisher` value, trust
    that certificate in Local Machine › Trusted People, and install it with `Add-AppxPackage`.
- **Linux:**
  - `packaging/linux/make-deb.sh` (systemd unit, desktop entry with the `usub://` handler, `foxy` and `foxyctl` on
    the PATH, foxyctl's man pages and bash/zsh/fish completions, which the packaged `foxyctl` generates with its
    `man <dir>` and `completions <shell>` commands, so packaging runs on the build's architecture);
  - `packaging/linux/make-rpm.sh`, the same layout for Fedora (needs `rpmbuild`; library requirements come from its
    ELF scan);
  - `packaging/arch/PKGBUILD` (`foxy-bin`), which repackages the release `.deb` for the AUR;
  - `packaging/linux/make-appimage.sh` (needs `appimagetool`; `APPIMAGE_RUNTIME` names the type2 runtime to embed, else
    appimagetool downloads the latest).
  - The IKEv2, L2TP and PPTP helpers (strongSwan, go-l2tp or xl2tpd, ppp, pptp) are optional in all three: Recommends in the
    `.deb`, weak dependencies in the `.rpm`, optdepends in the PKGBUILD (xl2tpd only: Arch doesn't package go-l2tp).

## Updates

Settings › Check for updates asks the GitHub releases API of `foxynetapp/desktop` when the user presses it, never on
its own. A pre-release is offered only to a pre-release build. The version is `FOXY_VERSION` at build time (the
release workflow sets it from the tag), else `version` in `Cargo.toml`.

`foxy-updater` downloads only from `github.com/foxynetapp/desktop` over HTTPS and installs a file only when:

- its SHA-256 is in the release's `SHA256SUMS`;
- `SHA256SUMS.minisig` is a valid Ed25519 signature of that list by the key in `crates/updater/src/lib.rs`
  (`PUBLIC_KEY`), with the release tag as its trusted comment.

`packaging/sign-sums.sh` makes the signature with OpenSSL 3 from `FOXY_UPDATE_KEY`, a PEM Ed25519 private key; the
release workflow reads it from the repository secret of that name. Keep the key out of every repository. A release
without the secret is published unsigned, and the updater refuses it. To change the key, put the new public key in
`PUBLIC_KEY`; builds before that change only accept releases signed with the old one.

What Update does depends on how Foxy was installed: the setup program runs again silently (after a UAC prompt), the
portable zip's files are swapped in place (keeping `data`), the AppImage file is replaced. `.deb`, `.rpm` and AUR
installs get a link to the release page, as their package manager updates them. On any failure the installed version
is left as it was.

With the kill switch on, an update never leaves a gap. The setup program sends the service control code 129 before
it stops it, and the portable app asks its service the same before it quits; that stop keeps the block. The new
version's service finds the block, reports it as blocking, and the app reconnects to the server it was on. If that
fails, the error shows with Retry and Disconnect and the block stays until one of them succeeds. A portable block held
this way lives outside the service process but not past a reboot.

For testing, the `test-source` feature with `FOXY_UPDATE_SOURCE=<base URL>` at build time reads `releases.json` and
`download/<tag>/<file>` from that server instead (plain HTTP allowed); the signature check still applies.

## CI

- `.github/workflows/ci.yml` runs on pushes to main, on tags and on pull requests:
  - unit tests on Windows and Linux;
  - the nftables test as root;
  - the engine library build on both OSes, plus its Go tests.
- `.github/workflows/release.yml` runs on `v*` tags. It builds against core at `CORE_REF`, checks that the tag
  matches `version` in `Cargo.toml`, and publishes the Windows setup program and zip, the `.deb`, the `.rpm`, the
  AppImage, the PKGBUILD pinned to that `.deb`, `SHA256SUMS` and, with the `FOXY_UPDATE_KEY` secret,
  `SHA256SUMS.minisig` as a GitHub release. Each file gets a readable label on the release page ("Foxy 1.2.0 –
  Windows installer (x64)"); the file names, which the updater, the checksums and the download URLs use, don't
  change. Inno Setup is downloaded at a pinned version and checked against its
  SHA-256.

## Licence notices

`crates/app/assets/notices.txt` is generated. Run `python tools/gen_notices.py` after any change to `Cargo.lock` or
`engines/go/go.mod`. It reads licence texts from the local cargo registry and Go module cache (`cargo fetch` and
`go mod download` first) and fails on anything it can't find. A unit test fails when a crate in `Cargo.lock` has no
entry.

## Vendored code

- `third_party/gpui-ce`: the GPUI community edition (Apache-2.0), at upstream commit
  `6dfcc622ad064521cb547619a57d962f081778cc` from `github.com/gpui-ce/gpui-ce`, with four changes:
  1. Windows: a frame deferred while the window was idle is still drawn on the next vsync. Without this, the window
     could stay stale until the next input.
  2. Text inputs take an accessible name, and join tab order and the accessibility focus action through their own
     focus handle.
  3. Outer shadows follow CSS: a drop shadow never paints under its element (translucent glass showed its own glow
     through), and spread grows the corner radii.
  4. Linux (X11 and Wayland): a window that can't be resized advertises min size = max size, so tiling window
     managers (i3, sway) float it at its own size instead of tiling it.

  It is its own workspace, excluded from ours. To move to a newer upstream, take that commit's tree, re-apply the
  four changes, and update the commit above.
- `third_party/wireguard-go`: `github.com/sagernet/wireguard-go` (MIT) at
  `v0.0.8-0.20261126003404-5825d8004736`, used through a `replace` in `engines/go/go.mod`. One change in
  `conn/bind_std.go` `openStd`: once the IPv4 socket is open, an IPv6 socket that fails with any error is skipped
  (upstream skips only EAFNOSUPPORT). Windows returns WSAEINVAL when sing-box binds to an interface with IPv6 off,
  and WireGuard then never sent a handshake.

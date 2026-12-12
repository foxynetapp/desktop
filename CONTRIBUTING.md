# Contributing

Thanks for helping. Bug reports, translations and code are all welcome.

## Before you start

- Build and run it first: [docs/building.md](docs/building.md).
- Read [docs/design.md](docs/design.md) before changing the interface, and [docs/architecture.md](docs/architecture.md)
  before touching the service, the engines or the IPC.
- Protocol parsing, subscriptions, routing, settings and the session state machine live in the core library, not
  here. A change there goes to the core repository.

## Changes

- One topic per pull request, on a `feature/…` or `fix/…` branch, as one commit with a message that says what changes
  and why.
- `cargo test --workspace --exclude foxy-e2e` passes on Windows and Linux (CI runs both).
- Comments say why the code is the way it is, not what it does or how it came to be. A known limit of the current
  code is written `// Limitation: …`.
- Every user-visible string goes through the strings (English and Persian), and every control has an accessible name.
- A new dependency is a last resort, and only with a licence the notices generator recognises. After any change to
  `Cargo.lock` or `engines/go/go.mod`, run `python tools/gen_notices.py`.
- Changes to the IPC types bump `PROTOCOL_VERSION` (`crates/ipc`), because the encoding isn't self-describing.

## Security

Report vulnerabilities privately through the repository's security advisories, not in a public issue. The service runs
as SYSTEM or root, so input from the app, the network and subscriptions is untrusted there.

//! AmneziaWG through amneziawg-go inside the engine library, on a TUN device it creates (/dev/net/tun). Input is the
//! AmneziaWG `.conf` core's generator emits; it becomes amneziawg-go's UAPI text here, and the device gets the
//! addresses, routes and DNS below.

use std::net::IpAddr;

use anyhow::{Result, bail};
use foxy_engine::wg::{self, cidr, obfuscation, uapi};

use crate::routes::Route;

pub struct Up<'a> {
    pub conf: &'a str,
    /// Routes into the tunnel (empty when a front router decides).
    pub routes: &'a [String],
    pub dns: &'a [String],
}

pub const ADAPTER: &str = "foxy-awg";
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

pub struct Tunnel {
    // Field order is drop order: routes, then the engine instance (which removes the device).
    _routes: Vec<Route>,
    inst: foxy_engine::Instance,
}

fn ip(args: &[&str]) -> Result<()> {
    let out = std::process::Command::new("ip").args(args).output()?;
    if !out.status.success() {
        bail!("ip {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

pub fn up(engine: &foxy_engine::Engine, u: Up<'_>) -> Result<Tunnel> {
    let mut c = wg::parse(u.conf)?;
    c.mtu = Some(c.mtu.unwrap_or(1420));
    let endpoints: Vec<(IpAddr, u16)> = c.peers.iter().map(|p| wg::resolve(&p.endpoint)).collect::<Result<_>>()?;
    let text = uapi(&c, &obfuscation(u.conf), &endpoints)?;
    let inst = engine.awg_start(ADAPTER, &text, c.mtu.unwrap_or(1420).into())?;
    for &(addr, len) in &c.addresses {
        ip(&["addr", "add", &format!("{addr}/{len}"), "dev", ADAPTER])?;
    }
    ip(&["link", "set", ADAPTER, "up"])?;
    let mut routes = Vec::new();
    for r in u.routes {
        cidr(r)?;
        routes.extend(crate::routes::alias_routes(ADAPTER, std::slice::from_ref(r))?);
    }
    if !u.dns.is_empty() {
        crate::routes::set_dns_by_alias(ADAPTER, u.dns)?;
    }
    Ok(Tunnel { _routes: routes, inst })
}

/// One packet out of the device, so a handshake starts now rather than at the first real packet. Bound to the
/// device itself: on Linux the source address alone doesn't pick the route (the tunnel may own no route at all
/// when a front router decides).
fn nudge() {
    use std::os::fd::AsRawFd;
    let Ok(sock) = std::net::UdpSocket::bind(("0.0.0.0", 0)) else { return };
    // SAFETY: a valid socket and the device name's bytes with their length.
    let r = unsafe { libc::setsockopt(sock.as_raw_fd(), libc::SOL_SOCKET, libc::SO_BINDTODEVICE, ADAPTER.as_ptr().cast(), ADAPTER.len() as libc::socklen_t) };
    if r == 0 {
        let _ = sock.send_to(&[0u8; 1], ("1.1.1.1", 53));
    }
}

impl Tunnel {
    /// As for WireGuard: "connected" means the server answered a handshake.
    pub fn wait_handshake(&self, _conf: &str) -> Result<()> {
        nudge();
        let deadline = std::time::Instant::now() + HANDSHAKE_TIMEOUT;
        while !self.inst.awg_handshaken() {
            if std::time::Instant::now() > deadline {
                bail!("no AmneziaWG handshake within {} s", HANDSHAKE_TIMEOUT.as_secs());
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        Ok(())
    }
}

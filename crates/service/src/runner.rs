//! Runs one attempt's engines and applies its network plan: bypass routes for the server hosts
//! (pinned to the physical adapter), AmneziaWG or RAS for an L3 tunnel the engines can't carry, Xray for proxy
//! protocols, the sing-box TUN in front, and the TUN's DNS. Stopping is dropping, in reverse order.

use std::time::Duration;

use anyhow::anyhow;
use foxy_core::{module::Engine as EngineKind, plan::Generated, session::FailKind};
use foxy_engine::{Engine, Instance, Kind};

use crate::{net, routes};

pub struct Running {
    // Field order is drop order: the DNS guard first (a redial resolves the server again), the TUN (its routes go
    // with it), then Xray, then the L3 tunnel, then the bypass routes.
    #[cfg(windows)]
    _dns_guard: Option<crate::killswitch::DnsGuard>,
    _singbox: Option<Instance>,
    _xray: Option<Instance>,
    _awg: Option<crate::awg::Tunnel>,
    /// `L3Routing::IpOnly` routes on the RAS adapter.
    _ip_only: Vec<routes::Route>,
    _ras: Option<crate::sysvpn::Tunnel>,
    _bypass: Vec<routes::Route>,
    pub tunnel_if: String,
    /// What a balancer's health check probes through (the readiness probe's exit); `None` = not probed.
    pub prober: Option<(foxy_engine::Prober, &'static str)>,
    /// [`engine_label`] of the plan this runs.
    pub engine: String,
    pub ports: foxy_ipc::LocalPorts,
    base: (u64, u64),
}

/// Product names, not translated: the front engine (if any), then the L3 engine (if any).
pub fn engine_label(g: &Generated) -> String {
    use foxy_core::plan::{SING_BOX_VERSION, XRAY_VERSION};
    let front = match (&g.sing_box, &g.xray) {
        (Some(_), _) => Some(format!("sing-box {SING_BOX_VERSION}")),
        (None, Some(_)) => Some(format!("Xray {XRAY_VERSION}")),
        _ => None,
    };
    let l3 = g.l3.as_ref().map(|l| match l.engine {
        EngineKind::AmneziaWg => "amneziawg-go",
        EngineKind::SystemVpn if cfg!(windows) => "Windows RAS",
        EngineKind::SystemVpn => "SSTP",
        _ => "VPN",
    });
    front.into_iter().chain(l3.map(str::to_string)).collect::<Vec<_>>().join(" + ")
}

const TUN_TRIES: u32 = 3;
/// How long an engine-carried tunnel or proxy gets to pass its first request (WireGuard's handshake wait is 8 s too).
const READY_TIMEOUT: Duration = Duration::from_secs(8);
/// Endpoints that log in first (OpenConnect, Tailscale): up to core's 15 s handshake deadline.
const READY_TIMEOUT_LOGIN: Duration = Duration::from_secs(14);
/// What that request fetches when the plan names nothing (core's default real-delay URL).
const READY_URL: &str = "https://www.gstatic.com/generate_204";

/// Xray's first outbound carries a server (a proxy or WireGuard), not only `freedom` / `blackhole`.
fn xray_carries(cfg: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(cfg)
        .is_ok_and(|v| v["outbounds"][0]["protocol"].as_str().is_some_and(|p| !matches!(p, "freedom" | "blackhole" | "dns")))
}

/// The sing-box exit to probe: its L3 endpoint (`tunnel`), else its server outbound (`proxy`).
fn sing_box_exit(cfg: &str) -> Option<&'static str> {
    let v: serde_json::Value = serde_json::from_str(cfg).ok()?;
    let has = |k: &str, tag: &str| v[k].as_array().is_some_and(|a| a.iter().any(|o| o["tag"] == tag));
    if has("endpoints", "tunnel") {
        Some("tunnel")
    } else if has("outbounds", "proxy") || has("endpoints", "proxy") {
        Some("proxy")
    } else {
        None
    }
}

pub type Fail = (FailKind, anyhow::Error);

/// Starts the engines for `g`.
/// `probe_url`: what a request through the server fetches before it counts as Up (empty = core's default).
pub fn start(engine: &Engine, g: &Generated, probe_url: &str) -> Result<Running, Fail> {
    let start_err = |e: anyhow::Error| (FailKind::EngineStart, e);
    let net = &g.network;
    let bypass = routes::bypass(&net.bypass_hosts).map_err(|e| (FailKind::Unreachable, e))?;
    let mut ras = None;
    let mut awg = None;
    let mut ip_only = Vec::new();
    match &g.l3 {
        None => {}
        Some(l3) if l3.engine == EngineKind::SystemVpn => {
            // With a TUN in front (or IP-only routes), RAS's default route is off and sing-box owns DNS.
            let front = net.tun.is_some() || !net.tunnel_routes.is_empty();
            #[cfg(windows)]
            let t = crate::sysvpn::up(&l3.config, front, &net.dns)?;
            #[cfg(not(windows))]
            let t = crate::sysvpn::up(engine, &l3.config, front, &net.dns)?;
            ip_only.extend(l3_routes(crate::sysvpn::ADAPTER, net).map_err(start_err)?);
            ras = Some(t);
        }
        Some(l3) if l3.engine == EngineKind::AmneziaWg => {
            let t = crate::awg::up(engine, crate::awg::Up {
                conf: &l3.config,
                routes: &net.tunnel_routes,
                dns: if net.tun.is_some() { &[] } else { &net.dns },
            })
            .map_err(start_err)?;
            t.wait_handshake(&l3.config).map_err(|e| (FailKind::Unreachable, e))?;
            awg = Some(t);
        }
        // WireGuard, OpenVPN and OpenConnect run as sing-box endpoints (core's carrier), never here
        Some(l3) => return Err(start_err(anyhow!("{:?} can't run as a separate L3 tunnel", l3.engine))),
    }
    // Engine per server: the TUN belongs to sing-box when it runs, else (TUN mode) to Xray's own inbound.
    let xray_owns_tun = g.sing_box.is_none() && net.tun.is_some();
    let xray = match g.xray.as_deref() {
        None => None,
        Some(d) if xray_owns_tun => Some(start_tun(engine, Kind::Xray, d, "Xray TUN")?),
        Some(d) => Some(engine.start(Kind::Xray, d.as_bytes()).map_err(start_err)?),
    };
    let singbox = match &g.sing_box {
        None => None,
        Some(d) => Some(start_tun(engine, Kind::SingBox, d, "sing-box TUN")?),
    };
    // a server the engine carries itself (sing-box's endpoint or proxy outbound, Xray's first outbound) is up once a
    // request goes through it, not when the engine started: a dead server must not show Connected
    let sb_exit = g.sing_box.as_deref().and_then(sing_box_exit);
    let carried = match (&singbox, &xray) {
        (Some(sb), _) if sb_exit == Some("tunnel") => Some((sb, "tunnel")),
        (Some(sb), _) if g.l3.is_none() && sb_exit == Some("proxy") => Some((sb, "proxy")),
        (_, Some(x)) if g.l3.is_none() && g.xray.as_deref().is_some_and(xray_carries) => Some((x, "")),
        _ => None,
    };
    let prober = carried.map(|(inst, tag)| (inst.prober(), tag));
    if let Some((inst, tag)) = carried {
        let url = Some(probe_url).filter(|u| !u.is_empty()).unwrap_or(READY_URL);
        let slow = g.sing_box.as_deref().is_some_and(|c| ["\"openconnect\"", "\"tailscale\""].iter().any(|t| c.contains(t)));
        let wait = if slow { READY_TIMEOUT_LOGIN } else { READY_TIMEOUT };
        let deadline = std::time::Instant::now() + wait;
        while !inst.probe(tag, url, 3000) {
            if std::time::Instant::now() > deadline {
                return Err((FailKind::Unreachable, anyhow!("the tunnel carried no request within {} s", wait.as_secs())));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    if let Some(tun) = &net.tun {
        net::tune_tun(tun, Duration::from_secs(5)).map_err(start_err)?;
        if !net.dns.is_empty() {
            routes::set_dns_by_alias(tun, &net.dns).map_err(start_err)?;
        }
    }
    let l3_name = if ras.is_some() {
        crate::sysvpn::ADAPTER
    } else if awg.is_some() {
        crate::awg::ADAPTER
    } else {
        ""
    };
    let tunnel_if = net.tun.clone().unwrap_or_else(|| l3_name.to_string());
    // An L3 tunnel without a TUN: only its adapter has our DNS, and Windows asks every adapter's resolver.
    // Last, so a superseded attempt's guard is gone as soon as its result is dropped.
    #[cfg(windows)]
    let dns_guard = if g.l3.is_some() && net.tun.is_none() {
        let servers: Vec<_> = bypass.iter().map(routes::Route::dest).collect();
        match crate::killswitch::dns_allowed(&net.dns, &servers) {
            a if a.is_empty() => {
                eprintln!("dns guard off: no tunnel DNS");
                None
            }
            a => {
                eprintln!("dns guard on: port 53 only via {l3_name} and to {a:?}");
                Some(crate::killswitch::dns_guard(l3_name, &a).map_err(start_err)?)
            }
        }
    } else {
        None
    };
    let base = net::bytes(&tunnel_if).unwrap_or_default();
    Ok(Running { #[cfg(windows)] _dns_guard: dns_guard, _singbox: singbox, _xray: xray, _awg: awg, _ras: ras, _bypass: bypass, _ip_only: ip_only, tunnel_if, prober, engine: engine_label(g), ports: foxy_ipc::LocalPorts { system_proxy: net.system_proxy.as_ref().map(|p| p.port), lan: net.lan_ports.clone() }, base })
}

/// OpenVPN and RAS under `L3Routing::IpOnly` (no TUN, routes in the plan): the routes and DNS on their adapter.
fn l3_routes(adapter: &str, net: &foxy_core::plan::NetworkPlan) -> Result<Vec<routes::Route>, anyhow::Error> {
    if net.tun.is_some() || net.tunnel_routes.is_empty() {
        return Ok(Vec::new());
    }
    if !net.dns.is_empty() {
        routes::set_dns_by_alias(adapter, &net.dns)?;
    }
    routes::alias_routes(adapter, &net.tunnel_routes)
}

/// Starts the engine that creates the TUN adapter. A TUN created right after another was torn down sometimes
/// fails (both engines, Wintun); retry.
fn start_tun(engine: &Engine, kind: Kind, config: &str, what: &str) -> Result<Instance, (FailKind, anyhow::Error)> {
    let mut tries = 0;
    loop {
        tries += 1;
        match engine.start(kind, config.as_bytes()) {
            Ok(i) => return Ok(i),
            Err(e) if tries < TUN_TRIES => {
                // not "{what} ...": a line starting with an engine name is filed as that engine's
                eprintln!("TUN start failed (try {tries}, {what}): {e:#}");
                std::thread::sleep(Duration::from_millis(700));
            }
            Err(e) => return Err((FailKind::EngineStart, e.context(what.to_string()))),
        }
    }
}

impl Running {
    /// The stateful tunnel (RAS) dropped after Up. Stateless engines never report a loss.
    pub fn lost(&self) -> bool {
        self._ras.as_ref().is_some_and(|t| !t.alive())
    }

    /// (up, down) bytes through the tunnel since start.
    pub fn bytes(&self) -> (u64, u64) {
        let (o, i) = net::bytes(&self.tunnel_if).unwrap_or(self.base);
        (o.saturating_sub(self.base.0), i.saturating_sub(self.base.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_exit() {
        assert_eq!(sing_box_exit(r#"{"endpoints":[{"tag":"tunnel"}],"outbounds":[{"tag":"direct"}]}"#), Some("tunnel"));
        assert_eq!(sing_box_exit(r#"{"outbounds":[{"tag":"proxy"},{"tag":"direct"}]}"#), Some("proxy"));
        assert_eq!(sing_box_exit(r#"{"outbounds":[{"tag":"direct"}]}"#), None);
        assert_eq!(sing_box_exit(r#"{"endpoints":[{"tag":"proxy","type":"openconnect"}]}"#), Some("proxy"));
        assert!(xray_carries(r#"{"outbounds":[{"protocol":"vless"}]}"#));
        assert!(!xray_carries(r#"{"outbounds":[{"protocol":"freedom"}]}"#));
    }
}

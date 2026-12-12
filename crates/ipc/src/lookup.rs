//! Server-host resolution by Settings › Server address lookup (core's `resolver` module and
//! `GlobalSettings.server_resolver`), for a connect (the service, before any engine is up) and for latency tests
//! (the app pins every probe's hosts with it). Limitation: while connected, the app's lookups go through the tunnel.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use foxy_core::resolver::{DOH_CONTENT_TYPE, DOH_TIMEOUT_MS, RESOLVE_TIMEOUT_MS, doh_answers, doh_query};
use foxy_core::settings::{ResolverMode, ServerResolver};

/// Host -> addresses (empty = didn't resolve), and whether the encrypted resolver fell back to the system one.
pub type Pins = (BTreeMap<String, Vec<String>>, bool);

/// All hosts in parallel: DoH gets [`DOH_TIMEOUT_MS`], the system resolver the rest of [`RESOLVE_TIMEOUT_MS`].
pub fn resolve(hosts: &[String], how: &ServerResolver) -> Pins {
    let start = Instant::now();
    let deadline = start + Duration::from_millis(RESOLVE_TIMEOUT_MS.into());
    let doh_deadline = start + Duration::from_millis(DOH_TIMEOUT_MS.into());
    let (tx, rx) = mpsc::channel();
    for h in hosts {
        let (tx, h, how) = (tx.clone(), h.clone(), how.clone());
        std::thread::spawn(move || {
            let mut fell_back = false;
            let ips = match how.mode {
                ResolverMode::Encrypted => doh(&how.url, &h, doh_deadline).or_else(|e| {
                    eprintln!("DoH for a server host failed, using the system resolver: {e:#}");
                    let r = system(&h, deadline);
                    fell_back = r.is_ok();
                    r
                }),
                ResolverMode::System => system(&h, deadline),
            };
            let ips = ips.unwrap_or_else(|e| {
                eprintln!("a server host didn't resolve: {e:#}");
                Vec::new()
            });
            let _ = tx.send((h, routable(ips), fell_back));
        });
    }
    drop(tx);
    let mut out: BTreeMap<String, Vec<String>> = hosts.iter().map(|h| (h.clone(), Vec::new())).collect();
    let mut fell_back = false;
    while let Ok((h, ips, f)) = left(deadline).and_then(|d| Ok(rx.recv_timeout(d)?)) {
        fell_back |= f;
        out.insert(h, ips.iter().map(IpAddr::to_string).collect());
    }
    (out, fell_back)
}

fn left(deadline: Instant) -> anyhow::Result<Duration> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or_else(|| anyhow::anyhow!("timed out"))
}

/// Only addresses this machine has a route for (a v4-only network can't use a pinned AAAA); all of them if none
/// passes, so the engine's own error stays visible.
fn routable(ips: Vec<IpAddr>) -> Vec<IpAddr> {
    let ok = |ip: &IpAddr| {
        let any: IpAddr = if ip.is_ipv6() { Ipv6Addr::UNSPECIFIED.into() } else { Ipv4Addr::UNSPECIFIED.into() };
        UdpSocket::bind((any, 0)).and_then(|s| s.connect((*ip, 443))).is_ok()
    };
    let good: Vec<IpAddr> = ips.iter().copied().filter(ok).collect();
    if good.is_empty() { ips } else { good }
}

/// A first, then AAAA (IPv4 first suits v4-only networks). A failed AAAA query keeps the A answers.
fn doh(url: &str, host: &str, deadline: Instant) -> anyhow::Result<Vec<IpAddr>> {
    let mut ips = Vec::new();
    for v6 in [false, true] {
        let one = || -> anyhow::Result<Vec<IpAddr>> {
            let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(left(deadline)?)).build().into();
            let q = doh_query(host, v6).ok_or_else(|| anyhow::anyhow!("not an ASCII DNS name"))?;
            let body = agent
                .post(url)
                .header("content-type", DOH_CONTENT_TYPE)
                .header("accept", DOH_CONTENT_TYPE)
                .send(&q[..])?
                .body_mut()
                .with_config()
                .limit(64 * 1024)
                .read_to_vec()?;
            doh_answers(&body).ok_or_else(|| anyhow::anyhow!("bad DoH answer"))
        };
        match one() {
            Ok(a) => ips.extend(a),
            Err(e) if ips.is_empty() || !v6 => return Err(e),
            Err(_) => {}
        }
    }
    anyhow::ensure!(!ips.is_empty(), "no address");
    Ok(ips)
}

fn system(host: &str, deadline: Instant) -> anyhow::Result<Vec<IpAddr>> {
    let (tx, rx) = mpsc::channel();
    let h = host.to_string();
    // getaddrinfo has no timeout: a late answer is dropped with its thread
    std::thread::spawn(move || {
        let _ = tx.send((h.as_str(), 0).to_socket_addrs().map(|a| a.map(|a| a.ip()).collect::<Vec<_>>()));
    });
    let mut ips = rx.recv_timeout(left(deadline)?)??;
    ips.sort_by_key(IpAddr::is_ipv6);
    ips.dedup();
    anyhow::ensure!(!ips.is_empty(), "no address");
    Ok(ips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_and_unresolvable() {
        let how = ServerResolver::default();
        // a NUL byte fails before any DNS query; a VPN's fake-IP DNS answers even `.invalid` names
        let bad = "nonexistent\0.invalid";
        let (pins, fell_back) = resolve(&["localhost".into(), bad.into()], &how);
        assert!(!fell_back);
        assert!(!pins["localhost"].is_empty());
        assert!(pins[bad].is_empty());
        // a blackholed DoH server (TEST-NET) leaves time for the system resolver
        let how = ServerResolver { mode: ResolverMode::Encrypted, url: "https://192.0.2.1/dns-query".into() };
        let (pins, fell_back) = resolve(&["localhost".into()], &how);
        assert!(fell_back && !pins["localhost"].is_empty());
    }
}

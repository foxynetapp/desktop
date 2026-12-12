//! Routes and per-device DNS on Linux, through `ip` and `resolvectl`. A [`Route`] is removed when it drops.

use std::{net::IpAddr, net::ToSocketAddrs, process::Command};

use anyhow::{Context, Result, bail};

/// A route we added (`ip route` arguments after the verb), deleted on drop.
pub struct Route(Vec<String>);

impl Drop for Route {
    fn drop(&mut self) {
        let _ = ip(&[&["route", "del"], &self.0.iter().map(String::as_str).collect::<Vec<_>>()[..]].concat());
    }
}

fn ip(args: &[&str]) -> Result<String> {
    let out = Command::new("ip").args(args).output().context("run ip")?;
    if !out.status.success() {
        bail!("ip {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn add(spec: Vec<String>) -> Result<Route> {
    ip(&[&["route", "replace"], &spec.iter().map(String::as_str).collect::<Vec<_>>()[..]].concat())?;
    Ok(Route(spec))
}

fn host_cidr(ip: IpAddr) -> String {
    format!("{ip}/{}", if ip.is_ipv4() { 32 } else { 128 })
}

/// Host routes for `hosts` via the next hop Linux uses for them right now (call before any tunnel route takes
/// over). Hostnames are resolved; an unroutable address family is skipped.
pub fn bypass(hosts: &[String]) -> Result<Vec<Route>> {
    let mut ips: Vec<IpAddr> = Vec::new();
    for h in hosts {
        match h.parse::<IpAddr>() {
            Ok(ip) => ips.push(ip),
            Err(_) => ips.extend((h.as_str(), 0).to_socket_addrs().with_context(|| "resolve a server host")?.map(|a| a.ip())),
        }
    }
    ips.sort();
    ips.dedup();
    let mut out = Vec::new();
    for addr in ips {
        // e.g. an AAAA record on an IPv4-only network
        let Ok(got) = ip(&["route", "get", &addr.to_string()]) else { continue };
        let Some(spec) = route_via(&got) else { continue };
        out.push(add([vec![host_cidr(addr)], spec].concat())?);
    }
    Ok(out)
}

/// `ip route get` output ("1.2.3.4 via 192.168.1.1 dev wlan0 src …") → ["via", gw, "dev", dev] (or just the device
/// for an on-link host).
fn route_via(got: &str) -> Option<Vec<String>> {
    let w: Vec<&str> = got.split_whitespace().collect();
    let after = |k: &str| w.iter().position(|x| *x == k).and_then(|i| w.get(i + 1)).map(|s| s.to_string());
    let dev = after("dev")?;
    Some(match after("via") {
        Some(gw) => vec!["via".into(), gw, "dev".into(), dev],
        None => vec!["dev".into(), dev],
    })
}

/// Sets `dns` on the device `alias` (systemd-resolved, for every domain). Limitation: without systemd-resolved
/// the system resolver stays as it is; a TUN in front still answers port 53 itself.
pub fn set_dns_by_alias(alias: &str, dns: &[String]) -> Result<()> {
    // an adapter's DNS can't be a DoH URL (the plan lists one when no TUN answers DNS)
    let dns: Vec<&String> = dns.iter().filter(|d| d.parse::<std::net::IpAddr>().is_ok()).collect();
    if dns.is_empty() {
        return Ok(());
    }
    // resolvectl ships with systemd even where resolved isn't running (Arch's default)
    if !std::path::Path::new("/run/systemd/resolve").exists() {
        eprintln!("tunnel DNS left to the system (systemd-resolved isn't running)");
        return Ok(());
    }
    let set = Command::new("resolvectl").arg("dns").arg(alias).args(dns).status();
    match set {
        Ok(s) if s.success() => {
            let _ = Command::new("resolvectl").args(["domain", alias, "~."]).status();
            let _ = Command::new("resolvectl").args(["default-route", alias, "true"]).status();
            Ok(())
        }
        Ok(s) => bail!("resolvectl dns {alias}: {s}"),
        Err(e) => {
            eprintln!("tunnel DNS left to the system (no resolvectl: {e})");
            Ok(())
        }
    }
}

/// `L3Routing::IpOnly`: the plan's routes on the L3 device.
pub fn alias_routes(alias: &str, cidrs: &[String]) -> Result<Vec<Route>> {
    cidrs.iter().map(|c| add(vec![c.clone(), "dev".into(), alias.into()])).collect()
}

/// Front-router mode needs no routes on Linux: sing-box binds its "tunnel" outbound to the device
/// (`SO_BINDTODEVICE`), which sends without a route.
pub fn bound_exit_routes(_alias: &str) -> Result<Vec<Route>> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_next_hop() {
        assert_eq!(super::route_via("1.2.3.4 via 192.168.1.1 dev wlan0 src 192.168.1.20 uid 0\n    cache\n").unwrap(), ["via", "192.168.1.1", "dev", "wlan0"]);
        assert_eq!(super::route_via("192.168.1.5 dev eth0 src 192.168.1.20").unwrap(), ["dev", "eth0"]);
        assert!(super::route_via("unreachable").is_none());
    }
}

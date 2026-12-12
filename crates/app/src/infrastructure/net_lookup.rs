//! The IP/DNS card: the public IP (one named lookup; through the tunnel when connected), its country
//! from the bundled geoip.dat (local, no third-party GeoIP call), and the DNS server of the adapter
//! that carries traffic (the tunnel's when connected). A resolver on the local network is "LAN".

use std::{
    net::IpAddr,
    path::PathBuf,
    sync::OnceLock,
    time::Duration,
};

use anyhow::{Context, Result};

use crate::application::{model::NetInfo, ports::NetLookup};

/// Cloudflare's trace page: plain text with an `ip=` line.
const PUBLIC_IP_URL: &str = "https://www.cloudflare.com/cdn-cgi/trace";

pub struct Lookup {
    geoip: PathBuf,
}

impl Lookup {
    pub fn new() -> Result<Self> {
        let dir = std::env::current_exe()?.parent().context("exe folder")?.to_path_buf();
        Ok(Lookup { geoip: dir.join("geo").join("geoip.dat") })
    }

    fn country(&self, ip: IpAddr) -> Option<String> {
        static DAT: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        let dat = DAT.get_or_init(|| std::fs::read(&self.geoip).ok()).as_deref()?;
        country_in(dat, ip)
    }
}

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let (mut n, mut shift) = (0u64, 0);
    loop {
        let x = *b.get(*i)?;
        *i += 1;
        n |= u64::from(x & 0x7f) << shift;
        if x < 0x80 {
            return Some(n);
        }
        shift += 7;
    }
}

/// Fields of one protobuf message: (field number, bytes) for length-delimited, (field, varint) otherwise.
fn fields(b: &[u8]) -> impl Iterator<Item = (u64, Result<&[u8], u64>)> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let key = varint(b, &mut i)?;
        match key & 7 {
            2 => {
                let len = varint(b, &mut i)? as usize;
                let v = b.get(i..i + len)?;
                i += len;
                Some((key >> 3, Ok(v)))
            }
            0 => Some((key >> 3, Err(varint(b, &mut i)?))),
            _ => None,
        }
    })
}

/// geoip.dat is `GeoIPList { repeated GeoIP entry = 1 }`, `GeoIP { string country_code = 1; repeated CIDR cidr = 2 }`,
/// `CIDR { bytes ip = 1; uint32 prefix = 2 }`. Returns the first two-letter code whose CIDRs contain `ip`.
fn country_in(dat: &[u8], ip: IpAddr) -> Option<String> {
    let target: Vec<u8> = match ip {
        IpAddr::V4(v) => v.octets().to_vec(),
        IpAddr::V6(v) => v.octets().to_vec(),
    };
    for (_, entry) in fields(dat).filter(|(f, _)| *f == 1) {
        let entry = entry.ok()?;
        let mut code = None;
        let mut hit = false;
        for (f, v) in fields(entry) {
            match (f, v) {
                (1, Ok(c)) => code = std::str::from_utf8(c).ok(),
                (2, Ok(cidr)) if !hit => {
                    let (mut addr, mut prefix) = (&[][..], 0u64);
                    for (cf, cv) in fields(cidr) {
                        match (cf, cv) {
                            (1, Ok(a)) => addr = a,
                            (2, Err(p)) => prefix = p,
                            _ => {}
                        }
                    }
                    hit = addr.len() == target.len() && same_prefix(addr, &target, prefix as usize);
                }
                _ => {}
            }
        }
        if hit && let Some(c) = code.filter(|c| c.len() == 2) {
            return Some(c.to_lowercase());
        }
    }
    None
}

fn same_prefix(a: &[u8], b: &[u8], bits: usize) -> bool {
    let full = bits / 8;
    if a[..full.min(a.len())] != b[..full.min(b.len())] {
        return false;
    }
    let rest = bits % 8;
    rest == 0 || full >= a.len() || (a[full] ^ b[full]) >> (8 - rest) == 0
}

fn public_ip() -> Result<IpAddr> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(6))).build().into();
    let body = agent.get(PUBLIC_IP_URL).call()?.body_mut().read_to_string()?;
    trace_ip(&body).context("no ip= line in the trace")
}

fn trace_ip(body: &str) -> Option<IpAddr> {
    body.lines().find_map(|l| l.strip_prefix("ip=")).and_then(|v| v.trim().parse().ok())
}

#[test]
fn trace_ip_line() {
    assert_eq!(trace_ip("fl=1\nh=www.cloudflare.com\nip=203.0.113.7\nts=1\n"), Some("203.0.113.7".parse().unwrap()));
    assert_eq!(trace_ip("fl=1\n"), None);
}

fn is_lan(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_link_local(),
        IpAddr::V6(v) => (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// DNS servers of the adapter named `prefer` (the tunnel), else of the first up adapter with a gateway.
#[cfg(windows)]
fn dns_server(prefer: Option<&str>) -> Option<IpAddr> {
    use windows::Win32::{
        NetworkManagement::IpHelper::{GAA_FLAG_INCLUDE_GATEWAYS, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH},
        Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6},
    };
    let mut len = 32 * 1024u32;
    let mut buf = vec![0u8; len as usize];
    // SAFETY: buf/len describe a writable buffer.
    let rc = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, GAA_FLAG_INCLUDE_GATEWAYS, None, Some(buf.as_mut_ptr().cast()), &mut len) };
    if rc != 0 {
        return None;
    }
    let mut candidates = Vec::new();
    // SAFETY: a linked list inside buf, valid while buf lives.
    unsafe {
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(ad) = a.as_ref() {
            let name = ad.FriendlyName.to_string().unwrap_or_default();
            let up = ad.OperStatus == windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
            let mut dns = ad.FirstDnsServerAddress;
            let mut all = Vec::new();
            while let Some(d) = dns.as_ref() {
                let sa = d.Address.lpSockaddr;
                if !sa.is_null() {
                    match (*sa).sa_family {
                        AF_INET => all.push(IpAddr::from((*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes())),
                        AF_INET6 => all.push(IpAddr::from((*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte)),
                        _ => {}
                    }
                }
                dns = d.Next;
            }
            // IPv4 first: that's what most users recognise.
            let first = all.iter().find(|a| a.is_ipv4()).or(all.first()).copied();
            if up && let Some(ip) = first {
                candidates.push((name, !ad.FirstGatewayAddress.is_null(), ip));
            }
            a = ad.Next;
        }
    }
    if let Some(p) = prefer
        && let Some(c) = candidates.iter().find(|c| c.0 == p)
    {
        return Some(c.2);
    }
    candidates.iter().find(|c| c.1 && !c.0.to_ascii_lowercase().starts_with("foxy")).map(|c| c.2)
}

#[cfg(not(windows))]
fn dns_server(_: Option<&str>) -> Option<IpAddr> {
    None
}

impl NetLookup for Lookup {
    fn current(&self, tunnel_if: Option<&str>) -> Result<NetInfo> {
        let ip = public_ip().ok();
        let ip_country = ip.and_then(|ip| self.country(ip));
        let dns = dns_server(tunnel_if);
        // The tunnel's own resolver sits on the TUN subnet: it isn't the user's LAN.
        let on_tunnel = tunnel_if.is_some();
        Ok(NetInfo {
            ip: ip.map(|i| i.to_string()),
            ip_country,
            dns: dns.map(|d| d.to_string()),
            dns_lan: !on_tunnel && dns.is_some_and(|d| is_lan(&d)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geoip_lookup_on_a_tiny_list() {
        // GeoIPList { entry { country_code "nl"; cidr { ip 10.1.0.0, prefix 16 } } }
        let cidr = [vec![0x0a, 4, 10, 1, 0, 0], vec![0x10, 16]].concat();
        let geo = [vec![0x0a, 2, b'n', b'l', 0x12, cidr.len() as u8], cidr].concat();
        let list = [vec![0x0a, geo.len() as u8], geo].concat();
        assert_eq!(country_in(&list, "10.1.200.3".parse().unwrap()), Some("nl".into()));
        assert_eq!(country_in(&list, "10.2.0.1".parse().unwrap()), None);
        assert!(is_lan(&"192.168.1.1".parse().unwrap()) && !is_lan(&"1.1.1.1".parse().unwrap()));
    }
}

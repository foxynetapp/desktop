//! wg-quick text, as core's generator emits it for WireGuard-family tunnels (AmneziaWG here), and the UAPI text
//! amneziawg-go is configured with: for the service's tunnel and for foxy-probe's latency tests.

use std::net::{IpAddr, ToSocketAddrs};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;

/// What a wg-quick file says.
#[derive(Debug, Default)]
pub struct Conf {
    pub private_key: [u8; 32],
    pub addresses: Vec<(IpAddr, u8)>,
    pub mtu: Option<u16>,
    /// The tunnel's own DNS servers (`DNS =`).
    pub dns: Vec<String>,
    pub peers: Vec<PeerConf>,
}

#[derive(Debug, Default)]
pub struct PeerConf {
    pub public_key: [u8; 32],
    pub preshared_key: Option<[u8; 32]>,
    pub endpoint: String,
    pub allowed: Vec<(IpAddr, u8)>,
    pub keepalive: u16,
}

fn key(v: &str) -> Result<[u8; 32]> {
    let b = base64::engine::general_purpose::STANDARD.decode(v.trim()).context("key isn't base64")?;
    b.try_into().map_err(|_| anyhow!("key isn't 32 bytes"))
}

pub fn cidr(s: &str) -> Result<(IpAddr, u8)> {
    let (ip, len) = s.trim().split_once('/').unwrap_or((s.trim(), ""));
    let ip: IpAddr = ip.parse().with_context(|| format!("bad address {ip}"))?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let len = if len.is_empty() { max } else { len.parse()? };
    if len > max {
        bail!("bad prefix /{len}");
    }
    Ok((ip, len))
}

pub fn parse(text: &str) -> Result<Conf> {
    let mut c = Conf::default();
    let mut section = "";
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        match line.to_ascii_lowercase().as_str() {
            "[interface]" => section = "i",
            "[peer]" => {
                section = "p";
                c.peers.push(PeerConf::default());
            }
            _ => {
                let (k, v) = line.split_once('=').context("expected key = value")?;
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
                let list = || v.split(',').map(str::trim).filter(|s| !s.is_empty());
                match (section, k.as_str()) {
                    ("i", "privatekey") => c.private_key = key(v)?,
                    ("i", "address") => c.addresses = list().map(cidr).collect::<Result<_>>()?,
                    ("i", "mtu") => c.mtu = Some(v.parse()?),
                    ("i", "dns") => c.dns = list().map(str::to_string).collect(),
                    ("p", k) => {
                        let p = c.peers.last_mut().context("peer key outside [Peer]")?;
                        match k {
                            "publickey" => p.public_key = key(v)?,
                            "presharedkey" => p.preshared_key = Some(key(v)?),
                            "endpoint" => p.endpoint = v.to_string(),
                            "allowedips" => p.allowed = list().map(cidr).collect::<Result<_>>()?,
                            "persistentkeepalive" => p.keepalive = v.parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if c.peers.is_empty() {
        bail!("no [Peer]");
    }
    Ok(c)
}

pub fn resolve(endpoint: &str) -> Result<(IpAddr, u16)> {
    let a = endpoint.to_socket_addrs()?.next().with_context(|| format!("can't resolve the endpoint"))?;
    Ok((a.ip(), a.port()))
}

/// One packet out of the tunnel, so a handshake starts now rather than at the first real packet.
pub fn nudge(c: &Conf) {
    if let Some(&(IpAddr::V4(src), _)) = c.addresses.iter().find(|a| a.0.is_ipv4())
        && let Ok(sock) = std::net::UdpSocket::bind((src, 0))
    {
        let _ = sock.send_to(&[0u8; 1], ("1.1.1.1", 53));
    }
}

/// AmneziaWG's `[Interface]` keys, in UAPI spelling (lower case).
const KEYS: [&str; 16] = ["jc", "jmin", "jmax", "s1", "s2", "s3", "s4", "h1", "h2", "h3", "h4", "i1", "i2", "i3", "i4", "i5"];

fn hex(k: &[u8; 32]) -> String {
    k.iter().map(|b| format!("{b:02x}")).collect()
}

/// The obfuscation lines of a `.conf`'s `[Interface]`, lower-cased keys.
pub fn obfuscation(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut interface = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            interface = line.eq_ignore_ascii_case("[interface]");
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && interface
        {
            let k = k.trim().to_ascii_lowercase();
            if KEYS.contains(&k.as_str()) {
                out.push((k, v.trim().to_string()));
            }
        }
    }
    out
}

/// amneziawg-go's UAPI text. UAPI is `key=value` lines, so every value is checked for line breaks and other
/// control characters (core validates the same; this is the trust boundary in front of the engine).
pub fn uapi(c: &Conf, extra: &[(String, String)], endpoints: &[(IpAddr, u16)]) -> Result<String> {
    let mut s = format!("private_key={}\n", hex(&c.private_key));
    for (k, v) in extra {
        if v.chars().any(char::is_control) || v.is_empty() {
            bail!("bad AmneziaWG value for {k}");
        }
        // amneziawg-go wants positive junk values; 0 means "no junk packets", which is leaving them out
        if matches!(k.as_str(), "jc" | "jmin" | "jmax") && v == "0" {
            continue;
        }
        s += &format!("{k}={v}\n");
    }
    s += "replace_peers=true\n";
    for (p, (ip, port)) in c.peers.iter().zip(endpoints) {
        s += &format!("public_key={}\n", hex(&p.public_key));
        if let Some(k) = &p.preshared_key {
            s += &format!("preshared_key={}\n", hex(k));
        }
        let ep = match ip {
            IpAddr::V4(v) => format!("{v}:{port}"),
            IpAddr::V6(v) => format!("[{v}]:{port}"),
        };
        s += &format!("endpoint={ep}\n");
        if p.keepalive > 0 {
            s += &format!("persistent_keepalive_interval={}\n", p.keepalive);
        }
        s += "replace_allowed_ips=true\n";
        for (ip, len) in &p.allowed {
            s += &format!("allowed_ip={ip}/{len}\n");
        }
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wg_quick() {
        let k = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let text = format!(
            "[Interface]\nPrivateKey = {k}\nAddress = 10.0.0.2/32, fd00::2/128\nMTU = 1280\nDNS = 1.1.1.1\n\n[Peer]\nPublicKey = {k}\nAllowedIPs = 0.0.0.0/0, ::/0\nEndpoint = 192.0.2.1:51820\nPersistentKeepalive = 25\n"
        );
        let c = parse(&text).unwrap();
        assert_eq!(c.addresses.len(), 2);
        assert_eq!(c.mtu, Some(1280));
        assert_eq!(c.peers[0].allowed, vec![(IpAddr::from([0, 0, 0, 0]), 0), ("::".parse().unwrap(), 0)]);
        assert!(parse("[Interface]\nPrivateKey = x\n").is_err());
    }
}

//! AmneziaWG through amneziawg-go inside the engine DLL, on a Wintun adapter made with the DLL's own Wintun copy
//! (no extra driver). Input is the AmneziaWG `.conf` core's generator emits; it becomes amneziawg-go's UAPI
//! text here, and the adapter gets the addresses, routes and DNS below.

use std::net::IpAddr;

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        NetworkManagement::{
            IpHelper::{
                ConvertInterfaceAliasToLuid, CreateUnicastIpAddressEntry, GetIpInterfaceEntry, InitializeIpInterfaceEntry,
                InitializeUnicastIpAddressEntry, MIB_IPINTERFACE_ROW, MIB_UNICASTIPADDRESS_ROW, SetIpInterfaceEntry,
            },
            Ndis::NET_LUID_LH,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
    },
    core::HSTRING,
};

use foxy_engine::wg::{self, Conf, cidr, obfuscation, uapi};

use crate::routes::{Route, add_route, cidr_row as route_row, set_dns, sockaddr};

pub struct Up<'a> {
    pub conf: &'a str,
    /// Routes into the tunnel (empty when a front router decides).
    pub routes: &'a [String],
    pub dns: &'a [String],
}



pub const ADAPTER: &str = "foxy-awg";
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
pub struct Tunnel {
    // Field order is drop order: routes, then the engine instance (which removes the adapter).
    _routes: Vec<Route>,
    inst: foxy_engine::Instance,
}

pub fn up(engine: &foxy_engine::Engine, u: Up<'_>) -> Result<Tunnel> {
    let mut c = wg::parse(u.conf)?;
    // Wintun's own default MTU is far above what fits in a UDP packet: always set one
    c.mtu = Some(c.mtu.unwrap_or(1420));
    let endpoints: Vec<(IpAddr, u16)> = c.peers.iter().map(|p| wg::resolve(&p.endpoint)).collect::<Result<_>>()?;
    let text = uapi(&c, &obfuscation(u.conf), &endpoints)?;
    let inst = engine.awg_start(ADAPTER, &text, c.mtu.unwrap_or(1420).into())?;
    let mut luid = NET_LUID_LH::default();
    // SAFETY: NUL-terminated alias, out-parameter.
    unsafe { ConvertInterfaceAliasToLuid(&HSTRING::from(ADAPTER), &mut luid) }.ok().context("find the AmneziaWG adapter")?;
    let routes = configure(luid, &c, &u)?;
    Ok(Tunnel { _routes: routes, inst })
}

/// Addresses, MTU, metrics, routes and DNS on a tunnel adapter.
pub fn configure(luid: NET_LUID_LH, c: &Conf, u: &Up<'_>) -> Result<Vec<Route>> {
    let mut routes = Vec::new();
    for &(ip, len) in &c.addresses {
        let mut row = MIB_UNICASTIPADDRESS_ROW::default();
        // SAFETY: row is valid.
        unsafe { InitializeUnicastIpAddressEntry(&mut row) };
        row.InterfaceLuid = luid;
        row.Address = sockaddr(ip, 0);
        row.OnLinkPrefixLength = len;
        row.DadState = windows::Win32::Networking::WinSock::IpDadStatePreferred;
        // SAFETY: row is fully set.
        unsafe { CreateUnicastIpAddressEntry(&row) }.ok().context("set the tunnel address")?;
    }
    for family in [AF_INET, AF_INET6] {
        let mut row = MIB_IPINTERFACE_ROW::default();
        // SAFETY: row is valid.
        unsafe { InitializeIpInterfaceEntry(&mut row) };
        row.Family = family;
        row.InterfaceLuid = luid;
        // SAFETY: as above.
        if unsafe { GetIpInterfaceEntry(&mut row) }.is_err() {
            continue;
        }
        row.DadTransmits = 0;
        row.SitePrefixLength = 0;
        if let Some(mtu) = c.mtu {
            row.NlMtu = mtu as u32;
        }
        // With routes: a low metric so they win. Behind a front router: a very high one, so the
        // fallback default routes below never attract unbound traffic.
        row.UseAutomaticMetric = false.into();
        row.Metric = if u.routes.is_empty() { 9000 } else { 5 };
        // SAFETY: as above.
        let _ = unsafe { SetIpInterfaceEntry(&mut row) };
    }
    for r in u.routes {
        routes.push(add_route(route_row(luid, cidr(r)?, None, 0))?);
    }
    if u.routes.is_empty() {
        // Front-router mode: sing-box binds its "tunnel" outbound to this adapter, and Windows only sends
        // an interface-bound socket where that interface has a route. Default routes at the highest
        // metric make the adapter usable without taking any traffic by themselves.
        for d in ["0.0.0.0/0", "::/0"] {
            if let Ok(r) = add_route(route_row(luid, cidr(d)?, None, 9000)) {
                routes.push(r);
            }
        }
    }
    if !u.dns.is_empty() {
        set_dns(luid, u.dns)?;
    }
    Ok(routes)
}

impl Tunnel {
    /// As for WireGuard: "connected" means the server answered a handshake.
    pub fn wait_handshake(&self, conf: &str) -> Result<()> {
        wg::nudge(&wg::parse(conf)?);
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

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    fn conf(extra: &str) -> String {
        let k = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        format!(
            "[Interface]\nPrivateKey = {k}\nAddress = 10.8.0.2/32\nJc = 4\nJmin = 40\nH4 = 5-9\n{extra}\n\
             [Peer]\nPublicKey = {k}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 192.0.2.1:51820\nPersistentKeepalive = 25\n"
        )
    }

    #[test]
    fn uapi_from_conf() {
        let text = conf("I1 = <b 0xc7><r 16>");
        let c = wg::parse(&text).unwrap();
        let u = uapi(&c, &obfuscation(&text), &[("192.0.2.1".parse().unwrap(), 51820)]).unwrap();
        assert!(u.starts_with(&format!("private_key={}\njc=4\njmin=40\nh4=5-9\ni1=<b 0xc7><r 16>\n", "07".repeat(32))), "{u}");
        assert!(u.contains("endpoint=192.0.2.1:51820\npersistent_keepalive_interval=25\nreplace_allowed_ips=true\nallowed_ip=0.0.0.0/0\n"));
    }

    #[test]
    fn values_cannot_inject_uapi_lines() {
        let c = wg::parse(&conf("")).unwrap();
        let bad = [("i1".to_string(), "<r 1>\nendpoint=203.0.113.1:1".to_string())];
        assert!(uapi(&c, &bad, &[("192.0.2.1".parse().unwrap(), 1)]).is_err());
        let zero = [("jc".to_string(), "0".to_string()), ("jmin".to_string(), "0".to_string())];
        let u = uapi(&c, &zero, &[("192.0.2.1".parse().unwrap(), 1)]).unwrap();
        assert!(!u.contains("jc=") && !u.contains("jmin="));
        // a [Peer] key named like an obfuscation key is not an interface value
        assert!(obfuscation("[Peer]\nJc = 9\n").is_empty());
    }

    /// Admin only, live: `foxy-awg` with a dummy peer (documentation addresses only, nothing real routed),
    /// address, MTU and DNS set, then torn down. Run elevated with `--ignored awg_smoke`.
    #[test]
    #[ignore]
    fn awg_smoke_adapter_up_and_gone() {
        use windows::Win32::{
            NetworkManagement::IpHelper::{GetIpInterfaceEntry, InitializeIpInterfaceEntry, MIB_IPINTERFACE_ROW},
            Networking::WinSock::AF_INET,
        };
        let dll = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engines/out/foxy-engine.dll");
        let engine = foxy_engine::Engine::load(&dll.canonicalize().unwrap()).unwrap();
        let k = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let text = format!(
            "[Interface]\nPrivateKey = {k}\nAddress = 192.0.2.2/32\nJc = 3\nJmin = 10\nJmax = 50\nH1 = 11\n\n\
             [Peer]\nPublicKey = {k}\nAllowedIPs = 192.0.2.0/24\nEndpoint = 198.51.100.1:51820\n"
        );
        let routes = ["192.0.2.0/24".to_string()];
        let dns = ["192.0.2.53".to_string()];
        let t = up(&engine, Up { conf: &text, routes: &routes, dns: &dns }).unwrap();
        assert!(crate::net::is_up(ADAPTER), "{ADAPTER} isn't up");
        let mut luid = NET_LUID_LH::default();
        // SAFETY: NUL-terminated alias; row initialised before use.
        let mtu = unsafe {
            ConvertInterfaceAliasToLuid(&HSTRING::from(ADAPTER), &mut luid).ok().unwrap();
            let mut row = MIB_IPINTERFACE_ROW::default();
            InitializeIpInterfaceEntry(&mut row);
            row.Family = AF_INET;
            row.InterfaceLuid = luid;
            GetIpInterfaceEntry(&mut row).ok().unwrap();
            row.NlMtu
        };
        assert_eq!(mtu, 1420);
        assert!(!t.inst.awg_handshaken(), "no server, so no handshake");
        eprintln!("smoke: {ADAPTER} up, MTU {mtu}");
        drop(t);
        // Windows removes the device asynchronously: allow a few seconds, inside this process
        let start = std::time::Instant::now();
        let exists = || {
            let mut l = NET_LUID_LH::default();
            // SAFETY: as above.
            unsafe { ConvertInterfaceAliasToLuid(&HSTRING::from(ADAPTER), &mut l) }.is_ok()
        };
        while exists() && start.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!exists(), "{ADAPTER} still exists 10 s after drop");
        eprintln!("smoke: {ADAPTER} removed after {} ms", start.elapsed().as_millis());
    }
}

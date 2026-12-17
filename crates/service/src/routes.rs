//! Routes and DNS the service sets: tunnel routes, bypass routes for server hosts (pinned to the
//! physical adapter), interface DNS. Everything added is removed on drop.

use std::net::{IpAddr, ToSocketAddrs};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        NetworkManagement::{
            IpHelper::{
                ConvertInterfaceAliasToLuid, CreateIpForwardEntry2, DNS_INTERFACE_SETTINGS,
                DNS_INTERFACE_SETTINGS_VERSION1, DNS_SETTING_NAMESERVER, DeleteIpForwardEntry2, GetBestRoute2,
                InitializeIpForwardEntry, MIB_IPFORWARD_ROW2, SetInterfaceDnsSettings,
            },
            Ndis::NET_LUID_LH,
        },
        Networking::WinSock::{AF_INET, AF_INET6, IN_ADDR, IN6_ADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET},
    },
    core::{GUID, HSTRING, PWSTR},
};

pub fn sockaddr(ip: IpAddr, port: u16) -> SOCKADDR_INET {
    let mut sa = SOCKADDR_INET::default();
    match ip {
        IpAddr::V4(v4) => {
            sa.Ipv4 = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: port.to_be(),
                sin_addr: IN_ADDR { S_un: windows::Win32::Networking::WinSock::IN_ADDR_0 { S_addr: u32::from(v4).to_be() } },
                sin_zero: [0; 8],
            }
        }
        IpAddr::V6(v6) => {
            sa.Ipv6 = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: port.to_be(),
                sin6_addr: IN6_ADDR { u: windows::Win32::Networking::WinSock::IN6_ADDR_0 { Byte: v6.octets() } },
                ..Default::default()
            }
        }
    }
    sa
}


/// A route we added; removed on drop.
pub struct Route(MIB_IPFORWARD_ROW2);

pub fn cidr_row(luid: NET_LUID_LH, (ip, len): (IpAddr, u8), next_hop: Option<SOCKADDR_INET>, metric: u32) -> MIB_IPFORWARD_ROW2 {
    let mut row = MIB_IPFORWARD_ROW2::default();
    // SAFETY: row is a valid struct.
    unsafe { InitializeIpForwardEntry(&mut row) };
    row.InterfaceLuid = luid;
    row.DestinationPrefix.Prefix = sockaddr(ip, 0);
    row.DestinationPrefix.PrefixLength = len;
    row.NextHop = next_hop.unwrap_or_else(|| {
        let mut nh = SOCKADDR_INET::default();
        nh.si_family = if ip.is_ipv4() { AF_INET } else { AF_INET6 };
        nh
    });
    row.Metric = metric;
    row
}

/// Adds the route and owns it. One left behind by a run that died mid-teardown is replaced, so this
/// session removes it again.
pub fn add_route(row: MIB_IPFORWARD_ROW2) -> Result<Route> {
    const ERROR_OBJECT_ALREADY_EXISTS: u32 = 5010;
    // SAFETY: row is fully initialised.
    let mut r = unsafe { CreateIpForwardEntry2(&row) };
    if r.0 == ERROR_OBJECT_ALREADY_EXISTS {
        // SAFETY: as above.
        unsafe {
            let _ = DeleteIpForwardEntry2(&row);
            r = CreateIpForwardEntry2(&row);
        }
    }
    r.ok().context("add route")?;
    Ok(Route(row))
}

impl Route {
    /// The destination address (for a bypass route: the server).
    pub fn dest(&self) -> IpAddr {
        let p = &self.0.DestinationPrefix.Prefix;
        // SAFETY: si_family says which member `sockaddr` filled.
        unsafe {
            if p.si_family == AF_INET {
                IpAddr::from(u32::from_be(p.Ipv4.sin_addr.S_un.S_addr).to_be_bytes())
            } else {
                IpAddr::from(p.Ipv6.sin6_addr.u.Byte)
            }
        }
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        // SAFETY: the row we added.
        let _ = unsafe { DeleteIpForwardEntry2(&self.0) };
    }
}


pub fn set_dns(luid: NET_LUID_LH, dns: &[String]) -> Result<()> {
    let dns = addresses(dns);
    if dns.is_empty() {
        return Ok(());
    }
    let mut guid = GUID::zeroed();
    // SAFETY: out-parameter.
    unsafe { windows::Win32::NetworkManagement::IpHelper::ConvertInterfaceLuidToGuid(&luid, &mut guid) }.ok()?;
    let mut list: Vec<u16> = dns.join(",").encode_utf16().chain(Some(0)).collect();
    let settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: DNS_SETTING_NAMESERVER as u64,
        NameServer: PWSTR(list.as_mut_ptr()),
        ..Default::default()
    };
    // SAFETY: settings points into `list`, alive for the call.
    unsafe { SetInterfaceDnsSettings(guid, &settings) }.ok().context("set tunnel DNS")?;
    Ok(())
}


/// Host routes for `hosts` via the next hop Windows uses for them right now (call before any TUN or
/// tunnel route takes over). Hostnames are resolved; an unroutable address family is skipped.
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
    for ip in ips {
        let mut best = MIB_IPFORWARD_ROW2::default();
        let mut src = SOCKADDR_INET::default();
        let dest = sockaddr(ip, 0);
        // SAFETY: out-parameters only.
        if unsafe { GetBestRoute2(None, 0, None, &dest, 0, &mut best, &mut src) }.is_err() {
            continue; // e.g. an AAAA record on an IPv4-only network
        }
        let len = if ip.is_ipv4() { 32 } else { 128 };
        out.push(add_route(cidr_row(best.InterfaceLuid, (ip, len), Some(best.NextHop), 0))?);
    }
    Ok(out)
}

/// The plain addresses in `dns`: an adapter's DNS can't be a DoH URL (the plan lists one when no TUN answers DNS).
fn addresses(dns: &[String]) -> Vec<String> {
    dns.iter().filter(|d| d.parse::<IpAddr>().is_ok()).cloned().collect()
}

/// Sets `dns` on the adapter named `alias`.
pub fn set_dns_by_alias(alias: &str, dns: &[String]) -> Result<()> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: alias is NUL-terminated.
    unsafe { ConvertInterfaceAliasToLuid(&HSTRING::from(alias), &mut luid) }.ok()?;
    set_dns(luid, dns)
}

/// `L3Routing::IpOnly`: the plan's routes on the L3 adapter (OpenVPN and RAS take none of the server's then).
pub fn alias_routes(alias: &str, cidrs: &[String]) -> Result<Vec<Route>> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: alias is NUL-terminated.
    unsafe { ConvertInterfaceAliasToLuid(&HSTRING::from(alias), &mut luid) }.ok()?;
    cidrs.iter().map(|c| add_route(cidr_row(luid, foxy_engine::wg::cidr(c)?, None, 0))).collect()
}

/// Front-router mode: sing-box binds its "tunnel" outbound to the L3 adapter, and Windows only sends an
/// interface-bound socket where that interface has a route. Default routes at the highest metric (and a
/// high interface metric) make the adapter usable without attracting any unbound traffic.
pub fn bound_exit_routes(alias: &str) -> Result<Vec<Route>> {
    use windows::Win32::{
        NetworkManagement::IpHelper::{GetIpInterfaceEntry, InitializeIpInterfaceEntry, MIB_IPINTERFACE_ROW, SetIpInterfaceEntry},
        Networking::WinSock::{AF_INET, AF_INET6},
    };
    let mut luid = NET_LUID_LH::default();
    // SAFETY: alias is NUL-terminated.
    unsafe { ConvertInterfaceAliasToLuid(&HSTRING::from(alias), &mut luid) }.ok()?;
    for family in [AF_INET, AF_INET6] {
        let mut row = MIB_IPINTERFACE_ROW::default();
        // SAFETY: row is valid and initialised.
        unsafe { InitializeIpInterfaceEntry(&mut row) };
        row.Family = family;
        row.InterfaceLuid = luid;
        // SAFETY: as above.
        if unsafe { GetIpInterfaceEntry(&mut row) }.is_err() {
            continue;
        }
        row.SitePrefixLength = 0;
        row.UseAutomaticMetric = false.into();
        row.Metric = 9000;
        // SAFETY: as above.
        let _ = unsafe { SetIpInterfaceEntry(&mut row) };
    }
    let mut out = Vec::new();
    for d in ["0.0.0.0/0", "::/0"] {
        let (ip, len) = foxy_engine::wg::cidr(d)?;
        if let Ok(r) = add_route(cidr_row(luid, (ip, len), None, 9000)) {
            out.push(r);
        }
    }
    Ok(out)
}

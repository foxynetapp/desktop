//! "Receive from another device" / "Send to a device" (core `share::receive`). The receiver is a LAN-only HTTP
//! server plus a UDP discovery listener that live while the Receive sheet is open; the sender finds receivers by
//! UDP broadcast and runs core's two-request exchange. Core decides everything (code, limits, crypto); this only
//! moves bytes. Received text is untrusted: the caller hands it to the Add flow's preview.

use anyhow::{Result, anyhow};
use foxy_core::share::receive::{self, Receiver, Send, SPAKE_RANDOM};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS randomness");
    b
}

pub struct ReceiveServer {
    listener: TcpListener,
    /// This device's LAN addresses: a connection that arrived on any other (Foxy's tunnel) is dropped.
    lan: Vec<IpAddr>,
    /// `None` when the discovery port is taken (another Foxy receiving): the QR still works, typing doesn't.
    udp: Option<UdpSocket>,
    receiver: Receiver,
    port: u16,
    /// The QR code's text.
    pub qr: String,
    /// The code under it, "4821 0937".
    pub shown: String,
}

impl ReceiveServer {
    /// TCP and discovery bind the wildcard address: with two networks (Ethernet and Wi-Fi) the peer may come in on
    /// either, and a socket bound to one address gets no broadcasts. Only connections that arrived on a LAN address
    /// are served, and core answers LAN peers only. The QR shows the first LAN address.
    pub fn start() -> Result<Self> {
        let lan: Vec<IpAddr> = lan_ips().into_iter().map(|(ip, _)| ip).collect();
        let ip = *lan.first().ok_or_else(|| anyhow!("no LAN address"))?;
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, receive::DISCOVERY_PORT))
            .inspect_err(|e| eprintln!("receive: discovery port {}: {e} (typed codes won't find this device)", receive::DISCOVERY_PORT))
            .ok();
        if let Some(u) = &udp {
            u.set_nonblocking(true)?;
        }
        let receiver = Receiver::new(random(), now_ms());
        Ok(Self { qr: receiver.qr(&ip.to_string(), port), shown: receiver.shown(), listener, lan, udp, receiver, port })
    }

    pub fn expires_ms(&self) -> i64 {
        self.receiver.expires_ms()
    }

    /// Blocks (a background thread) until text arrives; `None` when the code died or `stop` was set.
    pub fn run(mut self, stop: &AtomicBool) -> Option<String> {
        let mut dgram = [0u8; 64];
        while !stop.load(Ordering::Relaxed) && !self.receiver.closed(now_ms()) {
            let mut idle = true;
            if let Some(u) = &self.udp {
                if let Ok((n, peer)) = u.recv_from(&mut dgram) {
                    idle = false;
                    if let Some(a) = self.receiver.answer(&dgram[..n], peer.ip(), self.port, now_ms()) {
                        let _ = u.send_to(&a, peer);
                    }
                }
            }
            match self.listener.accept() {
                Ok((c, peer)) => {
                    idle = false;
                    // Limitation: one connection at a time with a 5 s read timeout; a slow LAN client delays others by 5 s
                    if let Some(r) = self.serve(c, peer.ip()) {
                        if r.received.is_some() || r.closed {
                            return r.received;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
            if idle {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        None
    }

    fn serve(&mut self, mut c: TcpStream, peer: IpAddr) -> Option<receive::Reply> {
        if !self.lan.contains(&c.local_addr().ok()?.ip()) {
            return None; // not on a LAN address: dropped unread
        }
        c.set_nonblocking(false).ok()?;
        c.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let buf = read_all(&mut c);
        let r = self.receiver.handle(&buf, peer, now_ms(), random::<SPAKE_RANDOM>());
        let _ = c.write_all(&r.response);
        Some(r)
    }
}

fn read_all(c: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while !receive::complete(&buf) {
        match c.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    buf
}

/// How one send went, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Sent,
    /// The text went out but its confirmation didn't come back: it may have arrived.
    Unconfirmed,
    /// A device answered but doesn't show that code (or it expired).
    WrongCode,
    /// Couldn't connect, or the device went away before the text was sent.
    Unreachable,
    /// No device answered the search.
    NoDevice,
}

/// "Send to a device" with a typed code: finds receivers on the LAN and sends `text` to the one that knows
/// `code`. Blocks (a background thread) for up to a few seconds. Not `Sent`: the best outcome of those tried.
pub fn send_typed(code: &str, text: &str) -> Outcome {
    let mut best = Outcome::NoDevice;
    for a in discover().into_iter().take(receive::MAX_RESPONDERS) {
        match send_to(a, code, text) {
            Outcome::Sent => return Outcome::Sent,
            o => best = best.min(o),
        }
    }
    best
}

/// The receivers that answered a broadcast probe, one per address.
pub fn discover() -> Vec<SocketAddr> {
    let Ok(u) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return Vec::new() };
    if u.set_broadcast(true).is_err() || u.set_read_timeout(Some(Duration::from_millis(250))).is_err() {
        return Vec::new();
    }
    let mut to = vec![Ipv4Addr::BROADCAST];
    // Windows sends 255.255.255.255 out of one adapter only: each LAN's own broadcast too
    for (ip, prefix) in lan_ips() {
        if let IpAddr::V4(ip) = ip {
            let mask = u32::MAX.checked_shl(32 - prefix as u32).unwrap_or(0);
            to.push(Ipv4Addr::from(u32::from(ip) | !mask));
        }
    }
    to.dedup();
    let mut found: Vec<SocketAddr> = Vec::new();
    let mut buf = [0u8; 64];
    let until = Instant::now() + Duration::from_millis(1500);
    let mut next_probe = Instant::now();
    while Instant::now() < until {
        if Instant::now() >= next_probe {
            for b in &to {
                let _ = u.send_to(receive::PROBE, (*b, receive::DISCOVERY_PORT));
            }
            next_probe += Duration::from_millis(500);
        }
        if let Ok((n, peer)) = u.recv_from(&mut buf) {
            if let Some(port) = receive::answered_port(&buf[..n]).filter(|_| receive::is_local(peer.ip())) {
                if !found.iter().any(|f| f.ip() == peer.ip()) {
                    found.push(SocketAddr::new(peer.ip(), port));
                }
            }
        }
    }
    found
}

/// One exchange with one receiver (also the scanned-QR path, with the QR's address and code).
pub fn send_to(addr: SocketAddr, code: &str, text: &str) -> Outcome {
    let Some((mut s, first)) = Send::start(code, random::<SPAKE_RANDOM>()) else { return Outcome::WrongCode };
    let Ok(Some(reply)) = exchange(addr, &first) else { return Outcome::Unreachable };
    let Some(second) = s.seal(&reply, text) else { return Outcome::WrongCode };
    // the text went out once the request is written: a lost reply is "may have arrived", not a failure
    match exchange(addr, &second) {
        Err(_) => Outcome::Unreachable,
        Ok(None) => Outcome::Unconfirmed,
        Ok(Some(r)) if s.done(&r) => Outcome::Sent,
        Ok(Some(_)) => Outcome::WrongCode,
    }
}

/// The reply, or `None` when it didn't come back whole. `Err`: couldn't connect or write the request.
fn exchange(addr: SocketAddr, request: &[u8]) -> std::io::Result<Option<Vec<u8>>> {
    let mut c = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
    c.set_read_timeout(Some(Duration::from_secs(5)))?;
    c.write_all(request)?;
    let reply = read_all(&mut c);
    Ok(receive::complete(&reply).then_some(reply))
}

/// This device's LAN addresses and their prefix lengths: the private IPv4s of up adapters that aren't Foxy's tunnel
/// (while connected, the default route is the tunnel, whose address the phone can't reach). Adapters with a gateway
/// first: the QR shows the first, and a host-only one (Hyper-V, WSL) has none.
#[cfg(windows)]
fn lan_ips() -> Vec<(IpAddr, u8)> {
    use windows::Win32::{
        NetworkManagement::IpHelper::{GAA_FLAG_INCLUDE_GATEWAYS, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH},
        NetworkManagement::Ndis::IfOperStatusUp,
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };
    let mut len = 32 * 1024u32;
    let mut buf = vec![0u8; len as usize];
    // SAFETY: buf/len describe a writable buffer.
    if unsafe { GetAdaptersAddresses(AF_INET.0 as u32, GAA_FLAG_INCLUDE_GATEWAYS, None, Some(buf.as_mut_ptr().cast()), &mut len) } != 0 {
        return Vec::new();
    }
    let mut found = Vec::new(); // (no gateway, ip, prefix)
    // SAFETY: a linked list inside buf, valid while buf lives.
    unsafe {
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(ad) = a.as_ref() {
            let name = ad.FriendlyName.to_string().unwrap_or_default().to_ascii_lowercase();
            if ad.OperStatus == IfOperStatusUp && !name.starts_with("foxy") {
                let mut u = ad.FirstUnicastAddress;
                while let Some(ua) = u.as_ref() {
                    let sa = ua.Address.lpSockaddr;
                    if !sa.is_null() && (*sa).sa_family == AF_INET {
                        let ip = IpAddr::from((*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes());
                        if receive::is_local(ip) && !ip.is_loopback() {
                            found.push((ad.FirstGatewayAddress.is_null(), ip, ua.OnLinkPrefixLength.min(32)));
                        }
                    }
                    u = ua.Next;
                }
            }
            a = ad.Next;
        }
    }
    found.sort_by_key(|f| f.0); // stable: adapter order within each group
    found.into_iter().map(|(_, ip, prefix)| (ip, prefix)).collect()
}

/// This device's LAN addresses and their prefix lengths: the private IPv4s of up interfaces that aren't a tunnel
/// (Foxy's `foxy*`, `tun*`, `wg*`), in the kernel's order.
#[cfg(not(windows))]
fn lan_ips() -> Vec<(IpAddr, u8)> {
    let mut found = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills a list freed below; every pointer is checked before use.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return found;
        }
        let mut a = head;
        while let Some(i) = a.as_ref() {
            let name = std::ffi::CStr::from_ptr(i.ifa_name).to_string_lossy();
            let up = i.ifa_flags & libc::IFF_UP as u32 != 0 && i.ifa_flags & libc::IFF_LOOPBACK as u32 == 0;
            let tunnel = ["foxy", "tun", "wg"].iter().any(|p| name.starts_with(p));
            if up && !tunnel && !i.ifa_addr.is_null() && (*i.ifa_addr).sa_family == libc::AF_INET as libc::sa_family_t && !i.ifa_netmask.is_null() {
                let ip = Ipv4Addr::from(u32::from_be((*(i.ifa_addr as *const libc::sockaddr_in)).sin_addr.s_addr));
                let mask = u32::from_be((*(i.ifa_netmask as *const libc::sockaddr_in)).sin_addr.s_addr);
                if receive::is_local(IpAddr::V4(ip)) {
                    found.push((IpAddr::V4(ip), mask.count_ones() as u8));
                }
            }
            a = i.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Over real sockets: a wrong code is refused and the right one arrives. Discovery isn't covered (a
    /// broadcast can't be asserted on every CI network); the phone ↔ desktop check covers it.
    #[test]
    fn a_typed_code_arrives_over_sockets() {
        let Ok(server) = ReceiveServer::start() else { return }; // no LAN on this machine
        let s = receive::scanned(&server.qr).unwrap();
        let addr = SocketAddr::new(s.host.parse().unwrap(), s.port);
        let code = server.shown.clone();
        let stop = AtomicBool::new(false);
        let sender = std::thread::spawn(move || (send_to(addr, "1111 1111", "nope"), send_to(addr, &code, "https://sub.example/x")));
        assert_eq!(server.run(&stop).as_deref(), Some("https://sub.example/x"));
        assert_eq!(sender.join().unwrap(), (Outcome::WrongCode, Outcome::Sent));
    }

    /// The listener is on 0.0.0.0, but a connection that arrived on an address that isn't a LAN one (here loopback,
    /// which core would serve) is dropped unread.
    #[test]
    fn only_lan_addresses_are_served() {
        let Ok(server) = ReceiveServer::start() else { return };
        let port = server.port;
        let code = server.shown.clone();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let rx = std::thread::spawn(move || server.run(&flag));
        let loopback = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
        assert_eq!(send_to(loopback, &code, "https://sub.example/x"), Outcome::Unreachable);
        stop.store(true, Ordering::Relaxed);
        assert_eq!(rx.join().unwrap(), None);
    }

    /// Hardware check: a receiver with no window; prints its QR text, waits for one send (up to 5 min).
    #[test]
    #[ignore]
    fn receive_once() {
        let server = ReceiveServer::start().unwrap();
        eprintln!("QR {}", server.qr);
        eprintln!("GOT {:?}", server.run(&AtomicBool::new(false)));
    }

    /// Hardware check: `FOXY_TX_CODE="8042 7802" cargo test -p foxy -- --ignored to_a_real_receiver` with
    /// another device showing that code on the same Wi-Fi (exercises discovery).
    #[test]
    #[ignore]
    fn to_a_real_receiver() {
        let code = std::env::var("FOXY_TX_CODE").unwrap();
        let found = discover();
        eprintln!("found {found:?}");
        assert_eq!(Outcome::Sent, send_typed(&code, "vless://11111111-2222-3333-4444-555555555555@203.0.113.7:443?security=tls&sni=example.com&type=tcp#From%20desktop"));
    }
}

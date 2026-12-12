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
    /// Binds TCP to this device's LAN address only (never 0.0.0.0). Discovery binds the wildcard address,
    /// because a socket bound to one address doesn't get broadcasts; core answers LAN peers only.
    pub fn start() -> Result<Self> {
        let (ip, _) = lan_ip().ok_or_else(|| anyhow!("no LAN address"))?;
        let listener = TcpListener::bind((ip, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, receive::DISCOVERY_PORT)).ok();
        if let Some(u) = &udp {
            u.set_nonblocking(true)?;
        }
        let receiver = Receiver::new(random(), now_ms());
        Ok(Self { qr: receiver.qr(&ip.to_string(), port), shown: receiver.shown(), listener, udp, receiver, port })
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

/// "Send to a device" with a typed code: finds receivers on the LAN and sends `text` to the one that knows
/// `code`. Blocks (a background thread) for up to a few seconds. `false`: no device on the LAN took it.
pub fn send_typed(code: &str, text: &str) -> bool {
    discover().into_iter().take(receive::MAX_RESPONDERS).any(|a| send_to(a, code, text))
}

/// The receivers that answered a broadcast probe, one per address.
pub fn discover() -> Vec<SocketAddr> {
    let Ok(u) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return Vec::new() };
    if u.set_broadcast(true).is_err() || u.set_read_timeout(Some(Duration::from_millis(250))).is_err() {
        return Vec::new();
    }
    let mut to = vec![Ipv4Addr::BROADCAST];
    if let Some((IpAddr::V4(ip), prefix)) = lan_ip() {
        let mask = u32::MAX.checked_shl(32 - prefix as u32).unwrap_or(0);
        to.push(Ipv4Addr::from(u32::from(ip) | !mask)); // Windows sends 255.255.255.255 out of one adapter only
    }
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
pub fn send_to(addr: SocketAddr, code: &str, text: &str) -> bool {
    let Some((mut s, first)) = Send::start(code, random::<SPAKE_RANDOM>()) else { return false };
    let Some(reply) = exchange(addr, &first) else { return false };
    let Some(second) = s.seal(&reply, text) else { return false };
    exchange(addr, &second).is_some_and(|r| s.done(&r))
}

fn exchange(addr: SocketAddr, request: &[u8]) -> Option<Vec<u8>> {
    let mut c = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    c.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    c.write_all(request).ok()?;
    Some(read_all(&mut c))
}

/// This device's LAN address and its prefix length: the private IPv4 of an up adapter with a gateway that isn't
/// Foxy's tunnel (while connected, the default route is the tunnel, whose address the phone can't reach).
#[cfg(windows)]
fn lan_ip() -> Option<(IpAddr, u8)> {
    use windows::Win32::{
        NetworkManagement::IpHelper::{GAA_FLAG_INCLUDE_GATEWAYS, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH},
        NetworkManagement::Ndis::IfOperStatusUp,
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };
    let mut len = 32 * 1024u32;
    let mut buf = vec![0u8; len as usize];
    // SAFETY: buf/len describe a writable buffer.
    if unsafe { GetAdaptersAddresses(AF_INET.0 as u32, GAA_FLAG_INCLUDE_GATEWAYS, None, Some(buf.as_mut_ptr().cast()), &mut len) } != 0 {
        return None;
    }
    // SAFETY: a linked list inside buf, valid while buf lives.
    unsafe {
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(ad) = a.as_ref() {
            let name = ad.FriendlyName.to_string().unwrap_or_default().to_ascii_lowercase();
            if ad.OperStatus == IfOperStatusUp && !ad.FirstGatewayAddress.is_null() && !name.starts_with("foxy") {
                let mut u = ad.FirstUnicastAddress;
                while let Some(ua) = u.as_ref() {
                    let sa = ua.Address.lpSockaddr;
                    if !sa.is_null() && (*sa).sa_family == AF_INET {
                        let ip = IpAddr::from((*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes());
                        if receive::is_local(ip) && !ip.is_loopback() {
                            return Some((ip, ua.OnLinkPrefixLength.min(32)));
                        }
                    }
                    u = ua.Next;
                }
            }
            a = ad.Next;
        }
    }
    None
}

/// The route the OS would pick (a UDP connect sends nothing).
// Limitation: on Linux, while a full tunnel is up this is the tunnel's address, and the prefix is assumed /24.
#[cfg(not(windows))]
fn lan_ip() -> Option<(IpAddr, u8)> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some((s.local_addr().ok()?.ip(), 24)).filter(|(ip, _)| receive::is_local(*ip) && !ip.is_loopback())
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
        assert_eq!(sender.join().unwrap(), (false, true));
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
        assert!(send_typed(&code, "vless://11111111-2222-3333-4444-555555555555@203.0.113.7:443?security=tls&sni=example.com&type=tcp#From%20desktop"));
    }
}

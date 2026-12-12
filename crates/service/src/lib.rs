//! foxy-service internals, split from the binary so e2e tests can drive them.

/// The adapter of an L3 tunnel the service runs itself (core's `Slots.tunnel_if`): AmneziaWG on amneziawg-go,
/// the system VPNs on RAS (Windows) or the userspace PPP device (Linux). Every other protocol runs inside sing-box
/// or Xray.
pub fn l3_adapter(protocol: &str) -> Option<&'static str> {
    match protocol {
        "amneziawg" => Some(awg::ADAPTER),
        "ikev2" | "l2tp" | "sstp" | "pptp" => Some(sysvpn::ADAPTER),
        _ => None,
    }
}

/// A failure the user can fix, worded by the service itself: the app shows it in place of the generic diagnosis.
#[derive(Debug)]
pub struct Hint(pub String);

impl std::fmt::Display for Hint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Hint {}

// The session, its plans and its runner are shared; the OS-facing leaves have one file per OS.
pub mod killswitch;
pub mod logs;
pub mod plan;
pub mod runner;
pub mod session;

#[cfg(windows)]
pub mod acl;
#[cfg_attr(not(windows), path = "linux/awg.rs")]
pub mod awg;
#[cfg_attr(not(windows), path = "linux/net.rs")]
pub mod net;
#[cfg_attr(not(windows), path = "linux/pipe.rs")]
pub mod pipe;
#[cfg_attr(not(windows), path = "linux/portable.rs")]
pub mod portable;
#[cfg_attr(not(windows), path = "linux/routes.rs")]
pub mod routes;
#[cfg(windows)]
pub mod userdata;
/// The system VPN types: Windows RAS, or userspace SSTP on Linux.
#[cfg_attr(windows, path = "ras.rs")]
#[cfg_attr(not(windows), path = "linux/sysvpn.rs")]
pub mod sysvpn;

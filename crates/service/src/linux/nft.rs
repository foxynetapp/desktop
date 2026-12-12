//! The kill switch on Linux: one nftables table, `inet foxy`, so turning it off is one delete. It holds through a
//! service crash (kernel state) but not a reboot. Limitation: a program can't be matched by path here, so
//! [`Rule::PermitApp`] becomes "processes running as root" (the service and its engines); the app's own requests
//! (a subscription refresh with no tunnel up) are blocked while it holds. IKE and the PPP helpers run as root.

use std::{io::Write, process::Command};

use anyhow::{Context, Result, bail};

use super::Rule;

const TABLE: &str = "inet foxy";

/// The nft script for `rules` (output only: what leaves this machine).
pub fn script(rules: &[Rule]) -> String {
    let mut body = Vec::new();
    let mut app = false;
    for r in rules {
        match r {
            Rule::PermitLoopback => body.push("oif \"lo\" accept".to_string()),
            Rule::PermitV4 { net, prefix } => body.push(format!("ip daddr {}/{prefix} accept", std::net::Ipv4Addr::from(*net))),
            Rule::PermitV6 { net, prefix } => body.push(format!("ip6 daddr {}/{prefix} accept", std::net::Ipv6Addr::from(*net))),
            Rule::PermitUdpRemotePort(p) => body.push(format!("udp dport {p} accept")),
            Rule::PermitApp(_) if !app => {
                app = true;
                body.push("meta skuid 0 accept".into());
            }
            Rule::PermitApp(_) => {}
            Rule::PermitInterface(i) if !i.is_empty() => body.push(format!("oifname \"{}\" accept", i.replace('"', ""))),
            Rule::PermitInterface(_) => {}
            Rule::BlockAll => {
                // kernel IPsec (IKEv2, L2TP/IPsec): what a policy encrypts, then the ESP and NAT-T packets it makes.
                // Both keep the sending program's uid, so the root rule above doesn't cover them.
                body.push("rt ipsec exists accept".into());
                body.push("meta l4proto esp accept".into());
                body.push("udp dport 4500 accept".into());
                body.push("reject".into());
            }
        }
    }
    format!(
        "table {TABLE}\ndelete table {TABLE}\ntable {TABLE} {{\n  chain output {{\n    type filter hook output priority 0; policy accept;\n    {}\n  }}\n}}\n",
        body.join("\n    ")
    )
}

pub fn enable(rules: &[Rule]) -> Result<()> {
    let mut child = Command::new("nft").args(["-f", "-"]).stdin(std::process::Stdio::piped()).spawn().context("run nft")?;
    child.stdin.take().context("nft stdin")?.write_all(script(rules).as_bytes())?;
    let st = child.wait()?;
    if !st.success() {
        bail!("nft: {st}");
    }
    Ok(())
}

pub fn disable() -> Result<()> {
    // a missing table is fine: nothing to remove
    let _ = Command::new("nft").args(["delete", "table", "inet", "foxy"]).status().context("run nft")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Config, rules};

    #[test]
    fn the_script_permits_then_rejects() {
        let s = super::script(&rules(&Config { install_dir: "/usr/lib/foxy".into(), tun_alias: "foxy-tun".into() }));
        assert!(s.starts_with("table inet foxy\ndelete table inet foxy\n"));
        assert!(s.contains("ip daddr 192.168.0.0/16 accept") && s.contains("ip6 daddr fe80::/10 accept"));
        assert_eq!(s.matches("meta skuid 0 accept").count(), 1);
        assert!(s.contains("oifname \"foxy-tun\" accept"));
        assert!(s.contains("rt ipsec exists accept") && s.contains("meta l4proto esp accept"));
        assert!(s.trim_end().ends_with("reject\n  }\n}"), "{s}");
    }

    /// Needs root and nftables (CI's container): `cargo test -p foxy-service -- --ignored nft_applies`.
    #[test]
    #[ignore]
    fn nft_applies_and_goes() {
        let rules = rules(&Config { install_dir: "/usr/lib/foxy".into(), tun_alias: "foxy-tun".into() });
        super::enable(&rules).unwrap();
        super::enable(&rules).unwrap(); // again: replaces, never stacks
        let out = std::process::Command::new("nft").args(["list", "table", "inet", "foxy"]).output().unwrap();
        let listed = String::from_utf8_lossy(&out.stdout);
        assert_eq!(listed.matches("hook output").count(), 1, "{listed}");
        super::disable().unwrap();
        assert!(!std::process::Command::new("nft").args(["list", "table", "inet", "foxy"]).status().unwrap().success());
        super::disable().unwrap(); // nothing left: still fine
    }
}

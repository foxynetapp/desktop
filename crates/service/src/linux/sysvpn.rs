//! System VPN types on Linux:
//! - SSTP runs in userspace inside the engine library (TLS + PPP on the `foxy-ppp` TUN device).
//! - IKEv2 uses the system's strongSwan: charon, driven with `swanctl`, with kernel IPsec bound to an XFRM interface
//!   named `foxy-ppp` (its `if_id`), so routes, DNS and a front router use one device for every type here.
//! - L2TP/IPsec uses strongSwan (IKEv1, transport mode) for IPsec, then kl2tpd (go-l2tp, kernel L2TP) or else
//!   xl2tpd, and pppd, for L2TP and PPP; kl2tpd first, as NetworkManager-l2tp does.
//! - PPTP uses pppd with pptp-linux.
//!
//! These packages are optional. A connect that needs a missing one fails with a reason naming the package.
//! Limitation: `swanctl --load-all` replaces the connections and secrets the system's charon has loaded. Foxy's
//! own config is loaded while connected, and the system's (`/etc/swanctl`) is put back on disconnect.

use std::{
    io::Write,
    net::ToSocketAddrs,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow};
use foxy_core::{
    module::system_vpn::{Ikev2Auth, Kind, PppAuth, Profile},
    session::FailKind,
};

use crate::routes::{self, Route};

pub const ADAPTER: &str = "foxy-ppp";
/// Our private files (configs with secrets): root only, removed on disconnect.
const RUN_DIR: &str = "/run/foxy-vpn";
const CONN: &str = "foxy";

type Fail = (FailKind, anyhow::Error);

pub struct Tunnel {
    // Field order is drop order: routes first, then the link.
    _routes: Vec<Route>,
    link: Link,
}

enum Link {
    Sstp(foxy_engine::Instance),
    /// L2TP or PPTP: pppd (started by kl2tpd or xl2tpd for L2TP), over an IPsec SA for L2TP.
    Ppp { ppp: Proc, _ipsec: Option<Ipsec>, _gre: Option<FirewalldGre>, _dir: RunDir },
    Ike { ipsec: Ipsec, _xfrm: Xfrm, _dir: RunDir },
}

impl Tunnel {
    /// False once the link went (the PPP device goes with pppd or the engine).
    pub fn alive(&self) -> bool {
        match &self.link {
            Link::Sstp(_) | Link::Ppp { .. } => crate::net::is_up(ADAPTER),
            Link::Ike { ipsec, .. } => ipsec.established(),
        }
    }
}

/// Connects `config` (core's profile JSON). `front_router`: a sing-box TUN owns routes and DNS; otherwise the
/// tunnel takes the default route (two /1 halves, so the system's own default stays for the bypass routes).
pub fn up(engine: &foxy_engine::Engine, config: &str, front_router: bool, dns: &[String]) -> Result<Tunnel, Fail> {
    let start_err = |e: anyhow::Error| (FailKind::EngineStart, e);
    let p: Profile = serde_json::from_str(config).map_err(|e| start_err(e.into()))?;
    let addr = (p.host.as_str(), p.port())
        .to_socket_addrs()
        .context("resolve the server")
        .and_then(|mut a| a.find(|a| a.is_ipv4()).context("the server has no IPv4 address"))
        .map_err(|e| (FailKind::DnsFailed, e))?;
    let ip = addr.ip().to_string();
    // a previous session's pppd may still be tearing foxy-ppp down: the new one can't take the name until it's gone
    let gone = Instant::now() + Duration::from_secs(10);
    while Path::new(&format!("/sys/class/net/{ADAPTER}")).exists() && Instant::now() < gone {
        std::thread::sleep(Duration::from_millis(100));
    }
    let link = match p.kind {
        Kind::Sstp => Link::Sstp(engine.sstp_start(config, &addr.to_string()).map_err(|e| (sstp_fail_kind(&e), e))?),
        Kind::Ikev2 => {
            need("swanctl")?;
            let dir = RunDir::new()?;
            let xfrm = Xfrm::add().map_err(start_err)?;
            let ipsec = Ipsec::up(&ikev2_conf(&p, &ip)?, 2)?;
            // the virtual IP the server gave us goes on our device, so what leaves through it has that source
            let vip = ipsec.virtual_ip().ok_or_else(|| (FailKind::Unreachable, anyhow!("the server gave no virtual IP")))?;
            xfrm.address(&vip).map_err(start_err)?;
            Link::Ike { ipsec, _xfrm: xfrm, _dir: dir }
        }
        Kind::L2tp => {
            need("pppd")?; // the L2TP daemon starts it
            let kl2tpd = which("kl2tpd").filter(|_| kernel_l2tp());
            if kl2tpd.is_none() && which("xl2tpd").is_none() {
                // kl2tpd without the kernel's L2TP modules, or no L2TP daemon at all
                let fix = if which("kl2tpd").is_some() { "the kernel's L2TP modules (kernel-modules-extra on Fedora)" } else { package("l2tpd", distro()) };
                return Err((FailKind::EngineStart, crate::Hint(format!("This connection needs an L2TP daemon (kl2tpd or xl2tpd). Install {fix} and connect again.")).into()));
            }
            // both daemons send from UDP 1701 (what the IPsec policy covers); a system xl2tpd service often holds it
            if std::net::UdpSocket::bind(("0.0.0.0", 1701)).is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse) {
                let hint = "UDP port 1701, which L2TP needs, is in use by another program, often the system's xl2tpd service. Stop it (sudo systemctl stop xl2tpd) and connect again.";
                return Err((FailKind::EngineStart, crate::Hint(hint.into()).into()));
            }
            let dir = RunDir::new()?;
            // no PSK: L2TP without IPsec, as core allows
            let ipsec = if p.psk.is_empty() { None } else { Some(Ipsec::up(&l2tp_conf(&p, &ip)?, 1)?) };
            dir.write("options.l2tpd", &ppp_options(&p)?)?;
            let ppp = match kl2tpd {
                Some(k) => {
                    // kl2tpd splits pppd_args on whitespace: pppd reads the quoted options from the file itself
                    dir.write("pppd_args", &format!("file {}\n", dir.path("options.l2tpd")))?;
                    dir.write("kl2tpd.toml", &kl2tpd_conf(&ip, &dir.path("pppd_args")))?;
                    let mut cmd = Command::new(k);
                    cmd.args(["-config", &dir.path("kl2tpd.toml")]);
                    let ppp = Proc::spawn(cmd).map_err(start_err)?;
                    // it writes no pid file: ours, so cleanup() finds it after a crash
                    dir.write("kl2tpd.pid", &ppp.0.id().to_string())?;
                    ppp
                }
                None => {
                    dir.write(
                        "xl2tpd.conf",
                        &format!(
                            "[global]\nport = 1701\n\n[lac {CONN}]\nlns = {ip}\npppoptfile = {}\nlength bit = yes\nautodial = yes\nredial = no\nppp debug = no\n",
                            dir.path("options.l2tpd")
                        ),
                    )?;
                    let mut cmd = Command::new(need("xl2tpd")?);
                    cmd.args(["-D", "-c", &dir.path("xl2tpd.conf"), "-p", &dir.path("xl2tpd.pid"), "-C", &dir.path("l2tp-control")]);
                    Proc::spawn(cmd).map_err(start_err)?
                }
            };
            Link::Ppp { ppp, _ipsec: ipsec, _gre: None, _dir: dir }
        }
        Kind::Pptp => {
            let pppd = need("pppd")?;
            let pptp = need("pptp")?;
            let dir = RunDir::new()?;
            let gre = FirewalldGre::allow(&dir, &ip)?;
            dir.write("options.pptp", &format!("{}require-mppe-128\n", ppp_options(&p)?))?;
            let mut cmd = Command::new(pppd);
            cmd.args(["nodetach", "logfd", "2", "pty", &format!("{} {ip} --nolaunchpppd", pptp.display()), "file", &dir.path("options.pptp")]);
            let ppp = Proc::spawn(cmd).map_err(start_err)?;
            Link::Ppp { ppp, _ipsec: None, _gre: gre, _dir: dir }
        }
    };
    let mut t = Tunnel { _routes: Vec::new(), link };
    if let Link::Ppp { ppp, .. } = &mut t.link {
        wait_ppp(ppp)?;
    }
    if !front_router {
        t._routes = routes::alias_routes(ADAPTER, &["0.0.0.0/1".into(), "128.0.0.0/1".into()]).map_err(start_err)?;
        // the server's DNS from PPP (IPCP), unless the plan names others
        let pushed = match &t.link {
            Link::Sstp(i) => i.ppp_info().and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok()).and_then(|v| {
                v["dns"].as_array().map(|a| a.iter().filter_map(|d| d.as_str().map(str::to_string)).collect())
            }),
            Link::Ppp { .. } => std::fs::read_to_string("/etc/ppp/resolv.conf").ok().map(|t| nameservers(&t)),
            // charon's resolve plugin applies the server's DNS itself
            Link::Ike { .. } => None,
        }
        .unwrap_or_default();
        let dns = if dns.is_empty() { &pushed[..] } else { dns };
        if !dns.is_empty() {
            routes::set_dns_by_alias(ADAPTER, dns).map_err(start_err)?;
        }
    }
    Ok(t)
}

/// After a crash: our IPsec config is unloaded (the system's goes back) and a stray L2TP daemon ends.
pub fn cleanup() {
    if !Path::new(RUN_DIR).exists() {
        return;
    }
    remove_swanctl_files();
    restore_swanctl();
    if let Ok(rule) = std::fs::read_to_string(Path::new(RUN_DIR).join(GRE_RULE)) {
        firewalld_rule("--remove-rich-rule", &rule);
    }
    let _ = Command::new("ip").args(["link", "del", ADAPTER]).stderr(Stdio::null()).status();
    for f in ["xl2tpd.pid", "kl2tpd.pid"] {
        if let Some(pid) = std::fs::read_to_string(Path::new(RUN_DIR).join(f)).ok().and_then(|p| p.trim().parse::<i32>().ok()) {
            // SAFETY: a plain signal; the pid comes from our own root-only folder.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    let _ = std::fs::remove_dir_all(RUN_DIR);
}

const GRE_RULE: &str = "firewalld-gre";

/// firewalld (Fedora's default) drops the server's GRE, PPTP's data channel: a runtime-only rule lets that one server
/// through while connected. Our own nftables table can't do it, since firewalld's drop still applies.
struct FirewalldGre(String);

impl FirewalldGre {
    fn allow(dir: &RunDir, server: &str) -> Result<Option<Self>, Fail> {
        let running = which("firewall-cmd").is_some_and(|f| Command::new(f).arg("--state").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()));
        if !running {
            return Ok(None);
        }
        let rule = gre_rule(server);
        dir.write(GRE_RULE, &rule)?;
        firewalld_rule("--add-rich-rule", &rule);
        Ok(Some(FirewalldGre(rule)))
    }
}

impl Drop for FirewalldGre {
    fn drop(&mut self) {
        firewalld_rule("--remove-rich-rule", &self.0);
    }
}

/// The SSTP engine prefixes a refused server certificate (see `engines/go/sstp.go`); anything else didn't get through.
fn sstp_fail_kind(e: &anyhow::Error) -> FailKind {
    if e.to_string().starts_with("server certificate:") { FailKind::ServerCertificate } else { FailKind::Unreachable }
}

fn gre_rule(server: &str) -> String {
    format!("rule family=\"ipv4\" source address=\"{server}\" protocol value=\"gre\" accept")
}

fn firewalld_rule(op: &str, rule: &str) {
    if let Some(f) = which("firewall-cmd") {
        let _ = Command::new(f).args(["-q", &format!("{op}={rule}")]).stderr(Stdio::null()).status();
    }
}

fn wait_ppp(ppp: &mut Proc) -> Result<(), Fail> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if crate::net::is_up(ADAPTER) {
            return Ok(());
        }
        if !ppp.running() {
            return Err((FailKind::Unreachable, anyhow!("the PPP link ended before it came up (wrong credentials, or the server refused it)")));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err((FailKind::Unreachable, anyhow!("no PPP link within 30 s")))
}

/// pppd options shared by L2TP and PPTP. The password lives in this root-only file, never on a command line.
fn ppp_options(p: &Profile) -> Result<String, Fail> {
    let refuse = match (p.kind, p.ppp_auth) {
        // PPTP's encryption (MPPE) needs MS-CHAPv2
        (Kind::Pptp, _) | (_, PppAuth::Mschapv2) => "refuse-pap\nrefuse-chap\nrefuse-mschap\nrefuse-eap\n",
        (_, PppAuth::Chap) => "refuse-pap\nrefuse-mschap\nrefuse-mschap-v2\nrefuse-eap\n",
        (_, PppAuth::Pap) => "refuse-chap\nrefuse-mschap\nrefuse-mschap-v2\nrefuse-eap\n",
    };
    Ok(format!(
        "ifname {ADAPTER}\nnoauth\nnodefaultroute\nusepeerdns\nnoipdefault\nipcp-accept-local\nipcp-accept-remote\nmtu 1400\nmru 1400\nlcp-echo-interval 10\nlcp-echo-failure 4\nlcp-max-terminate 1\nname {}\npassword {}\n{refuse}",
        quoted(&p.username)?,
        quoted(&p.password)?
    ))
}

/// kl2tpd needs the kernel's L2TP over netlink, which isn't loaded on demand (Fedora ships it in
/// kernel-modules-extra): without it, xl2tpd.
fn kernel_l2tp() -> bool {
    which("modprobe").is_some_and(|m| Command::new(m).args(["-q", "l2tp_ppp"]).stderr(Stdio::null()).status().is_ok_and(|s| s.success()))
}

/// kl2tpd's config: one L2TPv2 tunnel from UDP port 1701 (what the IPsec policy covers) with one PPP session.
fn kl2tpd_conf(ip: &str, pppd_args: &str) -> String {
    format!(
        "[tunnel.{CONN}]\npeer = \"{ip}:1701\"\nlocal = \"0.0.0.0:1701\"\nversion = \"l2tpv2\"\nencap = \"udp\"\n\n[tunnel.{CONN}.session.{CONN}]\npseudowire = \"ppp\"\npppd_args = \"{pppd_args}\"\n"
    )
}

/// A value for pppd options or swanctl.conf: both take a double-quoted string with backslash escapes.
fn quoted(s: &str) -> Result<String, Fail> {
    if s.contains(['\n', '\r', '\0']) {
        return Err((FailKind::EngineStart, anyhow!("a credential or identity holds a line break")));
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

fn ikev2_conf(p: &Profile, ip: &str) -> Result<String, Fail> {
    let remote_id = if p.remote_id.is_empty() { &p.host } else { &p.remote_id };
    let id = |s: &str| -> Result<String, Fail> { Ok(if s.is_empty() { String::new() } else { format!("\n      id = {}", quoted(s)?) }) };
    let (local, remote, secret) = match p.ikev2_auth {
        Ikev2Auth::EapMschapv2 => (
            format!("auth = eap-mschapv2\n      eap_id = {}", quoted(&p.username)?),
            format!("auth = pubkey{}", id(remote_id)?),
            format!("eap-{CONN} {{\n    id = {}\n    secret = {}\n  }}", quoted(&p.username)?, quoted(&p.password)?),
        ),
        Ikev2Auth::Psk => (format!("auth = psk{}", id(&p.local_id)?), format!("auth = psk{}", id(&p.remote_id)?), format!("ike-{CONN} {{\n    secret = {}\n  }}", quoted(&p.psk)?)),
    };
    Ok(format!(
        "connections {{\n  {CONN} {{\n    version = 2\n    remote_addrs = {ip}\n    vips = 0.0.0.0\n    proposals = default, aes256-sha256-modp2048, aes256-sha1-modp2048, aes256-sha1-modp1024\n    local {{\n      {local}\n    }}\n    remote {{\n      {remote}\n    }}\n    children {{\n      {CONN} {{\n        remote_ts = 0.0.0.0/0\n        if_id_in = {XFRM_ID}\n        if_id_out = {XFRM_ID}\n        esp_proposals = default, aes256-sha256, aes256-sha1, aes128-sha1\n      }}\n    }}\n  }}\n}}\nsecrets {{\n  {secret}\n}}\n"
    ))
}

fn l2tp_conf(p: &Profile, ip: &str) -> Result<String, Fail> {
    Ok(format!(
        "connections {{\n  {CONN} {{\n    version = 1\n    remote_addrs = {ip}\n    proposals = aes256-sha1-modp2048, aes128-sha1-modp2048, aes256-sha1-modp1024, aes128-sha1-modp1024, default\n    local {{\n      auth = psk\n    }}\n    remote {{\n      auth = psk\n    }}\n    children {{\n      {CONN} {{\n        mode = transport\n        local_ts = dynamic[udp/l2f]\n        remote_ts = dynamic[udp/l2f]\n        esp_proposals = aes256-sha1, aes128-sha1, default\n      }}\n    }}\n  }}\n}}\nsecrets {{\n  ike-{CONN} {{\n    secret = {}\n  }}\n}}\n",
        quoted(&p.psk)?
    ))
}

/// The system's charon with our connection loaded and initiated. Dropping it ends the SA and puts the system's
/// own swanctl config back.
struct Ipsec;

/// Our swanctl.conf and the CA copies sit in the system's swanctl folder: Ubuntu's AppArmor profile lets swanctl
/// read nothing else (no symlinks out either). Fedora's swanctl reads /etc/strongswan/swanctl.
fn swanctl_etc() -> PathBuf {
    let fedora = Path::new("/etc/strongswan/swanctl");
    if fedora.is_dir() { fedora.into() } else { "/etc/swanctl".into() }
}
const CA_PREFIX: &str = "foxy-";

impl Ipsec {
    fn up(conf: &str, ike_version: u8) -> Result<Self, Fail> {
        let start_err = |e: anyhow::Error| (FailKind::EngineStart, e);
        let swanctl = need("swanctl")?;
        // charon refuses IKEv1 before any SA exists, so swanctl's answer never says why
        if ike_version == 1 && charon_lacks_ikev1() {
            return Err(start_err(
                crate::Hint("This system's strongSwan was built without IKEv1, which L2TP/IPsec needs. Install a strongSwan build with IKEv1 (--enable-ikev1) to use L2TP here.".into()).into(),
            ));
        }
        ensure_charon(&swanctl)?;
        // EAP logins need charon's eap-identity and eap-mschapv2 plugins, which Debian and Ubuntu ship apart
        if conf.contains("auth = eap-mschapv2")
            && let Ok(o) = Command::new(&swanctl).arg("--stats").output()
            && lacks_eap(&String::from_utf8_lossy(&o.stdout))
        {
            let pkg = package("eap", distro());
            return Err(start_err(crate::Hint(format!("This connection needs strongSwan's EAP plugins. Install {pkg} and connect again.")).into()));
        }
        // the system's CA certificates beside the system's own, so a server certificate can be checked
        let etc = swanctl_etc();
        let x509ca = etc.join("x509ca");
        std::fs::create_dir_all(&x509ca).map_err(|e| start_err(e.into()))?;
        copy_system_cas(&x509ca);
        let file = etc.join("foxy.conf");
        write_private(&file, conf).map_err(start_err)?;
        let me = Ipsec;
        let (ok, out) = me.swanctl(&["--load-all", "--noprompt", "--file", &file.to_string_lossy()]).map_err(start_err)?;
        if !ok {
            return Err(start_err(anyhow!("swanctl --load-all: {}", last_lines(&out))));
        }
        let (ok, out) = me.swanctl(&["--initiate", "--child", CONN, "--timeout", "30"]).map_err(start_err)?;
        if !ok {
            return Err((FailKind::Unreachable, anyhow!("IPsec didn't come up: {}", last_lines(&out))));
        }
        Ok(me)
    }

    fn swanctl(&self, args: &[&str]) -> anyhow::Result<(bool, String)> {
        let out = Command::new(which("swanctl").context("swanctl")?).args(args).output().context("run swanctl")?;
        Ok((out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))))
    }

    /// The virtual IP from `--list-sas`: "local  'id' @ 10.0.0.2[4500] [10.66.0.1]".
    fn virtual_ip(&self) -> Option<String> {
        let (_, out) = self.swanctl(&["--list-sas", "--ike", CONN]).ok()?;
        virtual_ip(&out)
    }

    fn established(&self) -> bool {
        self.swanctl(&["--list-sas", "--ike", CONN]).is_ok_and(|(ok, out)| ok && out.contains("ESTABLISHED") && out.contains("INSTALLED"))
    }
}

impl Drop for Ipsec {
    fn drop(&mut self) {
        let _ = self.swanctl(&["--terminate", "--ike", CONN, "--timeout", "5"]);
        remove_swanctl_files();
        restore_swanctl();
    }
}

fn virtual_ip(list_sas: &str) -> Option<String> {
    let line = list_sas.lines().find(|l| l.trim_start().starts_with("local "))?;
    let last = line.rsplit('[').next()?.trim_end().strip_suffix(']')?;
    last.parse::<std::net::Ipv4Addr>().ok().map(|a| a.to_string())
}

/// The `if_id` binding IKEv2's SAs to our XFRM interface.
const XFRM_ID: u32 = 0x666f;

/// The XFRM interface `foxy-ppp`, removed on drop.
struct Xfrm;

impl Xfrm {
    fn add() -> anyhow::Result<Self> {
        let _ = Command::new("ip").args(["link", "del", ADAPTER]).stderr(Stdio::null()).status();
        let phys = crate::net::physical_interface()?.alias;
        // distribution kernels build it as a module
        let _ = Command::new("modprobe").arg("xfrm_interface").stderr(Stdio::null()).status();
        ip(&["link", "add", ADAPTER, "type", "xfrm", "dev", &phys, "if_id", &XFRM_ID.to_string()]).map_err(|e| {
            if e.to_string().contains("Unknown device type") { anyhow!("this kernel has no XFRM interfaces (the xfrm_interface module), which IKEv2 needs here") } else { e }
        })?;
        let me = Xfrm;
        ip(&["link", "set", ADAPTER, "mtu", "1400", "up"])?;
        Ok(me)
    }

    fn address(&self, vip: &str) -> anyhow::Result<()> {
        ip(&["addr", "add", &format!("{vip}/32"), "dev", ADAPTER])
    }
}

impl Drop for Xfrm {
    fn drop(&mut self) {
        let _ = Command::new("ip").args(["link", "del", ADAPTER]).stderr(Stdio::null()).status();
    }
}

fn ip(args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("ip").args(args).output().context("run ip")?;
    if !out.status.success() {
        anyhow::bail!("ip {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// libcharon exports the IKEv1 exchanges only when built with IKEv1 (Arch builds it without). Unknown layout: assume
/// it has them, and let the initiate fail.
fn charon_lacks_ikev1() -> bool {
    let libs = ["/usr/lib/ipsec", "/usr/lib/x86_64-linux-gnu/ipsec", "/usr/lib64/strongswan", "/usr/lib/strongswan"];
    libs.iter().find_map(|d| std::fs::read(format!("{d}/libcharon.so.0")).or_else(|_| std::fs::read(format!("{d}/libcharon.so"))).ok()).is_some_and(|b| !has_ikev1(&b))
}

fn has_ikev1(lib: &[u8]) -> bool {
    lib.windows(16).any(|w| w == b"main_mode_create")
}

/// The system's own swanctl config back in charon (ours, and its secrets, go).
fn restore_swanctl() {
    if let Some(s) = which("swanctl") {
        let _ = Command::new(s).args(["--load-all", "--noprompt"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// charon must be listening on its vici socket; the distro's unit starts it.
/// `swanctl --stats`: "loaded plugins: charon … eap-identity eap-mschapv2 …" (wrapped over lines).
fn lacks_eap(stats: &str) -> bool {
    let plugins: Vec<&str> = stats.split("loaded plugins:").nth(1).unwrap_or_default().split_whitespace().collect();
    !(plugins.contains(&"eap-identity") && plugins.contains(&"eap-mschapv2"))
}

fn ensure_charon(swanctl: &Path) -> Result<(), Fail> {
    let up = || Command::new(swanctl).arg("--stats").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if up() {
        return Ok(());
    }
    for unit in ["strongswan", "strongswan-swanctl"] {
        if Command::new("systemctl").args(["start", unit]).stderr(Stdio::null()).status().is_ok_and(|s| s.success()) {
            for _ in 0..25 {
                if up() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Err((FailKind::EngineStart, anyhow!("strongSwan's charon isn't running and didn't start (systemctl start strongswan)")))
}

/// Debian, Ubuntu and Arch keep one PEM per CA in /etc/ssl/certs; Fedora under ca-trust's directory-hash.
fn copy_system_cas(into: &Path) {
    for dir in ["/etc/ssl/certs", "/etc/pki/ca-trust/extracted/pem/directory-hash"] {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "pem" || x == "crt") && p.is_file() {
                let _ = std::fs::copy(&p, into.join(format!("{CA_PREFIX}{}", e.file_name().to_string_lossy())));
            }
        }
    }
}

fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).with_context(|| format!("write {}", path.display()))?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

/// Our swanctl.conf (it holds the secrets) and CA copies go; the system's files stay.
fn remove_swanctl_files() {
    let etc = swanctl_etc();
    let _ = std::fs::remove_file(etc.join("foxy.conf"));
    if let Ok(rd) = std::fs::read_dir(etc.join("x509ca")) {
        for e in rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(CA_PREFIX)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn last_lines(s: &str) -> String {
    let l: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    l[l.len().saturating_sub(4)..].join(" | ")
}

fn nameservers(resolv: &str) -> Vec<String> {
    resolv.lines().filter_map(|l| l.strip_prefix("nameserver")).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// A tool the connect needs, or a failure naming the package to install.
fn need(tool: &str) -> Result<PathBuf, Fail> {
    which(tool).ok_or_else(|| (FailKind::EngineStart, crate::Hint(format!("This connection needs {tool}, which isn't installed. Install {} and connect again.", package(tool, distro()))).into()))
}

fn which(tool: &str) -> Option<PathBuf> {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':').chain(["/usr/sbin", "/sbin", "/usr/bin", "/bin"]).map(|d| Path::new(d).join(tool)).find(|p| p.is_file())
}

/// The distro family from /etc/os-release: "debian", "fedora", "arch" or "".
fn distro() -> &'static str {
    let t = std::fs::read_to_string("/etc/os-release").unwrap_or_default().to_lowercase();
    let ids = t.lines().filter(|l| l.starts_with("id=") || l.starts_with("id_like=")).collect::<Vec<_>>().join(" ");
    if ids.contains("debian") || ids.contains("ubuntu") {
        "debian"
    } else if ids.contains("fedora") || ids.contains("rhel") {
        "fedora"
    } else if ids.contains("arch") {
        "arch"
    } else {
        ""
    }
}

fn package(tool: &str, distro: &str) -> &'static str {
    match (tool, distro) {
        ("swanctl", "debian") => "the strongswan-swanctl and charon-systemd packages",
        ("swanctl", _) => "the strongswan package",
        ("xl2tpd", _) => "the xl2tpd package",
        // kl2tpd: go-l2tp, packaged by Fedora (which dropped xl2tpd) and Debian, not Arch
        ("l2tpd", "fedora") => "the go-l2tp package",
        ("l2tpd", "arch") => "the xl2tpd package",
        ("l2tpd", _) => "the go-l2tp or xl2tpd package",
        ("pppd", _) => "the ppp package",
        ("pptp", "arch") => "the pptpclient package",
        ("pptp", "fedora") => "the pptp package",
        ("pptp", _) => "the pptp-linux package",
        ("eap", "debian") => "the libcharon-extra-plugins and libcharon-extauth-plugins packages",
        ("eap", _) => "a strongSwan build with the eap-identity and eap-mschapv2 plugins",
        _ => "its package",
    }
}

/// A root-only folder for configs that hold secrets, removed on drop.
struct RunDir;

impl RunDir {
    fn new() -> Result<Self, Fail> {
        let _ = std::fs::remove_dir_all(RUN_DIR);
        std::fs::create_dir_all(RUN_DIR)
            .and_then(|_| std::fs::set_permissions(RUN_DIR, std::fs::Permissions::from_mode(0o700)))
            .map_err(|e| (FailKind::EngineStart, e.into()))?;
        Ok(RunDir)
    }

    fn path(&self, name: &str) -> String {
        format!("{RUN_DIR}/{name}")
    }

    fn write(&self, name: &str, text: &str) -> Result<(), Fail> {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(self.path(name))
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(|e| (FailKind::EngineStart, anyhow::Error::from(e).context(format!("write {name}"))))
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(RUN_DIR);
    }
}

/// A helper process, ended (and reaped) on drop.
struct Proc(Child);

impl Proc {
    fn spawn(mut cmd: Command) -> anyhow::Result<Self> {
        Ok(Proc(cmd.stdin(Stdio::null()).spawn().with_context(|| format!("start {:?}", cmd.get_program()))?))
    }

    fn running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // SIGTERM first so pppd ends the link cleanly; then the hard kill
        // SAFETY: a signal to our own child.
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        for _ in 0..20 {
            if !self.running() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(kind: Kind) -> Profile {
        Profile { kind, host: "vpn.example".into(), username: "me".into(), password: "p\"w".into(), psk: "k".into(), ..Default::default() }
    }

    #[test]
    fn ikev2_eap_checks_the_server_certificate() {
        let c = ikev2_conf(&profile(Kind::Ikev2), "203.0.113.5").unwrap();
        assert!(c.contains("remote_addrs = 203.0.113.5") && c.contains("auth = eap-mschapv2") && c.contains("auth = pubkey"));
        assert!(c.contains("if_id_out = 26223"));
        let sas = "foxy: #1, ESTABLISHED, IKEv2, 2b02d0b1067e33ba_i* faf3a6ab6e574aae_r\n  local  '172.24.0.3' @ 172.24.0.3[4500] [10.66.0.1]\n  remote 'vpn.example' @ 172.24.0.2[4500]\n  foxy: #1, reqid 1, INSTALLED, TUNNEL, ESP:AES_CBC-128/HMAC_SHA2_256_128\n";
        assert_eq!(virtual_ip(sas).as_deref(), Some("10.66.0.1"));
        assert!(c.contains("id = \"vpn.example\"") && c.contains("secret = \"p\\\"w\"") && c.contains("vips = 0.0.0.0"));
    }

    #[test]
    fn l2tp_is_ikev1_transport_for_l2tp_only() {
        let c = l2tp_conf(&profile(Kind::L2tp), "203.0.113.5").unwrap();
        assert!(c.contains("version = 1") && c.contains("mode = transport") && c.contains("remote_ts = dynamic[udp/l2f]"));
    }

    #[test]
    fn kl2tpd_tunnel_from_port_1701() {
        let c = kl2tpd_conf("203.0.113.5", "/run/foxy-vpn/pppd_args");
        assert!(c.contains("peer = \"203.0.113.5:1701\"") && c.contains("local = \"0.0.0.0:1701\"") && c.contains("pppd_args = \"/run/foxy-vpn/pppd_args\""));
    }

    #[test]
    fn ppp_options_quote_and_refuse() {
        let o = ppp_options(&profile(Kind::Pptp)).unwrap();
        assert!(o.contains("ifname foxy-ppp") && o.contains("password \"p\\\"w\"") && o.contains("refuse-chap") && !o.contains("refuse-mschap-v2"));
        let mut p = profile(Kind::L2tp);
        p.ppp_auth = PppAuth::Pap;
        assert!(ppp_options(&p).unwrap().contains("refuse-mschap-v2"));
        p.password = "a\nb".into();
        assert!(ppp_options(&p).is_err());
    }

    #[test]
    fn names_the_package_and_spots_charon_without_ikev1() {
        assert_eq!(package("pptp", "arch"), "the pptpclient package");
        assert_eq!(package("swanctl", "fedora"), "the strongswan package");
        assert_eq!(package("l2tpd", "fedora"), "the go-l2tp package");
        assert_eq!(nameservers("nameserver 10.0.0.1\nnameserver  8.8.8.8\n"), ["10.0.0.1", "8.8.8.8"]);
        assert!(lacks_eap("loaded plugins: charon aes eap-mschapv2 xauth-generic\n  counter"));
        assert!(!lacks_eap("loaded plugins: charon aes eap-identity\n  eap-mschapv2 xauth-generic"));
        assert_eq!(gre_rule("203.0.113.5"), "rule family=\"ipv4\" source address=\"203.0.113.5\" protocol value=\"gre\" accept");
        assert!(has_ikev1(b"\0quick_mode_create\0main_mode_create\0") && !has_ikev1(b"\0ike_auth_create\0"));
    }
}

//! System VPNs (IKEv2, L2TP, SSTP, PPTP) through the Windows RAS API. Core's typed profile becomes one entry,
//! `foxy-ras`, in a phonebook file the service owns (`%ProgramData%\Foxy\ras\foxy.pbk`, admin/SYSTEM only), so
//! cleanup is "hang up our entry, delete our file". Username and password go to `RasDial` in memory only;
//! the L2TP pre-shared key can only be stored with `RasSetCredentials`, and goes with the entry on drop.
//! With a front router, "use the remote default gateway" is off and the adapter only serves as its exit.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use foxy_core::{
    module::system_vpn::{Ikev2Auth, Kind, PppAuth, Profile},
    session::FailKind,
};
use windows::{
    Win32::{
        Foundation::{
            CERT_E_CHAINING, CERT_E_CN_NO_MATCH, CERT_E_EXPIRED, CERT_E_INVALID_NAME, CERT_E_REVOKED, CERT_E_UNTRUSTEDROOT,
            CERT_E_UNTRUSTEDTESTROOT, CERT_E_VALIDITYPERIODNESTING, CERT_E_WRONG_USAGE, CRYPT_E_NO_REVOCATION_CHECK,
            CRYPT_E_REVOCATION_OFFLINE, CRYPT_E_REVOKED, TRUST_E_CERT_SIGNATURE,
        },
        NetworkManagement::Rras::*,
    },
    core::{HRESULT, HSTRING},
};

use crate::routes;

/// The entry name, which is also the adapter's alias (core's `Slots.tunnel_if`).
pub const ADAPTER: &str = "foxy-ras";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// EAP type of EAP-MSCHAPv2.
const EAP_MSCHAPV2: u32 = 26;
const ERROR_INVALID_HANDLE: u32 = 6;

/// Portable: the phonebook goes in the run's private state folder instead (`portable.rs`).
pub static PORTABLE_PHONEBOOK: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn phonebook() -> PathBuf {
    if let Some(p) = PORTABLE_PHONEBOOK.get() {
        return p.clone();
    }
    let pd = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    pd.join("Foxy").join("ras").join("foxy.pbk")
}

fn fill<const N: usize>(dst: &mut [u16; N], s: &str) -> Result<()> {
    let w: Vec<u16> = s.encode_utf16().collect();
    if w.len() >= N || w.contains(&0) {
        bail!("value too long for RAS ({} chars)", w.len());
    }
    dst[..w.len()].copy_from_slice(&w);
    Ok(())
}

/// The certificate checks SSTP's TLS reports through RAS as HRESULTs, by name.
const CERT_ERRORS: [(HRESULT, &str); 13] = [
    (CERT_E_EXPIRED, "CERT_E_EXPIRED"),
    (CERT_E_VALIDITYPERIODNESTING, "CERT_E_VALIDITYPERIODNESTING"),
    (CERT_E_UNTRUSTEDROOT, "CERT_E_UNTRUSTEDROOT"),
    (CERT_E_UNTRUSTEDTESTROOT, "CERT_E_UNTRUSTEDTESTROOT"),
    (CERT_E_CHAINING, "CERT_E_CHAINING"),
    (CERT_E_CN_NO_MATCH, "CERT_E_CN_NO_MATCH"),
    (CERT_E_INVALID_NAME, "CERT_E_INVALID_NAME"),
    (CERT_E_WRONG_USAGE, "CERT_E_WRONG_USAGE"),
    (CERT_E_REVOKED, "CERT_E_REVOKED"),
    (CRYPT_E_REVOKED, "CRYPT_E_REVOKED"),
    (CRYPT_E_REVOCATION_OFFLINE, "CRYPT_E_REVOCATION_OFFLINE"),
    (CRYPT_E_NO_REVOCATION_CHECK, "CRYPT_E_NO_REVOCATION_CHECK"),
    (TRUST_E_CERT_SIGNATURE, "TRUST_E_CERT_SIGNATURE"),
];

fn cert_error(code: u32) -> Option<&'static str> {
    CERT_ERRORS.iter().find(|(h, _)| h.0 as u32 == code).map(|(_, name)| *name)
}

fn ras_err(code: u32) -> anyhow::Error {
    let mut buf = [0u16; 512];
    // SAFETY: buf is writable for its length.
    let mut text = if unsafe { RasGetErrorStringW(code, &mut buf) } == 0 {
        String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)])
    } else {
        String::new()
    };
    if code < 0x8000_0000 {
        return anyhow!("RAS error {code}: {}", text.trim());
    }
    // an HRESULT (SSTP's TLS check): RAS has no text for it, the system does
    if text.trim().is_empty() {
        text = HRESULT(code as i32).message();
    }
    anyhow!("RAS error {code:#010X} {}: {}", cert_error(code).unwrap_or("HRESULT"), text.trim())
}

fn check(code: u32) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(ras_err(code)) }
}

/// The RAS entry for a profile. `default_gateway`: route everything into it (no front router).
pub fn entry(p: &Profile, default_gateway: bool) -> Result<RASENTRYW> {
    // SAFETY: RASENTRYW is plain data; all-zero is its documented empty state.
    let mut e: RASENTRYW = unsafe { std::mem::zeroed() };
    e.dwSize = size_of::<RASENTRYW>() as u32;
    e.dwType = RASET_Vpn;
    e.dwfNetProtocols = RASNP_Ip; // no IPv6 (core says ipv6: false)
    e.dwFramingProtocol = RASFP_Ppp;
    e.dwEncryptionType = ET_Require;
    e.dwRedialCount = 0; // the session machine owns retries
    fill(&mut e.szDeviceType, "vpn")?;
    let host = if p.host.contains(':') { format!("[{}]", p.host) } else { p.host.clone() };
    let number = match p.kind {
        Kind::Sstp if p.port() != 443 => format!("{host}:{}", p.port()),
        _ => host,
    };
    fill(&mut e.szLocalPhoneNumber, &number)?;
    e.dwfOptions = RASEO_RequireDataEncryption | if default_gateway { RASEO_RemoteDefaultGateway } else { 0 };
    e.dwfOptions2 = RASEO2_DontNegotiateMultilink | RASEO2_SecureFileAndPrint | RASEO2_SecureClientForMSNet;
    if !default_gateway {
        // else Windows adds a class route for the assigned address (10.0.0.0/8...) that bypasses the front router
        e.dwfOptions2 |= RASEO2_DisableClassBasedStaticRoute;
    }
    match p.kind {
        Kind::Ikev2 => {
            if p.ikev2_auth == Ikev2Auth::Psk {
                bail!("IKEv2 with a pre-shared key isn't available on Windows: use username and password");
            }
            e.dwVpnStrategy = VS_Ikev2Only;
            e.dwfOptions |= RASEO_RequireEAP;
            e.dwCustomAuthKey = EAP_MSCHAPV2;
            if !p.remote_id.is_empty() {
                fill(&mut e.szIDr, &p.remote_id)?;
            }
        }
        Kind::L2tp => {
            e.dwVpnStrategy = VS_L2tpOnly;
            e.dwfOptions2 |= RASEO2_UsePreSharedKey;
            e.dwfOptions |= match p.ppp_auth {
                PppAuth::Mschapv2 => RASEO_RequireMsCHAP2,
                PppAuth::Chap => RASEO_RequireCHAP,
                PppAuth::Pap => RASEO_RequirePAP,
            };
        }
        Kind::Sstp => {
            e.dwVpnStrategy = VS_SstpOnly;
            e.dwfOptions |= RASEO_RequireMsCHAP2;
        }
        Kind::Pptp => {
            e.dwVpnStrategy = VS_PptpOnly;
            e.dwfOptions |= RASEO_RequireMsCHAP2;
        }
    }
    Ok(e)
}

/// Writes `foxy-ras` into `pbk` (and the L2TP key). Separate from dialling so it can be checked without admin.
pub fn write_entry(pbk: &Path, p: &Profile, default_gateway: bool) -> Result<()> {
    let e = entry(p, default_gateway)?;
    let (book, name) = (HSTRING::from(pbk.as_os_str()), HSTRING::from(ADAPTER));
    // SAFETY: e is a valid, sized RASENTRYW; strings are NUL-terminated.
    check(unsafe { RasSetEntryPropertiesW(&book, &name, &e, e.dwSize, None, 0) }).context("RasSetEntryProperties")?;
    if p.kind == Kind::L2tp {
        // SAFETY: RASCREDENTIALSW is plain data.
        let mut c: RASCREDENTIALSW = unsafe { std::mem::zeroed() };
        c.dwSize = size_of::<RASCREDENTIALSW>() as u32;
        c.dwMask = RASCM_PreSharedKey;
        fill(&mut c.szPassword, &p.psk)?;
        // SAFETY: as above.
        let r = unsafe { RasSetCredentialsW(&book, &name, &c, false) };
        c.szPassword.fill(0);
        check(r).context("RasSetCredentials (pre-shared key)")?;
    }
    Ok(())
}

/// Deletes our entry (with its stored key) and the phonebook file.
pub fn delete_entry(pbk: &Path) {
    let (book, name) = (HSTRING::from(pbk.as_os_str()), HSTRING::from(ADAPTER));
    // SAFETY: plain data; NUL-terminated strings.
    unsafe {
        let mut c: RASCREDENTIALSW = std::mem::zeroed();
        c.dwSize = size_of::<RASCREDENTIALSW>() as u32;
        c.dwMask = RASCM_PreSharedKey;
        let _ = RasSetCredentialsW(&book, &name, &c, true); // the stored L2TP key, if any
        let _ = RasDeleteEntryW(&book, &name);
    }
    let _ = std::fs::remove_file(pbk);
}

fn hang_up(h: HRASCONN) {
    // SAFETY: h came from RasDial / RasEnumConnections.
    unsafe { RasHangUpW(h) };
    // RAS needs the handle to disappear before the entry can go (documented: wait for the state machine)
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        // SAFETY: plain data, sized.
        let mut st: RASCONNSTATUSW = unsafe { std::mem::zeroed() };
        st.dwSize = size_of::<RASCONNSTATUSW>() as u32;
        // SAFETY: as above.
        if unsafe { RasGetConnectStatusW(h, &mut st) } == ERROR_INVALID_HANDLE {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Our connections: entry `foxy-ras` from phonebook `pbk` (a user's own entry may have the same name).
fn ours(pbk: &Path) -> Vec<HRASCONN> {
    // SAFETY: plain data; the buffer is sized and dwSize set per element.
    let mut conns: Vec<RASCONNW> = (0..16).map(|_| unsafe { std::mem::zeroed() }).collect();
    for c in &mut conns {
        c.dwSize = size_of::<RASCONNW>() as u32;
    }
    let (mut bytes, mut n) = ((conns.len() * size_of::<RASCONNW>()) as u32, 0u32);
    // SAFETY: as above.
    if unsafe { RasEnumConnectionsW(Some(conns.as_mut_ptr()), &mut bytes, &mut n) } != 0 {
        return Vec::new();
    }
    conns
        .iter()
        .take(n as usize)
        .filter(|c| {
            let name = String::from_utf16_lossy(&c.szEntryName[..c.szEntryName.iter().position(|&x| x == 0).unwrap_or(0)]);
            let book = String::from_utf16_lossy(&c.szPhonebook[..c.szPhonebook.iter().position(|&x| x == 0).unwrap_or(0)]);
            name == ADAPTER && book.eq_ignore_ascii_case(&pbk.to_string_lossy())
        })
        .map(|c| c.hrasconn)
        .collect()
}

/// At service start: hang up any `foxy-ras` connection left by a crash and remove our phonebook.
pub fn cleanup() {
    let pbk = phonebook();
    for h in ours(&pbk) {
        eprintln!("ras: hanging up a {ADAPTER} connection left from before");
        hang_up(h);
    }
    if pbk.exists() {
        delete_entry(&pbk);
    }
}

pub struct Tunnel {
    conn: HRASCONN,
    pbk: PathBuf,
    _routes: Vec<routes::Route>,
    // last: released after Drop hung up and deleted the entry
    _line: Line,
}

/// The one entry, phonebook and notifier: a superseded attempt can still be dialling when the next starts, so each
/// waits until the one before is gone.
static LINE_BUSY: AtomicBool = AtomicBool::new(false);

struct Line;

impl Line {
    fn take() -> Result<Line> {
        let start = Instant::now();
        while LINE_BUSY.swap(true, Ordering::SeqCst) {
            if start.elapsed() > CONNECT_TIMEOUT + Duration::from_secs(10) {
                bail!("an earlier {ADAPTER} dial is still going");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(Line)
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        LINE_BUSY.store(false, Ordering::SeqCst);
    }
}

// SAFETY: an HRASCONN is a process-wide handle, usable from any thread.
unsafe impl Send for Tunnel {}

impl Drop for Tunnel {
    fn drop(&mut self) {
        hang_up(self.conn);
        // the dial's handle may never have worked (see `up`): what RAS lists under our entry
        for h in ours(&self.pbk) {
            hang_up(h);
        }
        delete_entry(&self.pbk);
    }
}

impl Tunnel {
    /// False once RAS dropped the connection (core's session then redials per the module's policy).
    pub fn alive(&self) -> bool {
        // SAFETY: plain data, sized.
        let mut st: RASCONNSTATUSW = unsafe { std::mem::zeroed() };
        st.dwSize = size_of::<RASCONNSTATUSW>() as u32;
        // SAFETY: as above.
        let r = unsafe { RasGetConnectStatusW(self.conn, &mut st) };
        r == 0 && st.rasconnstate == RASCS_Connected
    }
}

/// What the dial's notifier saw: the status poll can't tell a dial RAS hasn't registered yet from one that ended (both
/// "invalid handle"), and the real error of a refused dial only comes here. One dial at a time ([`Line`]).
static DIAL_ERROR: AtomicU32 = AtomicU32::new(0);
static DIAL_STATE: AtomicU32 = AtomicU32::new(0);
static DIAL_CALLS: AtomicU32 = AtomicU32::new(0);
/// The current dial's callback id: a hung-up dial's late notification (631...) mustn't land in the next one's.
static DIAL_ID: AtomicUsize = AtomicUsize::new(0);

/// RasDialFunc2: returns 0 to stop a stale dial's notifications.
unsafe extern "system" fn on_dial(id: usize, _: u32, _: HRASCONN, _: u32, state: RASCONNSTATE, error: u32, _: u32) -> u32 {
    if id != DIAL_ID.load(Ordering::SeqCst) {
        return 0;
    }
    eprintln!("ras: dial state {} error {error}", state.0);
    DIAL_STATE.store(state.0 as u32, Ordering::SeqCst);
    DIAL_CALLS.fetch_add(1, Ordering::SeqCst);
    if error != 0 {
        DIAL_ERROR.store(error, Ordering::SeqCst);
    }
    1
}

/// Dials `config` (core's profile JSON). `front_router`: a sing-box TUN owns routes and DNS.
pub fn up(config: &str, front_router: bool, dns: &[String]) -> Result<Tunnel, (FailKind, anyhow::Error)> {
    let start_err = |e: anyhow::Error| (FailKind::EngineStart, e);
    let p: Profile = serde_json::from_str(config).map_err(|e| start_err(e.into()))?;
    let line = Line::take().map_err(start_err)?;
    let pbk = phonebook();
    if let Some(dir) = pbk.parent() {
        // never reuse the folder: a user could have pre-created it and swap the phonebook before the dial
        let _ = std::fs::remove_dir_all(dir);
        crate::plan::secure_dir(dir).map_err(start_err)?;
    }
    if let Err(e) = write_entry(&pbk, &p, !front_router) {
        delete_entry(&pbk);
        return Err(start_err(e));
    }
    // SAFETY: plain data.
    let mut params: RASDIALPARAMSW = unsafe { std::mem::zeroed() };
    params.dwSize = size_of::<RASDIALPARAMSW>() as u32;
    let filled = fill(&mut params.szEntryName, ADAPTER)
        .and_then(|_| fill(&mut params.szUserName, &p.username))
        .and_then(|_| fill(&mut params.szPassword, &p.password));
    if let Err(e) = filled {
        delete_entry(&pbk);
        return Err(start_err(e));
    }
    let mut conn = HRASCONN::default();
    DIAL_ERROR.store(0, Ordering::SeqCst);
    DIAL_STATE.store(0, Ordering::SeqCst);
    DIAL_CALLS.store(0, Ordering::SeqCst);
    params.dwCallbackId = DIAL_ID.fetch_add(1, Ordering::SeqCst) + 1;
    let book = HSTRING::from(pbk.as_os_str());
    // SAFETY: params outlives the call (RAS copies it); the notifier, a static fn, makes the dial asynchronous so it
    // can be cancelled at the deadline.
    let r = unsafe { RasDialW(None, &book, &params, 2, Some(on_dial as *const _), &mut conn) };
    params.szPassword.fill(0);
    let mut t = Tunnel { conn, pbk, _routes: Vec::new(), _line: line };
    if r != 0 {
        return Err(start_err(ras_err(r).context("RasDial")));
    }
    let start = Instant::now();
    loop {
        let error = DIAL_ERROR.load(Ordering::SeqCst);
        if error != 0 {
            let state = DIAL_STATE.load(Ordering::SeqCst);
            return Err((fail_kind(error), ras_err(error).context(format!("dial failed at state {state}"))));
        }
        // SAFETY: plain data, sized.
        let mut st: RASCONNSTATUSW = unsafe { std::mem::zeroed() };
        st.dwSize = size_of::<RASCONNSTATUSW>() as u32;
        // SAFETY: as above.
        let r = unsafe { RasGetConnectStatusW(t.conn, &mut st) };
        match r {
            0 if st.dwError != 0 => return Err((fail_kind(st.dwError), ras_err(st.dwError))),
            0 if st.rasconnstate == RASCS_Connected => break,
            0 => {}
            // RasDial returns before RAS knows the connection: "invalid handle" until then, so the notifier decides
            ERROR_INVALID_HANDLE => {
                let (state, calls) = (DIAL_STATE.load(Ordering::SeqCst), DIAL_CALLS.load(Ordering::SeqCst));
                if calls == 0 && start.elapsed() > Duration::from_secs(10) || state == RASCS_Disconnected.0 as u32 {
                    return Err((FailKind::EngineStart, anyhow!("the dial ended without an error code (state {state})")));
                }
            }
            r => return Err((FailKind::EngineStart, ras_err(r).context("RasGetConnectStatus"))),
        }
        if start.elapsed() > CONNECT_TIMEOUT {
            return Err((FailKind::Unreachable, anyhow!("{:?} didn't connect within {} s", p.kind, CONNECT_TIMEOUT.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if front_router {
        t._routes = routes::bound_exit_routes(ADAPTER).map_err(start_err)?;
    } else if !dns.is_empty() {
        routes::set_dns_by_alias(ADAPTER, dns).map_err(start_err)?;
    }
    Ok(t)
}

/// Sign-in and policy errors aren't retried on the same server; the rest are network trouble.
fn fail_kind(code: u32) -> FailKind {
    match code {
        // 691 bad credentials, 703/734 PPP auth, 812 policy, 13801/13806 IKE certificates, 789/835 IPsec
        691 | 703 | 734 | 812 | 789 | 835 | 13801 | 13806 => FailKind::EngineStart,
        _ if cert_error(code).is_some() => FailKind::ServerCertificate,
        _ => FailKind::Unreachable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(kind: Kind) -> Profile {
        Profile {
            kind,
            host: "vpn.example.net".into(),
            username: "u".into(),
            password: "p".into(),
            psk: "k".into(),
            ..Default::default()
        }
    }

    #[test]
    fn entries_per_kind() {
        let e = entry(&profile(Kind::Ikev2), false).unwrap();
        assert_eq!((e.dwVpnStrategy, e.dwCustomAuthKey), (VS_Ikev2Only, EAP_MSCHAPV2));
        assert_eq!(e.dwfOptions & RASEO_RemoteDefaultGateway, 0);
        let mut s = profile(Kind::Sstp);
        s.port = Some(8443);
        let e = entry(&s, true).unwrap();
        assert_ne!(e.dwfOptions & RASEO_RemoteDefaultGateway, 0);
        assert!(String::from_utf16_lossy(&e.szLocalPhoneNumber).starts_with("vpn.example.net:8443\0"));
        assert_ne!(entry(&profile(Kind::L2tp), true).unwrap().dwfOptions2 & RASEO2_UsePreSharedKey, 0);
        let mut ike_psk = profile(Kind::Ikev2);
        ike_psk.ikev2_auth = Ikev2Auth::Psk;
        assert!(entry(&ike_psk, true).is_err());
    }

    #[test]
    fn every_certificate_error_is_named_and_no_other_error_is_one() {
        for (h, name) in CERT_ERRORS {
            let code = h.0 as u32;
            assert_eq!(fail_kind(code), FailKind::ServerCertificate, "{name}");
            assert!(format!("{:#}", ras_err(code)).contains(name), "{name}");
        }
        for code in [691, 703, 800, 13801] {
            assert_ne!(fail_kind(code), FailKind::ServerCertificate, "{code}");
            assert!(format!("{:#}", ras_err(code)).starts_with(&format!("RAS error {code}: ")), "{code}");
        }
    }

    /// The real RAS calls against a throwaway phonebook in the temp folder: no admin, no dial, nothing global.
    #[test]
    fn writes_and_deletes_an_entry_in_a_private_phonebook() {
        let dir = std::env::temp_dir().join(format!("foxy-ras-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pbk = dir.join("test.pbk");
        for kind in [Kind::Ikev2, Kind::L2tp, Kind::Sstp, Kind::Pptp] {
            write_entry(&pbk, &profile(kind), false).unwrap_or_else(|e| panic!("{kind:?}: {e:#}"));
            let text = std::fs::read_to_string(&pbk).unwrap();
            assert!(text.contains("[foxy-ras]") && text.contains("PhoneNumber=vpn.example.net"), "{text}");
            assert!(!text.contains("=p\r") && !text.contains("=k\r"), "no secrets in the file");
            delete_entry(&pbk);
            assert!(!pbk.exists());
        }
        let _ = std::fs::remove_dir(&dir);
    }
}

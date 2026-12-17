//! Windows network facts and tweaks the service needs: the physical adapter (engine sockets are pinned
//! to it), TUN tuning (DAD off) and per-interface byte counters (tunnel stats).

use std::{
    net::{Ipv4Addr, SocketAddrV4},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use windows::{
    Win32::{
        NetworkManagement::{
            IpHelper::{
                ConvertInterfaceAliasToLuid, ConvertInterfaceIndexToLuid, ConvertInterfaceLuidToAlias,
                GetBestInterfaceEx, GetIfEntry2, GetIpInterfaceEntry, InitializeIpInterfaceEntry, MIB_IF_ROW2,
                MIB_IPINTERFACE_ROW, SetIpInterfaceEntry,
            },
            Ndis::NET_LUID_LH,
        },
        Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR, SOCKADDR_IN},
    },
    core::HSTRING,
};

pub struct Interface {
    pub index: u32,
    pub alias: String,
}

/// The adapter that reaches the internet without us: the up interface with the cheapest default route
/// (route + interface metric), IPv4 first, skipping our own adapters (`foxy*`). Works while connected,
/// when the TUN holds the best routes.
pub fn physical_interface() -> Result<Interface> {
    use windows::Win32::{
        NetworkManagement::IpHelper::{FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2},
        Networking::WinSock::AF_UNSPEC,
    };
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: the table is freed below.
    unsafe { GetIpForwardTable2(AF_UNSPEC, &mut table) }.ok()?;
    let mut best: Option<((bool, u32), Interface)> = None;
    // SAFETY: NumEntries rows follow the header.
    unsafe {
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for r in rows.iter().filter(|r| r.DestinationPrefix.PrefixLength == 0) {
            let Ok(i) = alias_of(r.InterfaceIndex) else { continue };
            if i.alias.to_ascii_lowercase().starts_with("foxy") || !is_up(&i.alias) {
                continue;
            }
            let v6 = r.DestinationPrefix.Prefix.si_family == AF_INET6;
            let mut row = MIB_IPINTERFACE_ROW::default();
            InitializeIpInterfaceEntry(&mut row);
            row.Family = r.DestinationPrefix.Prefix.si_family;
            row.InterfaceLuid = r.InterfaceLuid;
            let if_metric = if GetIpInterfaceEntry(&mut row).is_ok() { row.Metric } else { 0 };
            let key = (v6, r.Metric.saturating_add(if_metric));
            if best.as_ref().is_none_or(|(k, _)| key < *k) {
                best = Some((key, i));
            }
        }
        FreeMibTable(table as *const _);
    }
    match best {
        Some((_, i)) => Ok(i),
        None => best_v4().or_else(|_| best_v6()),
    }
}

fn best_v6() -> Result<Interface> {
    use windows::Win32::Networking::WinSock::{AF_INET6, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN6};
    let addr: std::net::Ipv6Addr = "2606:4700:4700::1111".parse()?;
    let sin6 = SOCKADDR_IN6 { sin6_family: AF_INET6, sin6_addr: IN6_ADDR { u: IN6_ADDR_0 { Byte: addr.octets() } }, ..Default::default() };
    let mut index = 0u32;
    // SAFETY: sin6 is a valid SOCKADDR_IN6.
    let rc = unsafe { GetBestInterfaceEx(&sin6 as *const SOCKADDR_IN6 as *const SOCKADDR, &mut index) };
    if rc != 0 {
        bail!("no route to the internet ({rc})");
    }
    alias_of(index)
}

fn best_v4() -> Result<Interface> {
    let dest = SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 443);
    let sin = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: dest.port().to_be(),
        sin_addr: windows::Win32::Networking::WinSock::IN_ADDR {
            S_un: windows::Win32::Networking::WinSock::IN_ADDR_0 { S_addr: u32::from(*dest.ip()).to_be() },
        },
        sin_zero: [0; 8],
    };
    let mut index = 0u32;
    // SAFETY: sin is a valid SOCKADDR_IN.
    let rc = unsafe { GetBestInterfaceEx(&sin as *const SOCKADDR_IN as *const SOCKADDR, &mut index) };
    if rc != 0 {
        bail!("GetBestInterfaceEx failed ({rc})");
    }
    alias_of(index)
}

fn alias_of(index: u32) -> Result<Interface> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: plain out-parameters.
    unsafe { ConvertInterfaceIndexToLuid(index, &mut luid).ok()? };
    let mut buf = [0u16; 257];
    // SAFETY: buf is large enough for an alias (IF_MAX_STRING_SIZE + 1).
    unsafe { ConvertInterfaceLuidToAlias(&luid, &mut buf).ok()? };
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(Interface { index, alias: String::from_utf16_lossy(&buf[..len]) })
}

fn luid(alias: &str) -> Option<NET_LUID_LH> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: alias is NUL-terminated.
    unsafe { ConvertInterfaceAliasToLuid(&HSTRING::from(alias), &mut luid) }.ok().ok()?;
    Some(luid)
}

/// Waits until the adapter exists, then turns duplicate-address detection off on it (otherwise its
/// address sits "Tentative" for seconds). Best effort: a family the adapter lacks is skipped.
pub fn tune_tun(alias: &str, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    let luid = loop {
        if let Some(l) = luid(alias) {
            break l;
        }
        if start.elapsed() > timeout {
            bail!("adapter {alias} did not appear");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    for family in [AF_INET, AF_INET6] {
        let mut row = MIB_IPINTERFACE_ROW::default();
        // SAFETY: row is a valid, initialised struct.
        unsafe { InitializeIpInterfaceEntry(&mut row) };
        row.Family = family;
        row.InterfaceLuid = luid;
        // SAFETY: as above.
        if unsafe { GetIpInterfaceEntry(&mut row) }.is_err() {
            continue;
        }
        row.DadTransmits = 0;
        row.SitePrefixLength = 0; // SetIpInterfaceEntry rejects a non-zero value
        // SAFETY: as above.
        if let Err(e) = unsafe { SetIpInterfaceEntry(&mut row) }.ok() {
            eprintln!("DAD off on {alias} (family {}): {e}", family.0);
        }
    }
    Ok(())
}

/// Waits until the adapter has an IPv4 address past duplicate-address detection (Preferred).
pub fn wait_preferred_v4(alias: &str, timeout: Duration) -> bool {
    use windows::Win32::{
        NetworkManagement::IpHelper::{FreeMibTable, GetUnicastIpAddressTable, MIB_UNICASTIPADDRESS_TABLE},
        Networking::WinSock::IpDadStatePreferred,
    };
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(l) = luid(alias) {
            let mut table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
            // SAFETY: the table is freed below.
            if unsafe { GetUnicastIpAddressTable(AF_INET, &mut table) }.is_ok() {
                // SAFETY: NumEntries rows follow the header.
                let ok = unsafe {
                    let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
                    let ok = rows.iter().any(|r| r.InterfaceLuid.Value == l.Value && r.DadState == IpDadStatePreferred);
                    FreeMibTable(table as *const _);
                    ok
                };
                if ok {
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Whether the adapter exists and is operationally up.
pub fn is_up(alias: &str) -> bool {
    let Some(luid) = luid(alias) else { return false };
    let mut row = MIB_IF_ROW2 { InterfaceLuid: luid, ..Default::default() };
    // SAFETY: row has its LUID set.
    unsafe { GetIfEntry2(&mut row) }.is_ok() && row.OperStatus == windows::Win32::NetworkManagement::Ndis::IfOperStatusUp
}

/// (bytes sent, bytes received) on the adapter, or None if it doesn't exist.
pub fn bytes(alias: &str) -> Option<(u64, u64)> {
    let mut row = MIB_IF_ROW2 { InterfaceLuid: luid(alias)?, ..Default::default() };
    // SAFETY: row has its LUID set.
    unsafe { GetIfEntry2(&mut row) }.ok().ok()?;
    Some((row.OutOctets, row.InOctets))
}

/// Calls `f` (debounced, on its own thread) whenever an IP interface changes. Runs for the process lifetime.
pub fn on_interface_change(f: fn()) -> Result<()> {
    use std::sync::mpsc;
    use windows::Win32::{
        Foundation::HANDLE,
        NetworkManagement::IpHelper::{MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange},
        Networking::WinSock::AF_UNSPEC,
    };
    static TX: std::sync::OnceLock<std::sync::Mutex<mpsc::Sender<()>>> = std::sync::OnceLock::new();
    unsafe extern "system" fn cb(_: *const core::ffi::c_void, _: *const MIB_IPINTERFACE_ROW, _: MIB_NOTIFICATION_TYPE) {
        if let Some(tx) = TX.get() {
            let _ = tx.lock().unwrap().send(());
        }
    }
    let (tx, rx) = mpsc::channel();
    TX.set(std::sync::Mutex::new(tx)).map_err(|_| anyhow::anyhow!("already watching"))?;
    let mut handle = HANDLE::default();
    // SAFETY: cb is a plain function; the registration lives for the process.
    unsafe { NotifyIpInterfaceChange(AF_UNSPEC, Some(cb), None, false, &mut handle) }.ok()?;
    std::thread::spawn(move || {
        while rx.recv().is_ok() {
            // Debounce: an adapter change comes as a burst; let it settle (and our own TUN come up).
            std::thread::sleep(std::time::Duration::from_secs(3));
            while rx.try_recv().is_ok() {}
            f();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_physical_interface_and_its_counters() {
        let i = super::physical_interface().expect("a route to the internet");
        assert!(i.index > 0 && !i.alias.is_empty());
        assert!(super::bytes(&i.alias).is_some());
        assert!(super::bytes("no-such-adapter").is_none());
        assert!(super::is_up(&i.alias) && !super::is_up("no-such-adapter"));
    }
}

/// sing-tun's system stack adds a Windows Firewall rule for the program running it ("sing-tun (<path>)", inbound TCP
/// allow) and never removes it: removed when Foxy is uninstalled and when a portable run ends, with
/// [`add_receive_rule`]'s.
pub fn remove_firewall_rule() {
    let Ok(exe) = std::env::current_exe() else { return };
    netsh(&["delete", "rule", &format!("name=sing-tun ({})", exe.display())]);
    netsh(&["delete", "rule", &format!("name={RECEIVE_RULE}")]);
}

const RECEIVE_RULE: &str = "Foxy (receive)";

/// Lets devices on the local subnet reach "Receive from another device" (foxy.exe, next to this exe) on any network
/// profile, so it doesn't depend on Windows' prompt or the network being Private. Run at every service start. First
/// removes foxy.exe's other inbound rules: cancelling that prompt leaves block rules, and a block beats any allow.
pub fn add_receive_rule() {
    let Ok(exe) = std::env::current_exe() else { return };
    let program = format!("program={}", exe.with_file_name("foxy.exe").display());
    netsh(&["delete", "rule", "name=all", "dir=in", &program]);
    let name = format!("name={RECEIVE_RULE}");
    netsh(&["add", "rule", &name, "dir=in", "action=allow", &program, "remoteip=LocalSubnet", "profile=any", "enable=yes"]);
}

/// `netsh advfirewall firewall <args>`, hidden, output dropped.
fn netsh(args: &[&str]) {
    use std::os::windows::process::CommandExt;
    let mut buf = [0u16; 260];
    // SAFETY: buf is writable for its length.
    let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return;
    }
    // System32's netsh by full path: a portable run's own folder is user-writable. 0x0800_0000 = CREATE_NO_WINDOW.
    let netsh = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])).join("netsh.exe");
    let _ = std::process::Command::new(netsh)
        .args(["advfirewall", "firewall"])
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

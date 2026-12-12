//! WFP kill switch. Everything lives under one provider + sublayer GUID, so cleanup is "delete
//! everything under our tag". Filters are persistent: they survive a service crash and a reboot
//! until the service removes them (the design keeps the block after a crash).
//!
//! Allowed: loopback, LAN + DHCP, Foxy's own processes (subscription refresh,
//! probes, the engines inside the service), and traffic on the Foxy TUN adapter. Everything else is
//! blocked, for every user on the machine.
//!
//! NOT exercised on the build machine (it would cut the network); only `rules()` is tested.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rule {
    PermitLoopback,
    /// IPv4 network, prefix length.
    PermitV4 { net: [u8; 4], prefix: u8 },
    /// IPv6 network, prefix length.
    PermitV6 { net: [u8; 16], prefix: u8 },
    /// DHCP / DHCPv6 client traffic (UDP to these remote ports).
    PermitUdpRemotePort(u16),
    /// A program by its full path.
    PermitApp(PathBuf),
    /// An interface by alias (the TUN).
    PermitInterface(String),
    /// The catch-all, at the lowest weight.
    BlockAll,
}

pub struct Config {
    /// Folder holding foxy.exe, foxy-service.exe and foxy-probe.exe.
    pub install_dir: PathBuf,
    pub tun_alias: String,
}

pub fn rules(c: &Config) -> Vec<Rule> {
    let mut r = vec![Rule::PermitLoopback];
    for (net, prefix) in [([10, 0, 0, 0], 8), ([172, 16, 0, 0], 12), ([192, 168, 0, 0], 16), ([169, 254, 0, 0], 16), ([224, 0, 0, 0], 4), ([255, 255, 255, 255], 32)] {
        r.push(Rule::PermitV4 { net, prefix });
    }
    let mut fe80 = [0u8; 16];
    fe80[0] = 0xfe;
    fe80[1] = 0x80;
    let mut ff00 = [0u8; 16];
    ff00[0] = 0xff;
    let mut fc00 = [0u8; 16];
    fc00[0] = 0xfc;
    r.push(Rule::PermitV6 { net: fe80, prefix: 10 });
    r.push(Rule::PermitV6 { net: ff00, prefix: 8 });
    r.push(Rule::PermitV6 { net: fc00, prefix: 7 });
    for port in [67, 68, 546, 547] {
        r.push(Rule::PermitUdpRemotePort(port));
    }
    for exe in ["foxy.exe", "foxy-service.exe", "foxy-probe.exe"] {
        r.push(Rule::PermitApp(c.install_dir.join(exe)));
    }
    r.push(Rule::PermitInterface(c.tun_alias.clone()));
    r.push(Rule::BlockAll);
    r
}

#[cfg(windows)]
pub use wfp::{disable, enable, hold, held};
#[cfg(not(windows))]
#[path = "linux/nft.rs"]
mod nft;
#[cfg(not(windows))]
pub use nft::{disable, enable};

/// Linux: nothing to carry over: the table is the service's own and an update stop lifts it, as before.
#[cfg(not(windows))]
pub fn hold() -> anyhow::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn held() -> bool {
    false
}

static PORTABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The portable service: its block lives in a dynamic WFP session under its own GUIDs, so it goes with the process (a
/// crash or a pulled USB stick must not leave a block-all that survives reboot with nothing installed to remove it)
/// and never touches an installed Foxy's filters. Call once at startup.
pub fn set_portable() {
    PORTABLE.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(windows)]
fn portable() -> bool {
    PORTABLE.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(windows)]
mod wfp {
    use anyhow::{Result, bail};
    use windows::{
        Win32::{
            Foundation::{ERROR_SUCCESS, HANDLE},
            NetworkManagement::{
                IpHelper::ConvertInterfaceAliasToLuid,
                Ndis::NET_LUID_LH,
                WindowsFilteringPlatform::*,
            },
            System::Rpc::RPC_C_AUTHN_WINNT,
        },
        core::{GUID, HSTRING, PWSTR, w},
    };

    use super::Rule;

    const INSTALLED: (GUID, GUID) = (GUID::from_u128(0x6f0c_4a1e_8d0b_4c39_9f2e_f0c5_a7e1_0001), GUID::from_u128(0x6f0c_4a1e_8d0b_4c39_9f2e_f0c5_a7e1_0002));
    const PORTABLE: (GUID, GUID) = (GUID::from_u128(0x6f0c_4a1e_8d0b_4c39_9f2e_f0c5_a7e1_0003), GUID::from_u128(0x6f0c_4a1e_8d0b_4c39_9f2e_f0c5_a7e1_0004));
    /// The portable block carried over an update: neither dynamic nor persistent, so it outlives the service process
    /// but not a reboot. The next portable service lifts it once its own block is up, or on Disconnect.
    const PORTABLE_HELD: (GUID, GUID) = (GUID::from_u128(0x6f0c_4a1e_8d0b_4c39_9f2e_f0c5_a7e1_0005), GUID::from_u128(0x6f0c_4a1e_8d0b_4c39_9f2e_f0c5_a7e1_0006));

    /// (provider, sublayer) of this mode.
    fn keys() -> (GUID, GUID) {
        if super::portable() { PORTABLE } else { INSTALLED }
    }

    /// Portable: the dynamic session holding the block (closing it removes everything added through it).
    static DYNAMIC: std::sync::Mutex<Option<Engine>> = std::sync::Mutex::new(None);
    /// The rules last enabled, for [`hold`].
    static LAST: std::sync::Mutex<Vec<Rule>> = std::sync::Mutex::new(Vec::new());

    fn check(rc: u32, what: &str) -> Result<()> {
        if rc != ERROR_SUCCESS.0 {
            bail!("{what} failed (0x{rc:08x})");
        }
        Ok(())
    }

    struct Engine(HANDLE);
    // SAFETY: a BFE engine handle may be used from any thread (calls are serialised by DYNAMIC's lock).
    unsafe impl Send for Engine {}
    impl Drop for Engine {
        fn drop(&mut self) {
            // SAFETY: opened by FwpmEngineOpen0.
            unsafe { FwpmEngineClose0(self.0) };
        }
    }

    fn open(dynamic: bool) -> Result<Engine> {
        let mut h = HANDLE::default();
        let session = FWPM_SESSION0 { flags: FWPM_SESSION_FLAG_DYNAMIC, ..Default::default() };
        // SAFETY: plain open of the local BFE.
        check(unsafe { FwpmEngineOpen0(None, RPC_C_AUTHN_WINNT, None, dynamic.then_some(&session as *const _), &mut h) }, "FwpmEngineOpen0")?;
        Ok(Engine(h))
    }

    /// Installs the block (replacing an earlier one) in one transaction.
    pub fn enable(rules: &[Rule]) -> Result<()> {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = rules.to_vec();
        if super::portable() {
            let mut d = DYNAMIC.lock().unwrap_or_else(|e| e.into_inner());
            if d.is_none() {
                *d = Some(open(true)?);
            }
            enable_on(d.as_ref().unwrap(), rules, keys(), 0)?;
            // ours is up: a block carried over an update goes (its sublayer would also block the new tunnel)
            if let Err(e) = open(false).and_then(|e| remove_all(&e, PORTABLE_HELD)) {
                eprintln!("kill switch: the held block stays: {e:#}");
            }
            return Ok(());
        }
        enable_on(&open(false)?, rules, keys(), FWPM_PROVIDER_FLAG_PERSISTENT)
    }

    /// Keeps the block when the service stops for an update. Installed: the filters are persistent already. Portable:
    /// a copy outside the dynamic session, which closes with the process.
    pub fn hold() -> Result<()> {
        if !super::portable() {
            return Ok(());
        }
        let rules = LAST.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if rules.is_empty() {
            return Ok(());
        }
        enable_on(&open(false)?, &rules, PORTABLE_HELD, 0)
    }

    /// A block this service didn't add is in place: one held over an update, or left by a crash.
    pub fn held() -> bool {
        let Ok(e) = open(false) else { return false };
        let key = if super::portable() { PORTABLE_HELD.0 } else { INSTALLED.0 };
        let mut p: *mut FWPM_PROVIDER0 = std::ptr::null_mut();
        // SAFETY: e.0 is open; the returned provider is freed right away.
        unsafe {
            let found = FwpmProviderGetByKey0(e.0, &key, &mut p) == ERROR_SUCCESS.0;
            if !p.is_null() {
                FwpmFreeMemory0(&mut p as *mut _ as *mut *mut core::ffi::c_void);
            }
            found
        }
    }

    /// `persistent`: the flag value for provider, sublayer and filters alike (`FWPM_*_FLAG_PERSISTENT` are all 1).
    fn enable_on(e: &Engine, rules: &[Rule], (provider_key, sublayer_key): (GUID, GUID), persistent: u32) -> Result<()> {
        // SAFETY: e.0 is an open engine; every struct passed lives until the call returns.
        unsafe {
            check(FwpmTransactionBegin0(e.0, 0), "begin")?;
            let r = (|| {
                remove_all(e, (provider_key, sublayer_key))?;
                let mut provider = FWPM_PROVIDER0 {
                    providerKey: provider_key,
                    displayData: FWPM_DISPLAY_DATA0 { name: PWSTR(w!("Foxy").as_ptr() as _), description: PWSTR::null() },
                    flags: persistent,
                    ..Default::default()
                };
                check(FwpmProviderAdd0(e.0, &mut provider, None), "provider")?;
                let mut sub = FWPM_SUBLAYER0 {
                    subLayerKey: sublayer_key,
                    displayData: FWPM_DISPLAY_DATA0 { name: PWSTR(w!("Foxy kill switch").as_ptr() as _), description: PWSTR::null() },
                    flags: persistent,
                    providerKey: &provider_key as *const _ as *mut _,
                    weight: 0xffff,
                    ..Default::default()
                };
                check(FwpmSubLayerAdd0(e.0, &mut sub, None), "sublayer")?;
                for rule in rules {
                    for layer in [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6] {
                        add(e, rule, layer, provider_key, sublayer_key, persistent)?;
                    }
                }
                Ok(())
            })();
            match r {
                Ok(()) => check(FwpmTransactionCommit0(e.0), "commit"),
                Err(err) => {
                    FwpmTransactionAbort0(e.0);
                    Err(err)
                }
            }
        }
    }

    /// Removes everything under our provider (idempotent).
    pub fn disable() -> Result<()> {
        if super::portable() {
            // closing the dynamic session removes the rest too
            if let Some(e) = DYNAMIC.lock().unwrap_or_else(|e| e.into_inner()).take() {
                remove_all(&e, keys())?;
            }
            return remove_all(&open(false)?, PORTABLE_HELD);
        }
        remove_all(&open(false)?, keys())
    }

    fn remove_all(e: &Engine, (provider_key, sublayer_key): (GUID, GUID)) -> Result<()> {
        // SAFETY: enumerate all filters, delete ours, free the enum buffers.
        unsafe {
            let mut enum_h = HANDLE::default();
            check(FwpmFilterCreateEnumHandle0(e.0, None, &mut enum_h), "enum")?;
            loop {
                let mut entries: *mut *mut FWPM_FILTER0 = std::ptr::null_mut();
                let mut n = 0u32;
                check(FwpmFilterEnum0(e.0, enum_h, 256, &mut entries, &mut n), "enum filters")?;
                let ours: Vec<u64> = (0..n as usize)
                    .map(|i| &**entries.add(i))
                    .filter(|f| !f.providerKey.is_null() && *f.providerKey == provider_key)
                    .map(|f| f.filterId)
                    .collect();
                FwpmFreeMemory0(&mut entries as *mut _ as *mut *mut core::ffi::c_void);
                for id in ours {
                    FwpmFilterDeleteById0(e.0, id);
                }
                if n < 256 {
                    break;
                }
            }
            FwpmFilterDestroyEnumHandle0(e.0, enum_h);
            FwpmSubLayerDeleteByKey0(e.0, &sublayer_key);
            FwpmProviderDeleteByKey0(e.0, &provider_key);
        }
        Ok(())
    }

    unsafe fn add(e: &Engine, rule: &Rule, layer: GUID, provider_key: GUID, sublayer_key: GUID, persistent: u32) -> Result<()> {
        let v6 = layer == FWPM_LAYER_ALE_AUTH_CONNECT_V6;
        let mut conds: Vec<FWPM_FILTER_CONDITION0> = Vec::new();
        // Storage the conditions point into; must outlive FwpmFilterAdd0.
        let mut v4mask = FWP_V4_ADDR_AND_MASK::default();
        let mut v6mask = FWP_V6_ADDR_AND_MASK::default();
        let mut luid = NET_LUID_LH::default();
        let mut app: *mut FWP_BYTE_BLOB = std::ptr::null_mut();
        let (action, weight) = match rule {
            Rule::BlockAll => (FWP_ACTION_BLOCK, 0u8),
            _ => (FWP_ACTION_PERMIT, 15u8),
        };
        match rule {
            Rule::BlockAll => {}
            Rule::PermitLoopback => conds.push(FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_FLAGS,
                matchType: FWP_MATCH_FLAGS_ALL_SET,
                conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_UINT32, Anonymous: FWP_CONDITION_VALUE0_0 { uint32: FWP_CONDITION_FLAG_IS_LOOPBACK } },
            }),
            Rule::PermitV4 { net, prefix } => {
                if v6 {
                    return Ok(());
                }
                v4mask.addr = u32::from_be_bytes(*net);
                v4mask.mask = if *prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_V4_ADDR_MASK, Anonymous: FWP_CONDITION_VALUE0_0 { v4AddrMask: &mut v4mask } },
                });
            }
            Rule::PermitV6 { net, prefix } => {
                if !v6 {
                    return Ok(());
                }
                v6mask.addr = *net;
                v6mask.prefixLength = *prefix;
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_V6_ADDR_MASK, Anonymous: FWP_CONDITION_VALUE0_0 { v6AddrMask: &mut v6mask } },
                });
            }
            Rule::PermitUdpRemotePort(port) => {
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_PROTOCOL,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_CONDITION_VALUE0_0 { uint8: 17 } },
                });
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_REMOTE_PORT,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_UINT16, Anonymous: FWP_CONDITION_VALUE0_0 { uint16: *port } },
                });
            }
            Rule::PermitApp(path) => {
                // SAFETY: app is freed below with FwpmFreeMemory0.
                check(unsafe { FwpmGetAppIdFromFileName0(&HSTRING::from(path.as_os_str()), &mut app) }, "app id")?;
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_ALE_APP_ID,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_BYTE_BLOB_TYPE, Anonymous: FWP_CONDITION_VALUE0_0 { byteBlob: app } },
                });
            }
            Rule::PermitInterface(alias) => {
                // The TUN may not exist yet when the block goes up; the session re-applies it once the attempt is up.
                // SAFETY: plain out-parameter.
                if unsafe { ConvertInterfaceAliasToLuid(&HSTRING::from(alias.as_str()), &mut luid) }.is_err() {
                    return Ok(());
                }
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_LOCAL_INTERFACE,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_UINT64, Anonymous: FWP_CONDITION_VALUE0_0 { uint64: unsafe { &mut luid.Value } } },
                });
            }
        }
        let filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 { name: PWSTR(w!("Foxy kill switch").as_ptr() as _), description: PWSTR::null() },
            flags: FWPM_FILTER_FLAGS(persistent),
            providerKey: &provider_key as *const _ as *mut _,
            layerKey: layer,
            subLayerKey: sublayer_key,
            weight: FWP_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_VALUE0_0 { uint8: weight } },
            numFilterConditions: conds.len() as u32,
            filterCondition: if conds.is_empty() { std::ptr::null_mut() } else { conds.as_mut_ptr() },
            action: FWPM_ACTION0 { r#type: action, ..Default::default() },
            ..Default::default()
        };
        // SAFETY: filter and everything it points to are alive for this call.
        let rc = unsafe { FwpmFilterAdd0(e.0, &filter, None, None) };
        if !app.is_null() {
            // SAFETY: allocated by FwpmGetAppIdFromFileName0.
            unsafe { FwpmFreeMemory0(&mut app as *mut _ as *mut *mut core::ffi::c_void) };
        }
        check(rc, "filter")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list_matches_the_design_and_ends_in_a_block() {
        let r = rules(&Config { install_dir: PathBuf::from(r"C:\Program Files\Foxy"), tun_alias: "foxy-tun".into() });
        assert_eq!(r.first(), Some(&Rule::PermitLoopback));
        assert_eq!(r.last(), Some(&Rule::BlockAll));
        assert_eq!(r.iter().filter(|x| **x == Rule::BlockAll).count(), 1);
        for exe in ["foxy.exe", "foxy-service.exe", "foxy-probe.exe"] {
            assert!(r.contains(&Rule::PermitApp(PathBuf::from(r"C:\Program Files\Foxy").join(exe))));
        }
        assert!(r.contains(&Rule::PermitV4 { net: [192, 168, 0, 0], prefix: 16 }));
        assert!(r.contains(&Rule::PermitUdpRemotePort(67)) && r.contains(&Rule::PermitUdpRemotePort(547)));
        assert!(r.contains(&Rule::PermitInterface("foxy-tun".into())));
    }
}

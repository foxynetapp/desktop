//! OS facts the UI follows: transparency and motion preferences.

/// Windows "Transparency effects" off → solid surfaces instead of glass.
#[cfg(windows)]
pub fn reduced_transparency() -> bool {
    #[cfg(feature = "fixtures")]
    if std::env::var_os("FOXY_SOLID").is_some() {
        return true;
    }
    windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_u32("EnableTransparency"))
        .is_ok_and(|v| v == 0)
}

#[cfg(not(windows))]
pub fn reduced_transparency() -> bool {
    false
}

/// Windows "Animation effects" off → no motion anywhere (globe, sheets, popups, the connect controls).
#[cfg(windows)]
pub fn reduced_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    #[cfg(feature = "fixtures")]
    if std::env::var_os("FOXY_STILL").is_some() {
        return true;
    }
    let mut on = windows::core::BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut on as *mut windows::core::BOOL).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    };
    ok.is_ok() && !on.as_bool()
}

#[cfg(not(windows))]
pub fn reduced_motion() -> bool {
    false
}

/// The UI language: the Windows display language when the catalog has it ("fa"), else English.
#[cfg(windows)]
pub fn ui_locale() -> String {
    // SAFETY: no arguments, returns a LANGID.
    let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    // Primary language id 0x29 = Persian.
    if lang & 0x3ff == 0x29 { "fa".into() } else { "en".into() }
}

#[cfg(not(windows))]
pub fn ui_locale() -> String {
    std::env::var("LANG").ok().filter(|l| l.starts_with("fa")).map_or_else(|| "en".into(), |_| "fa".into())
}

/// While our tunnel holds the route to the internet: the physical adapter's alias (what "Direct" and
/// "through a server" fetches are pinned to). `None` when it doesn't; an error when it does but no
/// physical adapter is found (the fetch must not slip into the tunnel).
/// Limitation: mirrors service/src/net.rs `physical_interface` (IPv4 only).
#[cfg(windows)]
pub fn tunneled_physical_if() -> anyhow::Result<Option<String>> {
    use windows::Win32::{
        NetworkManagement::{
            IpHelper::{
                ConvertInterfaceIndexToLuid, ConvertInterfaceLuidToAlias, FreeMibTable, GetBestInterfaceEx, GetIfEntry2,
                GetIpForwardTable2, GetIpInterfaceEntry, InitializeIpInterfaceEntry, MIB_IF_ROW2, MIB_IPFORWARD_TABLE2,
                MIB_IPINTERFACE_ROW,
            },
            Ndis::{IfOperStatusUp, NET_LUID_LH},
        },
        Networking::WinSock::{AF_INET, IN_ADDR, IN_ADDR_0, SOCKADDR, SOCKADDR_IN},
    };
    let alias = |index: u32| -> Option<String> {
        let mut luid = NET_LUID_LH::default();
        let mut buf = [0u16; 257];
        // SAFETY: plain out-parameters; buf fits IF_MAX_STRING_SIZE + 1.
        unsafe { ConvertInterfaceIndexToLuid(index, &mut luid).ok().ok()?; ConvertInterfaceLuidToAlias(&luid, &mut buf).ok().ok()? };
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    };
    let ours = |a: &str| a.to_ascii_lowercase().starts_with("foxy");
    let sin = SOCKADDR_IN { sin_family: AF_INET, sin_port: 443u16.to_be(), sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from(std::net::Ipv4Addr::new(1, 1, 1, 1)).to_be() } }, sin_zero: [0; 8] };
    let mut best = 0u32;
    // SAFETY: sin is a valid SOCKADDR_IN.
    if unsafe { GetBestInterfaceEx(&sin as *const SOCKADDR_IN as *const SOCKADDR, &mut best) } != 0 || !alias(best).is_some_and(|a| ours(&a)) {
        return Ok(None);
    }
    let none = || anyhow::anyhow!("couldn't find the physical network adapter outside the tunnel");
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: the table is freed below.
    unsafe { GetIpForwardTable2(AF_INET, &mut table) }.ok().map_err(|_| none())?;
    let mut pick: Option<(u32, String)> = None;
    // SAFETY: NumEntries rows follow the header.
    unsafe {
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for r in rows.iter().filter(|r| r.DestinationPrefix.PrefixLength == 0) {
            let Some(a) = alias(r.InterfaceIndex) else { continue };
            let mut row = MIB_IF_ROW2 { InterfaceLuid: r.InterfaceLuid, ..Default::default() };
            if ours(&a) || GetIfEntry2(&mut row).is_err() || row.OperStatus != IfOperStatusUp {
                continue;
            }
            let mut ip = MIB_IPINTERFACE_ROW::default();
            InitializeIpInterfaceEntry(&mut ip);
            ip.Family = AF_INET;
            ip.InterfaceLuid = r.InterfaceLuid;
            let metric = r.Metric.saturating_add(if GetIpInterfaceEntry(&mut ip).is_ok() { ip.Metric } else { 0 });
            if pick.as_ref().is_none_or(|(m, _)| metric < *m) {
                pick = Some((metric, a));
            }
        }
        FreeMibTable(table as *const _);
    }
    pick.map(|(_, a)| Some(a)).ok_or_else(none)
}

#[cfg(not(windows))]
pub fn tunneled_physical_if() -> anyhow::Result<Option<String>> {
    Ok(None)
}

/// This computer's IPv4 address on the local network (a private address on an adapter that isn't Foxy's), for
/// LAN clients of the local proxy; no network request.
#[cfg(windows)]
pub fn lan_ip() -> Option<std::net::Ipv4Addr> {
    use windows::Win32::{
        NetworkManagement::IpHelper::{ConvertInterfaceLuidToAlias, FreeMibTable, GetUnicastIpAddressTable, MIB_UNICASTIPADDRESS_TABLE},
        Networking::WinSock::AF_INET,
    };
    let mut table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
    // SAFETY: the table is freed below.
    unsafe { GetUnicastIpAddressTable(AF_INET, &mut table) }.ok().ok()?;
    let mut found = None;
    // SAFETY: NumEntries rows follow the header; Ipv4 is the active member for AF_INET rows.
    unsafe {
        for r in std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) {
            let ip = std::net::Ipv4Addr::from(u32::from_be(r.Address.Ipv4.sin_addr.S_un.S_addr));
            let mut buf = [0u16; 257];
            if !ip.is_private() || ConvertInterfaceLuidToAlias(&r.InterfaceLuid, &mut buf).is_err() {
                continue;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if !String::from_utf16_lossy(&buf[..len]).to_ascii_lowercase().starts_with("foxy") {
                found = Some(ip);
                break;
            }
        }
        FreeMibTable(table as *const _);
    }
    found
}

#[cfg(not(windows))]
pub fn lan_ip() -> Option<std::net::Ipv4Addr> {
    // `ip -4 -o addr show scope global`: "2: wlan0    inet 192.168.1.20/24 brd …"
    let out = std::process::Command::new("ip").args(["-4", "-o", "addr", "show", "scope", "global"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let mut w = l.split_whitespace().skip(1);
        let name = w.next()?;
        let ip: std::net::Ipv4Addr = w.nth(1)?.split('/').next()?.parse().ok()?;
        (ip.is_private() && !name.starts_with("foxy")).then_some(ip)
    })
}

/// Settings › Start on login: a per-user Run entry that starts Foxy in the tray (`--background`). Off removes it.
/// Fixtures builds never touch the registry.
#[cfg(windows)]
pub fn set_start_on_login(on: bool) -> anyhow::Result<()> {
    // fixtures and debug builds never register themselves; the portable build leaves nothing outside its folder
    if cfg!(feature = "fixtures") || cfg!(debug_assertions) || super::paths::is_portable() || foxy_ipc::packaged() {
        return Ok(());
    }
    let run = windows_registry::CURRENT_USER.create(r"Software\Microsoft\Windows\CurrentVersion\Run")?;
    if on {
        run.set_string("Foxy", &format!("\"{}\" --background", std::env::current_exe()?.display()))?;
    } else if run.get_string("Foxy").is_ok() {
        run.remove_value("Foxy")?;
    }
    Ok(())
}

/// Linux: an XDG autostart entry (`~/.config/autostart/foxy.desktop`) that starts Foxy in the tray. Off removes it.
#[cfg(not(windows))]
pub fn set_start_on_login(on: bool) -> anyhow::Result<()> {
    if cfg!(feature = "fixtures") || cfg!(debug_assertions) || super::paths::is_portable() {
        return Ok(());
    }
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .ok_or_else(|| anyhow::anyhow!("no home folder"))?
        .join("autostart");
    let file = dir.join("foxy.desktop");
    if on {
        std::fs::create_dir_all(&dir)?;
        let exe = std::env::current_exe()?;
        std::fs::write(&file, autostart_entry(&exe.to_string_lossy()))?;
    } else if file.exists() {
        std::fs::remove_file(&file)?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn autostart_entry(exe: &str) -> String {
    // the Exec value quotes the path (spaces) and escapes what the spec reserves inside quotes
    let quoted = exe.replace('\\', "\\\\").replace('"', "\\\"").replace('`', "\\`").replace('$', "\\$");
    format!("[Desktop Entry]\nType=Application\nName=Foxy\nExec=\"{quoted}\" --background\nIcon=foxy\nTerminal=false\nX-GNOME-Autostart-enabled=true\n")
}

#[cfg(all(test, not(windows)))]
#[test]
fn autostart_quotes_the_path() {
    assert!(autostart_entry("/opt/my apps/foxy").contains("Exec=\"/opt/my apps/foxy\" --background\n"));
    assert!(autostart_entry("/a$b").contains("Exec=\"/a\\$b\""));
}

/// `usub://` links (USUB §6.8) open this Foxy: a per-user URL scheme (HKCU\Software\Classes\usub) pointing at the
/// running exe, written at each launch so it follows the install. Fixtures and debug builds never touch the registry.
#[cfg(windows)]
pub fn register_usub_scheme() -> anyhow::Result<()> {
    if cfg!(feature = "fixtures") || cfg!(debug_assertions) {
        return Ok(());
    }
    let key = windows_registry::CURRENT_USER.create(r"Software\Classes\usub")?;
    key.set_string("", "URL:USUB subscription")?;
    key.set_string("URL Protocol", "")?;
    key.create(r"shell\open\command")?.set_string("", &format!("\"{}\" \"%1\"", std::env::current_exe()?.display()))?;
    Ok(())
}



/// This thread's windows titled `title` (the panel is "Foxy").
#[cfg(windows)]
fn thread_windows(title: &str) -> Vec<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetWindowTextW};
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> windows::core::BOOL {
        // SAFETY: `out` is the Vec below, alive for the enumeration.
        unsafe { (*(out.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `all`; the handles are this thread's windows.
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(each), LPARAM(&mut all as *mut _ as isize));
    }
    all.retain(|&h| {
        let mut buf = [0u16; 64];
        // SAFETY: `h` is a live window of this thread; the buffer is ours.
        let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
        String::from_utf16_lossy(&buf[..n]) == title
    });
    all
}

/// Settings › Keep on top: the panel window (this thread's window titled `title`) stays above other windows.
#[cfg(windows)]
pub fn set_topmost(title: &str, on: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos};
    for h in thread_windows(title) {
        // SAFETY: a live window of this thread.
        let _ = unsafe { SetWindowPos(h, Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }
}

/// The panel window's native title bar follows the app's theme (dark/light), and on Windows 11 takes `caption`
/// (the background's top edge) with `text` for the title. Windows 10 has no caption colour: that call fails, and is
/// logged once.
#[cfg(windows)]
pub fn set_title_bar(title: &str, dark: bool, caption: [u8; 3], text: [u8; 3]) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SendMessageW, WM_NCACTIVATE};
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let colorref = |c: [u8; 3]| c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16;
    let dark = windows::core::BOOL::from(dark);
    for h in thread_windows(title) {
        // SAFETY: a live window of this thread; each value outlives its call and has the size passed.
        unsafe {
            if let Err(e) = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4) {
                eprintln!("title bar: dark mode: {e}");
            }
            let r = DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR, &colorref(caption) as *const u32 as _, 4)
                .and_then(|_| DwmSetWindowAttribute(h, DWMWA_TEXT_COLOR, &colorref(text) as *const u32 as _, 4));
            if let Err(e) = r
                && !LOGGED.swap(true, Ordering::Relaxed)
            {
                eprintln!("title bar: no caption colour (Windows 11 only): {e}");
            }
            // Windows 10 repaints the frame with the new theme only on an activation change: flip its look and back
            let active = GetForegroundWindow() == h;
            SendMessageW(h, WM_NCACTIVATE, Some(WPARAM(!active as usize)), Some(LPARAM(0)));
            SendMessageW(h, WM_NCACTIVATE, Some(WPARAM(active as usize)), Some(LPARAM(0)));
        }
    }
}

/// The Share sheet's "Share…": Windows' share flyout for the panel window, carrying `text`.
#[cfg(windows)]
pub fn share_text(window_title: &str, title: &str, text: &str) -> anyhow::Result<()> {
    if cfg!(feature = "fixtures") {
        // fixtures never open the flyout: the text lands in a file the screenshot scripts can read
        std::fs::write(std::env::temp_dir().join("foxy-fixture-share.txt"), format!("{title}\n{text}"))?;
        return Ok(());
    }
    use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
    use windows::Foundation::TypedEventHandler;
    use windows::Win32::UI::Shell::IDataTransferManagerInterop;
    use windows::core::HSTRING;
    static TOKEN: std::sync::Mutex<Option<i64>> = std::sync::Mutex::new(None);
    let hwnd = *thread_windows(window_title).first().ok_or_else(|| anyhow::anyhow!("no panel window"))?;
    let interop = windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    // SAFETY: `hwnd` is the panel's live top-level window on this (UI) thread.
    let dtm: DataTransferManager = unsafe { interop.GetForWindow(hwnd)? };
    let (title, text) = (HSTRING::from(title), HSTRING::from(text));
    let token = dtm.DataRequested(&TypedEventHandler::new(move |_, args: windows::core::Ref<DataRequestedEventArgs>| {
        if let Some(a) = args.as_ref() {
            let data = a.Request()?.Data()?;
            data.Properties()?.SetTitle(&title)?;
            data.SetText(&text)?;
        }
        Ok(())
    }))?;
    // one handler at a time: the previous share's text must not answer this one
    if let Some(old) = TOKEN.lock().unwrap().replace(token) {
        let _ = dtm.RemoveDataRequested(old);
    }
    // SAFETY: as above.
    unsafe { interop.ShowShareUIForWindow(hwnd)? };
    Ok(())
}

#[cfg(not(windows))]
pub fn share_text(_window_title: &str, _title: &str, _text: &str) -> anyhow::Result<()> {
    anyhow::bail!("no share sheet on this platform yet")
}

/// The local wall clock as `HH:MM:SS` (the live log's time column).
#[cfg(windows)]
pub fn local_hms() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

// Limitation: UTC on other platforms.
#[cfg(not(windows))]
pub fn local_hms() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60)
}

#[cfg(not(windows))]
pub fn set_topmost(_title: &str, _on: bool) {}

#[cfg(not(windows))]
pub fn set_title_bar(_title: &str, _dark: bool, _caption: [u8; 3], _text: [u8; 3]) {}

//! System proxy mode: the OS proxy points at the local HTTP port while the session is up. It is the user's
//! setting, so the app (in the user's session) sets it, not the service. What was there before is kept in
//! `<data folder>/system-proxy.json` until it is put back, so a crash doesn't leave the OS pointing at a dead port:
//! the next start restores it.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

fn saved_path() -> PathBuf {
    super::paths::data_dir().join("system-proxy.json")
}

/// The OS proxy settings Foxy replaced.
#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
struct Saved {
    #[cfg(windows)]
    enable: u32,
    #[cfg(windows)]
    server: Option<String>,
    #[cfg(windows)]
    bypass: Option<String>,
    /// GNOME's `org.gnome.system.proxy` mode and the http/https hosts and ports (empty: GNOME isn't there).
    #[cfg(not(windows))]
    gnome: Vec<(String, String)>,
    /// KDE's `ProxyType`, `httpProxy`, `httpsProxy` (empty: KDE isn't there).
    #[cfg(not(windows))]
    kde: Vec<(String, String)>,
}

/// Points the OS proxy at `127.0.0.1:port`. The settings it replaces are saved first (once: a second call keeps the
/// first copy).
pub fn set(port: u16) -> Result<()> {
    if !saved_path().exists() {
        std::fs::write(saved_path(), serde_json::to_vec(&os::read()?)?)?;
    }
    os::apply(port)
}

/// Puts back what [`set`] replaced; nothing when Foxy hasn't changed the OS proxy.
pub fn restore() -> Result<()> {
    let Ok(bytes) = std::fs::read(saved_path()) else { return Ok(()) };
    let saved: Saved = serde_json::from_slice(&bytes).unwrap_or_default();
    os::write(&saved)?;
    std::fs::remove_file(saved_path())?;
    Ok(())
}

#[cfg(windows)]
mod os {
    use super::Saved;
    use anyhow::Result;

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    pub fn read() -> Result<Saved> {
        let k = windows_registry::CURRENT_USER.create(KEY)?;
        Ok(Saved { enable: k.get_u32("ProxyEnable").unwrap_or(0), server: k.get_string("ProxyServer").ok(), bypass: k.get_string("ProxyOverride").ok() })
    }

    pub fn apply(port: u16) -> Result<()> {
        write(&Saved { enable: 1, server: Some(format!("127.0.0.1:{port}")), bypass: Some("localhost;127.*;10.*;172.16.*;192.168.*;<local>".into()) })
    }

    pub fn write(s: &Saved) -> Result<()> {
        let k = windows_registry::CURRENT_USER.create(KEY)?;
        k.set_u32("ProxyEnable", s.enable)?;
        for (name, v) in [("ProxyServer", &s.server), ("ProxyOverride", &s.bypass)] {
            match v {
                Some(v) => k.set_string(name, v)?,
                None if k.get_string(name).is_ok() => k.remove_value(name)?,
                None => {}
            }
        }
        // running programs re-read the settings
        use windows::Win32::Networking::WinInet::{INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW};
        // SAFETY: no handle and no buffer: these two options only notify WinINet.
        unsafe {
            let _ = InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, None, 0);
            let _ = InternetSetOptionW(None, INTERNET_OPTION_REFRESH, None, 0);
        }
        Ok(())
    }
}

/// GNOME (gsettings) and KDE (kioslaverc); a desktop without either keeps its own settings (Limitation: other
/// desktops are left alone, as are apps that read only `http_proxy`).
#[cfg(not(windows))]
mod os {
    use super::Saved;
    use anyhow::Result;
    use std::process::Command;

    fn out(cmd: &str, args: &[&str]) -> Option<String> {
        let o = Command::new(cmd).args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    fn run(cmd: &str, args: &[&str]) {
        if let Err(e) = Command::new(cmd).args(args).status() {
            eprintln!("system proxy: {cmd}: {e}");
        }
    }

    fn kde() -> Option<&'static str> {
        ["kwriteconfig6", "kwriteconfig5"].into_iter().find(|c| out("which", &[c]).is_some())
    }

    /// (schema, key) pairs Foxy changes on GNOME, and the keys on KDE.
    const GNOME: [(&str, &str); 5] = [
        ("org.gnome.system.proxy", "mode"),
        ("org.gnome.system.proxy.http", "host"),
        ("org.gnome.system.proxy.http", "port"),
        ("org.gnome.system.proxy.https", "host"),
        ("org.gnome.system.proxy.https", "port"),
    ];
    const KDE: [&str; 3] = ["ProxyType", "httpProxy", "httpsProxy"];

    fn kde_args<'a>(key: &'a str) -> [&'a str; 6] {
        ["--file", "kioslaverc", "--group", "Proxy Settings", "--key", key]
    }

    pub fn read() -> Result<Saved> {
        // gsettings prints GVariant text ('manual', 8080), which `set` takes back as is
        let gnome = match out("gsettings", &["get", GNOME[0].0, GNOME[0].1]) {
            Some(_) => GNOME.iter().filter_map(|(s, k)| Some((format!("{s} {k}"), out("gsettings", &["get", s, k])?))).collect(),
            None => Vec::new(),
        };
        let kde = kde()
            .map(|w| w.replace("write", "read"))
            .map(|r| KDE.iter().map(|k| (k.to_string(), out(&r, &kde_args(k)).unwrap_or_default())).collect())
            .unwrap_or_default();
        Ok(Saved { gnome, kde })
    }

    pub fn apply(port: u16) -> Result<()> {
        let p = port.to_string();
        if out("gsettings", &["get", GNOME[0].0, GNOME[0].1]).is_some() {
            for (s, k) in &GNOME[1..] {
                run("gsettings", &["set", s, k, if *k == "host" { "127.0.0.1" } else { &p }]);
            }
            run("gsettings", &["set", GNOME[0].0, GNOME[0].1, "manual"]);
        }
        if let Some(w) = kde() {
            let url = format!("http://127.0.0.1 {port}");
            for (key, v) in [("httpProxy", url.as_str()), ("httpsProxy", url.as_str()), ("ProxyType", "1")] {
                let mut a = kde_args(key).to_vec();
                a.push(v);
                run(w, &a);
            }
            kde_reload();
        }
        Ok(())
    }

    pub fn write(s: &Saved) -> Result<()> {
        // the mode goes back last, once the addresses it points at are back
        for (sk, v) in s.gnome.iter().rev() {
            if let Some((schema, key)) = sk.split_once(' ') {
                run("gsettings", &["set", schema, key, v]);
            }
        }
        if let Some(w) = kde().filter(|_| !s.kde.is_empty()) {
            for (k, v) in s.kde.iter().rev() {
                let mut a = kde_args(k).to_vec();
                a.push(v);
                run(w, &a);
            }
            kde_reload();
        }
        Ok(())
    }

    fn kde_reload() {
        run("dbus-send", &["--type=signal", "/KIO/Scheduler", "org.kde.KIO.Scheduler.reparseSlaveConfiguration", "string:"]);
    }
}

#[cfg(test)]
mod tests {
    use super::Saved;

    /// What `set` keeps is what `restore` reads back.
    #[test]
    fn saved_round_trip() {
        #[cfg(windows)]
        let s = Saved { enable: 1, server: Some("proxy.lan:3128".into()), bypass: None };
        #[cfg(not(windows))]
        let s = Saved { gnome: vec![("org.gnome.system.proxy mode".into(), "'manual'".into())], kde: vec![("ProxyType".into(), "0".into())] };
        let back: Saved = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}

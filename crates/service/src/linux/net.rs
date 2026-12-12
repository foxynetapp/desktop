//! Linux network facts the service needs: the physical interface (engine sockets are bound to it), device waits and
//! per-interface byte counters (tunnel stats), all from /proc and /sys.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};

pub struct Interface {
    pub index: u32,
    pub alias: String,
}

/// The interface that reaches the internet without us: the IPv4 default route with the lowest metric, skipping our
/// own devices (`foxy*`). Works while connected: sing-box's routes live in their own table.
pub fn physical_interface() -> Result<Interface> {
    pick_default(&std::fs::read_to_string("/proc/net/route")?).map_or_else(
        || bail!("no default route outside the tunnel"),
        |alias| Ok(Interface { index: std::fs::read_to_string(format!("/sys/class/net/{alias}/ifindex"))?.trim().parse()?, alias }),
    )
}

/// `/proc/net/route`: Iface Destination Gateway Flags RefCnt Use Metric Mask …, hex fields.
fn pick_default(table: &str) -> Option<String> {
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let up = u32::from_str_radix(f.get(3)?, 16).ok()? & 1 == 1;
            (f.len() > 7 && f[1] == "00000000" && f[7] == "00000000" && up && !f[0].starts_with("foxy")).then(|| (f[6].parse::<u32>().unwrap_or(u32::MAX), f[0].to_string()))
        })
        .min()
        .map(|(_, i)| i)
}

/// Waits until the device exists (IPv4 has no duplicate-address wait to switch off here).
pub fn tune_tun(alias: &str, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    while !std::path::Path::new(&format!("/sys/class/net/{alias}")).exists() {
        if start.elapsed() > timeout {
            bail!("device {alias} did not appear");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Whether the device exists and is up (a TUN reports "unknown" while it carries traffic).
pub fn is_up(alias: &str) -> bool {
    std::fs::read_to_string(format!("/sys/class/net/{alias}/operstate")).is_ok_and(|s| matches!(s.trim(), "up" | "unknown"))
}

/// (bytes sent, bytes received) on the device, or None if it doesn't exist.
pub fn bytes(alias: &str) -> Option<(u64, u64)> {
    let read = |k: &str| std::fs::read_to_string(format!("/sys/class/net/{alias}/statistics/{k}")).ok()?.trim().parse().ok();
    Some((read("tx_bytes")?, read("rx_bytes")?))
}

/// Calls `f` (debounced, on its own thread) whenever a link or address changes (`ip monitor`). Runs for the process
/// lifetime: call it from the main thread, whose end (the process's) also ends `ip`.
pub fn on_interface_change(f: fn()) -> Result<()> {
    use std::{io::BufRead, os::unix::process::CommandExt};
    let mut cmd = std::process::Command::new("ip");
    cmd.args(["monitor", "link", "address"]).stdout(std::process::Stdio::piped());
    // `ip` would outlive us until the next link change, and with it the AppImage's mount (it holds the runtime's pipe)
    // SAFETY: only prctl, which is async-signal-safe, runs between fork and exec.
    unsafe { cmd.pre_exec(|| if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }) };
    let mut child = cmd.spawn()?;
    let out = child.stdout.take().expect("piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            let _ = tx.send(());
        }
        let _ = child.wait();
    });
    std::thread::spawn(move || {
        while rx.recv().is_ok() {
            // a change comes as a burst of lines: act once it settles
            while rx.recv_timeout(Duration::from_millis(500)).is_ok() {}
            f();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn picks_the_cheapest_default_route_outside_foxy() {
        let t = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
                 foxy-tun\t00000000\t00000000\t0001\t0\t0\t0\t00000000\t0\t0\t0\n\
                 wlan0\t00000000\t0102A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                 eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
                 eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(super::pick_default(t).as_deref(), Some("eth0"));
        assert_eq!(super::pick_default("Iface\n"), None);
    }
}

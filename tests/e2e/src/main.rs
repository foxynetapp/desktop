//! foxy-e2e: end-to-end tunnel checks on this machine (administrator on Windows, root or CAP_NET_ADMIN on Linux).
//!
//! `foxy-e2e tun <subscription-body-file>`: imports the body with foxy-core (in memory), and for every
//! server builds the real connect plan, runs the service's own generator / asset / runner code (sing-box
//! TUN, Xray behind it, amneziawg-go for AmneziaWG), then fetches the public IP through the tunnel.
//!
//! `foxy-e2e proxy <file> [protocol]`: the same in local proxy mode (no TUN, no admin): the public IP is fetched
//! through the plan's local SOCKS5 port.
//!
//! Network safety: before starting, the harness narrows the plan's capture to the test host's IPs
//! (`route_address` on the TUN, or the L3 tunnel's routes), so the rest of the machine's traffic never
//! enters the tunnel. That edit is test-only; the service runs core's documents unchanged.
//! Prints no addresses or credentials: only protocol, pass/fail, timings and byte counts.

use std::{process::Command, sync::Arc, time::Instant};

use anyhow::{Context, Result, bail};
use foxy_core::{
    ConnectTarget, Core,
    assets::{AssetFormat, AssetRecord, AssetRef, AssetRole, GeoKind},
    caps::PlatformCaps,
    events::{Event, EventSink},
    io_spec::HttpResponse,
    model::{GroupId, UnixSecs},
    module::{Engine as Eng, LatencyMethod, TrafficMode},
    CoreError,
};
use foxy_engine::Engine;
use foxy_service::{net, plan, runner};
use futures::executor::block_on;
use serde_json::{Value, json};

const TEST_HOST: &str = "api.ipify.org";

struct Quiet;
impl EventSink for Quiet {
    fn emit(&self, _: Event) {}
}

fn resolve_v4(host: &str) -> Result<Vec<String>> {
    use std::net::ToSocketAddrs;
    let v: Vec<String> = (host, 443).to_socket_addrs()?.filter(|a| a.is_ipv4()).map(|a| a.ip().to_string()).collect();
    if v.is_empty() {
        bail!("no IPv4 for {host}");
    }
    Ok(v)
}

/// HTTPS GET of the public IP, pinned to `ip` so the request takes the route we set up.
fn public_ip(ip: &str) -> Result<String> {
    let out = Command::new("curl")
        .args(["-4", "-s", "--max-time", "15", "--resolve", &format!("{TEST_HOST}:443:{ip}"), &format!("https://{TEST_HOST}")])
        .output()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || s.is_empty() {
        bail!("curl failed ({})", out.status);
    }
    Ok(s)
}

/// The public IP through the local SOCKS5 port (proxy mode).
fn public_ip_via(ip: &str, port: u16) -> Result<String> {
    let out = Command::new("curl")
        .args(["-4", "-s", "--max-time", "15", "--socks5", &format!("127.0.0.1:{port}"), "--resolve", &format!("{TEST_HOST}:443:{ip}"), &format!("https://{TEST_HOST}")])
        .output()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || s.is_empty() {
        bail!("curl through the proxy failed ({})", out.status);
    }
    Ok(s)
}

/// Test-only: capture just the test IPs.
fn narrow(g: &mut foxy_core::plan::Generated, ips: &[String]) -> Result<()> {
    let cidrs: Vec<String> = ips.iter().map(|ip| format!("{ip}/32")).collect();
    if let Some(sb) = &mut g.sing_box {
        let mut v: Value = serde_json::from_str(sb)?;
        for inb in v["inbounds"].as_array_mut().into_iter().flatten() {
            if inb["type"] == "tun" {
                inb["route_address"] = json!(cidrs);
                inb["strict_route"] = json!(false); // strict_route installs WFP filters; never on this machine
                inb.as_object_mut().unwrap().remove("route_exclude_address");
            }
        }
        *sb = serde_json::to_string(&v)?;
    }
    if !g.network.tunnel_routes.is_empty() {
        g.network.tunnel_routes = cidrs;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("wintun") {
        return wintun_probe();
    }
    let (cmd, file, only) = match &args[..] {
        [_, cmd, file] => (cmd, file, None),
        [_, cmd, file, only] => (cmd, file, Some(only.clone())),
        _ => bail!("usage: foxy-e2e tun|proxy <subscription-body-file> [protocol]"),
    };
    let proxy_mode = match cmd.as_str() {
        "tun" => false,
        "proxy" => true,
        _ => bail!("unknown command {cmd}"),
    };
    let platform = PlatformCaps {
        engines: vec![Eng::Xray, Eng::SingBox, Eng::WireGuardNt, Eng::AmneziaWg, Eng::SystemVpn],
        traffic_modes: vec![TrafficMode::Tun, TrafficMode::LocalProxy],
        latency: vec![LatencyMethod::RealDelay, LatencyMethod::TcpConnect],
        per_app_routing: false,
        kill_switch: true,
    };
    let core = Core::in_memory(platform, Arc::new(Quiet))?;
    if proxy_mode {
        let mut s = block_on(core.settings())?;
        s.traffic_mode = TrafficMode::LocalProxy;
        block_on(core.save_settings(&s))?;
    }
    let mut env = plan::Env::from_exe()?;
    // proxy mode runs unelevated: its assets go to a user folder
    if proxy_mode {
        env.asset_dir = std::env::temp_dir().join("foxy-e2e-assets");
        std::fs::create_dir_all(&env.asset_dir)?;
    }
    env.export_xray_asset_location();
    // Bundled geo set, as the app registers it.
    let dat = |k: GeoKind| std::fs::read(env.install_dir.join("geo").join(format!("{}.dat", k.prefix())));
    for k in [GeoKind::GeoIp, GeoKind::GeoSite] {
        let b = dat(k).context("bundled geo")?;
        block_on(core.register_asset(AssetRecord {
            asset: AssetRef::of(&b, AssetFormat::Dat),
            role: AssetRole::GeoDat(k),
            url: None,
            etag: None,
            size: b.len() as u64,
            fetched_at: None,
            updated_at: None,
            tags: vec![],
            cidrs: Vec::new(),
        }))?;
    }
    let body = std::fs::read(file).context("read subscription body")?;
    let resp = HttpResponse { status: 200, headers: vec![], body };
    let group: GroupId = block_on(core.add_subscription("https://subscription.invalid/", "e2e", &resp, UnixSecs(0)))?;
    let servers = block_on(core.servers(group))?;

    let engine = Engine::load(&foxy_engine::default_path()?)?;
    let phys = net::physical_interface()?.alias;
    let ips = resolve_v4(TEST_HOST)?;
    let direct = public_ip(&ips[0]).context("direct public IP")?;
    println!("servers: {}; test host IPs routed into the tunnel: {}", servers.len(), ips.len());
    let mut passed = 0;
    for (i, s) in servers.iter().enumerate() {
        if only.as_ref().is_some_and(|p| *p != s.protocol) {
            continue;
        }
        let label = format!("{i}: {}", s.protocol);
        let target = ConnectTarget::Server(s.id);
        let p = match block_on(core.connect_plan(target)) {
            Err(CoreError::MissingAssets(missing)) => {
                for m in missing {
                    let src = dat(m.kind)?;
                    block_on(core.register_asset(foxy_core::geo::srs_record(&src, m.kind, &m.tag)?.0))?;
                }
                block_on(core.connect_plan(target))
            }
            r => r,
        };
        let p = match p {
            Ok(p) => p,
            Err(e) => {
                println!("{label}: PLAN FAILED {e}");
                continue;
            }
        };
        // The plan crosses the pipe as postcard: check it survives the trip.
        let wire = postcard::to_stdvec(&p)?;
        let mut p: foxy_core::plan::ConnectPlan = postcard::from_bytes(&wire)?;
        // FOXY_E2E_PROTO=udp|tcp: only that transport's OpenVPN remotes. FOXY_E2E_FULL: no front router.
        if let Ok(proto) = std::env::var("FOXY_E2E_PROTO") {
            let v = &mut p.servers[0].data.value;
            if let Some(r) = v["remotes"].as_array_mut() {
                r.retain(|r| r["proto"] == proto.as_str());
                if r.is_empty() {
                    println!("{label}: SKIP no {proto} remote");
                    continue;
                }
            }
        }
        if std::env::var_os("FOXY_E2E_FULL").is_some() {
            p.servers[0].resolved.routing.value = Default::default();
        }
        let mut sl = plan::slots(&phys, &env, &p.servers[0].protocol);
        // FOXY_E2E_RESOLVER=system|encrypted|encrypted-bad (an unreachable DoH URL: the system fallback)
        if let Ok(mode) = std::env::var("FOXY_E2E_RESOLVER") {
            use foxy_core::settings::{ResolverMode, ServerResolver};
            let how = ServerResolver {
                mode: if mode == "system" { ResolverMode::System } else { ResolverMode::Encrypted },
                url: if mode == "encrypted-bad" { "https://127.0.0.1:9/dns-query" } else { "https://1.1.1.1/dns-query" }.into(),
            };
            let hosts = foxy_core::resolver::plan_hosts(&p);
            let t = Instant::now();
            (sl.server_ips, sl.server_dns_fell_back) = foxy_ipc::lookup::resolve(&hosts, &how);
            let ok = sl.server_ips.values().filter(|v| !v.is_empty()).count();
            println!("{label}: resolver {mode}: {ok}/{} hosts resolved in {} ms, fell back: {}", hosts.len(), t.elapsed().as_millis(), sl.server_dns_fell_back);
        }
        let mut g = match plan::generate(&p, &sl) {
            Ok(g) => g,
            Err(e) => {
                println!("{label}: GENERATE FAILED {e:#}");
                continue;
            }
        };
        if let Err(e) = plan::ensure_assets(&p, &env) {
            println!("{label}: ASSETS FAILED {e:#}");
            continue;
        }
        if !proxy_mode {
            narrow(&mut g, &ips)?;
        }
        let shape = format!(
            "{}{}{}",
            match g.l3.as_ref().map(|l| l.engine) {
                Some(Eng::AmneziaWg) => "amneziawg-go ",
                Some(Eng::SystemVpn) => "system-vpn ",
                Some(_) => "l3 ",
                None => "",
            },
            if g.xray.is_some() { "xray " } else { "" },
            if g.sing_box.is_some() { "sing-box-tun" } else { "" }
        );
        let t = Instant::now();
        let run = match runner::start(&engine, &g, "") {
            Ok(r) => r,
            Err((reason, e)) => {
                println!("{label} [{shape}]: START FAILED ({reason:?}) {e:#}");
                continue;
            }
        };
        let up_ms = t.elapsed().as_millis();
        if std::env::var_os("FOXY_E2E_DEBUG").is_some() {
            for alias in ["foxy-wg", "foxy-tun"] {
                let ps = format!("Get-NetIPAddress -InterfaceAlias {alias} -ErrorAction SilentlyContinue | ForEach-Object {{ \"addr $($_.InterfaceAlias) $($_.IPAddress)/$($_.PrefixLength) $($_.AddressState)\" }}; Get-NetRoute -InterfaceAlias {alias} -ErrorAction SilentlyContinue | ForEach-Object {{ \"route $($_.InterfaceAlias) $($_.DestinationPrefix) via $($_.NextHop) m=$($_.RouteMetric)\" }}; Get-NetIPInterface -InterfaceAlias {alias} -ErrorAction SilentlyContinue | ForEach-Object {{ \"if $($_.InterfaceAlias) $($_.AddressFamily) metric=$($_.InterfaceMetric) conn=$($_.ConnectionState)\" }}");
                if let Ok(o) = Command::new("powershell").args(["-NoProfile", "-Command", &ps]).output() {
                    print!("{}", String::from_utf8_lossy(&o.stdout));
                }
            }
        }
        let t = Instant::now();
        let via = match &p.settings {
            s if proxy_mode => public_ip_via(&ips[0], if s.port_mode == foxy_core::settings::PortMode::Mixed { s.mixed_port } else { s.socks_port }),
            _ => public_ip(&ips[0]),
        };
        let fetch_ms = t.elapsed().as_millis();
        let (up, down) = run.bytes();
        drop(run);
        // Proof of tunnelling: the HTTPS exchange crossed the tunnel adapter (the only route to the test IPs).
        // The exit IP is informational: this machine's own uplink may share an exit with a server.
        match via {
            // proxy mode: curl had no other way out than the local port
            Ok(ip) if proxy_mode || (up > 500 && down > 500) => {
                passed += 1;
                let exit = if ip != direct { "exit IP differs" } else { "exit IP same as direct" };
                println!("{label} [{shape}]: PASS ({exit}) up {up_ms} ms, fetch {fetch_ms} ms, tunnel bytes up {up} down {down}");
            }
            Ok(_) => println!("{label} [{shape}]: FAIL fetched without crossing the tunnel (bytes up {up} down {down})"),
            Err(e) => println!("{label} [{shape}]: FAIL {e:#} (tunnel bytes up {up} down {down})"),
        }
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
    let after = public_ip(&ips[0]).map(|ip| ip == direct).unwrap_or(false);
    println!("passed {passed}/{}; direct path restored: {after}", servers.len());
    Ok(())
}

/// `foxy-e2e wintun`: create and close Wintun adapters under a few names, to see what collides.
fn wintun_probe() -> Result<()> {
    type Create = unsafe extern "system" fn(*const u16, *const u16, *const u8) -> *mut std::ffi::c_void;
    type Close = unsafe extern "system" fn(*mut std::ffi::c_void);
    let dir = std::env::current_exe()?.parent().unwrap().to_path_buf();
    // SAFETY: the signed wintun.dll next to the exe.
    let lib = unsafe { libloading::Library::new(dir.join("wintun.dll"))? };
    let (create, close) = unsafe { (*lib.get::<Create>(b"WintunCreateAdapter")?, *lib.get::<Close>(b"WintunCloseAdapter")?) };
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    // A sing-box TUN with no routes (touches nothing), to see whether two Wintun copies can coexist.
    let engine = Engine::load(&foxy_engine::default_path()?)?;
    let sb = br#"{"log":{"level":"warn"},"inbounds":[{"type":"tun","tag":"t","interface_name":"foxy-probe-sb","address":["172.29.0.1/30"],"auto_route":false,"stack":"gvisor"}],"outbounds":[{"type":"direct"}]}"#;
    let order: Vec<String> = std::env::args().skip(2).collect();
    let mut held = Vec::new();
    for step in order {
        let step = step.as_str();
        if step == "sb" {
            match engine.start(foxy_engine::Kind::SingBox, sb) {
                Ok(i) => { println!("sing-box TUN: ok"); held.push(i); }
                Err(e) => println!("sing-box TUN: FAILED {e:#}"),
            }
            continue;
        }
        let ty = "Foxy";
        let name = step;
        // SAFETY: valid wide strings, null GUID.
        let h = unsafe { create(w(name).as_ptr(), w(ty).as_ptr(), std::ptr::null()) };
        let e = std::io::Error::last_os_error();
        println!("wintun.dll {name}: {}", if h.is_null() { format!("FAILED {e}") } else { "ok".into() });
        if !h.is_null() {
            std::thread::sleep(std::time::Duration::from_millis(300));
            unsafe { close(h) };
        }
    }
    drop(held);
    if true {
        return Ok(());
    }
    for name in ["foxy-l3", "foxyprobe1"] {
        for ty in ["Foxy", "Wintun"] {
            // SAFETY: valid wide strings, null GUID.
            let h = unsafe { create(w(name).as_ptr(), w(ty).as_ptr(), std::ptr::null()) };
            let e = std::io::Error::last_os_error();
            println!("{name} / {ty}: {}", if h.is_null() { format!("FAILED {e}") } else { "ok".into() });
            if !h.is_null() {
                unsafe { close(h) };
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    Ok(())
}

//! Latency runs ("test all", one row, the ping tile, the editor's Test): core's probe plan groups servers by engine
//! in list order and the groups run one at a time, each engine handed its whole list (sing-box and Xray probe 10 at
//! a time in one foxy-probe instance, AmneziaWG 4 netstack devices, TCP / ICMP 8). An engine that isn't up after
//! [`START`] fails its whole group ("engine failed"). Then the failures get a second pass, 3 at a time. Every host
//! a probe dials is resolved first by Settings › Server address lookup, as a connect resolves it.

use std::{
    collections::HashMap,
    io::Write,
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use foxy_core::{
    module::LatencyMethod,
    generate::{ProbeEngine, ProbeGroup, ProbeTarget, ServerIps},
};
use foxy_ipc::{ProbeBatch, read_frame, write_frame};
use serde_json::Value;

use crate::application::{model::Latency, ports::LatEvent};

/// How long an engine gets to come up before its whole group reads "engine failed".
const START: Duration = Duration::from_secs(20);
/// A probe's warm-up request (connect and handshakes included) and each of its two follow-ups.
pub const WARM_MS: u32 = 5000;
pub const FOLLOW_MS: u32 = 2000;

/// What the runner runs on: core's plan, foxy-probe, the network.
pub trait ProbeIo: Sync {
    /// Core's probe plan for `ids` with these pinned addresses.
    fn plan(&self, ids: &[String], real_delay: bool, ips: &ServerIps) -> Result<Vec<ProbeGroup>>;
    fn resolver(&self) -> foxy_core::settings::ServerResolver;
    fn url(&self) -> String;
    /// One engine group in foxy-probe: its events until done (or `cancel`).
    fn batch(&self, req: ProbeBatch, cancel: &dyn Fn() -> bool, on: &mut dyn FnMut(Value)) -> Result<()>;
    /// A TCP connect or an ICMP echo to `ip`; None = no answer.
    fn direct(&self, method: LatencyMethod, ip: Option<&str>, host: &str, port: u16) -> Option<u32>;
}

/// One run. `on` gets each event as it lands; nothing lands once `cancel` is set.
pub fn run(io: &dyn ProbeIo, ids: &[String], real_delay: bool, cancel: &AtomicBool, on: &(dyn Fn(LatEvent) + Sync)) -> Result<()> {
    let ips = Mutex::new(ServerIps::new());
    let results: Mutex<HashMap<String, Latency>> = Mutex::new(HashMap::new());
    let record = |id: String, l: Latency| {
        if !cancel.load(Ordering::Relaxed) {
            results.lock().unwrap().insert(id.clone(), l.clone());
            on(LatEvent::Result(id, l));
        }
    };
    let runner = Runner { io, ips: &ips, cancel, on, record: &record };
    for g in runner.pinned(ids, real_delay)? {
        runner.group(&g, false, real_delay)?;
    }
    let again: Vec<String> = {
        let r = results.lock().unwrap();
        ids.iter().filter(|id| r.get(*id).is_some_and(|l| matches!(l, Latency::Failed { .. }))).cloned().collect()
    };
    if !again.is_empty() && !cancel.load(Ordering::Relaxed) {
        eprintln!("latency: second pass: {} servers", again.len());
        for g in runner.pinned(&again, real_delay)? {
            runner.group(&g, true, real_delay)?;
        }
    }
    Ok(())
}

struct Runner<'a> {
    io: &'a dyn ProbeIo,
    ips: &'a Mutex<ServerIps>,
    cancel: &'a AtomicBool,
    on: &'a (dyn Fn(LatEvent) + Sync),
    record: &'a (dyn Fn(String, Latency) + Sync),
}

impl Runner<'_> {
    /// The plan twice: once to learn its hosts (and the test URL's), then with their addresses.
    fn pinned(&self, ids: &[String], real_delay: bool) -> Result<Vec<ProbeGroup>> {
        let first = self.io.plan(ids, real_delay, &ServerIps::new())?;
        let url = self.io.url();
        let mut hosts: Vec<String> = first.iter().flat_map(|g| g.servers.iter().flat_map(|t| t.hosts.iter().cloned().chain([t.host.clone()]))).collect();
        hosts.extend(url_host(&url));
        hosts.retain(|h| !h.is_empty() && h.parse::<std::net::IpAddr>().is_err());
        hosts.sort();
        hosts.dedup();
        let (found, fell_back) = foxy_ipc::lookup::resolve(&hosts, &self.io.resolver());
        if fell_back {
            eprintln!("latency: encrypted lookup failed; used the system DNS");
        }
        // merged: a retry or a draft test mustn't drop the answers a running group still dials
        let ips = {
            let mut ips = self.ips.lock().unwrap();
            ips.extend(found.into_iter().filter(|(_, v)| !v.is_empty()));
            ips.clone()
        };
        self.io.plan(ids, real_delay, &ips)
    }

    fn ip(&self, host: &str) -> Option<String> {
        self.ips.lock().unwrap().get(host).and_then(|v| v.first().cloned())
    }

    fn group(&self, g: &ProbeGroup, retry: bool, real_delay: bool) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let t0 = Instant::now();
        let what = format!("{:?} group of {}{}", g.engine, g.servers.len(), if retry { " (retry)" } else { "" });
        eprintln!("latency: {what}: starting");
        match g.engine {
            ProbeEngine::SingBox | ProbeEngine::Xray => {
                if !self.engine(g, if retry { 3 } else { 10 }, &what)? {
                    // the instance refused the config: one bad server mustn't fail the rest, so each gets its own
                    eprintln!("latency: {what}: engine refused the group; one instance per server");
                    for t in &g.servers {
                        for one in self.pinned(&[t.id.0.to_string()], real_delay)? {
                            self.group(&one, retry, real_delay)?;
                        }
                    }
                }
            }
            ProbeEngine::AmneziaWg => {
                let targets: Vec<(String, String)> =
                    g.servers.iter().filter_map(|t| Some((t.id.0.to_string(), self.pin_endpoints(t.config.as_deref()?)))).collect();
                let req = ProbeBatch {
                    engine: foxy_ipc::ProbeEngine::AmneziaWg(targets),
                    url: self.io.url(),
                    concurrency: if retry { 3 } else { 4 },
                    warm_ms: WARM_MS,
                    follow_ms: FOLLOW_MS,
                    label: what.clone(),
                };
                let by_id: HashMap<String, &ProbeTarget> = g.servers.iter().map(|t| (t.id.0.to_string(), t)).collect();
                self.events(req, &by_id, &what)?;
            }
            ProbeEngine::Direct => {
                let queue = Mutex::new(g.servers.iter());
                std::thread::scope(|s| {
                    for _ in 0..if retry { 3 } else { 8 } {
                        s.spawn(|| {
                            while !self.cancel.load(Ordering::Relaxed) {
                                let Some(t) = queue.lock().unwrap().next() else { break };
                                let id = t.id.0.to_string();
                                (self.on)(LatEvent::Testing(id.clone()));
                                let l = match t.method {
                                    None => Latency::NotMeasurable,
                                    Some(m) => {
                                        let ms = self.io.direct(m, self.ip(&t.host).as_deref(), &t.host, t.port);
                                        ms.map_or(Latency::Failed { engine: false }, |ms| Latency::Ms { ms, method: m })
                                    }
                                };
                                (self.record)(id, l);
                            }
                        });
                    }
                });
            }
        }
        eprintln!("latency: {what}: done in {} ms", t0.elapsed().as_millis());
        Ok(())
    }

    /// One foxy-probe instance for the group. False when the engine refused to start a group of several (nothing
    /// reported yet): the caller splits it.
    fn engine(&self, g: &ProbeGroup, concurrency: u32, what: &str) -> Result<bool> {
        let by_tag: HashMap<String, &ProbeTarget> = g.servers.iter().filter_map(|t| Some((t.tag.clone()?, t))).collect();
        let req = ProbeBatch {
            engine: foxy_ipc::ProbeEngine::Instance {
                kind: if g.engine == ProbeEngine::SingBox { 2 } else { 1 },
                config: g.config.clone().unwrap_or_default().into_bytes(),
                tags: by_tag.keys().cloned().collect(),
            },
            url: self.io.url(),
            concurrency,
            warm_ms: WARM_MS,
            follow_ms: FOLLOW_MS,
            label: what.to_string(),
        };
        self.events(req, &by_tag, what)
    }

    /// Runs a batch and reports its events; see [`Runner::engine`] for the result.
    fn events(&self, req: ProbeBatch, by_key: &HashMap<String, &ProbeTarget>, what: &str) -> Result<bool> {
        let several = by_key.len() > 1;
        let fail_all = |why: &str| {
            for t in by_key.values() {
                eprintln!("latency: server {}: engine failed: {why}", t.id.0);
                (self.record)(t.id.0.to_string(), Latency::Failed { engine: true });
            }
        };
        let mut left: Vec<String> = by_key.keys().cloned().collect();
        let mut refused = false;
        let started = AtomicBool::new(false);
        let t0 = Instant::now();
        // the start watchdog: a hung start can't be killed, so the run stops waiting for it
        let stop = AtomicBool::new(false);
        let hung = AtomicBool::new(false);
        std::thread::scope(|s| -> Result<()> {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) && !self.cancel.load(Ordering::Relaxed) {
                    if !started.load(Ordering::Relaxed) && t0.elapsed() > START {
                        hung.store(true, Ordering::Relaxed);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let give_up = AtomicBool::new(false);
            let quit = || self.cancel.load(Ordering::Relaxed) || hung.load(Ordering::Relaxed) || give_up.load(Ordering::Relaxed);
            let r = self.io.batch(req, &quit, &mut |e| {
                let key = e["tag"].as_str().unwrap_or_default().to_string();
                if let Some(ok) = e.get("started") {
                    if ok.as_bool() == Some(true) {
                        started.store(true, Ordering::Relaxed);
                        eprintln!("latency: {what}: engine up in {} ms", t0.elapsed().as_millis());
                    } else {
                        let why = e["error"].as_str().unwrap_or_default();
                        eprintln!("latency: {what}: engine failed: {why}");
                        if several {
                            refused = true;
                        } else {
                            fail_all(why);
                            left.clear();
                        }
                        give_up.store(true, Ordering::Relaxed);
                    }
                } else if e.get("begin").is_some() {
                    if let Some(t) = by_key.get(&key) {
                        (self.on)(LatEvent::Testing(t.id.0.to_string()));
                    }
                } else if let Some(t) = by_key.get(&key) {
                    left.retain(|k| *k != key);
                    let l = e["ms"].as_u64().map_or(Latency::Failed { engine: false }, |ms| Latency::Ms { ms: ms as u32, method: LatencyMethod::RealDelay });
                    if let Some(err) = e["error"].as_str() {
                        eprintln!("latency: server {}: {err}", t.id.0);
                    }
                    (self.record)(t.id.0.to_string(), l);
                }
            });
            stop.store(true, Ordering::Relaxed);
            r
        })?;
        if refused {
            return Ok(false);
        }
        if hung.load(Ordering::Relaxed) {
            eprintln!("latency: {what}: engine not up after {} s", START.as_secs());
            fail_all("not up in time");
            return Ok(true);
        }
        // a server the engine never answered for (it shouldn't happen) reads as a timeout, not as still testing
        for k in left {
            if let Some(t) = by_key.get(&k) {
                eprintln!("latency: server {}: no result from the engine", t.id.0);
                (self.record)(t.id.0.to_string(), Latency::Failed { engine: false });
            }
        }
        Ok(true)
    }

    /// wg-quick `Endpoint` host names to their pinned addresses (amneziawg-go takes addresses only).
    fn pin_endpoints(&self, conf: &str) -> String {
        conf.lines()
            .map(|line| {
                let Some((k, v)) = line.split_once('=') else { return line.to_string() };
                if !k.trim().eq_ignore_ascii_case("endpoint") {
                    return line.to_string();
                }
                let v = v.trim();
                let Some((host, port)) = v.rsplit_once(':') else { return line.to_string() };
                match self.ip(host) {
                    Some(ip) if ip.contains(':') => format!("{} = [{ip}]:{port}", k.trim()),
                    Some(ip) => format!("{} = {ip}:{port}", k.trim()),
                    None => line.to_string(),
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') { host.split(']').next()?.trim_start_matches('[') } else { host.split(':').next()? };
    Some(host.to_string())
}

/// foxy-probe for one batch: the request over stdin, events from stdout until done; killed on cancel.
pub fn spawn_batch(mut cmd: std::process::Command, req: &ProbeBatch, cancel: &dyn Fn() -> bool, on: &mut dyn FnMut(Value)) -> Result<()> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("start foxy-probe")?;
    if let Some(e) = child.stderr.take() {
        super::ui_log::follow(foxy_ipc::LogSource::Probe, e);
    }
    // configs carry secrets: they go over stdin, never the command line; stdin stays open (closing it cancels)
    let mut stdin = child.stdin.take().context("probe stdin")?;
    write_frame(&mut stdin, req)?;
    stdin.flush()?;
    let mut stdout = child.stdout.take().context("probe stdout")?;
    let (tx, rx) = mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        loop {
            match read_frame::<String>(&mut stdout) {
                Ok(e) => {
                    if tx.send(e).is_err() {
                        return None;
                    }
                }
                Err(e) => return Some(e),
            }
        }
    });
    let mut done = false;
    loop {
        if cancel() {
            let _ = child.kill();
            break;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(e) => {
                let v: Value = serde_json::from_str(&e).unwrap_or_default();
                done = v.get("done").is_some();
                on(v);
                if done {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdin);
    let status = child.wait();
    // a stream that broke off (garbled, or the process died) would otherwise read as timeouts with no reason
    if !done && !cancel() {
        let why = reader.join().ok().flatten().map_or_else(|| "no reason".to_string(), |e| format!("{e:#}"));
        eprintln!("latency: foxy-probe: stream ended before done: {why}; exit {status:?}");
    }
    Ok(())
}

/// Real delay of the connected server, for any protocol: GETs to `url` over the default route, which is the tunnel
/// while connected. A warm-up, then the fastest of two follow-ups on the kept-alive connection, as the engines
/// measure. Tries until one answer or 5 s is spent, so a quick failure doesn't flash "timeout" at once.
pub fn through_tunnel(url: &str) -> Option<u32> {
    let end = Instant::now() + Duration::from_secs(5);
    while let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| *d > Duration::from_millis(200)) {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(left)).max_redirects(0).http_status_as_error(false).build().into();
        let get = || -> Option<u32> {
            let t = Instant::now();
            let mut r = agent.get(url).call().ok()?;
            let _ = r.body_mut().read_to_vec(); // drained: the connection goes back to the pool
            Some(t.elapsed().as_millis().max(1) as u32)
        };
        if let Some(warm) = get() {
            return Some([get(), get()].into_iter().flatten().min().unwrap_or(warm));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_hosts() {
        assert_eq!(url_host("https://www.gstatic.com/generate_204").as_deref(), Some("www.gstatic.com"));
        assert_eq!(url_host("http://u:p@[::1]:8080/x").as_deref(), Some("::1"));
        assert_eq!(url_host("http://1.2.3.4:80?x").as_deref(), Some("1.2.3.4"));
        assert_eq!(url_host("nope"), None);
    }
}

//! The service side of a session: a driver thread runs foxy-core's session state machine
//! (`core::session::Session`: handshake deadline, retries, failover, network change, resume) and
//! carries out its effects. Engines start on worker threads; their results come back as facts
//! tagged with an epoch, so a stale attempt can't touch a newer one (core's epoch contract).

use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use foxy_core::{
    assets::GeoAssets,
    model::MonoMs,
    plan::{ConnectPlan, Slots},
    session::{Effect, Fact, FailKind, Input, Session as Machine, SessionEvent, SessionState},
};
use foxy_engine::Engine;
use foxy_ipc::{ServiceEvent, ServiceRequest};

use crate::{
    killswitch, net,
    plan::{self, Env},
    runner::{self, Running},
};

enum Msg {
    Start(Box<ConnectPlan>),
    /// `keep_block`: the service stops for an update, so a kill-switch block stays up for the next version.
    Stop { keep_block: bool },
    NetworkChanged,
    /// A worker's result for the attempt started in `epoch`.
    Started { epoch: u64, result: Result<Running, runner::Fail> },
    /// A balancer health check's answer for the engines of `epoch`.
    Probed { epoch: u64, ok: bool },
}

#[derive(Clone)]
struct Published {
    event: SessionEvent,
    tunnel_if: Option<String>,
    engine: Option<String>,
    ports: foxy_ipc::LocalPorts,
    hint: Option<String>,
    blocking: bool,
}

pub struct Session {
    tx: Mutex<mpsc::Sender<Msg>>,
    status: Arc<Mutex<Published>>,
    asset_dir: std::path::PathBuf,
    /// The asset each pipe instance is uploading (`PutAsset`; one thread per instance): its SHA-256, size and the
    /// bytes so far. Dropped when that client goes, so a stalled upload holds no memory.
    upload: Mutex<std::collections::HashMap<std::thread::ThreadId, Option<(String, u64, Vec<u8>)>>>,
    /// Set by [`Session::hold`]: the next stop is an update's, and keeps the block.
    hold: std::sync::atomic::AtomicBool,
}

/// What `kill_switch` holds for a block this service found at startup: no tunnel device is permitted in it, and it
/// never equals a real one, so the first Connect rebuilds it.
const HELD: &str = "<held>";

fn slots(env: &Env, protocol: &str) -> Slots {
    match net::physical_interface() {
        Ok(i) => plan::slots(&i.alias, env, protocol),
        Err(_) => Slots { physical_if: None, ..plan::slots("", env, protocol) },
    }
}

impl Session {
    pub fn new(env: Env) -> Self {
        let engine = Engine::load(&env.dll_dir.join(foxy_engine::DLL_NAME));
        if let Err(e) = &engine {
            eprintln!("engine DLL: {e:#}");
        }
        let (tx, rx) = mpsc::channel();
        let idle = Published {
            event: SessionEvent { state: SessionState::Disconnected, up_bytes: 0, down_bytes: 0, connected_ms: None, notices: Vec::new(), traffic_mode: None },
            tunnel_if: None,
            engine: None,
            ports: Default::default(),
            hint: None,
            blocking: false,
        };
        let status = Arc::new(Mutex::new(idle));
        let asset_dir = env.asset_dir.clone();
        let driver = Driver {
            machine: Machine::new(slots(&env, "")),
            env: Arc::new(env),
            engine: engine.ok(),
            epoch: 0,
            running: None,
            geo: GeoAssets::default(),
            // a block held over an update (or left by a crash) is reported, so the app reconnects or lifts it
            kill_switch: killswitch::held().then(|| HELD.to_string()),
            hint: None,
            protocol: String::new(),
            hosts: Vec::new(),
            resolver: Default::default(),
            probe_url: String::new(),
            pins: Default::default(),
            attempting: false,
            tx: tx.clone(),
            status: status.clone(),
            t0: Instant::now(),
            next_wake: None,
        };
        std::thread::spawn(move || driver.run(rx));
        Session { tx: Mutex::new(tx), status, asset_dir, upload: Mutex::default(), hold: Default::default() }
    }

    fn send(&self, m: Msg) {
        let _ = self.tx.lock().unwrap().send(m);
    }

    fn status(&self) -> ServiceEvent {
        let p = self.status.lock().unwrap().clone();
        ServiceEvent::Status { event: p.event, tunnel_if: p.tunnel_if, engine: p.engine, ports: p.ports, hint: p.hint, blocking: p.blocking }
    }

    /// An OS network change (any adapter); core decides whether the physical one changed.
    pub fn network_changed(&self) {
        self.send(Msg::NetworkChanged);
    }

    pub fn stop(&self) {
        self.send(Msg::Stop { keep_block: false });
    }

    /// The service is about to stop for an update (the installer's control code, or the portable app before it
    /// quits): that stop keeps the kill-switch block, so nothing leaks until the new version reconnects.
    pub fn hold(&self) {
        self.hold.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn wait_for(&self, done: impl Fn(&SessionState) -> bool, limit: Duration) {
        let until = Instant::now() + limit;
        while !done(&self.status.lock().unwrap().event.state) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Called on service stop: tear down engines and routes before the process exits.
pub fn shutdown(session: &Session) {
    session.send(Msg::Stop { keep_block: session.hold.load(std::sync::atomic::Ordering::SeqCst) });
    // Give the driver a moment to drop the engines (routes, adapters).
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if matches!(session.status.lock().unwrap().event.state, SessionState::Disconnected) {
            break;
        }
    }
    crate::portable::cleanup();
}

impl crate::pipe::Handler for Session {
    fn client_gone(&self) {
        self.upload.lock().unwrap_or_else(|e| e.into_inner()).remove(&std::thread::current().id());
    }

    fn shutdown(&self) {
        shutdown(self);
    }

    fn handle(&self, req: ServiceRequest) -> ServiceEvent {
        match req {
            ServiceRequest::Hello { .. } => return ServiceEvent::Rejected("already greeted".into()),
            ServiceRequest::Status => {}
            ServiceRequest::Logs { after } => {
                let (lines, next) = crate::logs::read(after);
                return ServiceEvent::Logs { lines, next };
            }
            ServiceRequest::Log { source, lines } => {
                crate::logs::from_client(source, &lines);
                return ServiceEvent::Logged;
            }
            ServiceRequest::ClearLogs => {
                return match crate::logs::clear() {
                    Ok(()) => ServiceEvent::Logged,
                    Err(e) => {
                        crate::logs::write(foxy_core::logs::Component::Service, &format!("clearing the logs failed: {e}"));
                        ServiceEvent::Rejected(format!("{e}"))
                    }
                };
            }
            ServiceRequest::HasAsset { sha256 } => {
                return match plan::has_asset(&self.asset_dir, &sha256) {
                    Ok(have) => ServiceEvent::Asset { have },
                    Err(e) => ServiceEvent::Rejected(format!("{e:#}")),
                };
            }
            ServiceRequest::PutAsset { sha256, offset, total, chunk } => {
                let mut uploads = self.upload.lock().unwrap_or_else(|e| e.into_inner());
                let up = uploads.entry(std::thread::current().id()).or_default();
                return match plan::put_asset(&self.asset_dir, up, sha256, offset, total, chunk) {
                    Ok(have) => ServiceEvent::Asset { have },
                    Err(e) => {
                        *up = None;
                        ServiceEvent::Rejected(format!("{e:#}"))
                    }
                };
            }
            ServiceRequest::HoldForUpdate => self.hold(),
            ServiceRequest::Disconnect => {
                self.stop();
                self.wait_for(|s| matches!(s, SessionState::Disconnected), Duration::from_secs(5));
            }
            ServiceRequest::Connect(plan) => {
                if let Err(e) = plan::validate(&plan) {
                    return ServiceEvent::Rejected(format!("{e:#}"));
                }
                crate::logs::prune(plan.settings.keep_logs);
                let first = plan.servers.first().map(|s| s.id.clone());
                self.send(Msg::Start(plan));
                // Answer once the driver took it, so the reply never shows the state from before: an old Error or
                // another server's session would end the app's polling while this attempt goes on
                self.wait_for(|s| matches!(s, SessionState::Connecting { server, .. } | SessionState::Connected { server } if Some(server) == first.as_ref()), Duration::from_secs(2));
            }
        }
        self.status()
    }
}

struct Driver {
    machine: Machine,
    env: Arc<Env>,
    engine: Option<Engine>,
    epoch: u64,
    running: Option<Running>,
    /// The current plan's geo assets (to answer NeedAssets).
    geo: GeoAssets,
    /// The tunnel device the kill-switch block lets through, while it's on.
    kill_switch: Option<String>,
    /// The last attempt's [`crate::Hint`], shown while the session is in error.
    hint: Option<String>,
    /// The protocol of the plan's first server (names the L3 adapter in the slots).
    protocol: String,
    /// The plan's server host names, how to resolve them, and the last answer (core's `Slots.server_ips`).
    hosts: Vec<String>,
    resolver: foxy_core::settings::ServerResolver,
    probe_url: String,
    pins: foxy_ipc::lookup::Pins,
    /// Between `Effect::Start` and `Effect::StopEngines`: an attempt's engines may be up (`running` is set only
    /// once they are), so no lookup then.
    attempting: bool,
    tx: mpsc::Sender<Msg>,
    status: Arc<Mutex<Published>>,
    t0: Instant,
    next_wake: Option<MonoMs>,
}

impl Driver {
    fn slots(&self) -> Slots {
        let mut s = slots(&self.env, &self.protocol);
        (s.server_ips, s.server_dns_fell_back) = self.pins.clone();
        s
    }

    /// Resolves the plan's hosts again and hands them to core (no engines are up when this runs).
    fn refresh_pins(&mut self) {
        self.pins = foxy_ipc::lookup::resolve(&self.hosts, &self.resolver);
        let step = self.machine.handle(self.now(), Input::Fact(Fact::NetworkChanged { slots: self.slots() }));
        self.apply(step);
    }

    fn now(&self) -> MonoMs {
        MonoMs(self.t0.elapsed().as_millis() as u64)
    }

    fn run(mut self, rx: mpsc::Receiver<Msg>) {
        self.publish(); // a held block shows as `blocking` before the first request
        loop {
            let now = self.now().0;
            // Wake for core's deadline, and once a second while up for byte counters.
            let mut wait = self.next_wake.map_or(u64::MAX, |w| w.0.saturating_sub(now));
            if self.running.is_some() {
                wait = wait.min(1000);
            }
            let input = match rx.recv_timeout(Duration::from_millis(wait.min(3_600_000))) {
                Ok(Msg::Start(plan)) => {
                    self.hint = None;
                    self.geo = plan.settings.geo.clone();
                    // The L3 adapter's name depends on the engine: tell core before it generates.
                    self.protocol = plan.servers.first().map(|s| s.protocol.clone()).unwrap_or_default();
                    self.hosts = foxy_core::resolver::plan_hosts(&plan);
                    self.resolver = plan.settings.server_resolver.clone();
                    self.probe_url = plan.settings.probe_url.clone();
                    // stop a running session first (the kill-switch block stays), so the lookup never rides a tunnel
                    let step = self.machine.handle(self.now(), Input::Stop);
                    self.apply(step);
                    self.refresh_pins();
                    Input::Start(*plan)
                }
                Ok(Msg::Stop { keep_block }) => {
                    self.hosts.clear();
                    self.pins = Default::default();
                    let step = self.machine.handle(self.now(), Input::Stop);
                    self.apply(step);
                    if keep_block && self.kill_switch.is_some() {
                        eprintln!("stopping for an update: the kill-switch block stays");
                        if let Err(e) = killswitch::hold() {
                            eprintln!("kill switch hold: {e:#}");
                        }
                    } else if self.kill_switch.take().is_some()
                        && let Err(e) = killswitch::disable()
                    {
                        // The user disconnected: the block goes too (after a crash it stays, by design).
                        eprintln!("kill switch off: {e:#}");
                    }
                    self.geo = GeoAssets::default();
                    self.publish();
                    continue;
                }
                Ok(Msg::NetworkChanged) => Input::Fact(Fact::NetworkChanged { slots: self.slots() }),
                Ok(Msg::Probed { epoch, ok }) if epoch == self.epoch => Input::Fact(Fact::ProbeResult { ok }),
                Ok(Msg::Probed { .. }) => continue,
                Ok(Msg::Started { epoch, result }) => {
                    eprintln!("[{} ms] attempt of epoch {epoch} finished ok={} (current {})", self.now().0, result.is_ok(), self.epoch);
                    if epoch != self.epoch {
                        if let Err((kind, e)) = &result {
                            eprintln!("superseded attempt failed ({kind:?}): {e:#}");
                        }
                        continue; // superseded: dropping `result` stops its engines
                    }
                    match result {
                        Ok(r) => {
                            // WFP permits the tunnel device by LUID, and the block went up before the engines made
                            // the device: rebuilt now that it exists, or tunnel traffic stays blocked
                            if cfg!(windows)
                                && let Some(alias) = self.kill_switch.clone().filter(|a| !a.is_empty())
                                && let Err(e) = killswitch::enable(&killswitch::rules(&killswitch::Config { install_dir: self.env.install_dir.clone(), tun_alias: alias }))
                            {
                                eprintln!("kill switch on: {e:#}");
                            }
                            self.running = Some(r);
                            Input::Fact(Fact::Up)
                        }
                        Err((kind, e)) => {
                            // Engine text can echo config: it stays in the service log.
                            eprintln!("attempt failed ({kind:?}): {e:#}");
                            self.hint = e.downcast_ref::<crate::Hint>().map(|h| h.0.clone());
                            Input::Fact(Fact::Failed { kind, detail: String::new() })
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.next_wake.is_some_and(|w| w.0 <= self.now().0) {
                        // a wake with no engines up (settled, backed off) starts an attempt: resolve right before
                        if !self.attempting && !self.hosts.is_empty() {
                            self.refresh_pins();
                        }
                        Input::Wake
                    } else if self.running.as_ref().is_some_and(|r| r.lost()) {
                        Input::Fact(Fact::Failed { kind: FailKind::TunnelLost, detail: String::new() })
                    } else if let Some(r) = &self.running {
                        let (up, down) = r.bytes();
                        Input::Fact(Fact::Stats { up_bytes: up, down_bytes: down })
                    } else {
                        continue;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            let step = self.machine.handle(self.now(), input);
            self.apply(step);
            self.publish();
        }
    }

    fn apply(&mut self, step: foxy_core::session::Step) {
        self.next_wake = step.next_wake;
        let mut queue: std::collections::VecDeque<Effect> = step.effects.into();
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::NeedAssets(refs) => {
                    for r in refs {
                        let fact = match plan::ensure_asset(&r, &self.geo, &self.env) {
                            Ok(()) => Fact::AssetStored(r),
                            Err(e) => {
                                eprintln!("asset {}: {e:#}", r.file_name());
                                Fact::AssetFailed { asset: r }
                            }
                        };
                        let step = self.machine.handle(self.now(), Input::Fact(fact));
                        self.next_wake = step.next_wake;
                        queue.extend(step.effects);
                    }
                }
                Effect::Start { generated, server } => {
                    self.attempting = true;
                    self.epoch += 1;
                    eprintln!("[{} ms] start server {} (epoch {}), {:?} mode", self.now().0, server.0, self.epoch, generated.network.mode);
                    // what live info tells the user this attempt doesn't apply (an ignored traffic mode, skipped rules)
                    for n in &generated.network.notices {
                        eprintln!("notice: {n}");
                    }
                    self.running = None; // the previous attempt goes first
                    let tun_alias = generated.network.tun.clone().or_else(|| crate::l3_adapter(&self.protocol).map(str::to_string)).unwrap_or_default();
                    // the kill switch was turned off since: a block still up (an earlier session's, a held one) goes
                    if !generated.network.kill_switch
                        && self.kill_switch.take().is_some()
                        && let Err(e) = killswitch::disable()
                    {
                        eprintln!("kill switch off: {e:#}");
                    }
                    // a switch to another protocol may use another device: the block is rebuilt for it
                    if generated.network.kill_switch && self.kill_switch.as_deref() != Some(tun_alias.as_str()) {
                        let rules = killswitch::rules(&killswitch::Config { install_dir: self.env.install_dir.clone(), tun_alias: tun_alias.clone() });
                        match killswitch::enable(&rules) {
                            Ok(()) => self.kill_switch = Some(tun_alias),
                            Err(e) => eprintln!("kill switch on: {e:#}"),
                        }
                    }
                    let (epoch, tx, engine, probe) = (self.epoch, self.tx.clone(), self.engine.clone(), self.probe_url.clone());
                    std::thread::spawn(move || {
                        let result = match engine {
                            None => Err((FailKind::EngineStart, anyhow::anyhow!("the engine DLL isn't installed"))),
                            Some(engine) => runner::start(&engine, &generated, &probe),
                        };
                        let _ = tx.send(Msg::Started { epoch, result });
                    });
                }
                Effect::StopEngines => {
                    eprintln!("[{} ms] stop engines (epoch {})", self.now().0, self.epoch);
                    self.epoch += 1;
                    self.running = None;
                    self.attempting = false;
                }
                Effect::Probe { url, timeout_ms } => {
                    // off the driver thread: a check may take up to its timeout
                    if let Some((p, tag)) = self.running.as_ref().and_then(|r| r.prober.clone()) {
                        let (epoch, tx) = (self.epoch, self.tx.clone());
                        std::thread::spawn(move || {
                            let ok = p.probe(tag, &url, timeout_ms);
                            let _ = tx.send(Msg::Probed { epoch, ok });
                        });
                    }
                }
                Effect::Emit(_) => {} // published after every step
                _ => {}
            }
        }
    }

    fn publish(&self) {
        let event = self.machine.status(self.now());
        let before = std::mem::discriminant(&self.status.lock().unwrap().event.state);
        if before != std::mem::discriminant(&event.state) {
            eprintln!("[{} ms] state -> {:?} (epoch {})", self.now().0, event.state, self.epoch);
        }
        let running = matches!(event.state, SessionState::Connected { .. }).then_some(self.running.as_ref()).flatten();
        let tunnel_if = running.map(|r| r.tunnel_if.clone());
        let engine = running.map(|r| r.engine.clone());
        let ports = running.map(|r| r.ports.clone()).unwrap_or_default();
        let hint = matches!(event.state, SessionState::Error { .. }).then(|| self.hint.clone()).flatten();
        let blocking = self.kill_switch.is_some();
        *self.status.lock().unwrap() = Published { event, tunnel_if, engine, ports, hint, blocking };
    }
}

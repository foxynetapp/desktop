//! foxy-probe: latency tests for servers that aren't connected. Short-lived and unprivileged, so an engine that
//! crashes or hangs takes nothing else with it.
//! Reads one `ProbeBatch` frame on stdin and streams the engine's events as frames on stdout (see `foxy_ipc`);
//! stdin closing cancels the batch.
//! `--hold`: reads one `ProbeTarget` frame, starts it, answers `Option<String>` (the start error), and keeps it
//! running until stdin closes (the app's "Fetch through" fetches go through its loopback SOCKS inbound).

use std::{
    io::{self, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use anyhow::Result;
use foxy_engine::{Engine, Kind, wg};
use foxy_ipc::{ProbeBatch, ProbeEngine, ProbeTarget, read_frame, write_frame};
use serde_json::json;

fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--hold") {
        return hold();
    }
    let mut stdin = io::stdin().lock();
    let mut req: ProbeBatch = read_frame(&mut stdin)?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        // the app closes stdin (or dies) to stop the batch
        thread::spawn(move || {
            let _ = io::stdin().lock().read_to_end(&mut Vec::new());
            cancel.store(true, Ordering::Relaxed);
        });
    }
    drop(stdin);
    let out = Mutex::new(io::stdout());
    let send = |e: String| {
        let mut o = out.lock().unwrap();
        let _ = write_frame(&mut *o, &e);
        let _ = o.flush();
    };
    let engine = match Engine::load(&foxy_engine::default_path()?) {
        Ok(e) => e,
        Err(e) => {
            send(json!({ "started": false, "error": format!("{e:#}") }).to_string());
            send(json!({ "done": true }).to_string());
            return Ok(());
        }
    };
    match std::mem::replace(&mut req.engine, ProbeEngine::AmneziaWg(Vec::new())) {
        ProbeEngine::Instance { kind, config, tags } => {
            let kind = if kind == Kind::SingBox as u8 { Kind::SingBox } else { Kind::Xray };
            match engine.measure_batch(kind, &config, &tags, &req.url, req.concurrency, req.warm_ms, req.follow_ms, &req.label) {
                Err(e) => {
                    send(json!({ "started": false, "error": format!("{e:#}") }).to_string());
                    send(json!({ "done": true }).to_string());
                }
                Ok(b) => loop {
                    if cancel.load(Ordering::Relaxed) {
                        break; // dropping the batch cancels it
                    }
                    let Some(e) = b.next(250) else { continue };
                    let done = e.contains("\"done\"");
                    send(e);
                    if done {
                        break;
                    }
                },
            }
        }
        ProbeEngine::AmneziaWg(targets) => {
            send(json!({ "started": true }).to_string());
            let queue = Mutex::new(targets.into_iter());
            thread::scope(|s| {
                for _ in 0..req.concurrency.max(1) {
                    s.spawn(|| {
                        while !cancel.load(Ordering::Relaxed) {
                            let Some((tag, conf)) = queue.lock().unwrap().next() else { break };
                            send(json!({ "tag": tag, "begin": true }).to_string());
                            let r = awg(&engine, &conf, &req);
                            send(match r {
                                Ok(ms) => json!({ "tag": tag, "ms": ms }),
                                Err(e) => json!({ "tag": tag, "error": format!("{e:#}") }),
                            }.to_string());
                        }
                    });
                }
            });
            send(json!({ "done": true }).to_string());
        }
    }
    Ok(())
}

/// One AmneziaWG (or WireGuard) server on a netstack. A tunnel without DNS servers of its own still has to resolve the
/// test URL's host through itself.
fn awg(engine: &Engine, conf: &str, req: &ProbeBatch) -> Result<u32> {
    let c = wg::parse(conf)?;
    let endpoints = c.peers.iter().map(|p| wg::resolve(&p.endpoint)).collect::<Result<Vec<_>>>()?;
    let uapi = wg::uapi(&c, &wg::obfuscation(conf), &endpoints)?;
    let addrs: Vec<String> = c.addresses.iter().map(|(ip, len)| format!("{ip}/{len}")).collect();
    let dns = if c.dns.is_empty() { vec!["1.1.1.1".to_string()] } else { c.dns.clone() };
    engine.awg_measure(&uapi, &addrs, &dns, c.mtu.unwrap_or(1280), &req.url, req.warm_ms, req.follow_ms)
}

fn hold() -> Result<()> {
    let mut stdin = io::stdin().lock();
    let t: ProbeTarget = read_frame(&mut stdin)?;
    let kind = if t.kind == Kind::SingBox as u8 { Kind::SingBox } else { Kind::Xray };
    let running = Engine::load(&foxy_engine::default_path()?).and_then(|e| e.start(kind, &t.config));
    write_frame(&mut io::stdout().lock(), &running.as_ref().err().map(|e| format!("{e:#}")))?;
    io::Write::flush(&mut io::stdout())?;
    let _instance = running?;
    io::copy(&mut stdin, &mut io::sink())?;
    Ok(())
}

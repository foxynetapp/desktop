
//! Runs core's speed test plan with plain HTTPS requests from this process: through the tunnel when connected
//! (TUN mode carries every socket), directly otherwise. Core decides targets, sizes and the math.

use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use foxy_core::speedtest::{SPEED_UNREACHABLE, SpeedPlan, SpeedSamples, SpeedTarget};

use crate::application::ports::SpeedPhase;

const CANCELLED: &str = "cancelled";
const CHUNK: usize = 64 << 10;

fn agent(plan: &SpeedPlan) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(plan.request_timeout_ms.into())))
        .user_agent(&plan.user_agent)
        .proxy(None) // never an environment proxy: the result must describe this path
        .build()
        .into()
}

/// The raw samples for `summarise`, and the target that answered. Errors are catalog ids
/// (`speed-unreachable`) or "cancelled".
pub fn run(plan: &SpeedPlan, cancel: &AtomicBool, progress: &(dyn Fn(SpeedPhase, u64) + Sync)) -> Result<(String, SpeedSamples)> {
    for target in &plan.targets {
        let agent = agent(plan);
        let mut s = SpeedSamples::default();
        if let Err(e) = latency(&agent, plan, target, cancel, progress, &mut s) {
            if cancel.load(Ordering::Relaxed) {
                bail!(CANCELLED);
            }
            eprintln!("speed test: {} latency failed: {e:#}", target.name);
            continue;
        }
        // a failing phase leaves its samples empty, which the summary reports as "timed out"
        throughput(plan, &plan.down_sizes, cancel, &mut s.down, |size, deadline, moved| {
            download(&agent, target, size, deadline, cancel, moved, progress)
        });
        check(cancel)?;
        // the gauge holds the download's result through the upload, not its last request's speed
        if let Some(bps) = foxy_core::speedtest::summarise(&SpeedSamples { down: s.down.clone(), ..Default::default() }).down_bps {
            progress(SpeedPhase::Download, bps);
        }
        throughput(plan, &plan.up_sizes, cancel, &mut s.up, |size, deadline, moved| {
            upload(&agent, target, size, deadline, cancel, moved, progress)
        });
        check(cancel)?;
        return Ok((target.name.clone(), s));
    }
    bail!(SPEED_UNREACHABLE)
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) { bail!(CANCELLED) } else { Ok(()) }
}

fn latency(
    agent: &ureq::Agent,
    plan: &SpeedPlan,
    t: &SpeedTarget,
    cancel: &AtomicBool,
    progress: &(dyn Fn(SpeedPhase, u64) + Sync),
    s: &mut SpeedSamples,
) -> Result<()> {
    let url = t.down(0);
    for _ in 0..plan.latency_samples {
        check(cancel)?;
        let start = Instant::now();
        let mut r = agent.get(&url).call()?; // returns once the headers are in: time to first byte
        let ms = start.elapsed().as_millis() as u32;
        let _ = r.body_mut().read_to_vec();
        s.rtt_ms.push(ms);
        progress(SpeedPhase::Ping, ms.into());
    }
    Ok(())
}

/// Walks the size ladder until the phase budget is spent; each request reports (bytes, ms).
fn throughput(
    plan: &SpeedPlan,
    sizes: &[u64],
    cancel: &AtomicBool,
    out: &mut Vec<(u64, u32)>,
    mut one: impl FnMut(u64, Instant, &mut u64) -> Result<()>,
) {
    let deadline = Instant::now() + Duration::from_millis(plan.phase_budget_ms.into());
    let mut i = 0;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        let Some(&size) = sizes.get(i).or(sizes.last()) else { return };
        let start = Instant::now();
        let mut moved = 0;
        let r = one(size, deadline, &mut moved);
        let ms = start.elapsed().as_millis() as u32;
        if moved > 0 {
            out.push((moved, ms));
        }
        if let Err(e) = r {
            eprintln!("speed test request ({size} bytes): {e:#}");
            return;
        }
        if ms < plan.ramp_ms {
            i += 1;
        }
    }
}

fn download(
    agent: &ureq::Agent,
    t: &SpeedTarget,
    size: u64,
    deadline: Instant,
    cancel: &AtomicBool,
    moved: &mut u64,
    progress: &(dyn Fn(SpeedPhase, u64) + Sync),
) -> Result<()> {
    let start = Instant::now();
    let mut r = agent.get(&t.down(size)).call()?;
    let mut body = r.body_mut().with_config().limit(size + CHUNK as u64).reader();
    let mut buf = vec![0u8; CHUNK];
    loop {
        // the budget cuts a running request; its partial bytes still count
        if Instant::now() >= deadline || cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let n = body.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        *moved += n as u64;
        let ms = start.elapsed().as_millis().max(1) as u64;
        progress(SpeedPhase::Download, *moved * 8 * 1000 / ms);
    }
}

/// Zero bytes, ending early at the deadline (the request is chunked, so a short body is still valid).
struct Zeros<'a> {
    left: u64,
    deadline: Instant,
    cancel: &'a AtomicBool,
    sent: u64,
    start: Instant,
    progress: &'a (dyn Fn(SpeedPhase, u64) + Sync),
}

impl Read for Zeros<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 || Instant::now() >= self.deadline || self.cancel.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let n = buf.len().min(CHUNK).min(self.left as usize);
        buf[..n].fill(0);
        self.left -= n as u64;
        self.sent += n as u64;
        let ms = self.start.elapsed().as_millis().max(1) as u64;
        (self.progress)(SpeedPhase::Upload, self.sent * 8 * 1000 / ms);
        Ok(n)
    }
}

fn upload(
    agent: &ureq::Agent,
    t: &SpeedTarget,
    size: u64,
    deadline: Instant,
    cancel: &AtomicBool,
    moved: &mut u64,
    progress: &(dyn Fn(SpeedPhase, u64) + Sync),
) -> Result<()> {
    let mut z = Zeros { left: size, deadline, cancel, sent: 0, start: Instant::now(), progress };
    let r = agent.post(&t.up_url).send(ureq::SendBody::from_reader(&mut z));
    *moved = z.sent;
    r?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live: a short run against the default target (Cloudflare), directly. `cargo test -- --ignored speed`.
    #[test]
    #[ignore]
    fn speed_live_against_default_target() {
        let mut plan = foxy_core::speedtest::plan(&Default::default(), "Foxy-test".into()).unwrap();
        plan.phase_budget_ms = 3000;
        plan.latency_samples = 4;
        let cancel = AtomicBool::new(false);
        let (target, s) = run(&plan, &cancel, &|_, _| {}).unwrap();
        let r = foxy_core::speedtest::summarise(&s);
        eprintln!("{target}: {r:?} ({} down, {} up requests)", s.down.len(), s.up.len());
        assert!(r.ping_ms.is_some() && r.down_bps.is_some() && r.up_bps.is_some());
    }
}

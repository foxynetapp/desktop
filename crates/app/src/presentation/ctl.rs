//! foxyctl's requests (`foxy_ipc::ctl`), answered with the Panel's own commands, so the window shows what the CLI
//! did. Requests that land before the first catalog load wait for it (`Panel::ctl_queue`).

use std::sync::mpsc::Sender;

use foxy_ipc::ctl::{self, ErrorKind, Reply, Request, Target};
use gpui::{Context, prelude::*};

use super::{panel::Panel, qr::Qr, speed::Speed};
use crate::application::{model::{Conn, ImportOptions, ImportPreview, Latency}, ports::LatEvent};

fn err(kind: ErrorKind, message: impl Into<String>) -> Reply {
    Reply::Error { kind, message: message.into() }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

impl Panel {
    pub fn ctl(&mut self, req: Request, reply: Sender<Reply>, cx: &mut Context<Self>) {
        if !self.ctl_ready {
            self.ctl_queue.push((req, reply));
            return;
        }
        let missing = |what: &str| err(ErrorKind::NotFound, self.s.t_with("cli-not-found", &[("query", what)]));
        let busy = err(ErrorKind::Busy, self.s.t("cli-busy"));
        let now = |r: Reply| {
            let _ = reply.send(r);
        };
        match req {
            Request::Hello { .. } => now(Reply::Done),
            Request::Status => now(Reply::Status(self.ctl_status())),
            Request::List => now(Reply::Catalog(self.ctl_catalog())),
            Request::Connect(target) => now(self.ctl_connect(target, cx)),
            Request::Disconnect => {
                // from an error too: a failed attempt leaves the kill-switch block up until the user disconnects
                if matches!(self.store.conn, Conn::Connected | Conn::Connecting | Conn::Error { .. }) {
                    self.disconnect(cx);
                }
                now(Reply::Done)
            }
            Request::Logs { after } => {
                let Some(logs) = self.ports.logs.clone() else { return now(err(ErrorKind::Refused, self.s.t("cli-no-logs"))) };
                self.ctl_bg(reply, cx, move || match logs.fetch(after) {
                    Ok((lines, next)) => Reply::Logs { lines, next },
                    Err(e) => err(ErrorKind::Failed, format!("{e:#}")),
                });
            }
            Request::LogsPath => {
                use crate::infrastructure::ui_log::{fallback_dir, service_dir};
                now(Reply::LogsPath { path: service_dir().display().to_string(), fallback_path: fallback_dir().display().to_string() })
            }
            Request::Import { .. } | Request::SubAdd { .. } if self.busy => now(busy),
            Request::SubUpdate { .. } if self.updating.is_some() => now(busy),
            Request::Import { text } => self.ctl_import(text, ImportOptions::default(), false, reply, cx),
            Request::SubAdd { url, name } => self.ctl_import(url, ImportOptions { name, ..Default::default() }, true, reply, cx),
            Request::SubUpdate { group } => {
                let Some(g) = self.store.groups.iter().find(|g| g.id == group && g.subscription) else { return now(missing(&group)) };
                let (ports, id) = (self.ports.clone(), g.id.clone());
                let fail = self.s.t_with("ui-fail-update", &[("name", &g.name)]);
                self.updating = Some(id.clone());
                cx.notify();
                self.ctl_bg_then(reply, cx, move || ports.catalog.refresh(&id).map_err(|e| format!("{fail} {e:#}")), |this, r, cx| {
                    this.updating = None;
                    if let Err(e) = &r {
                        this.sheet_error = Some(e.clone());
                    }
                    this.reload_catalog(cx);
                    // as the Update button: newer geo files the refresh asks for are fetched now
                    this.run_due(cx);
                    r.map_or_else(|e| err(ErrorKind::Failed, e), |_| Reply::Done)
                });
            }
            Request::SubRemove { group, keep } => {
                let Some(g) = self.store.groups.iter().find(|g| g.id == group && !g.builtin) else { return now(missing(&group)) };
                let id = g.id.clone();
                let fail = self.s.t_with("ui-fail-delete", &[("name", &g.name)]);
                if self.store.active_group.as_deref() == Some(&id) {
                    self.store.active_group = None;
                }
                self.delete_group(id, keep, cx, move |this, r, cx| {
                    this.reload_catalog(cx);
                    let _ = reply.send(r.map_or_else(|e| err(ErrorKind::Failed, format!("{fail} {e:#}")), |_| Reply::Done));
                });
            }
            Request::Test { ids } => {
                let ids: Vec<String> = if ids.is_empty() { self.store.selected.iter().map(|s| s.id.clone()).collect() } else { ids };
                if ids.is_empty() {
                    return now(err(ErrorKind::NotFound, self.s.t("cli-nothing-selected")));
                }
                if let Some(bad) = ids.iter().find(|id| self.store.server(id).is_none()) {
                    return now(missing(bad));
                }
                let busy: Vec<String> = ids.iter().filter(|id| self.lat_queued.contains(*id) || self.lat_testing.contains(*id)).cloned().collect();
                if !busy.is_empty() {
                    return now(err(ErrorKind::Busy, self.s.t("cli-busy")));
                }
                self.lat_testing.extend(ids.iter().cloned());
                cx.notify();
                // the connected server is measured through the tunnel, the rest by one probe run
                let through = (self.store.conn == Conn::Connected).then(|| self.store.selected.as_ref().map(|s| s.id.clone())).flatten().filter(|s| ids.contains(s));
                let real_delay = self.lat_method != "tcp";
                let (ports, ids2) = (self.ports.clone(), ids.clone());
                self.ctl_bg_then(reply, cx, move || {
                    let out = std::sync::Mutex::new(Vec::new());
                    if let Some(id) = &through {
                        out.lock().unwrap().push((id.clone(), ports.prober.through_tunnel(id)));
                    }
                    let rest: Vec<String> = ids2.into_iter().filter(|id| Some(id) != through.as_ref()).collect();
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    let r = if rest.is_empty() {
                        Ok(())
                    } else {
                        ports.prober.run(&rest, real_delay, &cancel, &|e| {
                            if let LatEvent::Result(id, l) = e {
                                out.lock().unwrap().push((id, l));
                            }
                        })
                    };
                    r.map(|()| out.into_inner().unwrap()).map_err(|e| format!("{e:#}"))
                }, move |this, r, cx| {
                    for id in &ids {
                        this.lat_testing.remove(id);
                    }
                    cx.notify();
                    let r = match r {
                        Ok(r) => r,
                        Err(e) => return err(ErrorKind::Failed, e),
                    };
                    let out = r
                        .into_iter()
                        .map(|(id, l)| {
                            let (latency_ms, method) = match &l {
                                Latency::Ms { ms, method } => (Some(*ms), method_name(*method)),
                                Latency::Failed { engine: true } => (None, "engine failed"),
                                Latency::Failed { engine: false } => (None, if real_delay { "real delay" } else { "TCP" }),
                                Latency::NotMeasurable => (None, "n/a"),
                            };
                            this.store.latency.insert(id.clone(), l);
                            ctl::Latency { id, latency_ms, method: method.into() }
                        })
                        .collect();
                    Reply::Latency(out)
                });
            }
            Request::SpeedStart => {
                self.run_speed(cx);
                now(Reply::Done)
            }
            Request::SpeedStatus => now(Reply::Speed(self.ctl_speed())),
            Request::Share { server, qr } => {
                if self.store.server(&server).is_none() {
                    return now(missing(&server));
                }
                let catalog = self.ports.catalog.clone();
                self.ctl_bg(reply, cx, move || match catalog.share_options(&server) {
                    Ok(o) => {
                        let link = o.exports.iter().find(|e| e.kind == foxy_core::module::ExportKind::Link).map_or(o.foxy.clone(), |e| e.text.clone());
                        let qr = qr.then(|| Qr::encode(&o.qr).map(|q| q.rows())).flatten();
                        Reply::Share(ctl::Share { link, qr })
                    }
                    Err(e) => err(ErrorKind::Failed, format!("{e:#}")),
                });
            }
        }
    }

    /// Runs `f` off the UI thread and sends its reply.
    fn ctl_bg(&mut self, reply: Sender<Reply>, cx: &mut Context<Self>, f: impl FnOnce() -> Reply + Send + 'static) {
        cx.background_spawn(async move {
            let _ = reply.send(f());
        })
        .detach();
    }

    /// Runs `f` off the UI thread, then `then` on the Panel, whose reply is sent.
    fn ctl_bg_then<T: Send + 'static>(
        &mut self,
        reply: Sender<Reply>,
        cx: &mut Context<Self>,
        f: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut Panel, T, &mut Context<Panel>) -> Reply + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { f() }).await;
            let out = this.update(cx, |this, cx| then(this, r, cx)).unwrap_or_else(|_| err(ErrorKind::Busy, "the app is closing"));
            let _ = reply.send(out);
        })
        .detach();
    }

    /// Add › Paste (or a subscription URL, which must preview as one), then the server sheet on the new group.
    fn ctl_import(&mut self, text: String, opts: ImportOptions, sub_only: bool, reply: Sender<Reply>, cx: &mut Context<Self>) {
        let ports = self.ports.clone();
        let not_sub = self.s.t("cli-not-subscription");
        self.busy = true;
        cx.notify();
        self.ctl_bg_then(
            reply,
            cx,
            move || {
                if sub_only && !matches!(ports.catalog.preview(&text)?, ImportPreview::Subscription(_)) {
                    anyhow::bail!("{not_sub}")
                }
                let ids_before: std::collections::HashSet<String> = ports.catalog.groups().unwrap_or_default().iter().flat_map(|g| ports.catalog.servers(&g.id).unwrap_or_default()).map(|s| s.id).collect();
                let group = ports.catalog.import(&text, &opts)?;
                // what this import added: an existing group (My servers) already held others
                let n = ports.catalog.servers(&group).map_or(0, |v| v.iter().filter(|s| !ids_before.contains(&s.id)).count() as u32);
                anyhow::Ok((group, n))
            },
            |this, r, cx| {
                this.busy = false;
                match r {
                    Ok((group, servers)) => {
                        this.store.active_group = Some(group.clone());
                        this.reload_catalog(cx);
                        // a new subscription's geo files: the Add sheet prefetches them, this path has no sheet
                        this.run_due(cx);
                        Reply::Imported { group, servers }
                    }
                    Err(e) => err(ErrorKind::Failed, format!("{e:#}")),
                }
            },
        );
    }

    fn ctl_connect(&mut self, target: Target, cx: &mut Context<Self>) -> Reply {
        let live = matches!(self.store.conn, Conn::Connected | Conn::Connecting);
        let on = |id: &str| live && self.store.selected.as_ref().is_some_and(|s| s.id == id);
        match target {
            Target::Last if live => {}
            Target::Last => match self.store.selected.clone() {
                Some(s) => self.connect(s.id, cx),
                None => return err(ErrorKind::NotFound, self.s.t("cli-nothing-selected")),
            },
            Target::Server(id) if self.store.server(&id).is_none() => return err(ErrorKind::NotFound, self.s.t_with("cli-not-found", &[("query", &id)])),
            Target::Server(id) if on(&id) => {}
            Target::Server(id) => self.connect(id, cx),
        }
        Reply::Done
    }

    fn ctl_status(&self) -> ctl::Status {
        let s = &self.store;
        let (state, error) = match &s.conn {
            Conn::Disconnected => (ctl::State::Disconnected, None),
            Conn::Connecting => (ctl::State::Connecting, None),
            Conn::Connected => (ctl::State::Connected, None),
            Conn::Error { reason } => (ctl::State::Error, Some(reason.clone())),
        };
        let on = state == ctl::State::Connected;
        let latency_ms = s.selected.as_ref().and_then(|x| match s.latency.get(&x.id) {
            Some(Latency::Ms { ms, .. }) => Some(*ms),
            _ => None,
        });
        ctl::Status {
            state,
            server: s.selected.as_ref().map(|x| self.ctl_server(x)),
            error,
            service_error: s.service_error.clone(),
            exit_ip: s.net.ip.clone().filter(|_| on),
            exit_country: s.net.ip_country.clone().filter(|_| on),
            bytes_up: s.session_bytes.0,
            bytes_down: s.session_bytes.1,
            up_bps: s.stats.up_bps,
            down_bps: s.stats.down_bps,
            uptime_ms: s.session_ms.filter(|_| on),
            latency_ms,
        }
    }

    fn ctl_server(&self, x: &crate::application::model::ServerView) -> ctl::Server {
        let s = &self.store;
        let selected = s.selected.as_ref().is_some_and(|v| v.id == x.id);
        let (latency_ms, latency_failed) = match s.latency.get(&x.id) {
            Some(Latency::Ms { ms, .. }) => (Some(*ms), false),
            Some(Latency::Failed { .. }) => (None, true),
            _ => (None, false),
        };
        ctl::Server {
            id: x.id.clone(),
            group_id: x.group_id.clone(),
            group: s.groups.iter().find(|g| g.id == x.group_id).map(|g| g.name.clone()).unwrap_or_default(),
            name: x.name.clone(),
            protocol: x.protocol.clone(),
            detail: x.detail.clone(),
            country: x.country.clone(),
            latency_ms,
            latency_failed,
            selected,
            connected: selected && s.conn == Conn::Connected,
        }
    }

    fn ctl_catalog(&self) -> ctl::Catalog {
        let s = &self.store;
        ctl::Catalog {
            groups: s
                .groups
                .iter()
                .map(|g| ctl::Group {
                    id: g.id.clone(),
                    name: g.name.clone(),
                    subscription: g.subscription,
                    servers: s.servers.get(&g.id).map_or(0, |v| v.len() as u32),
                    used_bytes: g.usage.as_ref().and_then(|u| u.used_bytes),
                    total_bytes: g.usage.as_ref().and_then(|u| u.total_bytes),
                    expires_at_ms: g.usage.as_ref().and_then(|u| u.expire_date).map(|s| s * 1000),
                    updated_at_ms: g.usage.as_ref().and_then(|u| u.updated_mins).map(|m| now_ms() - m * 60_000),
                    update_failed: g.usage.as_ref().is_some_and(|u| u.failed),
                })
                .collect(),
            servers: s.groups.iter().flat_map(|g| s.servers.get(&g.id).into_iter().flatten()).map(|x| self.ctl_server(x)).collect(),
        }
    }

    fn ctl_speed(&self) -> ctl::Speed {
        use crate::application::ports::SpeedPhase as P;
        let phase = |p: P| match p {
            P::Ping => ctl::SpeedPhase::Ping,
            P::Download => ctl::SpeedPhase::Download,
            P::Upload => ctl::SpeedPhase::Upload,
        };
        match &self.speed {
            Speed::Idle => ctl::Speed::default(),
            Speed::Running { phase: p, ping, down, up, pings, since, .. } => {
                let (fill, left) = super::speed::speed_progress(*p, *pings, since.elapsed().as_millis() as u64);
                ctl::Speed {
                    state: ctl::SpeedState::Running,
                    phase: Some(phase(*p)),
                    progress: fill[0] * 0.10 + fill[1] * 0.45 + fill[2] * 0.45,
                    secs_left: Some(left),
                    ping_ms: ping.map(|v| v as u32),
                    down_bps: (*down > 0).then_some(*down),
                    up_bps: (*up > 0).then_some(*up),
                    ..Default::default()
                }
            }
            Speed::Done { r, via, .. } => ctl::Speed {
                state: ctl::SpeedState::Done,
                progress: 1.,
                ping_ms: r.ping_ms,
                jitter_ms: r.jitter_ms,
                down_bps: r.down_bps,
                up_bps: r.up_bps,
                via: via.clone(),
                ..Default::default()
            },
            Speed::Failed(e) => ctl::Speed { state: ctl::SpeedState::Failed, error: Some(if e.starts_with("speed-") { self.s.t(e) } else { e.clone() }), ..Default::default() },
        }
    }
}

fn method_name(m: foxy_core::module::LatencyMethod) -> &'static str {
    match m {
        foxy_core::module::LatencyMethod::TcpConnect => "TCP",
        foxy_core::module::LatencyMethod::Icmp => "ICMP",
        foxy_core::module::LatencyMethod::RealDelay => "real delay",
    }
}

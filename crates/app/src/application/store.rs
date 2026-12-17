//! The UI state, fed by core (catalog) and service status. Pure: no I/O, no GPUI.

use std::collections::HashMap;

use foxy_ipc::{ServiceEvent, SessionState};

use super::{
    model::{Conn, GroupView, ImportPreview, Latency, NetInfo, ServerView, Stats},
    ports::rate,
};

#[derive(Default)]
pub struct Store {
    pub groups: Vec<GroupView>,
    /// Servers per group id.
    pub servers: HashMap<String, Vec<ServerView>>,
    /// The group tab open in the server sheet.
    pub active_group: Option<String>,
    /// The server Connect uses next and the server list marks (core's last target, or the first one).
    pub selected: Option<ServerView>,
    /// The session's server while one runs (Connecting, Connected or Error), which can differ from `selected`: a
    /// copy saved while connected is selected without moving the tunnel.
    pub live: Option<String>,
    pub conn: Conn,
    /// Servers last connected to, newest first (core's recent list): the tray's Recent.
    pub recent: Vec<String>,
    pub tunnel_if: Option<String>,
    pub stats: Stats,
    pub net: NetInfo,
    pub latency: HashMap<String, Latency>,
    pub preview: ImportPreview,
    /// Protocol ids this build can add (Create manually).
    pub protocols: Vec<String>,
    /// Set when the service can't be reached (not installed or not running).
    pub service_error: Option<String>,
    /// The service's kill-switch block is up (after a failure it stays until Disconnect).
    pub blocking: bool,
    /// Time connected and bytes (up, down) of the live session, for Live information.
    pub session_ms: Option<u64>,
    pub session_bytes: (u64, u64),
    /// Notes for the main screen while a session runs: message ids (`notice-server-dns-fallback`, and the
    /// shell's own `ui-asset-pending`).
    pub notices: Vec<String>,
    /// The traffic mode the running attempt uses (live info); `None` when no session runs.
    pub traffic_mode: Option<foxy_core::module::TrafficMode>,
    /// What carries the session (live info).
    pub engine: Option<String>,
    /// The connected session's local proxy ports (system proxy, LAN).
    pub ports: foxy_ipc::LocalPorts,
    last_bytes: Option<(u64, u64, u64)>,
}

impl Store {
    pub fn is_empty(&self) -> bool {
        self.servers.values().all(Vec::is_empty)
    }

    pub fn server(&self, id: &str) -> Option<&ServerView> {
        self.servers.values().flatten().find(|s| s.id == id)
    }

    /// The server that describes the session on screen: the live one while a session runs, else the selected one.
    pub fn shown(&self) -> Option<&ServerView> {
        self.live.as_deref().and_then(|id| self.server(id)).or(self.selected.as_ref())
    }

    /// `last`: core's last target, which wins (a saved copy, a connect); then the kept selection, then the first server.
    pub fn set_catalog(&mut self, groups: Vec<GroupView>, servers: HashMap<String, Vec<ServerView>>, last: Option<String>) {
        self.groups = groups;
        self.servers = servers;
        let keep = last.as_deref().and_then(|id| self.server(id)).or_else(|| self.selected.as_ref().and_then(|s| self.server(&s.id))).cloned();
        self.selected = keep.or_else(|| {
            self.groups.iter().find_map(|g| self.servers.get(&g.id).and_then(|v| v.first()).cloned())
        });
        // The sheet opens on the selected server's group (else the first one).
        if self.active_group.as_ref().is_none_or(|g| !self.servers.contains_key(g)) {
            self.active_group =
                self.selected.as_ref().map(|s| s.group_id.clone()).or_else(|| self.groups.first().map(|g| g.id.clone()));
        }
    }

    /// Mirrors a service answer. `now_ms` is a monotonic clock for the throughput rate. A failure's
    /// reason is core's diagnosis id; the presentation turns it into text.
    pub fn apply_status(&mut self, ev: &ServiceEvent, now_ms: u64) {
        match ev {
            ServiceEvent::Status { event, tunnel_if, engine, ports, hint, blocking } => {
                self.service_error = None;
                self.blocking = *blocking;
                let server = match &event.state {
                    SessionState::Connecting { server, .. } | SessionState::Connected { server } => Some(*server),
                    SessionState::Error { diagnosis } => diagnosis.server,
                    SessionState::Disconnected => None,
                };
                self.conn = match &event.state {
                    SessionState::Disconnected => Conn::Disconnected,
                    SessionState::Connecting { .. } => Conn::Connecting,
                    SessionState::Connected { .. } => Conn::Connected,
                    SessionState::Error { diagnosis } => Conn::Error {
                        // a service hint replaces the text, not the cause
                        heading: foxy_core::session::error_heading(&diagnosis.message),
                        reason: hint.clone().unwrap_or_else(|| diagnosis.message.clone()),
                    },
                };
                // a new session's server becomes the selection (tray, foxyctl, auto-connect); a running one doesn't
                // pull it back from a copy saved since
                let live = server.map(|id| id.0.to_string());
                if live != self.live
                    && let Some(s) = live.as_deref().and_then(|id| self.server(id)).cloned()
                {
                    self.selected = Some(s);
                }
                self.live = live;
                self.tunnel_if = tunnel_if.clone();
                self.engine = engine.clone();
                self.ports = ports.clone();
                self.notices = event.notices.clone();
                self.traffic_mode = event.traffic_mode;
                let (up, down) = (event.up_bytes, event.down_bytes);
                self.session_ms = event.connected_ms;
                self.session_bytes = (up, down);
                if self.conn == Conn::Connected {
                    if let Some((u, d, t)) = self.last_bytes {
                        let ping = self.stats.ping_ms;
                        self.stats = rate((u, d), (up, down), now_ms.saturating_sub(t));
                        self.stats.ping_ms = ping;
                    }
                    self.last_bytes = Some((up, down, now_ms));
                } else {
                    self.last_bytes = None;
                    self.stats = Stats::default();
                }
            }
            ServiceEvent::Rejected(reason) => self.conn = Conn::Error { heading: "ui-error-local", reason: reason.clone() },
            ServiceEvent::Hello { .. } | ServiceEvent::Logs { .. } | ServiceEvent::Asset { .. } | ServiceEvent::Logged => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use foxy_ipc::SessionEvent;

    use super::*;

    fn server(id: &str) -> ServerView {
        ServerView {
            id: id.into(),
            group_id: "g".into(),
            name: id.into(),
            protocol: "VLESS".into(),
            detail: String::new(),
            country: "nl".into(),
            city: None,
            position: None,
            warning: None,
            ..Default::default()
        }
    }

    #[test]
    fn status_drives_connection_and_rate() {
        let mut s = Store::default();
        s.set_catalog(
            vec![GroupView { id: "g".into(), name: "G".into(), subscription: true, builtin: false, usage: None, used: None, ..Default::default() }],
            HashMap::from([("g".into(), vec![server("1"), server("2")])]),
            None,
        );
        assert_eq!(s.selected.as_ref().unwrap().id, "1");
        let status = |state, up_bytes, down_bytes| ServiceEvent::Status {
            event: SessionEvent { state, up_bytes, down_bytes, connected_ms: None, notices: Vec::new(), traffic_mode: None },
            tunnel_if: Some("foxy-tun".into()),
            engine: Some("Xray 26.11.9".into()),
            ports: Default::default(),
            hint: None,
            blocking: false,
        };
        let connected = |up, down| status(SessionState::Connected { server: foxy_core::model::ServerId(2) }, up, down);
        s.apply_status(&connected(0, 0), 1000);
        assert_eq!(s.conn, Conn::Connected);
        assert_eq!(s.selected.as_ref().unwrap().id, "2");
        s.apply_status(&connected(1000, 125_000), 2000);
        assert_eq!(s.stats.down_bps, 1_000_000);
        assert_eq!(s.stats.up_bps, 8000);
        s.apply_status(&status(SessionState::Disconnected, 0, 0), 3000);
        assert_eq!(s.stats, Stats::default());
        // the service's hint stands in for core's generic diagnosis
        let diagnosis = foxy_core::session::Diagnosis { message: "diag-engine-start".into(), kind: None, server: None };
        let failed = |hint: Option<&str>| ServiceEvent::Status {
            event: SessionEvent { state: SessionState::Error { diagnosis: diagnosis.clone() }, up_bytes: 0, down_bytes: 0, connected_ms: None, notices: Vec::new(), traffic_mode: None },
            tunnel_if: None,
            engine: None,
            ports: Default::default(),
            hint: hint.map(str::to_string),
            blocking: false,
        };
        s.apply_status(&failed(Some("Install the ppp package")), 4000);
        assert_eq!(s.conn, Conn::Error { heading: "ui-error-local", reason: "Install the ppp package".into() });
        s.apply_status(&failed(None), 5000);
        assert_eq!(s.conn, Conn::Error { heading: "ui-error-local", reason: "diag-engine-start".into() });
    }

    /// A copy saved while connected is selected (core's last target) but the session keeps its server on screen.
    #[test]
    fn saved_copy_selected_while_live() {
        let mut s = Store::default();
        let groups = vec![GroupView { id: "g".into(), name: "G".into(), ..Default::default() }];
        let cat = |ids: &[&str]| HashMap::from([("g".to_string(), ids.iter().map(|i| server(i)).collect::<Vec<_>>())]);
        s.set_catalog(groups.clone(), cat(&["1", "2"]), Some("2".into()));
        assert_eq!(s.selected.as_ref().unwrap().id, "2", "the last target wins over the first server");
        let connected = |id| ServiceEvent::Status {
            event: SessionEvent { state: SessionState::Connected { server: foxy_core::model::ServerId(id) }, up_bytes: 0, down_bytes: 0, connected_ms: None, notices: Vec::new(), traffic_mode: None },
            tunnel_if: None,
            engine: None,
            ports: Default::default(),
            hint: None,
            blocking: false,
        };
        s.apply_status(&connected(2), 0);
        // save a copy "3": core points the last target at it
        s.set_catalog(groups.clone(), cat(&["1", "2", "3"]), Some("3".into()));
        s.apply_status(&connected(2), 1000);
        assert_eq!(s.selected.as_ref().unwrap().id, "3", "the poll doesn't pull the selection back");
        assert_eq!(s.shown().unwrap().id, "2", "the session shows the server it runs on");
        // a session on another server (tray, foxyctl) moves the selection
        s.apply_status(&connected(1), 2000);
        assert_eq!(s.selected.as_ref().unwrap().id, "1");
        s.apply_status(&ServiceEvent::Status { event: SessionEvent { state: SessionState::Disconnected, up_bytes: 0, down_bytes: 0, connected_ms: None, notices: Vec::new(), traffic_mode: None }, tunnel_if: None, engine: None, ports: Default::default(), hint: None, blocking: false }, 3000);
        assert_eq!(s.live, None);
    }
}

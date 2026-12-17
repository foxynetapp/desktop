//! The tray menu's side of the Panel: the state it shows (core decides the menu, `foxy_core::tray`) and what its
//! items do. Session and subscription items go through foxyctl's requests (`Panel::ctl`); the rest open the panel
//! where the same action lives.

use foxy_core::tray::{self, TrayAction, TrayGroup, TrayInput, TrayMenu, TrayServer, TrayState};
use foxy_ipc::ctl::{Reply, Request, Target};
use gpui::{Context, Window, prelude::*};

use super::panel::{Panel, Sheet};
use crate::application::model::{Conn, Latency};

impl Panel {
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// The tray menu for the current state; equal to the last one when nothing it shows changed.
    pub fn tray_menu(&self) -> TrayMenu {
        let s = &self.store;
        let shown = s.shown().map(|x| x.id.clone());
        tray::menu(&TrayInput {
            state: match s.conn {
                Conn::Disconnected => TrayState::Disconnected,
                Conn::Connecting => TrayState::Connecting,
                Conn::Connected => TrayState::Connected,
                Conn::Error { .. } => TrayState::Error,
            },
            live: s.live.clone(),
            selected: s.selected.as_ref().map(|x| x.id.clone()),
            groups: s
                .groups
                .iter()
                .map(|g| TrayGroup {
                    id: g.id.clone(),
                    name: g.name.clone(),
                    subscription: g.subscription,
                    servers: s
                        .servers
                        .get(&g.id)
                        .into_iter()
                        .flatten()
                        .map(|x| TrayServer { id: x.id.clone(), name: x.name.clone(), protocol: x.protocol.clone(), country: x.country.clone() })
                        .collect(),
                })
                .collect(),
            recent: s.recent.clone(),
            updating: self.updating.clone(),
            visible: self.visible,
            latency_ms: shown.and_then(|id| match s.latency.get(&id) {
                Some(Latency::Ms { ms, .. }) => Some(*ms),
                _ => None,
            }),
        })
    }

    /// Runs a tray item. The window is already shown for the items that open the panel.
    pub fn tray_action(&mut self, action: TrayAction, window: &mut Window, cx: &mut Context<Self>) {
        eprintln!("tray: {action:?}");
        match action {
            TrayAction::Connect(id) => self.tray_ctl(Request::Connect(Target::Server(id)), cx),
            TrayAction::Disconnect => self.tray_ctl(Request::Disconnect, cx),
            TrayAction::UpdateSubscription(group) => self.tray_ctl(Request::SubUpdate { group }, cx),
            TrayAction::OpenGroup(group) => {
                if self.store.servers.contains_key(&group) {
                    self.store.active_group = Some(group);
                }
                self.open_sheet(Sheet::Servers, cx);
            }
            TrayAction::OpenServers => self.open_sheet(Sheet::Servers, cx),
            TrayAction::AddServer => self.open_sheet(Sheet::Add, cx),
            TrayAction::Paste => {
                self.open_sheet(Sheet::Add, cx);
                self.open_paste(true, cx);
            }
            TrayAction::SpeedTest => {
                // the test's card is on the main screen
                self.sheet = None;
                self.run_speed(cx);
            }
            TrayAction::ViewLogs => self.open_tray_logs(cx),
            TrayAction::ExportLogs => {
                // its result is noted in the log viewer
                self.open_tray_logs(cx);
                self.export_logs(cx);
            }
            TrayAction::LogsFolder => self.open_logs_folder(cx),
            TrayAction::Settings => self.open_settings(cx),
            // main.rs shows or hides the window
            TrayAction::ToggleWindow => {}
            TrayAction::Quit { disconnect: false } => cx.quit(),
            TrayAction::Quit { disconnect: true } => self.disconnect_and_quit(window, cx),
        }
    }

    fn open_tray_logs(&mut self, cx: &mut Context<Self>) {
        // open_logs closes the viewer when it is open
        if self.sheet != Some(Sheet::Logs) {
            self.open_logs(cx);
        }
    }

    /// A foxyctl request with nobody reading its reply: the reply goes to the log.
    fn tray_ctl(&mut self, req: Request, cx: &mut Context<Self>) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.ctl(req, tx, cx);
        cx.background_spawn(async move {
            match rx.recv() {
                Ok(Reply::Error { kind, message }) => eprintln!("tray: failed ({kind:?}): {message}"),
                Ok(r) => eprintln!("tray: {r:?}"),
                Err(_) => eprintln!("tray: no reply"),
            }
        })
        .detach();
    }

    /// Ends the session, puts back the system proxy, then quits. A disconnect that fails shows the panel with the
    /// error instead: quitting would leave the tunnel or its kill-switch block up.
    fn disconnect_and_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ports = self.ports.clone();
        cx.spawn_in(window, async move |this, cx| {
            let st = cx
                .background_spawn(async move {
                    let st = ports.tunnel.disconnect();
                    if let Err(e) = crate::infrastructure::system_proxy::restore() {
                        eprintln!("system proxy: {e:#}");
                    }
                    st
                })
                .await;
            let ended = matches!(&st, Ok(foxy_ipc::ServiceEvent::Status { event, blocking: false, .. }) if event.state == foxy_ipc::SessionState::Disconnected);
            this.update_in(cx, |this, window, cx| {
                if ended {
                    eprintln!("tray: disconnected, quitting");
                    cx.quit();
                    return;
                }
                eprintln!("tray: the disconnect failed, not quitting");
                this.on_status(st, cx);
                window.set_visible(true);
                window.activate();
                this.set_visible(true, window, cx);
            })
            .ok();
        })
        .detach();
    }
}

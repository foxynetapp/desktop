//! The 400×800 panel: state and commands. The main screen's look is in `main_screen.rs`, sheets in `sheets.rs`.

use std::{collections::HashMap, sync::Arc, time::Duration};

use foxy_core::session::error_heading;
use gpui::{Context, Entity, FocusHandle, Focusable, Render, ScrollHandle, Task, Window, actions, deferred, div, img, prelude::*, relative};
use gpui_ce_elements::editable_text::{EditableTextState, StringStorage};

use super::{
    background,
    globe::{Globe, GlobeState},
    sheets,
    theme::{self, Mode, Theme},
};
use crate::application::{
    model::{Conn, ImportPreview},
    ports::{LatEvent, Ports},
    store::Store,
    strings::Strings,
};

actions!(foxy, [FocusNext, FocusPrev, CloseSheet, OpenAdd, PasteLink, AddFile, AddManual, AddQr, AddLogin, AddReceive, MenuNext, MenuPrev, MenuFirst, MenuLast, MenuLeft, MenuRight]);

/// Config files larger than this are refused before reading (a config is a few KB).
const MAX_FILE: u64 = 10 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AddStep {
    Menu,
    Paste,
    Qr,
    Receive,
    Send,
    File,
    Manual,
    /// Log in to a provider (USUB §10).
    Login,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Popup {
    /// Add sheet: target group, subscription update interval.
    Group,
    Update,
    /// Server sheet: filters, latency method, sort, a row's ⋯ menu (index in the visible rows), the group select.
    Proto,
    Country,
    Lat,
    Sort,
    Server(usize),
    GroupPick,
    /// The server sheet's Tag filter (USUB display tags).
    Tag,
    /// The row menu's Share submenu (ShareSubmenu), beside its row menu.
    ShareSub(usize),
    /// The row menu's Move to group: the other user groups, in place of the row menu.
    MoveTo(usize),
    /// The live log's level filter.
    LogLevel,
    /// Add › QR: the monitor and camera selects.
    QrMonitor,
    QrCamera,
    /// The server editor's (and Settings', the group editor's) open select: `Editor.open_list`.
    Editor,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sheet {
    Servers,
    Add,
    /// The server editor (replaces its opener; `editor` holds its state).
    Editor,
    /// The Share sheet (`share` holds its state).
    Share,
    /// The live log (`logs` holds its state).
    Logs,
}

/// Check for updates, at the end of Settings. Texts are already in the UI language.
#[derive(Clone, Debug, Default)]
pub enum Update {
    #[default]
    Idle,
    Checking,
    Latest,
    /// A newer release; `file` is this install's file in it (None: updated by a package manager).
    Available { tag: String, version: String, file: Option<String> },
    /// foxy-updater is downloading and checking it.
    Working { version: String, pct: u8 },
    Failed(String),
    Done(String),
}

pub struct Panel {
    pub(super) store: Store,
    pub(super) ports: Arc<Ports>,
    pub(super) globe: Entity<Globe>,
    pub(super) theme: Theme,
    /// Theme forced by the fixtures build; else the OS appearance.
    pub(super) theme_override: Option<Mode>,
    /// The theme the fixtures build forced (Settings' "System" goes back to it).
    pub(super) theme_env: Option<Mode>,
    /// Settings changed the theme: recomputed on the next render (it needs the window's appearance).
    pub(super) theme_dirty: bool,
    pub(super) s: Strings,
    /// Settings' Check for updates (kept while Settings is closed).
    pub(super) update: Update,
    pub(super) sheet: Option<Sheet>,
    pub(super) scroll: ScrollHandle,
    /// The main screen's glide to "Have a problem?".
    pub(super) glide: Option<gpui::Task<()>>,
    focus: FocusHandle,
    /// The first control of the open sheet (or step); focus moves there when it opens.
    pub(super) sheet_focus: FocusHandle,
    /// Where focus was before the sheet opened; it returns there when the sheet closes.
    opener: Option<FocusHandle>,
    focus_key: Option<(Sheet, AddStep)>,
    pub(super) add_text: Entity<EditableTextState>,
    pub(super) add_group: Option<String>,
    pub(super) add_step: AddStep,
    pub(super) add_name: Entity<EditableTextState>,
    pub(super) add_interval: Option<Option<u32>>,
    pub(super) popup: Option<Popup>,
    /// Focus handles of the open dropdown's options (arrow keys move between them), and the combobox to return to.
    pub(super) menu_focus: Vec<FocusHandle>,
    pub(super) menu_opener: Option<FocusHandle>,
    /// Server sheet: filters ("" = all), sort key, latency method ("tcp"/"icmp"/"http") and where the row menu
    /// sits (px from the sheet top).
    pub(super) filter_proto: String,
    pub(super) filter_cc: String,
    pub(super) sort: &'static str,
    pub(super) lat_method: &'static str,
    pub(super) popup_top: f32,
    /// What the last refresh changed under the user (removed servers), shown in the server sheet.
    pub(super) sheet_notice: Option<String>,
    /// The previewed subscription's provider geo files, downloading in the Add sheet's card from the preview on.
    pub(super) geo_urls: Vec<String>,
    /// Set by Add: the new group, whose files are registered as they arrive.
    pub(super) geo_group: Option<String>,
    pub(super) geo_dl: super::geo::GeoState,
    pub(super) geo_pre: super::geo::GeoPre,
    pub(super) geo_gen: super::geo::GeoGen,
    /// A provider geo file's first download that failed, and why (the dialog).
    pub(super) geo_failed: Option<(crate::application::ports::GeoFile, String)>,
    /// The update toast; the Add card's rule-set progress (done, total); core's `due` is running.
    pub(super) geo_toast: Option<super::geo::GeoToast>,
    pub(super) geo_processing: Option<(usize, usize)>,
    pub(super) due_running: bool,
    /// This computer's address on the LAN, looked up when such a session comes up.
    pub(super) lan_ip: Option<std::net::Ipv4Addr>,
    /// The first-launch language prompt is open.
    pub(super) ask_language: bool,
    /// The public IP lookup is running.
    pub(super) checking_ip: bool,
    pub(super) menu_server: Option<String>,
    /// Server sheet: the row menu's Delete asks first (server id, name, the focus to go back to).
    pub(super) delete_ask: Option<(String, String, Option<FocusHandle>)>,
    /// The Delete dialog's Cancel (focused when it opens).
    pub(super) dialog_focus: FocusHandle,
    /// Server sheet: the last failed action, shown as an alert line until the next action.
    pub(super) sheet_error: Option<String>,
    /// Server sheet: the subscription group being updated (Update now), for the busy line.
    pub(super) updating: Option<String>,
    /// Latency runs: servers waiting for their turn ("queued") and under test now, and each run's stop flag.
    pub(super) lat_queued: std::collections::HashSet<String>,
    pub(super) lat_testing: std::collections::HashSet<String>,
    lat_runs: Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The session's kind and server: a change ends latency runs and the looked-up public IP.
    session_key: Option<(u8, Option<String>)>,
    /// The latency button asked for a method once; afterwards it tests at once (a marker file in the data dir).
    pub(super) lat_chosen: bool,
    /// Fixtures: a popup to open once the catalog has loaded (FOXY_POPUP).
    #[cfg(feature = "fixtures")]
    fixture_popup: Option<String>,
    /// Fixtures: the Share sheet to open once the catalog has loaded (FOXY_SHARE).
    #[cfg(feature = "fixtures")]
    fixture_share: Option<String>,
    /// Fixtures: the palette with this query (FOXY_PALETTE).
    #[cfg(feature = "fixtures")]
    fixture_palette: Option<String>,
    /// Import a file: the file's name and size once read (its text is in `add_text`).
    pub(super) add_file: Option<(String, u64)>,
    /// Create manually: the picked protocol.
    pub(super) add_proto: Option<&'static str>,
    /// Add › Log in: the provider address, "Name this login", the step's phase and the subscription logged in
    /// again; `login_gen` drops a cancelled attempt's late result, `login_cancel` stops its wait.
    pub(super) login_text: Entity<EditableTextState>,
    pub(super) login_label: Entity<EditableTextState>,
    pub(super) login: super::usub::LoginPhase,
    pub(super) login_again: Option<String>,
    pub(super) login_gen: u64,
    pub(super) login_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The login phase focus last moved for.
    login_focused: Option<std::mem::Discriminant<super::usub::LoginPhase>>,
    /// Height of the server sheet's USUB block, from the last paint (the filters' popups sit under it).
    pub(super) usub_h: std::rc::Rc<std::cell::Cell<f32>>,
    /// Server sheet: the tag filter ("" = all).
    pub(super) filter_tag: String,
    last_add_text: String,
    started: std::time::Instant,
    poll: Option<Task<()>>,
    preview_task: Option<Task<()>>,
    pub(super) busy: bool,
    /// Server-sheet rows: focus handles and the list's scroll, so a row reached with Tab (or focused by
    /// a screen reader) scrolls into view.
    pub(super) row_focus: Vec<FocusHandle>,
    pub(super) visible: bool,
    /// Settings › Keep on top, mirrored for the header's pin.
    pub(super) on_top: bool,
    /// The connect controls' cross-fade: last colours (bg, border, icon), the ones it fades from, a run id.
    pub(super) look_anim: std::cell::Cell<(Option<(u8, [gpui::Rgba; 3])>, [gpui::Rgba; 3], u64)>,
    /// The sheet shown last frame and a run id, so each sheet that opens plays its entrance once.
    last_sheet: Option<Sheet>,
    sheet_gen: u64,
    pub(super) list_scroll: ScrollHandle,
    /// The editor body's scroll (the group editor's row menus follow it).
    pub(super) ed_scroll: ScrollHandle,
    /// The editor's open floating list (keeps the focused option in view).
    pub(super) pop_scroll: ScrollHandle,
    /// Window bounds of the group editor's row ⋯ buttons, from the last paint (their menus open under them).
    pub(super) row_bounds: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<gpui::Pixels>>>>,
    /// The editor sheet's top in the window, from the last paint.
    pub(super) ed_sheet_top: std::rc::Rc<std::cell::Cell<f32>>,
    focused_row: Option<usize>,
    pub(super) background: Arc<gpui::Image>,
    /// The theme the native title bar was last given (`None`: not yet, or the OS reset it).
    title_bar_dark: Option<bool>,
    /// Which address was just copied ("ip"/"dns"); its copy icon turns green for 1.2 s.
    pub(super) copied: Option<&'static str>,
    copied_task: Option<Task<()>>,
    pub(super) editor: Option<super::editor::Editor>,
    pub(super) share: Option<super::share::ShareState>,
    /// The live log sheet.
    pub(super) logs: Option<super::logs::LogState>,
    /// Add › QR: the scanner while that step shows.
    pub(super) scan: Option<super::scan::ScanState>,
    /// The text the last scan put in the paste step (its "QR code scanned." line).
    pub(super) add_scanned: Option<String>,
    /// Add › Receive: the LAN receiver while that step shows.
    pub(super) rx: Option<super::receive::RxState>,
    /// Add › Send to a device: what to send, the typed code, and the send in flight.
    pub(super) tx_text: Entity<EditableTextState>,
    pub(super) tx_code: Entity<EditableTextState>,
    pub(super) tx: super::receive::Tx,
    /// The last log export's result under the Details buttons: (text, is error).
    pub(super) log_note: Option<(String, bool)>,
    /// The speed test card's state and its run.
    pub(super) speed: super::speed::Speed,
    pub(super) speed_task: Option<Task<()>>,
    /// Shared by the card's Start, Cancel and Retest, so focus stays on the card as it changes state.
    pub(super) speed_focus: FocusHandle,
    /// The card's transition clock: (mode now, mode before, when it changed). See `speed::speed_motion`.
    pub(super) speed_anim: std::cell::Cell<(u8, u8, Option<std::time::Instant>)>,
    /// The arcs as drawn (download, upload fractions) and when: they ease toward the live values.
    pub(super) speed_ease: std::cell::Cell<(f32, f32, Option<std::time::Instant>)>,
    /// The command palette, over everything.
    pub(super) palette: Option<super::palette::PaletteState>,
    /// Settings › Keyboard (action id -> "Ctrl+K"), run by `on_shortcut`.
    pub(super) shortcuts: serde_json::Value,
    /// The first catalog load ran the launch settings (selection, auto-connect, keep on top, start on login).
    launched: bool,
    /// foxyctl requests wait for the first catalog load (`ctl.rs`).
    pub(super) ctl_ready: bool,
    pub(super) ctl_queue: Vec<(foxy_ipc::ctl::Request, std::sync::mpsc::Sender<foxy_ipc::ctl::Reply>)>,
}

pub fn key_bindings() -> Vec<gpui::KeyBinding> {
    vec![
        gpui::KeyBinding::new("tab", FocusNext, Some("Panel")),
        gpui::KeyBinding::new("shift-tab", FocusPrev, Some("Panel")),
        gpui::KeyBinding::new("escape", CloseSheet, Some("Panel")),
        gpui::KeyBinding::new("ctrl-n", OpenAdd, Some("Panel")),
        // Add sheet menu: Ctrl+V goes straight to the paste step with the clipboard (text fields handle their own).
        gpui::KeyBinding::new("ctrl-v", PasteLink, Some("Panel")),
        gpui::KeyBinding::new("o", AddFile, Some("AddMenu")),
        gpui::KeyBinding::new("n", AddManual, Some("AddMenu")),
        gpui::KeyBinding::new("l", AddLogin, Some("AddMenu")),
        gpui::KeyBinding::new("q", AddQr, Some("AddMenu")),
        gpui::KeyBinding::new("r", AddReceive, Some("AddMenu")),
        gpui::KeyBinding::new("down", MenuNext, Some("Popup")),
        // Tab never wanders out of an open dropdown: it closes it, back on the combobox.
        gpui::KeyBinding::new("tab", CloseSheet, Some("Popup")),
        gpui::KeyBinding::new("shift-tab", CloseSheet, Some("Popup")),
        gpui::KeyBinding::new("up", MenuPrev, Some("Popup")),
        gpui::KeyBinding::new("home", MenuFirst, Some("Popup")),
        gpui::KeyBinding::new("end", MenuLast, Some("Popup")),
        // a submenu opens towards the inline end and closes back towards the start
        gpui::KeyBinding::new("left", MenuLeft, Some("Popup")),
        gpui::KeyBinding::new("right", MenuRight, Some("Popup")),
    ]
}

fn os_mode(window: &Window) -> Mode {
    match window.appearance() {
        gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => Mode::Light,
        _ => Mode::Dark,
    }
}

impl Panel {
    pub fn new(ports: Ports, s: Strings, theme_override: Option<Mode>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mode = theme_override.unwrap_or_else(|| os_mode(window));
        let theme = Theme::for_mode(mode, crate::infrastructure::os::reduced_transparency());
        let background = background::image(&theme);
        let reduce_motion = cx.reduce_motion();
        let globe = cx.new(|cx| Globe::new(mode == Mode::Dark, reduce_motion, cx));
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            this.globe.update(cx, |g, cx| g.set_window(active, true, cx));
            // coming forward is when due refreshes run (no background timer)
            if active {
                this.run_due(cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |this, window, cx| {
            let mode = this.theme_override.unwrap_or_else(|| os_mode(window));
            this.theme = Theme::for_mode(mode, this.theme.reduced_transparency);
            this.background = background::image(&this.theme);
            this.globe.update(cx, |g, cx| g.set_dark(mode == Mode::Dark, cx));
            // GPUI just set the title bar to the OS theme
            this.title_bar_dark = None;
            cx.notify();
        })
        .detach();
        let add_text = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let add_name = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let tx_text = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        let tx_code = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        cx.observe(&tx_code, |this, _, cx| this.on_tx_code_changed(cx)).detach();
        cx.observe(&add_text, |this, _, cx| this.on_add_text_changed(cx)).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Panel {
            store: Store::default(),
            ports: Arc::new(ports),
            globe,
            theme,
            theme_override,
            theme_env: theme_override,
            theme_dirty: true,
            s,
            sheet: None,
            scroll: ScrollHandle::new(),
            glide: None,
            focus,
            // tracked through `track_focus`, which takes the handle as is: make it a tab stop like `control`s
            sheet_focus: cx.focus_handle().tab_stop(true).tab_index(1),
            opener: None,
            focus_key: None,
            add_text,
            add_group: None,
            add_step: AddStep::Menu,
            add_name,
            add_interval: None,
            popup: None,
            menu_focus: Vec::new(),
            menu_opener: None,
            filter_proto: String::new(),
            filter_cc: String::new(),
            sort: "provider",
            lat_method: "http",
            popup_top: 0.,
            sheet_notice: None,
            geo_urls: Vec::new(),
            geo_group: None,
            geo_dl: Default::default(),
            geo_pre: Default::default(),
            geo_gen: Default::default(),
            geo_failed: None,
            geo_toast: None,
            geo_processing: None,
            due_running: false,
            lan_ip: None,
            ask_language: false,
            checking_ip: false,
            menu_server: None,
            delete_ask: None,
            dialog_focus: cx.focus_handle(),
            sheet_error: None,
            update: Update::Idle,
            updating: None,
            lat_queued: Default::default(),
            lat_testing: Default::default(),
            lat_runs: Vec::new(),
            session_key: None,
            lat_chosen: lat_chosen_path().exists(),
            #[cfg(feature = "fixtures")]
            fixture_popup: None,
            #[cfg(feature = "fixtures")]
            fixture_share: std::env::var("FOXY_SHARE").ok(),
            #[cfg(feature = "fixtures")]
            fixture_palette: std::env::var("FOXY_PALETTE").ok(),
            add_file: None,
            add_proto: None,
            login_text: cx.new(|cx| EditableTextState::new(StringStorage::default(), cx)),
            login_label: cx.new(|cx| EditableTextState::new(StringStorage::default(), cx)),
            login: Default::default(),
            login_again: None,
            login_gen: 0,
            login_cancel: None,
            login_focused: None,

            usub_h: Default::default(),
            filter_tag: String::new(),
            last_add_text: String::new(),
            started: std::time::Instant::now(),
            poll: None,
            preview_task: None,
            busy: false,
            row_focus: Vec::new(),
            row_bounds: Default::default(),
            ed_sheet_top: Default::default(),
            visible: true,
            on_top: false,
            look_anim: std::cell::Cell::new((None, [gpui::rgba(0); 3], 0)),
            last_sheet: None,
            sheet_gen: 0,
            list_scroll: ScrollHandle::new(),
            pop_scroll: ScrollHandle::new(),
            ed_scroll: ScrollHandle::new(),
            focused_row: None,
            background,
            title_bar_dark: None,
            copied: None,
            copied_task: None,
            editor: None,
            share: None,
            logs: None,
            scan: None,
            add_scanned: None,
            rx: None,
            tx_text,
            tx_code,
            tx: Default::default(),
            log_note: None,
            speed: Default::default(),
            speed_task: None,
            speed_focus: cx.focus_handle().tab_stop(true).tab_index(1),
            speed_anim: Default::default(),
            speed_ease: Default::default(),
            palette: None,
            shortcuts: serde_json::Value::Null,
            launched: false,
            ctl_ready: false,
            ctl_queue: Vec::new(),
        };
        this.reload_catalog(cx);
        this.refresh_status(cx);
        this.refresh_net(cx);
        this.run_due(cx);
        #[cfg(feature = "fixtures")]
        if let Some(y) = std::env::var("FOXY_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
            this.scroll.set_offset(gpui::point(gpui::px(0.), gpui::px(-y)));
        }
        #[cfg(feature = "fixtures")]
        if std::env::var_os("FOXY_SPEED").is_some() {
            // after the fixture session is up: a connect ends a run
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                this.update(cx, |this, cx| this.run_speed(cx)).ok();
            })
            .detach();
        }
        #[cfg(feature = "fixtures")]
        if std::env::var("FOXY_SHEET").is_ok_and(|v| v == "logs") {
            this.open_logs(cx);
        }
        #[cfg(feature = "fixtures")]
        if std::env::var("FOXY_SHEET").is_ok_and(|v| v == "servers") {
            this.sheet = Some(Sheet::Servers);
            this.fixture_popup = std::env::var("FOXY_POPUP").ok();
        }
        #[cfg(feature = "fixtures")]
        this.open_fixture_editor(cx);
        #[cfg(feature = "fixtures")]
        this.open_fixture_group(cx);
        #[cfg(feature = "fixtures")]
        this.open_fixture_settings(cx);
        #[cfg(feature = "fixtures")]
        if let Ok(step) = std::env::var("FOXY_ADD") {
            this.sheet = Some(Sheet::Add);
            let text = match step.as_str() {
                "sub" => "https://sub.nimbus.example/s/7f3a9c2e1d",
                "usub" => "usub://import?url=https%3A%2F%2Fsub.nimbus.example%2Fs%2F7f3a9c2e1d&key=Z84J2IelR9ch3k8VtlVhhs5ycBUlXA7wHBWcBrjqrE0",

                "links" => "vless://c1f0@fra1.nimbus.example:443?security=reality#Frankfurt%201\nvmess://eyJhZGQiOiJ0eW8ubmltYnVzLmV4YW1wbGUifQ\ntrojan://pw@ams.nimbus.example:443?type=ws#Amsterdam",
                "bad" => "hello, here is the thing you asked for",
                "file-read" => "client\ndev tun\nproto udp\nremote vpn.office.example 1194",
                _ => "",
            };
            this.add_step = match step.as_str() {
                "file" | "file-read" => AddStep::File,
                "manual" => AddStep::Manual,
                "qr" => AddStep::Qr,
                "login" => AddStep::Login,
                "receive" => AddStep::Receive,
                "send" => AddStep::Send,
                _ if !text.is_empty() => AddStep::Paste,
                _ => AddStep::Menu,
            };
            if step == "file-read" {
                this.add_file = Some(("office.ovpn".into(), 2458));
            }
            // FOXY_ADD=login with FOXY_LOGIN=confirm|waiting|failed|again shows that phase of the login step
            if step == "login" {
                use super::usub::LoginPhase;
                let prompt = || this.ports.catalog.login_start("", None).unwrap_or_default();
                match std::env::var("FOXY_LOGIN").unwrap_or_default().as_str() {
                    "confirm" => this.login = LoginPhase::Confirm(prompt()),
                    "waiting" => this.login = LoginPhase::Waiting,
                    "failed" => this.login = LoginPhase::Failed(this.s.t_with("usub-login-failed", &[("error", "the provider offers no login here (HTTP 404)")])),
                    "again" => {
                        this.login_again = Some("nimbus".into());
                        this.login = LoginPhase::Confirm(prompt());
                    }
                    _ => {}
                }
            }
            if !text.is_empty() {
                this.add_text.update(cx, |s, cx| s.emplace(text, cx));
            }
        }
        this
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn set_visible(&mut self, visible: bool, window: &Window, cx: &mut Context<Self>) {
        let active = window.is_window_active();
        self.globe.update(cx, |g, cx| g.set_window(active, visible, cx));
        // the camera turns off while the panel is hidden; render starts it again
        self.sync_scan(visible, cx);
        self.sync_receive(visible, cx);
        self.visible = visible;
        // the tray's Show/Hide follows
        cx.notify();
    }

    // ---------- commands ----------

    pub(super) fn reload_catalog(&mut self, cx: &mut Context<Self>) {
        let ports = self.ports.clone();
        let launched = self.launched;
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_spawn(async move {
                    let protocols = ports.catalog.protocols()?;
                    let lat = ports.catalog.latency_method().unwrap_or("http");
                    let removed = ports.catalog.take_removed();
                    let groups = ports.catalog.groups()?;
                    let mut servers = HashMap::new();
                    for g in &groups {
                        servers.insert(g.id.clone(), ports.catalog.servers(&g.id)?);
                    }
                    // core's selection (last target); at launch also the settings and whether a session already runs
                    let last = ports.catalog.last_target();
                    let recent = ports.catalog.recent();
                    let launch = (!launched).then(|| (ports.catalog.settings().ok().map(|(v, _)| v), ports.tunnel.status().ok()));
                    anyhow::Ok((groups, servers, protocols, lat, removed, last, recent, launch))
                })
                .await;
            this.update(cx, |this, cx| {
                match loaded {
                    Ok((groups, servers, protocols, lat, removed, last, recent, launch)) => {
                        this.store.protocols = protocols;
                        this.store.recent = recent;
                        this.lat_method = lat;
                        // a removed selection falls back to the first server (set_catalog); say why
                        if !removed.is_empty() {
                            let lines: Vec<String> = removed.iter().map(|(name, live)| this.s.t_with(if *live { "notice-server-removed.connected" } else { "notice-server-removed" }, &[("name", name)])).collect();
                            this.sheet_notice = Some(lines.join(" "));
                        }
                        this.store.set_catalog(groups, servers, last.clone());
                        // only a load that worked counts as the launch
                        if let Some((Some(settings), status)) = launch
                            && !std::mem::replace(&mut this.launched, true)
                        {
                            this.on_launch(Some(settings), last, status, cx);
                        }
                    }
                    Err(e) => eprintln!("catalog: {e:#}"),
                }
                if !std::mem::replace(&mut this.ctl_ready, true) {
                    for (req, reply) in std::mem::take(&mut this.ctl_queue) {
                        this.ctl(req, reply, cx);
                    }
                }
                this.sync_globe(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn refresh_net(&mut self, cx: &mut Context<Self>) {
        let ports = self.ports.clone();
        let tunnel_if = self.store.tunnel_if.clone();
        self.checking_ip = true;
        cx.spawn(async move |this, cx| {
            let net = cx.background_spawn(async move { ports.net.current(tunnel_if.as_deref()) }).await;
            this.update(cx, |this, cx| {
                this.checking_ip = false;
                cx.notify();
                if let Ok(net) = net {
                    this.store.net = net;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let st = cx.background_spawn(async move { ports.tunnel.status() }).await;
            this.update(cx, |this, cx| this.on_status(st, cx)).ok();
        })
        .detach();
    }

    pub(super) fn on_status(&mut self, st: anyhow::Result<foxy_ipc::ServiceEvent>, cx: &mut Context<Self>) {
        let before = self.store.conn.clone();
        let event = match &st {
            Ok(foxy_ipc::ServiceEvent::Status { event, .. }) => Some(event.clone()),
            _ => None,
        };
        match st {
            Ok(ev) => {
                self.store.apply_status(&ev, self.now_ms());
                // a block with no session behind it (held over an update, left by a crash): show it, with Disconnect
                if self.store.conn == Conn::Disconnected && self.store.blocking {
                    self.store.conn = Conn::Error { heading: error_heading("ui-set-ks-on"), reason: self.s.t("ui-set-ks-on") };
                }
                if let Conn::Error { reason, .. } = &mut self.store.conn
                    && reason.starts_with("diag-")
                {
                    *reason = self.ports.catalog.text(reason);
                }
            }
            Err(e) => {
                // the portable build's own service: declined UAC prompt, didn't start, installed Foxy busy
                let portable = e.downcast_ref::<crate::infrastructure::service_client::PortableError>().map(|p| p.id());
                self.store.service_error = Some(portable.map(|id| self.s.t(id)).or_else(|| self.dialer_text(&e, "")).unwrap_or_else(|| format!("{e:#}")));
                // A live session we can't see any more is not "connected".
                if matches!(self.store.conn, Conn::Connecting | Conn::Connected) {
                    let id = portable.unwrap_or("ui-service-lost");
                    self.store.conn = Conn::Error { heading: error_heading(id), reason: self.s.t(id) };
                }
            }
        }
        let live = matches!(self.store.conn, Conn::Connecting | Conn::Connected);
        if live && self.poll.is_none() {
            self.start_polling(cx);
        } else if !live {
            self.poll = None;
        }
        // the state's kind and its server: a switch goes Connected(A) -> Connected(B) without another kind between
        let kind = match self.store.conn {
            Conn::Disconnected => 0,
            Conn::Connecting => 1,
            Conn::Connected => 2,
            Conn::Error { .. } => 3,
        };
        let key = (kind, matches!(kind, 1 | 2).then(|| self.store.shown().map(|s| s.id.clone())).flatten());
        if self.session_key.as_ref() != Some(&key) {
            let first = self.session_key.replace(key).is_none();
            // core keeps the connected server (a refresh that removes it says so) and the recent list
            if let Some(event) = event {
                let ports = self.ports.clone();
                cx.spawn(async move |this, cx| {
                    let recent = cx.background_spawn(async move {
                        ports.catalog.report_session(&event);
                        ports.catalog.recent()
                    })
                    .await;
                    this.update(cx, |this, cx| {
                        if this.store.recent != recent {
                            this.store.recent = recent;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            if !first {
                // a run measures the path as it was: a connect or a disconnect ends it (latency and the speed
                // test), and a looked-up public IP belongs to the path it was checked on
                self.stop_latency();
                self.cancel_speed(cx);
                self.store.net.ip = None;
                self.store.net.ip_country = None;
                if matches!(self.store.conn, Conn::Connected | Conn::Disconnected) {
                    self.refresh_net(cx);
                }
            }
            self.lan_ip = (self.store.conn == Conn::Connected && !self.store.ports.lan.is_empty()).then(crate::infrastructure::os::lan_ip).flatten();
            // system proxy mode: the OS proxy follows the session; a session that ends (or was gone at launch, after
            // a crash) puts back what was there
            let proxy = match self.store.conn {
                Conn::Connected => Some(self.store.ports.system_proxy),
                Conn::Connecting => None,
                _ => Some(None),
            };
            if let Some(proxy) = proxy {
                cx.background_spawn(async move {
                    let r = match proxy {
                        Some(port) => crate::infrastructure::system_proxy::set(port),
                        None => crate::infrastructure::system_proxy::restore(),
                    };
                    if let Err(e) = r {
                        eprintln!("system proxy: {e:#}");
                    }
                })
                .detach();
            }
            if self.store.conn == Conn::Connected
                && let Some(id) = self.store.shown().map(|s| s.id.clone())
            {
                // a new connection shows the real delay through it on the ping tile
                self.through_tunnel(id, cx);
            }
        }
        if before != self.store.conn {
            self.sync_globe(cx);
        }
        cx.notify();
    }

    // Limitation: 1 Hz status polling while a session is live (see foxy-ipc docs), no pushed events.
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let ports = self.ports.clone();
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let p = ports.clone();
                let st = cx.background_spawn(async move { p.tunnel.status() }).await;
                if this.update(cx, |this, cx| this.on_status(st, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn connect(&mut self, server_id: String, cx: &mut Context<Self>) {
        if let Some(s) = self.store.server(&server_id).cloned() {
            self.store.selected = Some(s);
        }
        // the card shows the new server at once, not the one being left
        self.store.live = Some(server_id.clone());
        self.store.conn = Conn::Connecting;
        self.sheet = None;
        self.sync_globe(cx);
        cx.notify();
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let p = ports.clone();
            let plan = with_assets(&this, cx, &ports, move || p.catalog.connect_plan(&server_id)).await;
            let st = match plan {
                Ok(plan) => cx.background_spawn(async move { ports.tunnel.connect(plan) }).await,
                Err(e) => Err(e),
            };
            this.update(cx, |this, cx| this.on_status(st, cx)).ok();
        })
        .detach();
    }

    pub(super) fn disconnect(&mut self, cx: &mut Context<Self>) {
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let st = cx.background_spawn(async move { ports.tunnel.disconnect() }).await;
            this.update(cx, |this, cx| this.on_status(st, cx)).ok();
        })
        .detach();
    }

    /// Deletes a server (the editor's Delete and the row menu's). The server in use is disconnected first, as the
    /// Disconnect button does, so its tunnel and kill-switch block don't outlive it; it stays if that fails.
    pub(super) fn delete_server(&mut self, id: String, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, anyhow::Result<()>, &mut Context<Self>) + 'static) {
        let in_use = self.in_use(|s| s.id == id);
        self.remove(in_use, move |c| c.delete_server(&id), cx, done);
    }

    /// Deletes a group (`keep`: a user group's servers move to My servers, ids and all). Its server in use is
    /// disconnected first when that server goes with it.
    pub(super) fn delete_group(&mut self, id: String, keep: bool, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, anyhow::Result<()>, &mut Context<Self>) + 'static) {
        let goes = !keep || self.store.groups.iter().any(|g| g.id == id && g.subscription);
        let in_use = goes && self.in_use(|s| s.group_id == id);
        self.remove(in_use, move |c| c.delete_group(&id, keep), cx, done);
    }

    /// The session's server matches (the Error state counts: its kill-switch block is still up).
    fn in_use(&self, is: impl Fn(&crate::application::model::ServerView) -> bool) -> bool {
        matches!(self.store.conn, Conn::Connected | Conn::Connecting | Conn::Error { .. }) && self.store.shown().is_some_and(is)
    }

    /// Runs a delete, disconnecting first when `in_use`; a failed disconnect leaves everything in place.
    fn remove(
        &mut self,
        in_use: bool,
        op: impl FnOnce(&dyn crate::application::ports::Catalog) -> anyhow::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, anyhow::Result<()>, &mut Context<Self>) + 'static,
    ) {
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let (st, r) = cx
                .background_spawn(async move {
                    let st = in_use.then(|| ports.tunnel.disconnect());
                    let r = match &st {
                        Some(Err(e)) => Err(anyhow::anyhow!("{e:#}")),
                        _ => op(&*ports.catalog),
                    };
                    (st, r)
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(st) = st {
                    this.on_status(st, cx);
                }
                done(this, r, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn toggle(&mut self, cx: &mut Context<Self>) {
        match self.store.conn {
            Conn::Connected | Conn::Connecting => self.disconnect(cx),
            _ => {
                if let Some(s) = self.store.selected.clone() {
                    self.connect(s.id, cx);
                }
            }
        }
    }

    pub(super) fn copy(&mut self, which: &'static str, value: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(value));
        self.copied = Some(which);
        self.copied_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Tests these servers now, in this order (the server sheet's latency button with the rows it shows, a row's
    /// menu, the ping tile, foxyctl): one probe run; the connected server is measured through the tunnel instead.
    /// Servers already queued or under test are skipped. Only on request, never periodic.
    pub(super) fn test_latency(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let ids: Vec<String> = ids.into_iter().filter(|id| !self.lat_queued.contains(id) && !self.lat_testing.contains(id)).collect();
        if ids.is_empty() {
            return;
        }
        let through = (self.store.conn == Conn::Connected).then(|| self.store.shown().map(|s| s.id.clone())).flatten().filter(|s| ids.contains(s));
        let rest: Vec<String> = ids.iter().filter(|id| Some(*id) != through.as_ref()).cloned().collect();
        if let Some(id) = through {
            self.through_tunnel(id, cx);
        }
        if rest.is_empty() {
            cx.notify();
            return;
        }
        self.lat_queued.extend(rest.iter().cloned());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.lat_runs.push(cancel.clone());
        let real_delay = self.lat_method != "tcp";
        let ports = self.ports.clone();
        let (tx, rx) = futures::channel::mpsc::unbounded::<LatEvent>();
        let (ids2, cancel2) = (rest.clone(), cancel.clone());
        cx.background_spawn(async move {
            let on = |e: LatEvent| {
                let _ = tx.unbounded_send(e);
            };
            if let Err(e) = ports.prober.run(&ids2, real_delay, &cancel2, &on) {
                eprintln!("latency: run of {} failed: {e:#}", ids2.len());
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            let mut rx = rx;
            while let Some(e) = rx.next().await {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                if this.update(cx, |this, cx| this.on_lat_event(e, cx)).is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                for id in &rest {
                    this.lat_queued.remove(id);
                    this.lat_testing.remove(id);
                }
                this.lat_runs.retain(|c| !std::sync::Arc::ptr_eq(c, &cancel));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn on_lat_event(&mut self, e: LatEvent, cx: &mut Context<Self>) {
        match e {
            LatEvent::Testing(id) => {
                self.lat_queued.remove(&id);
                self.lat_testing.insert(id);
            }
            LatEvent::Result(id, l) => {
                self.lat_queued.remove(&id);
                self.lat_testing.remove(&id);
                self.store.latency.insert(id, l);
            }
        }
        cx.notify();
    }

    /// Stops every latency run (the sheet's Stop, a connect or a disconnect); results already in stay.
    pub(super) fn stop_latency(&mut self) {
        for c in self.lat_runs.drain(..) {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.lat_queued.clear();
        self.lat_testing.clear();
    }

    /// The connected server's real delay through the tunnel, for the ping tile.
    fn through_tunnel(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.lat_testing.insert(id.clone()) {
            return;
        }
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let id2 = id.clone();
            let l = cx.background_spawn(async move { ports.prober.through_tunnel(&id2) }).await;
            this.update(cx, |this, cx| {
                // a stop (a switch) meanwhile: this answer is for the old path
                if this.lat_testing.remove(&id) {
                    this.store.latency.insert(id, l);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn on_add_text_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.add_text.read(cx).as_str().trim().to_string();
        if text == self.last_add_text {
            return;
        }
        self.last_add_text = text.clone();
        // a login link or login URL is the login step's (decided before anything is fetched)
        if super::usub::is_login_text(&text) {
            self.add_text.update(cx, |s, cx| s.emplace("", cx));
            self.open_login(&text, None, cx);
            return;
        }
        if text.is_empty() {

            self.store.preview = ImportPreview::Empty;
            self.prefetch_geo(cx);
            self.preview_task = None;
            cx.notify();
            return;
        }
        self.store.preview = ImportPreview::Detecting;
        cx.notify();
        let ports = self.ports.clone();
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            // Debounce typing.
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let p = cx.background_spawn(async move { ports.catalog.preview(&text) }).await;
            this.update(cx, |this, cx| {
                this.store.preview = p.unwrap_or_else(|e| ImportPreview::Failed(format!("{e:#}")));
                // The Name field starts as the provider's title (editable).
                if let ImportPreview::Subscription(sp) = &this.store.preview {
                    let title = sp.title.clone();
                    this.add_name.update(cx, |s, cx| s.emplace(&title, cx));
                }
                this.prefetch_geo(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn paste_into_add(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.add_text.update(cx, |s, cx| s.emplace(&text, cx));
        }
    }

    pub(super) fn confirm_import(&mut self, cx: &mut Context<Self>) {
        let text = self.add_text.read(cx).as_str().trim().to_string();
        let name = self.add_name.read(cx).as_str().trim().to_string();
        let opts = crate::application::model::ImportOptions { group: self.add_group.clone(), name: (!name.is_empty()).then_some(name), interval: self.add_interval };
        self.popup = None;
        self.busy = true;
        cx.notify();
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { ports.catalog.import(&text, &opts) }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match r {
                    // the prefetched provider geo files are registered before the sheet moves on
                    Ok(group) if !this.geo_urls.is_empty() => this.geo_added(group, cx),
                    Ok(group) => this.added(group, cx),
                    Err(e) => this.store.preview = ImportPreview::Failed(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What follows a successful Add: the servers of the group they went into.
    pub(super) fn added(&mut self, group: String, cx: &mut Context<Self>) {
        self.store.active_group = Some(group);
        self.add_text.update(cx, |s, cx| s.emplace("", cx));
        self.sheet = Some(Sheet::Servers);
        self.reload_catalog(cx);
    }

    pub(super) fn open_paste(&mut self, from_clipboard: bool, cx: &mut Context<Self>) {
        self.open_step(AddStep::Paste, cx);
        if from_clipboard {
            self.paste_into_add(cx);
        }
    }

    /// Paste and file share the import text; it never carries over between them.
    pub(super) fn open_step(&mut self, step: AddStep, cx: &mut Context<Self>) {
        if step != self.add_step && (step == AddStep::File || self.add_step == AddStep::File) {
            self.add_file = None;
            self.add_text.update(cx, |s, cx| s.emplace("", cx));
        }
        self.add_step = step;
        self.popup = None;
        cx.notify();
    }

    pub(super) fn choose_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.read_file(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Reads a picked or dropped config file into the import text (same preview as pasting).
    pub(super) fn read_file(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    let size = std::fs::metadata(&path)?.len();
                    if size > MAX_FILE {
                        return anyhow::Ok((size, Err("ui-file-too-big")));
                    }
                    Ok((size, decode(&std::fs::read(&path)?).ok_or("ui-file-not-text")))
                })
                .await;
            this.update(cx, |this, cx| {
                match read {
                    Ok((size, Ok(text))) => {
                        this.add_file = Some((name, size));
                        this.add_text.update(cx, |s, cx| s.emplace(&text, cx));
                    }
                    Ok((size, Err(id))) => {
                        this.add_file = Some((name, size));
                        this.preview_task = None;
                        this.store.preview = ImportPreview::Failed({
                            let limit = this.s.num(&this.s.t_with("ui-size-mb", &[("n", "10")]));
                            this.s.t_with(id, &[("limit", &limit)])
                        });
                    }
                    Err(e) => this.store.preview = ImportPreview::Failed(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn clear_file(&mut self, cx: &mut Context<Self>) {
        self.add_file = None;
        self.add_text.update(cx, |s, cx| s.emplace("", cx));
        self.store.preview = ImportPreview::Empty;
        self.prefetch_geo(cx);
        cx.notify();
    }

    /// A dialerProxy chain core refused, in the user's language; `fallback` names an unsaved draft.
    pub(super) fn dialer_text(&self, e: &anyhow::Error, fallback: &str) -> Option<String> {
        let foxy_core::CoreError::Dialer { message, name, dialer } = e.downcast_ref::<foxy_core::CoreError>()? else { return None };
        let name = if name.is_empty() { fallback } else { name };
        Some(self.s.t_with(message, &[("name", name), ("dialer", dialer)]))
    }

    pub(super) fn toggle_popup(&mut self, m: Popup, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup == Some(m) {
            self.close_popup(window, cx);
            return;
        }
        let items = self.popup_items(m);
        while self.menu_focus.len() < items.len() {
            self.menu_focus.push(cx.focus_handle());
        }
        self.menu_opener = window.focused(cx);
        let on = items.iter().position(|i| i.2).unwrap_or(0);
        window.focus(&self.menu_focus[on], cx);
        self.popup = Some(m);
        cx.notify();
    }

    pub(super) fn close_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = None;
        if let Some(h) = self.menu_opener.take() {
            window.focus(&h, cx);
        }
        cx.notify();
    }

    /// Up/Down/Home/End in the open dropdown (wraps around).
    pub(super) fn move_in_menu(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.popup else { return };
        let n = self.popup_items(m).len() as isize;
        if n == 0 {
            return;
        }
        let at = self.menu_focus[..n as usize].iter().position(|h| h.is_focused(window)).map_or(-1, |i| i as isize);
        let next = match by {
            isize::MIN => 0,
            isize::MAX => n - 1,
            _ => (at + by).rem_euclid(n),
        };
        window.focus(&self.menu_focus[next as usize], cx);
        if m == Popup::Editor {
            self.pop_scroll.scroll_to_item(next as usize);
        }
    }

    pub(super) fn open_sheet(&mut self, sheet: Sheet, cx: &mut Context<Self>) {
        if sheet == Sheet::Add && self.sheet != Some(Sheet::Add) {
            self.add_step = AddStep::Menu;
            self.popup = None;
        }
        if sheet == Sheet::Servers {
            self.popup = None;
            // opening shows the selected server, two rows above it for context
            if self.sheet != Some(Sheet::Servers) {
                let i = self.store.selected.as_ref().and_then(|s| self.visible_rows().iter().position(|r| r.id == s.id));
                self.list_scroll.set_offset(gpui::point(gpui::px(0.), gpui::px(-sheets::row_offset(i.unwrap_or(0).saturating_sub(2)))));
            }
        }
        self.sheet = Some(sheet);
        cx.notify();
    }

    /// Focus follows the sheet: into it when it opens or changes step, back to the opener when it closes.
    /// (A focused element that is no longer rendered sends keys to the window root, past the "Panel" bindings.)
    fn follow_sheet_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // the login step moves focus to each phase's first control (not while checking: the field keeps it)
        if self.sheet == Some(Sheet::Add) && self.add_step == AddStep::Login {
            let d = std::mem::discriminant(&self.login);
            if self.login_focused != Some(d) && self.login != super::usub::LoginPhase::Checking {
                if self.focus_key.is_none() {
                    self.opener = window.focused(cx);
                }
                self.focus_key = Some((Sheet::Add, AddStep::Login));
                self.login_focused = Some(d);
                let h = self.login_focus(cx);
                window.focus(&h, cx);
                return;
            }
        } else {
            self.login_focused = None;
        }
        let key = self.sheet.map(|s| (s, self.add_step));
        if key == self.focus_key {
            if window.focused(cx).is_none() {
                window.focus(&self.focus, cx);
            }
            return;
        }
        match key {
            Some((sheet, step)) => {
                if self.focus_key.is_none() {
                    self.opener = window.focused(cx);
                }
                let h = match &self.share {
                    _ if sheet == Sheet::Add && step == AddStep::Paste => self.add_text.focus_handle(cx),
                    _ if sheet == Sheet::Add && step == AddStep::Send => self.tx_text.focus_handle(cx),
                    Some(s) if sheet == Sheet::Share && s.full => s.full_focus.clone(),
                    _ if sheet == Sheet::Logs => self.logs.as_ref().map_or_else(|| self.sheet_focus.clone(), |l| l.select.clone()),
                    _ => self.sheet_focus.clone(),
                };
                window.focus(&h, cx);
            }
            None => {
                // a popup never outlives its sheet (else Escape would focus an unrendered opener)
                self.popup = None;
                self.menu_opener = None;
                let h = self.opener.take().unwrap_or_else(|| self.focus.clone());
                window.focus(&h, cx);
            }
        }
        self.focus_key = key;
    }

    fn sync_globe(&mut self, cx: &mut Context<Self>) {
        let state = match &self.store.conn {
            Conn::Disconnected => GlobeState::Idle,
            Conn::Connecting => GlobeState::Connecting,
            Conn::Error { .. } => GlobeState::Error,
            Conn::Connected => {
                let s = self.store.shown();
                GlobeState::Connected { position: s.and_then(|s| s.position), country: s.map(|s| s.country.clone()).unwrap_or_default() }
            }
        };
        self.globe.update(cx, |g, cx| g.set_state(state, cx));
    }

    pub(super) fn scrolled(&self) -> f32 {
        -f32::from(self.scroll.offset().y)
    }
}

/// Runs `plan` on a background thread; on `CoreError::AssetPending` it notes "Connecting while the rule set
/// downloads", fetches that file and plans again, once per file (a subscription can name several).
async fn with_assets<T: Send + 'static>(
    this: &gpui::WeakEntity<Panel>,
    cx: &mut gpui::AsyncApp,
    ports: &Arc<Ports>,
    plan: impl Fn() -> anyhow::Result<T> + Send + Sync + 'static,
) -> anyhow::Result<T> {
    let plan = Arc::new(plan);
    let mut fetched = Vec::new();
    loop {
        let p = plan.clone();
        let first = cx.background_spawn(async move { p() }).await;
        let url = match &first {
            Err(e) => match e.downcast_ref::<foxy_core::CoreError>() {
                // the same file again after a good fetch: core didn't take it, so stop with its error
                Some(foxy_core::CoreError::AssetPending(url)) if !fetched.contains(url) => url.clone(),
                _ => return first,
            },
            Ok(_) => return first,
        };
        this.update(cx, |this, cx| {
            this.store.notices = vec!["ui-asset-pending".into()];
            cx.notify();
        })
        .ok();
        let p = ports.clone();
        let u = url.clone();
        let got = cx.background_spawn(async move { p.catalog.fetch_asset(&u).map_err(|e| format!("{e:#}")) }).await;
        if let Err(why) = got {
            // Retry / Use default files (no copy to keep: Connect waited for it)
            let info = ports.catalog.geo_info(&url);
            this.update(cx, |this, cx| {
                this.geo_failed = info.map(|g| (g, why.clone()));
                cx.notify();
            })
            .ok();
            anyhow::bail!("{} {why}", ports.catalog.text("diag-asset-failed"));
        }
        fetched.push(url);
    }
}

pub fn logo() -> Arc<gpui::Image> {
    static LOGO: std::sync::OnceLock<Arc<gpui::Image>> = std::sync::OnceLock::new();
    LOGO.get_or_init(|| Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, include_bytes!("../../assets/logo.svg").to_vec())))
        .clone()
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // the Add sheet closed (any way) before Add: its prefetched geo files go
        if self.sheet != Some(Sheet::Add) && self.geo_group.is_none() && !self.geo_urls.is_empty() {
            self.cancel_geo();
        }
        self.follow_sheet_focus(window, cx);
        // the language prompt takes the keyboard while it is open
        if self.ask_language && !self.sheet_focus.contains_focused(window, cx) {
            window.focus(&self.sheet_focus, cx);
        }
        self.sync_scan(true, cx);
        self.sync_receive(true, cx);
        if self.theme_dirty {
            self.theme_dirty = false;
            if self.theme_env.is_none() {
                // Settings' theme (core), unless the fixtures build forces one
                self.theme_override = match self.ports.catalog.settings().ok().and_then(|(v, _)| v["theme"].as_str().map(str::to_string)).as_deref() {
                    Some("Dark") => Some(Mode::Dark),
                    Some("Light") => Some(Mode::Light),
                    _ => None,
                };
            }
            let mode = self.theme_override.unwrap_or_else(|| os_mode(window));
            if (mode == Mode::Dark) != self.theme.dark_mode() {
                self.theme = Theme::for_mode(mode, self.theme.reduced_transparency);
                self.background = background::image(&self.theme);
                self.globe.update(cx, |g, cx| g.set_dark(mode == Mode::Dark, cx));
            }
        }
        if self.title_bar_dark != Some(self.theme.dark_mode()) {
            self.title_bar_dark = Some(self.theme.dark_mode());
            let fg = self.theme.fg;
            let text = [fg.red, fg.green, fg.blue].map(|c| (c * 255.).round() as u8);
            crate::infrastructure::os::set_title_bar("Foxy", self.theme.dark_mode(), background::top_edge(&self.theme), text);
        }
        self.ed_remask(window, cx);
        #[cfg(feature = "fixtures")]
        if self.sheet == Some(Sheet::Servers) && !self.store.groups.is_empty() && self.lat_testing.is_empty() && self.lat_queued.is_empty()
            && let Some(p) = self.fixture_popup.take()
        {
            self.open_fixture_popup(&p, window, cx);
        }
        #[cfg(feature = "fixtures")]
        if !self.store.groups.is_empty()
            && let Some(spec) = self.fixture_share.take()
        {
            self.open_fixture_share(&spec, window, cx);
        }
        #[cfg(feature = "fixtures")]
        if !self.store.groups.is_empty()
            && let Some(q) = self.fixture_palette.take()
        {
            self.toggle_palette(window, cx);
            if let Some(p) = &self.palette {
                p.query.update(cx, |s, cx| s.emplace(q.trim_matches('-'), cx));
            }
        }
        self.theme.inert = self.sheet.is_some();
        let focused = self.row_focus.iter().position(|h| h.is_focused(window));
        if focused.is_some() && focused != self.focused_row {
            self.list_scroll.scroll_to_item(focused.unwrap_or_default());
        }
        self.focused_row = focused;
        let t = self.theme.clone();
        let sheet = self.sheet;
        let font = if self.s.rtl() { theme::SANS_FA } else { theme::SANS };
        let root = div()
            .key_context("Panel")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                this.on_shortcut(&ev.keystroke, window, cx)
            }))
            // Tab stays in the palette's field while it's open
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| if this.palette.is_none() { window.focus_next(cx) }))
            .on_action(cx.listener(|this, _: &FocusPrev, window, cx| if this.palette.is_none() { window.focus_prev(cx) }))
            .on_action(cx.listener(|this, _: &CloseSheet, window, cx| {
                // Escape closes the palette, an open dropdown, then the sheet.
                if this.palette.is_some() {
                    this.close_palette(window, cx);
                    return;
                }
                if this.sheet == Some(Sheet::Editor) {
                    this.ed_escape(window, cx);
                    return;
                }
                if this.sheet == Some(Sheet::Share) {
                    this.share_escape(window, cx);
                    return;
                }
                if this.sheet == Some(Sheet::Logs) && this.popup.is_none() {
                    // Esc clears a log selection first
                    if !this.log_unselect(cx) {
                        this.close_logs(cx);
                    }
                    return;
                }
                if this.delete_ask.is_some() {
                    this.close_delete_ask(window, cx);
                    return;
                }
                if let Some(Popup::ShareSub(i)) = this.popup {
                    this.share_sub_back(i, window, cx);
                    return;
                }
                if this.popup.is_some() {
                    this.close_popup(window, cx);
                } else {
                    this.sheet = None;
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &MenuNext, window, cx| this.move_in_menu(1, window, cx)))
            .on_action(cx.listener(|this, _: &MenuPrev, window, cx| this.move_in_menu(-1, window, cx)))
            .on_action(cx.listener(|this, _: &MenuFirst, window, cx| this.move_in_menu(isize::MIN, window, cx)))
            .on_action(cx.listener(|this, _: &MenuLast, window, cx| this.move_in_menu(isize::MAX, window, cx)))
            .on_action(cx.listener(|this, _: &MenuLeft, window, cx| this.menu_side(this.s.rtl(), window, cx)))
            .on_action(cx.listener(|this, _: &MenuRight, window, cx| this.menu_side(!this.s.rtl(), window, cx)))
            .on_action(cx.listener(|this, _: &AddFile, _, cx| {
                if this.sheet == Some(Sheet::Add) && this.add_step == AddStep::Menu {
                    this.open_step(AddStep::File, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AddQr, _, cx| {
                if this.sheet == Some(Sheet::Add) && this.add_step == AddStep::Menu {
                    this.open_step(AddStep::Qr, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AddReceive, _, cx| {
                if this.sheet == Some(Sheet::Add) && this.add_step == AddStep::Menu {
                    this.open_step(AddStep::Receive, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AddManual, _, cx| {
                if this.sheet == Some(Sheet::Add) && this.add_step == AddStep::Menu {
                    this.open_step(AddStep::Manual, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AddLogin, _, cx| {
                if this.sheet == Some(Sheet::Add) && this.add_step == AddStep::Menu {
                    this.open_login("", None, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenAdd, _, cx| this.open_sheet(Sheet::Add, cx)))
            .on_action(cx.listener(|this, _: &PasteLink, _, cx| {
                if this.sheet == Some(Sheet::Add) && this.add_step == AddStep::Menu {
                    this.open_paste(true, cx);
                }
            }))
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(font)
            .line_height(relative(1.3))
            .text_color(t.fg)
            .bg(t.bg)
            .when(self.s.rtl(), |d| d.rtl())
            .child(img(self.background.clone()).absolute().inset_0().size_full());
        let root = self.main_screen(root, cx);
        let palette = self.palette_overlay(cx);
        // only an opening from the main screen plays the entrance; a sheet swapping for another snaps (the scrim stays)
        if sheet != self.last_sheet {
            if self.last_sheet.is_none() {
                self.sheet_gen += 1;
            }
            self.last_sheet = sheet;
        }
        let gen_ = self.sheet_gen;
        // a sheet opens with a 24 px rise and a fade over 0.26 s (closing is instant; the scrims reach 24 px above, so the top never shows un-dimmed)
        let frame = sheet.map(|sheet| {
            use gpui::AnimationExt as _;
            div().absolute().inset_0().child(sheets::sheet_frame(self, sheet, cx)).with_animation(
                ("sheet-open", gen_ as usize),
                gpui::Animation::new(Duration::from_millis(260)).with_easing(super::widgets::motion::emphasized),
                |d, k| d.opacity(k).top(gpui::px(24. * (1. - k))).bottom(gpui::px(-24. * (1. - k))),
            )
        });
        let geo = self.language_prompt(cx).or_else(|| self.geo_overlay(cx)).or_else(|| self.geo_toast_view());
        root.when_some(frame, |d, frame| d.child(deferred(frame).priority(2)))
            .when_some(palette, |d, p| d.child(deferred(p).priority(3)))
            .when_some(geo, |d, q| d.child(deferred(q).priority(4)))
    }
}


/// Config text as Windows tools save it: UTF-8 (BOM stripped) or UTF-16 with a BOM.
fn decode(b: &[u8]) -> Option<String> {
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).ok();
    }
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16(&units).ok()
    };
    match b {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        _ => String::from_utf8(b.to_vec()).ok(),
    }
}

/// Marks that the server sheet's latency button asked for its method once.
pub(super) fn lat_chosen_path() -> std::path::PathBuf {
    // fixture runs keep the real app's data dir untouched
    #[cfg(feature = "fixtures")]
    if std::env::var_os("FOXY_FIXTURE").is_some() {
        return std::env::temp_dir().join("foxy-fixture-latency-chosen");
    }
    crate::infrastructure::paths::data_dir().join("latency-chosen")
}

#[cfg(test)]
mod tests {
    #[test]
    fn decodes_config_text() {
        assert_eq!(super::decode(b"\xEF\xBB\xBFclient").as_deref(), Some("client"));
        assert_eq!(super::decode(&[0xFF, 0xFE, b'o', 0, b'k', 0]).as_deref(), Some("ok"));
        assert_eq!(super::decode(&[0x30, 0x82, 0xFF]), None);
    }
}

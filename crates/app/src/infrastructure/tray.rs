//! The tray icon. Its menu is core's (`foxy_core::tray`), rebuilt by [`Tray::apply`] when what it shows changes;
//! server items carry their country's flag (Windows: the item icon; Linux: an emoji, as AppIndicator menus drop icons;
//! a check instead for the server the tray describes),
//! a status dot on the icon follows the session, and the tooltip names it (Windows: Linux trays show none).
//! Left click shows or hides the panel on Windows. Linux shows the icon through StatusNotifier (libayatana-appindicator),
//! which sends no click events: Show/Hide is in the menu. Events arrive on the Win32 message loop (Linux: a GTK loop on
//! a thread of its own, as appindicator needs) and are forwarded to the UI through a channel (no polling). Limitation:
//! on Linux a tray icon needs a desktop that shows StatusNotifier items (GNOME needs the AppIndicator extension);
//! without one, a second launch shows the panel.

#[cfg(windows)]
use std::collections::HashMap;

use anyhow::Result;
use foxy_core::tray::{TrayAction, TrayItem, TrayMenu, TrayState};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, IconMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu, Icon as MenuIcon},
};

pub enum TrayCommand {
    Toggle,
    Show,
    Action(TrayAction),
}

pub struct Tray {
    /// What was last applied: an equal menu is skipped.
    last: Option<TrayMenu>,
    #[cfg(windows)]
    shown: Shown,
    #[cfg(not(windows))]
    up: bool,
}

/// The icon and what it shows now (Linux: on the GTK thread).
struct Shown {
    icon: TrayIcon,
    menu: Option<TrayMenu>,
    #[cfg(windows)]
    flags: HashMap<String, Option<MenuIcon>>,
    /// The native menu last set (fixtures: FOXY_TRAY_POPUP shows it over the panel).
    #[cfg(all(feature = "fixtures", windows))]
    native: Option<Menu>,
}

#[cfg(not(windows))]
thread_local! {
    static SHOWN: std::cell::RefCell<Option<Shown>> = const { std::cell::RefCell::new(None) };
}

fn decode(png_bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf)?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        other => anyhow::bail!("unexpected logo colour type {other:?}"),
    };
    Ok((rgba, info.width, info.height))
}

/// The logo with the state's status dot (build.rs renders one per state).
fn state_icon(s: TrayState) -> Result<Icon> {
    let (rgba, w, h) = decode(match s {
        TrayState::Disconnected => include_bytes!(concat!(env!("OUT_DIR"), "/tray-disconnected.png")),
        TrayState::Connecting => include_bytes!(concat!(env!("OUT_DIR"), "/tray-connecting.png")),
        TrayState::Connected => include_bytes!(concat!(env!("OUT_DIR"), "/tray-connected.png")),
        TrayState::Error => include_bytes!(concat!(env!("OUT_DIR"), "/tray-error.png")),
    })?;
    Ok(Icon::from_rgba(rgba, w, h)?)
}

/// A menu icon's size: 16 px wide at 100 %, at the system DPI that menus are drawn at, 4:3.
#[cfg(windows)]
fn flag_size() -> (u32, u32) {
    let k = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() } as f32 / 96.;
    ((16. * k).round() as u32, (12. * k).round() as u32)
}

/// A country's flag from the app's flag set, or None (no such flag).
#[cfg(windows)]
fn flag_icon(code: &str) -> Option<MenuIcon> {
    let svg = crate::presentation::widgets::flag_svg(code)?;
    let tree = resvg::usvg::Tree::from_data(&svg, &resvg::usvg::Options::default()).ok()?;
    let (w, h) = flag_size();
    let mut pm = resvg::tiny_skia::Pixmap::new(w, h)?;
    let s = tree.size();
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(w as f32 / s.width(), h as f32 / s.height()), &mut pm.as_mut());
    let rgba = pm
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    MenuIcon::from_rgba(rgba, w, h).ok()
}

pub fn create() -> Result<(Tray, UnboundedReceiver<TrayCommand>)> {
    let (tx, rx) = unbounded();
    let s = tx.clone();
    super::instance::on_show(move || {
        let _ = s.unbounded_send(TrayCommand::Show);
    });
    on_events(tx);
    #[cfg(windows)]
    let tray = Tray { last: None, shown: Shown { icon: build()?, menu: None, #[cfg(windows)] flags: HashMap::new(), #[cfg(all(feature = "fixtures", windows))] native: None } };
    #[cfg(not(windows))]
    let tray = {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Err(e) = gtk::init() {
                let _ = done_tx.send(Err(anyhow::anyhow!("GTK: {e}")));
                return;
            }
            // the icon lives as long as this thread's loop
            match build() {
                Ok(icon) => {
                    SHOWN.with(|s| *s.borrow_mut() = Some(Shown { icon, menu: None, #[cfg(windows)] flags: HashMap::new(), #[cfg(all(feature = "fixtures", windows))] native: None }));
                    let _ = done_tx.send(Ok(()));
                    gtk::main();
                }
                Err(e) => {
                    let _ = done_tx.send(Err(e));
                }
            }
        });
        // no icon (no StatusNotifier host, or appindicator missing and its loader panicked): the channel still
        // carries a second launch's "show", the only way back to a hidden panel then
        let up = match done_rx.recv() {
            Ok(Ok(())) => true,
            Ok(Err(e)) => {
                eprintln!("tray: {e:#}");
                false
            }
            Err(_) => {
                eprintln!("tray: the icon thread ended (is libayatana-appindicator3 installed?)");
                false
            }
        };
        Tray { last: None, up }
    };
    Ok((tray, rx))
}

fn build() -> Result<TrayIcon> {
    // the first apply sets the real menu, icon and tooltip
    Ok(TrayIconBuilder::new()
        .with_icon(state_icon(TrayState::Disconnected)?)
        .with_tooltip("Foxy")
        .with_menu(Box::new(Menu::new()))
        .with_menu_on_left_click(false)
        .build()?)
}

/// Clicks: the icon's (Windows) and the menu's. Menu item ids carry their action, so a rebuilt menu needs no new
/// handler.
fn on_events(tx: UnboundedSender<TrayCommand>) {
    let t = tx.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            let _ = t.unbounded_send(TrayCommand::Toggle);
        }
    }));
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        match e.id.0.split_once(':').and_then(|(_, json)| serde_json::from_str::<TrayAction>(json).ok()) {
            Some(a) => {
                let _ = tx.unbounded_send(TrayCommand::Action(a));
            }
            None => eprintln!("tray: unknown menu item {:?}", e.id.0),
        }
    })));
}

impl Tray {
    /// Shows `m`; parts equal to what is shown are left alone (a latency change only sets the tooltip).
    pub fn apply(&mut self, m: &TrayMenu) {
        if self.last.as_ref() == Some(m) {
            return;
        }
        self.last = Some(m.clone());
        #[cfg(windows)]
        self.shown.apply(m);
        #[cfg(not(windows))]
        if self.up {
            let m = m.clone();
            gtk::glib::MainContext::default().invoke(move || {
                SHOWN.with(|s| {
                    if let Some(s) = s.borrow_mut().as_mut() {
                        s.apply(&m);
                    }
                })
            });
        }
    }
}

impl Tray {
    /// Rebuilds the menu at the next apply: a click toggles a check item's own mark, which the menu must not keep.
    pub fn reset(&mut self) {
        self.last = None;
        #[cfg(windows)]
        {
            self.shown.menu = None;
        }
        #[cfg(not(windows))]
        if self.up {
            gtk::glib::MainContext::default().invoke(|| SHOWN.with(|s| s.borrow_mut().as_mut().into_iter().for_each(|s| s.menu = None)));
        }
    }
}

/// Fixtures only (FOXY_TRAY_POPUP): a left click on the icon shows its menu at the cursor, so a test that can only
/// left-click the taskbar reaches every item.
#[cfg(all(feature = "fixtures", windows))]
impl Tray {
    /// The menu to pop up: shown by [`popup`] after the tray is released, as state changes during the menu's modal
    /// loop apply to the tray.
    pub fn native(&self) -> Option<Menu> {
        self.shown.native.clone()
    }
}

#[cfg(all(feature = "fixtures", windows))]
pub fn popup(menu: &Menu) -> bool {
    use tray_icon::menu::ContextMenu;
    use windows::{Win32::UI::WindowsAndMessaging::FindWindowW, core::w};
    let Ok(hwnd) = (unsafe { FindWindowW(None, w!("Foxy")) }) else { return false };
    unsafe { menu.show_context_menu_for_hwnd(hwnd.0 as isize, None) }
}

impl Shown {
    fn apply(&mut self, m: &TrayMenu) {
        let old = self.menu.take();
        if old.as_ref().is_none_or(|o| o.items != m.items) {
            eprintln!("tray: menu rebuilt");
            match self.build_menu(&m.items) {
                Ok(menu) => {
                    #[cfg(all(feature = "fixtures", windows))]
                    {
                        self.native = Some(menu.clone());
                    }
                    self.icon.set_menu(Some(Box::new(menu)))
                }
                Err(e) => eprintln!("tray: menu: {e:#}"),
            }
        }
        if old.as_ref().is_none_or(|o| o.state != m.state)
            && let Err(e) = state_icon(m.state).and_then(|i| Ok(self.icon.set_icon(Some(i))?))
        {
            eprintln!("tray: icon: {e:#}");
        }
        if old.as_ref().is_none_or(|o| o.tooltip != m.tooltip) {
            // Windows keeps 127 UTF-16 units of a tooltip, and reads `&` as a prefix there too
            let tip: Vec<u16> = escape(&m.tooltip).encode_utf16().take(127).collect();
            if let Err(e) = self.icon.set_tooltip(Some(String::from_utf16_lossy(&tip))) {
                eprintln!("tray: tooltip: {e:#}");
            }
        }
        self.menu = Some(m.clone());
    }

    fn build_menu(&mut self, items: &[TrayItem]) -> Result<Menu> {
        let menu = Menu::new();
        let mut n = 0;
        for it in self.items(items, &mut n)? {
            menu.append(it.as_ref())?;
        }
        Ok(menu)
    }

    fn items(&mut self, items: &[TrayItem], n: &mut usize) -> Result<Vec<Box<dyn IsMenuItem>>> {
        let mut out: Vec<Box<dyn IsMenuItem>> = Vec::new();
        for it in items {
            *n += 1;
            match it {
                TrayItem::Separator => out.push(Box::new(PredefinedMenuItem::separator())),
                TrayItem::Submenu { label, items } => {
                    let sub = Submenu::new(escape(label), true);
                    for c in self.items(items, n)? {
                        sub.append(c.as_ref())?;
                    }
                    out.push(Box::new(sub));
                }
                TrayItem::Entry(e) => {
                    // the number keeps ids unique (a server is in Recent and in its group); the action follows
                    let action = e.action.as_ref().and_then(|a| serde_json::to_string(a).ok()).unwrap_or_default();
                    let id = format!("{n}:{action}");
                    let enabled = e.enabled && e.action.is_some();
                    // Windows has no flag emoji: the flag is the item's icon. AppIndicator menus drop item icons
                    // (libdbusmenu exports only GtkImageMenuItem images): the flag is an emoji in the text.
                    #[cfg(windows)]
                    let (text, flag) = (escape(&e.label), e.flag.as_ref().and_then(|c| self.flags.entry(c.clone()).or_insert_with(|| flag_icon(c)).clone()));
                    #[cfg(not(windows))]
                    let (text, flag) = (escape(&e.text()), None::<MenuIcon>);
                    if e.checked {
                        out.push(Box::new(CheckMenuItem::with_id(id, text, enabled, true, None)));
                    } else if flag.is_some() {
                        out.push(Box::new(IconMenuItem::with_id(id, text, enabled, flag, None)));
                    } else {
                        out.push(Box::new(MenuItem::with_id(id, text, enabled, None)));
                    }
                }
            }
        }
        Ok(out)
    }
}

/// muda reads `&` as a mnemonic marker.
fn escape(s: &str) -> String {
    s.replace('&', "&&")
}

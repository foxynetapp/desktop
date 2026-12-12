//! The tray icon: left click shows/hides the panel; the menu has Show and Quit.
//! Events arrive on the Win32 message loop (Linux: a GTK loop on a thread of its own, as appindicator needs) and
//! are forwarded to the UI through a channel (no polling). Limitation: on Linux a tray icon needs a desktop that
//! shows StatusNotifier items (GNOME needs the AppIndicator extension); without one, a second launch shows the panel.

use anyhow::Result;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

pub enum TrayCommand {
    Toggle,
    Show,
    Quit,
}

pub struct Tray {
    #[cfg(windows)]
    _icon: TrayIcon,
}

fn icon() -> Result<Icon> {
    let decoder = png::Decoder::new(std::io::Cursor::new(&include_bytes!(concat!(env!("OUT_DIR"), "/tray.png"))[..]));
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf)?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        other => anyhow::bail!("unexpected logo colour type {other:?}"),
    };
    Ok(Icon::from_rgba(rgba, info.width, info.height)?)
}

pub fn create() -> Result<(Tray, UnboundedReceiver<TrayCommand>)> {
    let (tx, rx) = unbounded();
    let s = tx.clone();
    super::instance::on_show(move || {
        let _ = s.unbounded_send(TrayCommand::Show);
    });
    #[cfg(windows)]
    let tray = Tray { _icon: build(tx)? };
    #[cfg(not(windows))]
    let tray = {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Err(e) = gtk::init() {
                let _ = done_tx.send(Err(anyhow::anyhow!("GTK: {e}")));
                return;
            }
            // the icon lives as long as this thread's loop
            match build(tx) {
                Ok(_icon) => {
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
        match done_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("tray: {e:#}"),
            Err(_) => eprintln!("tray: the icon thread ended (is libayatana-appindicator3 installed?)"),
        }
        Tray {}
    };
    Ok((tray, rx))
}

fn build(tx: futures::channel::mpsc::UnboundedSender<TrayCommand>) -> Result<TrayIcon> {
    let show = MenuItem::new("Show Foxy", true, None);
    let quit = MenuItem::new("Quit Foxy", true, None);
    let (show_id, quit_id) = (show.id().clone(), quit.id().clone());
    let menu = Menu::with_items(&[&show, &quit])?;
    let icon = TrayIconBuilder::new()
        .with_icon(icon()?)
        .with_tooltip("Foxy")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    let t = tx.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            let _ = t.unbounded_send(TrayCommand::Toggle);
        }
    }));
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        let cmd = if e.id == show_id {
            TrayCommand::Show
        } else if e.id == quit_id {
            TrayCommand::Quit
        } else {
            return;
        };
        let _ = tx.unbounded_send(cmd);
    })));
    Ok(icon)
}

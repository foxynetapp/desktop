//! foxy: the Foxy VPN Client UI (unprivileged). Composition root: builds the adapters, opens the panel.

// No console window behind the UI in release builds; debug builds keep it for eprintln output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod application;
mod infrastructure;
mod presentation;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_ce_elements::editable_text::actions::{DEFAULT_INPUT_CONTEXT, default_bindings};

use application::ports::Ports;
use presentation::panel::{Panel, key_bindings};

/// Geist and Geist Mono (SIL OFL 1.1, assets/fonts/OFL.txt), embedded so the UI never depends on what's installed.
fn fonts() -> Vec<std::borrow::Cow<'static, [u8]>> {
    vec![
        include_bytes!("../assets/fonts/Geist-Regular.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Geist-Medium.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Geist-SemiBold.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Geist-Bold.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/GeistMono-Regular.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/GeistMono-Medium.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/GeistMono-SemiBold.ttf").as_slice().into(),
    ]
}

/// UI language and an optional theme override (only the ixtures build reads FOXY_LANG / FOXY_THEME).
fn locale_and_theme() -> (String, Option<presentation::theme::Mode>) {
    #[cfg(feature = "fixtures")]
    {
        use presentation::theme::Mode;
        let theme = std::env::var("FOXY_THEME").ok().map(|t| if t == "light" { Mode::Light } else { Mode::Dark });
        return (std::env::var("FOXY_LANG").unwrap_or_else(|_| infrastructure::os::ui_locale()), theme);
    }
    #[allow(unreachable_code)]
    (infrastructure::os::ui_locale(), None)
}

/// Fixtures-only FOXY_HEADLESS=1 (infrastructure/headless.rs): test runs never take focus or show on screen.
fn is_headless() -> bool {
    #[cfg(all(feature = "fixtures", windows))]
    return infrastructure::headless::enabled();
    #[allow(unreachable_code)]
    false
}

fn ports() -> Ports {
    #[cfg(feature = "fixtures")]
    if std::env::var_os("FOXY_FIXTURE").is_some() {
        return infrastructure::fixture::ports();
    }
    use std::sync::Arc;
    let tunnel = Arc::new(infrastructure::service_client::ServiceClient::new());
    infrastructure::ui_log::start(tunnel.clone());
    match infrastructure::core_client::CoreClient::open() {
        Ok(core) => {
            let net: Arc<dyn application::ports::NetLookup> = match infrastructure::net_lookup::Lookup::new() {
                Ok(l) => Arc::new(l),
                Err(_) => Arc::new(infrastructure::pending::NoCore),
            };
            Ports { catalog: core.clone(), tunnel: tunnel.clone(), prober: core.clone(), net, logs: Some(tunnel), speed: Some(core), scanner: Arc::new(infrastructure::scan::Devices) }
        }
        Err(e) => {
            eprintln!("foxy-core: {e:#}");
            let none = Arc::new(infrastructure::pending::NoCore);
            Ports { catalog: none.clone(), tunnel: tunnel.clone(), prober: none.clone(), net: none, logs: Some(tunnel), speed: None, scanner: Arc::new(infrastructure::scan::Devices) }
        }
    }
}

fn main() {
    infrastructure::panic_log::install();
    // portable: everything lives in `data` beside the exe (limitation: read-only media only logs this; no startup dialog)
    if infrastructure::paths::is_portable()
        && let Err(e) = std::fs::create_dir_all(infrastructure::paths::data_dir())
    {
        eprintln!("portable data folder: {e}");
    }
    // a usub:// (or other import) link the OS opened us with; checked before anything acts on it
    let link = std::env::args().skip(1).find(|a| foxy_core::import::deep_link(a).is_some());
    if !infrastructure::instance::first(std::env::args().any(|a| a == "--background"), link.as_deref()) {
        return;
    }
    #[cfg(windows)]
    if let Err(e) = infrastructure::os::register_usub_scheme() {
        eprintln!("usub:// scheme: {e:#}");
    }
    gpui_platform::application().with_accessibility_forced().run(move |cx: &mut App| {
        cx.set_reduce_motion(infrastructure::os::reduced_motion());
        cx.bind_keys(default_bindings().as_keybindings(Some(DEFAULT_INPUT_CONTEXT)));
        cx.bind_keys(key_bindings());
        // Tab leaves text fields (keyboard first); fields never take a literal tab. Escape closes the sheet
        // (the field's own Escape would only blur it).
        cx.bind_keys([
            gpui::KeyBinding::new("escape", presentation::panel::CloseSheet, Some(DEFAULT_INPUT_CONTEXT)),
            gpui::KeyBinding::new("tab", presentation::panel::FocusNext, Some(DEFAULT_INPUT_CONTEXT)),
            gpui::KeyBinding::new("shift-tab", presentation::panel::FocusPrev, Some(DEFAULT_INPUT_CONTEXT)),
        ]);
        if let Err(e) = cx.text_system().add_fonts(fonts()) {
            eprintln!("fonts: {e:#}");
        }
        let (locale, theme) = locale_and_theme();
        let strings = application::strings::Strings::load(&locale);
        let headless = is_headless();
        // Start on login runs `foxy --background`: straight to the tray (and auto-connect, if set).
        let background = std::env::args().any(|a| a == "--background");
        // started again by foxy-updater after an update (or a failed one)
        let update_result = std::env::args().skip_while(|a| a != "--update-result").nth(1);
        let bounds = Bounds::centered(None, size(px(400.), px(800.)), cx);
        let handle = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                show: !headless && !background,
                focus: !headless && !background,
                is_resizable: false,
                titlebar: Some(gpui::TitlebarOptions { title: Some("Foxy".into()), ..Default::default() }),
                // Wayland matches it to foxy.desktop for the dock and title-bar icon
                app_id: Some("foxy".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Panel::new(ports(), strings, theme, window, cx)),
        )
        .expect("open the panel window");
        // Closing the window hides it to the tray; Quit is in the tray menu.
        handle
            .update(cx, |p, window, cx| {
                if background {
                    p.set_visible(false, window, cx);
                }
                if let Some(l) = &link {
                    p.open_link(l, cx);
                }
                if let Some(r) = &update_result {
                    p.update_result(r, window, cx);
                }
                // the window is being updated in its close callback (handle.update fails there): the panel's entity
                let panel = cx.entity();
                window.on_window_should_close(cx, move |window, cx| {
                    window.set_visible(false);
                    panel.update(cx, |p, cx| p.set_visible(false, window, cx));
                    false
                })
            })
            .ok();
        // foxyctl's pipe (also headless, for tests)
        {
            let hello = foxy_ipc::ctl::Reply::Hello { version: foxy_ipc::ctl::VERSION, locale: locale.clone(), app_version: foxy_updater::VERSION.into() };
            match infrastructure::ctl_server::start(&infrastructure::ctl_server::own_name(), hello) {
                Ok(mut rx) => cx
                    .spawn(async move |cx| {
                        while let Some((req, reply)) = futures::StreamExt::next(&mut rx).await {
                            let _ = handle.update(cx, |p, _, cx| p.ctl(req, reply, cx));
                        }
                    })
                    .detach(),
                Err(e) => eprintln!("foxyctl pipe: {e:#}"),
            }
        }
        if headless {
            // headless + --background is foxyctl's tray start under test: the window stays hidden
            #[cfg(all(feature = "fixtures", windows))]
            if !background {
                infrastructure::headless::show_offscreen("Foxy", (400., 800.));
            }
            return; // no tray icon, no activation
        }
        match infrastructure::tray::create() {
            Ok((tray, mut rx)) => {
                use infrastructure::tray::TrayCommand;
                use foxy_core::tray::TrayAction;
                let tray = std::rc::Rc::new(std::cell::RefCell::new(tray));
                // the menu follows the panel's state: rebuilt when what it shows changes, never on a timer
                if let Ok(panel) = handle.entity(cx) {
                    let m = panel.read(cx).tray_menu();
                    tray.borrow_mut().apply(&m);
                    let t = tray.clone();
                    cx.observe(&panel, move |p, cx| {
                        let m = p.read(cx).tray_menu();
                        t.borrow_mut().apply(&m);
                    })
                    .detach();
                }
                cx.spawn(async move |cx| {
                    while let Some(cmd) = futures::StreamExt::next(&mut rx).await {
                        let action = match cmd {
                            #[cfg(all(feature = "fixtures", windows))]
                            TrayCommand::Toggle if std::env::var_os("FOXY_TRAY_POPUP").is_some() => {
                                let menu = tray.borrow().native();
                                if let Some(m) = menu {
                                    infrastructure::tray::popup(&m);
                                }
                                continue;
                            }
                            TrayCommand::Toggle => TrayAction::ToggleWindow,
                            TrayCommand::Show => {
                                handle.update(cx, |p, window, cx| show(p, true, window, cx)).ok();
                                continue;
                            }
                            TrayCommand::Action(a) => a,
                        };
                        // the open-panel items show it first
                        let opens = !matches!(
                            action,
                            TrayAction::Connect(_) | TrayAction::Disconnect | TrayAction::UpdateSubscription(_) | TrayAction::LogsFolder | TrayAction::Quit { .. }
                        );
                        handle
                            .update(cx, |p, window, cx| {
                                if action == TrayAction::ToggleWindow {
                                    // the panel's own state: closing the window with X hides it too
                                    let shown = p.is_visible();
                                    eprintln!("tray: {}", if shown { "hide" } else { "show" });
                                    show(p, !shown, window, cx);
                                    return;
                                }
                                if opens {
                                    show(p, true, window, cx);
                                }
                                p.tray_action(action, window, cx);
                            })
                            .ok();
                        // a click toggles a check item's own mark: put the menu back as the state says
                        if let Ok(panel) = handle.entity(cx) {
                            let m = cx.update(|cx| panel.read(cx).tray_menu());
                            let mut t = tray.borrow_mut();
                            t.reset();
                            t.apply(&m);
                        }
                    }
                })
                .detach();
            }
            Err(e) => eprintln!("tray: {e:#}"),
        }
        if !background {
            cx.activate(true);
        }
    });
}

/// Shows or hides the panel window (the tray's Show/Hide and left click, a second launch).
fn show(p: &mut Panel, show: bool, window: &mut gpui::Window, cx: &mut gpui::Context<Panel>) {
    window.set_visible(show);
    if show {
        window.activate();
    }
    p.set_visible(show, window, cx);
    // a second launch with a link: its preview (never an import)
    if show && let Some(l) = infrastructure::instance::take_link() {
        p.open_link(&l, cx);
    }
}

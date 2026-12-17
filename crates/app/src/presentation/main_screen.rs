//! The main screen: top bar, the sticky hero (status chip, globe,
//! power button or pin label), and the card sheet that scrolls over it (server card, stats, addresses, "Have a
//! problem?"). Sizes are CSS px.

use std::{sync::Arc, time::Duration};

use gpui::{
    AnimationExt as _, AnyElement, BoxShadow, Context, Div, FontFeatures, FontWeight, HighlightStyle, Role, Rgba, SharedString, StyledText,
    deferred, div, img, prelude::*, px, rgb, rgba,
};

use super::{
    panel::{Panel, Sheet, logo},
    theme::{self, CONNECTED, CONNECTED_BORDER, CONNECTED_ICON, Theme, with_alpha},
    widgets::{Icon, btn_glow, code_chip, control, country_mark, flag, ghost_button, glass, glass_bar, glass_strong, icon, icon_w, tip, motion::{self, mix}},
};
use crate::application::model::{Conn, Latency};

/// Scrolled this far, the "Have a problem?" section counts as open.
const PROBLEM_OPEN: f32 = 120.;

/// Hero geometry (scroller padding 64 + sticky top 64; chip 25; gap 12; globe area 340).
const HERO_TOP: f32 = 128.;
const GLOBE_AREA_H: f32 = 340.;
/// Where the card sheet starts in the scroll content (64 + section 387).
const SHEET_TOP: f32 = 451.;
/// Content scrolled past this shows the connection bar.
const BAR_AFTER: f32 = 300.;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Empty,
    Off,
    Connecting,
    On,
    Error,
}

/// Looks: the power button, the bar button and the status chip per state.
struct Look {
    bg: Rgba,
    bd: Rgba,
    fg: Rgba,
    label: &'static str,
    chip_bg: Rgba,
    chip_fg: Rgba,
    chip: &'static str,
}

fn green(a: f32) -> Rgba {
    with_alpha(rgb(CONNECTED_BORDER), a)
}

/// The connect controls' colour cross-fade: 0.25 s, CSS `ease`.
fn fade_anim() -> gpui::Animation {
    gpui::Animation::new(Duration::from_millis(250)).with_easing(motion::ease)
}

fn look(st: State, t: &Theme) -> Look {
    let plain = |label, chip| Look { bg: t.surface2, bd: t.border, fg: t.fg, label, chip_bg: t.raised, chip_fg: t.fg2, chip };
    match st {
        State::Empty => plain("ui-add-server", "ui-status-empty"),
        State::Off => plain("ui-connect", "ui-status-disconnected"),
        State::Connecting => Look {
            bg: t.brand_soft,
            bd: t.brand,
            fg: t.brand_fg,
            label: "ui-cancel",
            chip_bg: t.warn_soft,
            chip_fg: t.warn,
            chip: "ui-status-connecting",
        },
        State::On => Look {
            bg: rgb(CONNECTED),
            bd: rgb(CONNECTED_BORDER),
            fg: rgb(CONNECTED_ICON),
            label: "ui-disconnect",
            chip_bg: t.ok_soft,
            chip_fg: t.ok,
            chip: "ui-status-connected",
        },
        State::Error => Look { bd: t.err, fg: t.err, chip_bg: t.err_soft, chip_fg: t.err, ..plain("ui-retry", "ui-status-error") },
    }
}

pub(super) fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// "91.*.*.7": the first and last part of an address; the rest hidden (copy copies it all).
pub fn mask_ip(ip: &str) -> String {
    let sep = if ip.contains(':') { ':' } else { '.' };
    let parts: Vec<&str> = ip.split(sep).collect();
    if parts.len() < 3 {
        return ip.to_string();
    }
    let mid = std::iter::repeat_n("*", parts.len() - 2);
    std::iter::once(parts[0]).chain(mid).chain(std::iter::once(parts[parts.len() - 1])).collect::<Vec<_>>().join(&sep.to_string())
}

/// Bold coloured lead-in followed by plain text, as one wrapping paragraph.
fn lead(strong: &str, strong_color: Rgba, rest: &str) -> StyledText {
    let text = format!("{strong} {rest}");
    StyledText::new(text).with_highlights([(
        0..strong.len(),
        HighlightStyle { color: Some(Theme::hsla(strong_color)), font_weight: Some(FontWeight::BOLD), ..Default::default() },
    )])
}

fn mbps(bps: u64) -> String {
    format!("{:.1}", bps as f64 / 1e6)
}

fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 { format!("{:.1} GB", n / 1e9) } else if n >= 1e6 { format!("{:.0} MB", n / 1e6) } else { format!("{:.0} KB", n / 1e3) }
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

impl Panel {
    fn state(&self) -> State {
        if self.store.is_empty() {
            return State::Empty;
        }
        match self.store.conn {
            Conn::Disconnected => State::Off,
            Conn::Connecting => State::Connecting,
            Conn::Connected => State::On,
            Conn::Error { .. } => State::Error,
        }
    }

    /// (from, to, run) colours (bg, border, icon) of the connect controls: a new run starts whenever they change.
    /// A theme switch snaps (the run only restarts when the state does).
    fn look_fade(&self, st: State, l: &Look) -> ([gpui::Rgba; 3], [gpui::Rgba; 3], usize) {
        let now = [l.bg, l.bd, l.fg];
        let (last, from, run) = self.look_anim.get();
        match last {
            Some((s, c)) if s == st as u8 && c == now => (from, now, run as usize),
            Some((s, _)) if s == st as u8 => {
                self.look_anim.set((Some((s, now)), now, run));
                (now, now, run as usize)
            }
            _ => {
                let from = last.map_or(now, |(_, c)| c);
                self.look_anim.set((Some((st as u8, now)), from, run + 1));
                (from, now, run as usize + 1)
            }
        }
    }

    fn tr(&self, id: &str) -> SharedString {
        self.s.t(id).into()
    }

    pub(super) fn main_screen(&mut self, root: Div, cx: &mut Context<Self>) -> Div {
        let st = self.state();
        let scrolled = self.scrolled();
        let inert = self.theme.inert;
        root.child(div().id("hero-wrap").when(inert, |d| d.aria_hidden()).child(self.hero(st, cx)))
            .child(
                div()
                    .id("scroll")
                    .when(inert, |d| d.aria_hidden())
                    .absolute()
                    .inset_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    // the wheel takes over from a glide (never locked)
                    .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                        this.glide = None;
                        cx.notify();
                    }))
                    .child(div().h(px(SHEET_TOP)))
                    .child(self.card_sheet(st, cx)),
            )
            .when(scrolled > BAR_AFTER && st != State::Empty, |d| d.child(deferred(self.connection_bar(st, cx)).priority(1)))
            .child(deferred(self.top_bar(scrolled > 10., cx)).priority(1))
    }

    // ---------- top bar ----------

    fn top_bar(&self, solid: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let bar = if solid { glass_bar(t) } else { div().rounded(px(18.)) };
        // Tab starts at the top bar (the bar paints last, above the content).
        let add = control("add", Role::Button, self.tr("ui-add-label"), t)
            .h(px(if solid { 42. } else { 44. }))
            .pl(px(12.))
            .pr(px(16.))
            .gap(px(6.))
            .rounded_full()
            .flex()
            .items_center()
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(icon(Icon::Plus, 18., t.fg))
            .child(self.tr("ui-add"))
            .on_click(cx.listener(|this, _, _, cx| this.open_sheet(Sheet::Add, cx)));
        let settings = control("settings", Role::Button, self.tr("ui-settings"), t)
            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx)))
            .size(px(42.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(Icon::Cog, 20., t.fg));
        // Keep on top: a toggle button; on = upright filled pin, flat raised fill, fg border.
        let on_top = self.on_top;
        let pin = control("keep-on-top", Role::Button, self.tr("ui-set-keep-on-top"), t)
            .aria_toggled(if on_top { gpui::Toggled::True } else { gpui::Toggled::False })
            .tooltip(tip(self.s.t("ui-set-keep-on-top"), t))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_on_top(cx)))
            .size(px(42.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .child(if on_top { icon(Icon::PinOn, 20., t.fg).into_any_element() } else { icon_w(Icon::Pin, 20., 1.75, t.fg2).into_any_element() });
        let settings = settings.tooltip(tip(self.s.t("ui-settings"), t));
        // Buttons are glass on the transparent bar and flat on the glass one (never nest glass).
        let (add, pin, settings) = if t.inert { (add, pin, settings) } else { (add.tab_index(0), pin.tab_index(0), settings.tab_index(0)) };
        let (add, pin, settings) = if solid { (add, pin, settings) } else { (glassy(add, t), glassy(pin, t), glassy(settings, t)) };
        let pin = if on_top {
            pin.bg(t.raised).border_1().border_color(t.fg).shadow(vec![BoxShadow::new(px(0.), px(0.), t.fg).spread_radius(px(0.5)).inset()])
        } else {
            pin
        };
        bar.absolute()
            .top(px(8.))
            .left(px(10.))
            .right(px(10.))
            .h(px(52.))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(if solid { 14. } else { 6. }))
            .pr(px(5.))
            .child(img(logo()).size(px(26.)).flex_none())
            .child(div().flex_1().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Foxy"))
            .child(add)
            .child(pin)
            .child(settings)
    }

    fn connection_bar(&self, st: State, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let l = look(st, t);
        let (from, to, run) = self.look_fade(st, &l);
        let s = self.store.shown().cloned();
        glass_bar(t)
            .absolute()
            .top(px(66.))
            .left(px(10.))
            .right(px(10.))
            .h(px(52.))
            .pl(px(12.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().flex_none().size(px(9.)).rounded_full().bg(l.chip_fg).shadow(vec![BoxShadow::new(px(0.), px(0.), l.chip_fg).blur_radius(px(10.))]))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).truncate().child(s.as_ref().map(|s| s.name.clone()).unwrap_or_default()))
                    .child(div().text_size(px(11.)).text_color(t.muted).child(format!("{} · {}", self.s.t(l.chip), s.as_ref().map(|s| s.protocol.clone()).unwrap_or_default()))),
            )
            .child(
                control("bar-toggle", Role::Button, self.tr(l.label), t)
                    .flex_none()
                    .h(px(38.))
                    .px(px(14.))
                    .rounded_full()
                    .border_1()
                    .border_color(to[1])
                    .bg(to[0])
                    .text_color(to[2])
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .when(st == State::On, |d| d.shadow(vec![BoxShadow::new(px(0.), px(0.), green(0.45)).blur_radius(px(16.))]))
                    .child(icon_w(Icon::Power, 14., 2.4, to[2]).with_animation(("bar-icon", run), fade_anim(), move |s, k| s.text_color(mix(from[2], to[2], k))))
                    .child(self.tr(l.label))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                    .with_animation(("bar-fade", run), fade_anim(), move |d, k| d.bg(mix(from[0], to[0], k)).border_color(mix(from[1], to[1], k)).text_color(mix(from[2], to[2], k))),
            )
    }

    // ---------- hero ----------

    fn hero(&self, st: State, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let l = look(st, t);
        let fade = self.look_fade(st, &l);
        // a real change of state (not the first paint, e.g. launching into a live session); none under reduced motion
        let moved = fade.0 != fade.1 && !cx.reduce_motion();
        let on = look(State::On, t);
        let from_on = fade.0 == [on.bg, on.bd, on.fg];
        let chip = div()
            .id("status")
            .role(Role::Status)
            .aria_label(self.tr(l.chip))
            .h(px(25.))
            .px(px(11.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded_full()
            .bg(l.chip_bg)
            .text_color(l.chip_fg)
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().size(px(8.)).rounded_full().bg(l.chip_fg))
            .child(self.tr(l.chip));
        let centre: AnyElement = match st {
            State::Empty => control("hero-add", Role::Button, self.tr("ui-add-server"), t)
                .size(px(120.))
                .rounded_full()
                .border(px(1.5))
                .border_color(t.muted)
                .bg(t.surface2)
                .shadow(btn_glow(t))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(icon(Icon::Plus, 34., t.fg))
                .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(self.tr("ui-add-server")))
                .on_click(cx.listener(|this, _, _, cx| this.open_sheet(Sheet::Add, cx)))
                .into_any_element(),
            State::On => self.pin_label(cx).into_any_element(),
            _ => {
                // colours cross-fade over 0.25 s; while connecting a 10 px halo breathes (1.6 s)
                let (from, to, run) = fade;
                let button = control("power", Role::Button, self.tr(l.label), t)
                    .size(px(140.))
                    .rounded_full()
                    .border_2()
                    .border_color(to[1])
                    .bg(to[0])
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon_w(Icon::Power, 46., 2., to[2]).with_animation(("power-icon", run), fade_anim(), move |s, k| s.text_color(mix(from[2], to[2], k))))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                    .with_animation(("power-fade", run), fade_anim(), move |d, k| d.bg(mix(from[0], to[0], k)).border_color(mix(from[1], to[1], k)));
                let halo = (st == State::Connecting).then(|| {
                    div().absolute().left(px(-10.)).top(px(-10.)).size(px(160.)).rounded_full().border(px(10.)).border_color(with_alpha(t.brand, 0.12)).with_animation(
                        "halo",
                        gpui::Animation::new(Duration::from_millis(1600)).repeat(),
                        |d, k| d.opacity(1. - 0.65 * (k * std::f32::consts::PI).sin()),
                    )
                });
                let el = div().relative().size(px(140.)).children(halo).child(button);
                // back from connected: the button fades in as the pin label goes
                if moved && from_on {
                    el.with_animation(("power-in", run), gpui::Animation::new(Duration::from_millis(300)).with_easing(motion::ease_out), |d, k| d.opacity(k)).into_any_element()
                } else {
                    el.into_any_element()
                }
            }
        };
        div()
            .absolute()
            .top(px(HERO_TOP + 10.))
            .left_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.))
            .child(chip)
            .child(
                div()
                    .relative()
                    .w(px(360.))
                    .h(px(GLOBE_AREA_H))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().absolute().left(px(-10.)).top(px(-20.)).size(px(super::globe::BOX)).child(self.globe.clone()))
                    // connect: one green ring goes out from the centre (900 ms, once)
                    .when(moved && st == State::On, |d| {
                        let run = fade.2;
                        d.child(div().id(("connect-ring-box", run)).absolute().inset_0().aria_hidden().child(
                            div().absolute().rounded_full().border_2().border_color(green(0.9)).with_animation(
                                ("connect-ring", run),
                                gpui::Animation::new(Duration::from_millis(900)).with_easing(motion::ease_out),
                                |d, k| {
                                    let size = 140. + 220. * k;
                                    d.size(px(size)).left(px(180. - size / 2.)).top(px(GLOBE_AREA_H / 2. - size / 2.)).opacity(1. - k)
                                },
                            ),
                        ))
                    })
                    .child(centre),
            )
    }

    /// Connected: the city label above the pin, with the disconnect button.
    fn pin_label(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let s = self.store.shown().cloned();
        let name = s.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let cc = s.as_ref().map(|s| s.country.clone()).unwrap_or_default();
        let city = s.as_ref().and_then(|s| s.city.clone()).unwrap_or_else(|| name.clone());
        let mark = flag(&cc, 20., 15., rgba(0x7f8ca04d))
            .map(|f| f.id("pin-flag").role(Role::Image).aria_label(self.s.country(&cc)).into_any_element())
            .unwrap_or_else(|| code_chip(&cc, t).text_size(px(10.)).px(px(4.)).py(px(2.)).rounded(px(4.)).into_any_element());
        let label = glass_strong(t)
            .bg(with_alpha(t.bg, 0.88))
            .rounded(px(18.))
            .border_color(green(0.5))
            .shadow(vec![
                BoxShadow::new(px(0.), px(1.), rgba(0xffffff38)).inset(),
                BoxShadow::new(px(0.), px(0.), green(0.2)).spread_radius(px(1.)),
                BoxShadow::new(px(0.), px(0.), green(0.30)).blur_radius(px(30.)),
                BoxShadow::new(px(0.), px(10.), rgba(0x0000004d)).blur_radius(px(30.)),
            ])
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(8.))
            .pl(px(12.))
            .pr(px(8.))
            .child(mark)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().child(city))
                    .child(div().text_size(px(11.)).text_color(t.muted).whitespace_nowrap().child(format!("{} · {name}", self.s.country(&cc)))),
            )
            .child(
                control("disconnect", Role::Button, self.s.t_with("ui-disconnect-from", &[("name", &name)]), t)
                    .ml(px(4.))
                    .size(px(40.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(CONNECTED_BORDER))
                    .bg(rgb(CONNECTED))
                    .shadow(vec![BoxShadow::new(px(0.), px(0.), green(0.45)).blur_radius(px(18.))])
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon_w(Icon::Power, 18., 2.4, rgb(CONNECTED_ICON)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            );
        // Bottom edge 14 px above the globe centre, with a 12 px stem down to the pin.
        div()
            .absolute()
            .top(px(GLOBE_AREA_H / 2. - 14. - 70.))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .child(label)
            .child(div().w(px(2.)).h(px(12.)).bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(green(0.8), 0.),
                gpui::linear_color_stop(green(0.), 1.),
            )))
            // the label pops in (fade + 8 px rise, 0.5 s ease after 0.35 s)
            .with_animation("pin-pop", gpui::Animation::new(Duration::from_millis(850)), |d, k| {
                let k = motion::ease(((k * 0.85 - 0.35) / 0.5).clamp(0., 1.));
                d.opacity(k).mt(px(8. * (1. - k)))
            })
    }

    // ---------- card sheet ----------

    fn card_sheet(&self, st: State, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let sheet = div().relative().rounded_t(px(26.)).bg(t.card_sheet);
        let sheet = if t.reduced_transparency { sheet } else { sheet.backdrop_blur(px(18.)) };
        let mut top = div().pt(px(12.)).px(px(20.)).pb(px(14.)).flex().flex_col().items_center().gap(px(12.));
        // a provider's critical announcement: a banner, never a modal
        top = top.children(self.critical_banners(cx));

        top = if st == State::Empty { top.child(self.first_server_card(cx)) } else { top.child(self.server_card(st, cx)) };
        top = top.child(
            div().w_full().min_h(px(176.)).mt(px(4.)).flex_none().child(if st == State::Error {
                self.error_box(cx).into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .when(st != State::Empty, |d| d.child(self.stats(st, cx)))
                    .when(st == State::On && !self.store.ports.lan.is_empty(), |d| d.child(self.lan_proxy(cx)))
                    .child(self.addresses(st, cx))
                    .into_any_element()
            }),
        );
        // once the section is open the hint fades out, keeping its place (nothing moves); back at the top it returns
        let open = self.scrolled() > PROBLEM_OPEN;
        let still = cx.reduce_motion();
        top = top.child(
            control("problem-link", Role::Link, self.tr("ui-problem-link"), t)
                .when(open, |d| d.aria_hidden())
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.muted)
                .cursor_pointer()
                .child(self.tr("ui-problem-link"))
                .child(icon(Icon::ChevronDown, 16., t.muted))
                .when(!open, |d| d.on_click(cx.listener(|this, _, _, cx| this.glide_to(SHEET_TOP + 300., cx))))
                .with_animation(("problem-hint", usize::from(open)), gpui::Animation::new(Duration::from_millis(if still { 1 } else { 250 })), move |d, k| {
                    d.opacity(if open { 1. - k } else { k })
                }),
        );
        sheet.child(top).child(self.problem_section(st, cx))
    }

    fn server_card(&self, st: State, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let s = self.store.shown().cloned();
        let name = s.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let group = s.as_ref().and_then(|s| self.store.groups.iter().find(|g| g.id == s.group_id)).map(|g| g.name.clone()).unwrap_or_default();
        let proto = s.as_ref().map(|s| if s.detail.is_empty() { s.protocol.clone() } else { format!("{} · {}", s.protocol, s.detail) }).unwrap_or_default();
        let cc = s.as_ref().map(|s| s.country.clone()).unwrap_or_default();
        glass(t)
            .w_full()
            .flex()
            .items_center()
            .gap(px(2.))
            .pr(px(6.))
            .when(st == State::On, |d| {
                d.border_color(green(0.55)).shadow(vec![
                    BoxShadow::new(px(0.), px(1.), rgba(0xffffff38)).inset(),
                    BoxShadow::new(px(0.), px(0.), green(0.25)).spread_radius(px(1.)),
                    BoxShadow::new(px(0.), px(0.), green(0.28)).blur_radius(px(28.)),
                ])
            })
            .child(
                control("server", Role::Button, self.s.t_with("ui-change-server", &[("name", &name)]), t)
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(12.))
                    .pl(px(14.))
                    .pr(px(8.))
                    .rounded(px(12.))
                    .child(country_mark("server-cc", &cc, 32., t, |c| c.w(px(32.)).py(px(4.))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child(name.clone()))
                            .child(div().text_size(px(12.)).text_color(t.muted).truncate().child(format!("{proto} · {group}"))),
                    )
                    .child(icon(Icon::ChevronDown, 16., t.muted))
                    .on_click(cx.listener(|this, _, _, cx| this.open_sheet(Sheet::Servers, cx))),
            )
            .child(
                ghost_button("share", self.s.t_with("ui-share-server", &[("name", &name)]), t)
                    .size(px(36.))
                    .rounded(px(8.))
                    .child(icon(Icon::Share, 17., t.muted))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(s) = this.store.shown().cloned() {
                            this.open_share(super::share::ShareTarget::Server(s), false, window, cx);
                        }
                    })),
            )
    }

    fn first_server_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let rows = [
            ("add-paste", Icon::Paste, "ui-add-paste", "ui-add-paste-hint"),
            ("add-qr", Icon::Qr, "ui-add-qr", "ui-add-qr-hint"),
            ("add-file", Icon::File, "ui-add-file", "ui-add-file-hint"),
            ("add-manual", Icon::Pencil, "ui-add-manual", "ui-add-manual-hint"),
        ];
        glass(t)
            .w_full()
            .pt(px(16.))
            .px(px(10.))
            .pb(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px(px(8.))
                    .pb(px(4.))
                    .child(div().id("first-title").role(Role::Heading).aria_label(self.tr("ui-empty-title")).text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(self.tr("ui-empty-title")))
                    .child(div().text_size(px(12.)).line_height(px(18.)).text_color(t.muted).child(self.tr("ui-empty-body"))),
            )
            .children(rows.into_iter().map(|(id, i, title, hint)| {
                control(id, Role::Button, self.tr(title), t)
                    .w_full()
                    .min_h(px(54.))
                    .px(px(8.))
                    .rounded(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .hover_style({
                        let h = t.flat;
                        move |s| s.bg(h)
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(36.))
                            .rounded(px(10.))
                            .bg(t.field)
                            .border_1()
                            .border_color(rgba(0x7f8ca02e))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(i, 18., t.fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(self.tr(title)))
                            .child(div().text_size(px(11.)).text_color(t.muted).truncate().child(self.tr(hint))),
                    )
                    .child(div().when(self.s.rtl(), |d| d.flex_none()).child(icon(if self.s.rtl() { Icon::ChevronLeft } else { Icon::ChevronRight }, 16., t.muted)))
                    .on_click(cx.listener(|this, _, _, cx| this.open_sheet(Sheet::Add, cx)))
            }))
    }

    fn stats(&self, st: State, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let on = st == State::On;
        let s = &self.store;
        // the shown server's last result in any state; tested only on request (the refresh button)
        let sel = s.shown().map(|x| x.id.clone());
        let testing = sel.as_ref().is_some_and(|id| self.lat_testing.contains(id) || self.lat_queued.contains(id));
        let ping = sel.as_ref().and_then(|id| match s.latency.get(id) {
            Some(Latency::Ms { ms, .. }) => Some(*ms),
            _ => None,
        });
        let dash = "—".to_string();
        let tiles = [
            ("ui-stat-up", if on { mbps(s.stats.up_bps) } else { dash.clone() }, "ui-unit-mbps"),
            ("ui-stat-ping", ping.map_or(dash.clone(), |p| p.to_string()), "ui-unit-ms"),
            ("ui-stat-down", if on { mbps(s.stats.down_bps) } else { dash }, "ui-unit-mbps"),
        ];
        div().flex().gap(px(8.)).children(tiles.into_iter().map(|(label, value, unit)| {
            let value = self.s.num(&value);
            let is_ping = label == "ui-stat-ping";
            let unit = if is_ping && testing { "ui-lat-testing" } else { unit };
            let name = if value == "—" { format!("{} —", self.s.t(label)) } else { format!("{} {value} {}", self.s.t(label), self.s.t(unit)) };
            let refresh = sel.clone().filter(|_| is_ping).map(|id| {
                ghost_button("ping-refresh", self.s.t("ui-test-latency"), t)
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .size(px(28.))
                    .rounded(px(8.))
                    .when(testing, |d| d.aria_disabled(true).opacity(0.4).cursor_default())
                    .child(icon(Icon::Refresh, 13., t.muted))
                    .when(!testing, |d| d.on_click(cx.listener(move |this, _, _, cx| this.test_latency(vec![id.clone()], cx))))
            });
            glass(t)
                .id(label)
                .role(Role::Group)
                .aria_label(name)
                .relative()
                .children(refresh)
                .flex_1()
                .min_w_0()
                .py(px(10.))
                .px(px(8.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .child(div().text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).letter_spacing(px(0.6)).text_color(t.muted).child(self.tr(label)))
                .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).child(value))
                .child(div().text_size(px(10.)).text_color(t.muted).child(self.tr(unit)))
        }))
    }

    fn addresses(&self, st: State, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let net = &self.store.net;
        let ip_cc = if st == State::On { self.store.shown().map(|s| s.country.clone()) } else { net.ip_country.clone() };
        let dns_cc = if net.dns_lan { Some("LAN".to_string()) } else if st == State::On { ip_cc.clone() } else { None };
        let row = |key: &'static str, label: &'static str, value: Option<String>, cc: Option<String>, sep: bool, cx: &mut Context<Self>| {
            let full = value.clone().unwrap_or_default();
            let shown = match (&value, key) {
                (Some(v), "ip") => mask_ip(v),
                (Some(v), _) => v.clone(),
                (None, _) => "—".into(),
            };
            let spoken = shown.clone();
            let mark = cc.map(|cc| match flag(&cc, 20., 15., t.line) {
                Some(f) => f.id(gpui::ElementId::Name(format!("flag-{key}").into())).role(Role::Image).aria_label(self.s.country(&cc)).into_any_element(),
                None => code_chip(&cc, t).min_w(px(20.)).text_size(px(10.)).px(px(3.)).py(px(1.)).rounded(px(3.)).into_any_element(),
            });
            let copied = self.copied == Some(key);
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_h(px(42.))
                .pl(px(14.))
                .pr(px(6.))
                .when(sep, |d| d.border_t_1().border_color(rgba(0x7f8ca02e)))
                .child(div().flex_1().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).letter_spacing(px(0.6)).text_color(t.muted).child(label))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .id(gpui::ElementId::Name(format!("{key}-value").into()))
                                .role(Role::Group)
                                .aria_label(format!("{label} {spoken}"))
                                .min_w(px(108.))
                                // Addresses read left to right in RTL too.
                                .ltr()
                                .when(self.s.rtl(), |d| d.text_left())
                                .when(!self.s.rtl(), |d| d.text_right())
                                .font_family(theme::MONO)
                                .text_size(px(13.))
                                .font_features(tabular())
                                .child(shown),
                        )
                        .children(mark)
                        // no IP (the lookup failed or is running): look again
                        .when(key == "ip" && value.is_none(), |d| {
                            d.child(
                                ghost_button("ip-refresh", self.s.t("ui-info-public-ip"), t)
                                    .size(px(32.))
                                    .rounded(px(8.))
                                    .when(self.checking_ip, |d| d.opacity(0.4).aria_disabled(true))
                                    .child(icon(Icon::Refresh, 15., t.fg2))
                                    .when(!self.checking_ip, |d| d.on_click(cx.listener(|this, _, _, cx| this.refresh_net(cx)))),
                            )
                        })
                        .child(
                            ghost_button(gpui::ElementId::Name(format!("copy-{key}").into()), self.s.t_with("ui-copy-address", &[("what", label)]), t)
                                .size(px(32.))
                                .rounded(px(8.))
                                .when(value.is_none(), |d| d.opacity(0.4).aria_disabled(true))
                                .child(icon(Icon::Copy, 15., if copied { t.ok } else { t.muted }))
                                .when(value.is_some(), |d| d.on_click(cx.listener(move |this, _, _, cx| this.copy(key, full.clone(), cx)))),
                        ),
                )
        };
        let ip = row("ip", "IP", net.ip.clone(), ip_cc, false, cx);
        let dns = row("dns", "DNS", net.dns.clone(), dns_cc, true, cx);
        glass(t).py(px(2.)).flex().flex_col().child(ip).child(dns)
    }

    /// How other devices on this network use the proxy (Allow LAN connections): address:port, each port SOCKS5 and
    /// HTTP.
    fn lan_proxy(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let head = div()
            .flex()
            .items_center()
            .pt(px(10.))
            .px(px(14.))
            .child(div().flex_1().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).letter_spacing(px(0.6)).text_color(t.muted).child(self.s.t("ui-lan-proxy")))
            .child(div().text_size(px(11.)).text_color(t.muted).child(self.s.t("ui-lan-protocols")));
        let rows = self.store.ports.lan.iter().take(2).enumerate().map(|(i, port)| {
            let key: &'static str = ["lan0", "lan1"][i];
            let addr = self.lan_ip.map(|ip| format!("{ip}:{port}"));
            let shown = addr.clone().unwrap_or_else(|| self.s.t_with("ui-lan-no-network", &[("port", &port.to_string())]));
            let copied = self.copied == Some(key);
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_h(px(42.))
                .pl(px(14.))
                .pr(px(6.))
                .child(
                    div()
                        .id(key)
                        .role(Role::Group)
                        .aria_label(format!("{} {shown}", self.s.t("ui-lan-proxy")))
                        .flex_1()
                        .ltr()
                        .when(addr.is_some(), |d| d.font_family(theme::MONO).font_features(tabular()))
                        .text_size(px(13.))
                        .text_color(if addr.is_some() { t.fg } else { t.muted })
                        .child(shown),
                )
                .child(
                    ghost_button(gpui::ElementId::Name(format!("copy-{key}").into()), self.s.t_with("ui-copy-address", &[("what", &self.s.t("ui-lan-proxy"))]), t)
                        .size(px(32.))
                        .rounded(px(8.))
                        .when(addr.is_none(), |d| d.opacity(0.4).aria_disabled(true))
                        .child(icon(Icon::Copy, 15., if copied { t.ok } else { t.muted }))
                        .when_some(addr, |d, a| d.on_click(cx.listener(move |this, _, _, cx| this.copy(key, a.clone(), cx)))),
                )
        });
        glass(t).py(px(2.)).flex().flex_col().child(head).children(rows)
    }

    fn error_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let (heading, reason) = match &self.store.conn {
            Conn::Error { heading, reason } => (*heading, reason.clone()),
            _ => ("ui-error-server", String::new()),
        };
        div()
            .id("error")
            .role(Role::Alert)
            .w_full()
            .p(px(12.))
            .rounded(px(10.))
            .bg(t.err_soft)
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(13.)).line_height(px(19.)).text_color(t.fg2).child(lead(&self.s.t(heading), t.err, &reason)))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        // neutral solid: brand orange is not for buttons
                        control("retry", Role::Button, self.tr("ui-retry"), t)
                            .min_h(px(34.))
                            .px(px(12.))
                            .rounded(px(8.))
                            .bg(t.fg)
                            .text_color(t.bg)
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .child(self.tr("ui-retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    )
                    // the kill switch keeps traffic blocked after a failure: this lifts it
                    .when(self.store.blocking, |d| {
                        d.child(
                            control("err-disconnect", Role::Button, self.tr("ui-disconnect"), t)
                                .min_h(px(34.))
                                .px(px(12.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .flex()
                                .items_center()
                                .child(self.tr("ui-disconnect"))
                                .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                        )
                    })
                    .child(
                        control("details", Role::Link, self.tr("ui-details-logs"), t)
                            .min_h(px(34.))
                            .px(px(12.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.border)
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .flex()
                            .items_center()
                            .child(self.tr("ui-details-logs"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.scroll.set_offset(gpui::point(px(0.), px(-(SHEET_TOP + 300.))));
                                cx.notify();
                            })),
                    ),
            )
    }

    // ---------- Have a problem? ----------

    /// Scrolls the main screen to `y` over 500 ms (at once with reduced motion).
    fn glide_to(&mut self, y: f32, cx: &mut Context<Self>) {
        let from = -f32::from(self.scroll.offset().y);
        if cx.reduce_motion() {
            self.scroll.set_offset(gpui::point(px(0.), px(-y)));
            cx.notify();
            return;
        }
        let start = std::time::Instant::now();
        self.glide = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let k = (start.elapsed().as_secs_f32() / 0.5).min(1.);
                let at = from + (y - from) * motion::emphasized(k);
                if this.update(cx, |this, cx| { this.scroll.set_offset(gpui::point(px(0.), px(-at))); cx.notify(); }).is_err() || k >= 1. {
                    break;
                }
            }
        }));
    }

    fn problem_section(&self, st: State, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let s = &self.store;
        let on = st == State::On;
        let (title, body, fg, bd) = match st {
            State::Empty => ("ui-diag-empty-title", self.s.t("ui-diag-empty"), t.muted, None),
            State::Off => ("ui-diag-off-title", self.s.t("ui-diag-off"), t.muted, None),
            State::Connecting => ("ui-diag-connecting-title", String::new(), t.muted, None),
            State::On => ("ui-diag-on-title", self.s.t("ui-diag-on"), t.ok, Some(green(0.40))),
            State::Error => (
                "ui-diag-error-title",
                match &s.conn {
                    Conn::Error { reason, .. } => reason.clone(),
                    _ => String::new(),
                },
                t.err,
                Some(with_alpha(t.err, 0.45)),
            ),
        };
        let notes: Vec<String> = if matches!(st, State::On | State::Connecting) { s.notices.iter().map(|id| self.s.t(id)).collect() } else { Vec::new() };
        let diag = glass(t)
            .id("diagnosis")
            .role(Role::Status)
            .aria_label(format!("{} {body} {}", self.s.t(title), notes.join(" ")))
            .flex()
            .gap(px(10.))
            .py(px(12.))
            .px(px(14.))
            .when_some(bd, |d, c| d.border_color(c))
            .child(div().flex_none().mt(px(6.)).size(px(8.)).rounded_full().bg(fg))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(13.)).line_height(px(19.5)).text_color(t.fg2).child(lead(&self.s.t(title), fg, &body)))
                    .children(notes.iter().map(|n| div().text_size(px(12.)).line_height(px(17.)).text_color(t.muted).child(n.clone()))),
            );

        let speed = self.speed_card(on, cx);

        let sel = s.shown();
        let dash = || "—".to_string();
        let ping = sel.and_then(|x| match s.latency.get(&x.id) {
            Some(Latency::Ms { ms, .. }) => Some(*ms),
            _ => None,
        });
        let info: Vec<(&str, String)> = vec![
            ("ui-info-server", sel.filter(|_| st != State::Empty).map_or_else(dash, |x| format!("{} · {}", x.name, x.country.to_uppercase()))),
            (
                "ui-info-protocol",
                sel.filter(|_| st != State::Empty)
                    .map_or_else(dash, |x| if x.detail.is_empty() { x.protocol.clone() } else { format!("{} · {}", x.protocol, x.detail) }),
            ),
            ("ui-info-engine", s.engine.clone().filter(|_| on).unwrap_or_else(dash)),
            ("ui-info-public-ip", s.net.ip.as_deref().filter(|_| on).map_or_else(dash, mask_ip)),
            ("ui-info-interface", s.tunnel_if.clone().filter(|_| on).unwrap_or_else(dash)),
            ("ui-info-mtu", dash()),
            ("ui-info-dns", s.net.dns.clone().filter(|_| on).unwrap_or_else(dash)),
            (
                "ui-info-traffic-mode",
                s.traffic_mode.filter(|_| on).map_or_else(dash, |m| {
                    use foxy_core::module::TrafficMode;
                    self.s.t(match m {
                        TrafficMode::Tun => "ui-traffic-tun",
                        TrafficMode::SystemProxy => "traffic-proxy",
                        TrafficMode::LocalProxy => "traffic-local-proxy",
                    })
                }),
            ),
            ("ui-info-routing", dash()),
            ("ui-info-latency", ping.filter(|_| on).map_or_else(dash, |p| self.s.num(&format!("{p} {}", self.s.t("ui-unit-ms"))))),
            (
                "ui-info-session",
                s.session_ms
                    .filter(|_| on)
                    .map_or_else(dash, |ms| format!("{} · ↓{} ↑{}", clock(ms), bytes(s.session_bytes.1), bytes(s.session_bytes.0))),
            ),
        ];
        let live = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().id("info-title").role(Role::Heading).aria_label(self.tr("ui-info-title")).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(self.tr("ui-info-title")))
            .child(glass(t).id("live-info").role(Role::Table).aria_label(self.tr("ui-info-title")).overflow_hidden().flex().flex_col().children(
                info.into_iter().enumerate().map(|(i, (k, v))| {
                    div()
                        .id(("info-row", i))
                        .role(Role::Row)
                        .aria_label(format!("{} {v}", self.s.t(k)))
                        .flex()
                        .justify_between()
                        .gap(px(12.))
                        .py(px(8.))
                        .px(px(12.))
                        .when(i > 0, |d| d.border_t_1().border_color(rgba(0xffffff0f)))
                        .child(div().text_size(px(12.)).text_color(t.muted).child(self.tr(k)))
                        .child(div().text_size(px(12.)).font_family(theme::MONO).ltr().child(v))
                }),
            ));
        let log_button = |id: &'static str, i: Icon, label: &'static str, export: bool| {
            glass(t)
                .rounded(px(14.))
                .flex_1()
                .child(
                    control(id, Role::Button, self.tr(label), t)
                        .on_click(cx.listener(move |this, _, _, cx| if export { this.export_logs(cx) } else { this.open_logs(cx) }))
                        .min_h(px(46.))
                        .rounded(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon(i, 16., t.fg))
                        .child(self.tr(label)),
                )
        };
        div()
            .id("problem")
            .pt(px(8.))
            .px(px(16.))
            .pb(px(28.))
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().id("problem-title").role(Role::Heading).aria_label(self.tr("ui-problem-title")).text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(self.tr("ui-problem-title")))
                    .child(diag),
            )
            .child(speed)
            .child(live)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().flex().gap(px(8.)).child(log_button("view-logs", Icon::Terminal, "ui-logs-view", false)).child(log_button("export-logs", Icon::Download, "ui-logs-export", true)))
                    .children(self.log_note.clone().map(|(n, err)| {
                        div().id("log-note").role(if err { Role::Alert } else { Role::Status }).aria_label(n.clone()).text_size(px(12.)).line_height(px(17.)).text_color(if err { t.err } else { t.muted }).child(n)
                    })),
            )
    }
}

/// The Add/Settings buttons' own glass while the bar is transparent.
fn glassy(d: gpui::Stateful<Div>, t: &Theme) -> gpui::Stateful<Div> {
    let r = &t.glass;
    d.bg(gpui::linear_gradient(145., gpui::linear_color_stop(r.from, 0.), gpui::linear_color_stop(r.to, 1.)))
        .border_1()
        .border_color(r.border)
        .backdrop_blur(px(r.blur))
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), r.highlight).inset(),
            BoxShadow::new(px(0.), px(r.drop.0), r.drop.2).blur_radius(px(r.drop.1)),
        ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_the_middle_of_addresses() {
        assert_eq!(mask_ip("91.198.174.7"), "91.*.*.7");
        assert_eq!(mask_ip("2001:db8::1"), "2001:*:*:1");
        assert_eq!(mask_ip("localhost"), "localhost");
        assert_eq!(clock(4_329_000), "01:12:09");
        assert_eq!(bytes(1_200_000_000), "1.2 GB");
    }
}

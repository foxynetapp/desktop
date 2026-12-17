//! Shared building blocks: glass surfaces, flat controls, icons, flags, focus ring.

use gpui::{
    BoxShadow, Div, ElementId, FontWeight, Role, SharedString, Stateful, Styled, div, linear_color_stop, linear_gradient,
    prelude::*, px, svg,
};

use super::theme::{self, GlassRecipe, Theme};

fn glass_with(t: &Theme, r: &GlassRecipe, radius: f32) -> Div {
    let d = div().rounded(px(radius)).border_1().border_color(r.border).text_color(t.fg);
    if t.reduced_transparency {
        return d.bg(t.solid);
    }
    d.bg(linear_gradient(145., linear_color_stop(r.from, 0.), linear_color_stop(r.to, 1.)))
        .backdrop_blur(px(r.blur))
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), r.highlight).inset(),
            BoxShadow::new(px(0.), px(-1.), r.lowlight).inset(),
            BoxShadow::new(px(0.), px(r.drop.0), r.drop.2).blur_radius(px(r.drop.1)),
        ])
}

/// `.glass`: the default surface (radius 16). Never put glass inside glass.
pub fn glass(t: &Theme) -> Div {
    glass_with(t, &t.glass, 16.)
}

/// `.bar-solid`: the top bar and the connection bar once content scrolls under them.
pub fn glass_bar(t: &Theme) -> Div {
    glass_with(t, &t.bar, 18.)
}

/// `.glass-strong`: sheets, modals, menus, the pin label.
pub fn glass_strong(t: &Theme) -> Div {
    glass_with(t, &t.strong, 0.)
}

/// `--btnglow`: soft outer glow plus a faint inner one.
pub fn btn_glow(t: &Theme) -> Vec<BoxShadow> {
    let outer = if t.dark_mode() { 18. } else { 16. };
    let inner = if t.dark_mode() { 10. } else { 8. };
    let inner_a = if t.dark_mode() { 0.08 } else { 0.05 };
    vec![
        BoxShadow::new(px(0.), px(0.), t.glow).blur_radius(px(outer)),
        BoxShadow::new(px(0.), px(0.), theme::with_alpha(t.glow, inner_a)).blur_radius(px(inner)).inset(),
    ]
}

/// A focusable, clickable control with a real role and name and a visible focus ring.
pub fn control(id: impl Into<ElementId>, role: Role, label: impl Into<SharedString>, t: &Theme) -> Stateful<Div> {
    let focus = t.focus;
    let d = div()
        .id(id)
        .role(role)
        .aria_label(label)
        .cursor_pointer()
        // `outline: 2px solid --brand-soft-fg`, outside the box so focus never moves layout.
        .focus_visible_style(move |s| s.ring_2().ring_color(focus));
    // Index 1: the top bar's buttons take 0 so Tab starts there although they paint last.
    if t.inert { d.aria_hidden() } else { d.tab_index(1) }
}

/// A transparent icon/text button that sits on glass (`border: 0; background: transparent`).
pub fn ghost_button(id: impl Into<ElementId>, label: impl Into<SharedString>, t: &Theme) -> Stateful<Div> {
    let hover = t.flat;
    control(id, Role::Button, label, t).flex().items_center().justify_center().hover_style(move |s| s.bg(hover))
}

pub fn icon(kind: Icon, size: f32, color: gpui::Rgba) -> impl IntoElement {
    icon_w(kind, size, kind.stroke(), color)
}

pub fn icon_w(kind: Icon, size: f32, stroke: f32, color: gpui::Rgba) -> gpui::Svg {
    svg().data(kind.svg(stroke).as_bytes()).size(px(size)).flex_none().text_color(color)
}

/// A busy mark: the refresh icon turning once a second (still under reduced motion).
pub fn spinner(id: impl Into<ElementId>, size: f32, color: gpui::Rgba, reduce_motion: bool) -> gpui::AnyElement {
    use gpui::AnimationExt as _;
    let i = icon_w(Icon::Refresh, size, Icon::Refresh.stroke(), color);
    if reduce_motion {
        return i.into_any_element();
    }
    i.with_animation(id, gpui::Animation::new(std::time::Duration::from_millis(1000)).repeat(), |s, k| s.with_transformation(gpui::Transformation::rotate(gpui::percentage(k)))).into_any_element()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Plus,
    Cog,
    Share,
    ChevronDown,
    ChevronRight,
    ChevronLeft,
    Copy,
    Power,
    Close,
    Speed,
    Bolt,
    Sort,
    Dots,
    Paste,
    Qr,
    File,
    FileUp,
    Pencil,
    Device,
    SendTo,
    Terminal,
    Download,
    Check,
    Folder,
    Trash,
    Refresh,
    Duplicate,
    Eye,
    EyeOff,
    Minus,
    Info,
    Key,
    Clear,
    Megaphone,
    Grip,
    Search,
    Link,
    Image,
    IdCard,
    Pause,
    Play,
    /// Auto-scroll: an arrow down to a line.
    Follow,
    /// Keep on top, off: an outline pushpin tilted 45°.
    Pin,
    /// Keep on top, on: the pushpin upright and filled.
    PinOn,
}

impl Icon {
    fn stroke(self) -> f32 {
        match self {
            Icon::ChevronDown | Icon::ChevronRight | Icon::ChevronLeft | Icon::Close | Icon::Speed | Icon::Bolt | Icon::Sort | Icon::Power => 2.,
            Icon::Check => 2.4,
            Icon::FileUp => 1.6,
            _ => 1.8,
        }
    }

    fn svg(self, stroke: f32) -> String {
        let body = match self {
            Icon::Plus => r#"<path d="M12 5v14M5 12h14"/>"#,
            Icon::Cog => r#"<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/>"#,
            Icon::Share => r#"<circle cx="18" cy="5" r="3"/><circle cx="6" cy="12" r="3"/><circle cx="18" cy="19" r="3"/><path d="m8.6 13.5 6.8 4M15.4 6.5l-6.8 4"/>"#,
            Icon::ChevronDown => r#"<path d="m6 9 6 6 6-6"/>"#,
            Icon::ChevronRight => r#"<path d="m9 6 6 6-6 6"/>"#,
            Icon::ChevronLeft => r#"<path d="m15 6-6 6 6 6"/>"#,
            Icon::Copy => r#"<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h8"/>"#,
            Icon::Power => r#"<path d="M12 3v9"/><path d="M6.4 6.4a8 8 0 1 0 11.2 0"/>"#,
            Icon::Close => r#"<path d="M6 6l12 12M18 6 6 18"/>"#,
            Icon::Speed => r##"<path d="M3.5 17a9 9 0 1 1 17 0"/><path d="m12 14 4.5-4.5"/><circle cx="12" cy="14" r="1.2" fill="#000"/>"##,
            Icon::Bolt => r#"<path d="M13 3 4 14h7l-1 7 9-11h-7z"/>"#,
            Icon::Sort => r#"<path d="M7 4v16m0 0-3-3m3 3 3-3M17 20V4m0 0-3 3m3-3 3 3"/>"#,
            Icon::Dots => r##"<g fill="#000" stroke="none"><circle cx="5" cy="12" r="1.8"/><circle cx="12" cy="12" r="1.8"/><circle cx="19" cy="12" r="1.8"/></g>"##,
            Icon::Paste => r#"<rect x="8" y="3" width="8" height="4" rx="1"/><path d="M16 5h2a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h2"/>"#,
            Icon::Qr => r#"<path d="M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4z"/><path d="M14 14h2v2h-2zM18 14h2M14 18h2M18 18h2v2"/>"#,
            Icon::File => r#"<path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><path d="M14 3v6h6"/>"#,
            Icon::FileUp => r#"<path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><path d="M14 3v6h6M12 18v-6m-3 3 3-3 3 3"/>"#,
            Icon::Pencil => r#"<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z"/>"#,
            Icon::Device => r#"<path d="M7 2h10v20H7zM11 18h2M3 9l2 2-2 2M21 9l-2 2 2 2"/>"#,
            Icon::SendTo => r#"<path d="M4 12h11M11 6l6 6-6 6M20 4v16"/>"#,
            Icon::Terminal => r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>"#,
            Icon::Download => r#"<path d="M12 4v11m-5-5 5 5 5-5M5 20h14"/>"#,
            Icon::Check => r#"<path d="m5 12 5 5 9-10"/>"#,
            Icon::Megaphone => r#"<path d="M3 10v4h4l6 4V6L7 10z"/><path d="M16.5 8.5a5 5 0 0 1 0 7"/>"#,
            Icon::Search => r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>"#,
            Icon::Grip => r#"<circle cx="9" cy="6" r="1"/><circle cx="15" cy="6" r="1"/><circle cx="9" cy="12" r="1"/><circle cx="15" cy="12" r="1"/><circle cx="9" cy="18" r="1"/><circle cx="15" cy="18" r="1"/>"#,
            Icon::Folder => r#"<path d="M3 7h6l2 2h10v10H3z"/>"#,
            Icon::Trash => r#"<path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"/>"#,
            Icon::Refresh => r#"<path d="M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5"/>"#,
            Icon::Duplicate => r#"<path d="M9 9h11v11H9zM5 15H4V4h11v1"/>"#,
            Icon::Eye => r#"<path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>"#,
            Icon::EyeOff => r#"<path d="M3 3l18 18M10.6 5.1A10 10 0 0 1 12 5c6.4 0 10 7 10 7a17 17 0 0 1-3.2 4.1M6.6 6.6C3.8 8.4 2 12 2 12s3.6 7 10 7a9.7 9.7 0 0 0 5.4-1.6M9.9 9.9a3 3 0 0 0 4.2 4.2"/>"#,
            Icon::Minus => r#"<path d="M5 12h14"/>"#,
            Icon::Info => r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>"#,
            Icon::Key => r#"<circle cx="7.5" cy="15.5" r="4.5"/><path d="m10.7 12.3 8.3-8.3M16 7l2 2M19 4l2 2"/>"#,
            Icon::Clear => r#"<circle cx="12" cy="12" r="9"/><path d="m9 9 6 6M15 9l-6 6"/>"#,
            Icon::Link => r#"<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>"#,
            Icon::Image => r#"<path d="M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4"/>"#,
            Icon::Pause => r#"<path d="M9 5v14M15 5v14"/>"#,
            Icon::Play => r#"<path d="M7 4.5v15l12-7.5z"/>"#,
            Icon::Follow => r#"<path d="M12 4v13m-5-5 5 5 5-5M6 20h12"/>"#,
            Icon::IdCard => r#"<path d="M4 5h16v14H4zM8 10h4M8 14h8"/>"#,
            Icon::Pin => r#"<g transform="rotate(45 12 12)"><path d="M9 3h6M10 3v6l-3 4h10l-3-4V3M12 13v8"/></g>"#,
            Icon::PinOn => r##"<path d="M9 3h6M10 3v6l-3 4h10l-3-4V3z" fill="#000"/><path d="M12 13v8"/>"##,
        };
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"##
        )
    }
}

/// Country code chip (`--raised` tile, mono 11/500): the fallback when there is no flag.
pub fn code_chip(code: &str, t: &Theme) -> Div {
    div()
        .flex_none()
        .flex()
        .justify_center()
        .rounded(px(6.))
        .bg(t.raised)
        .text_color(t.fg2)
        .font_family(theme::MONO)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .child(if code.is_empty() { "··".to_string() } else { code.to_uppercase() })
}

/// Every country's flag: lipis/flag-icons 7.6.0 (MIT), its 4x3 SVGs packed and deflated by tools/pack_flags.py
/// (1.7 MB of SVG, 0.5 MB embedded). Inflated once, on the first flag drawn; one Image per flag, so the image cache
/// never grows per render.
fn svg_flag(code: &str) -> Option<std::sync::Arc<gpui::Image>> {
    use std::{collections::HashMap, sync::{Arc, OnceLock}};
    static ALL: OnceLock<HashMap<String, Arc<gpui::Image>>> = OnceLock::new();
    ALL.get_or_init(|| {
        unpack_flags().into_iter().map(|(c, svg)| (c, Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg)))).collect()
    })
    .get(&code.to_lowercase())
    .cloned()
}

/// A country's flag as SVG (the tray rasterises it for its menu icons).
#[cfg(windows)]
pub fn flag_svg(code: &str) -> Option<Vec<u8>> {
    svg_flag(code).map(|i| i.bytes().to_vec())
}

/// The packed set as (lowercase code, SVG bytes): entries `<code>\n<length>\n<svg>`.
fn unpack_flags() -> Vec<(String, Vec<u8>)> {
    let mut raw = Vec::new();
    if std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&include_bytes!("../../assets/flags-4x3.bin")[..]), &mut raw).is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rest = &raw[..];
    while let Some(a) = rest.iter().position(|&b| b == b'\n') {
        let Some(b) = rest[a + 1..].iter().position(|&b| b == b'\n').map(|b| a + 1 + b) else { break };
        let (Ok(code), Some(len)) = (std::str::from_utf8(&rest[..a]), std::str::from_utf8(&rest[a + 1..b]).ok().and_then(|l| l.parse::<usize>().ok())) else { break };
        let Some(svg) = rest.get(b + 1..b + 1 + len) else { break };
        out.push((code.to_string(), svg.to_vec()));
        rest = &rest[b + 1 + len..];
    }
    out
}

/// A row's country mark: the flag, 24×18 centred in the chip's `slot`, with the code as its tooltip; else
/// the code chip (`chip` sizes it as before). Not its own accessibility node: rows carry their own names.
pub fn country_mark(id: impl Into<gpui::ElementId>, code: &str, slot: f32, t: &Theme, chip: impl FnOnce(Div) -> Div) -> gpui::AnyElement {
    match flag(code, 24., 18., t.line) {
        Some(f) => div().id(id).flex_none().w(px(slot)).flex().justify_center().child(f).tooltip(tip(code.to_uppercase(), t)).into_any_element(),
        None => chip(code_chip(code, t)).into_any_element(),
    }
}

/// A small flag (`w`×`h`, radius 3, 1px ring), or `None` when the set has none (`lan`, unknown codes): callers show
/// the code chip instead.
pub fn flag(code: &str, w: f32, h: f32, ring: gpui::Rgba) -> Option<Div> {
    let image = svg_flag(code)?;
    Some(
        div()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded(px(3.))
            .overflow_hidden()
            .flex()
            .shadow(vec![BoxShadow::new(px(0.), px(0.), ring).spread_radius(px(1.))])
            .child(gpui::img(image).w(px(w)).h(px(h))),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_packed_flag_parses() {
        let all = super::unpack_flags();
        assert!(all.len() >= 250, "{} flags", all.len());
        for code in ["al", "ir", "us", "ca", "es", "fi", "tr", "de", "nl", "jp", "sg"] {
            assert!(all.iter().any(|(c, _)| c == code), "{code}");
        }
        for (code, svg) in &all {
            assert!(resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).is_ok(), "{code}");
        }
        assert!(super::svg_flag("LAN").is_none() && super::svg_flag("").is_none());
    }
}

/// A hover tooltip repeating an icon button's name: flat (it floats over glass, so never glass),
/// `surface2` fill, 1px `border`, radius 8, Geist 12 `fg`. GPUI shows it after 500 ms.
pub struct Tip {
    text: SharedString,
    bg: gpui::Rgba,
    border: gpui::Rgba,
    fg: gpui::Rgba,
}

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .mt(px(6.))
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .rounded(px(8.))
            .px(px(8.))
            .py(px(4.))
            .font_family(theme::SANS)
            .text_size(px(12.))
            .text_color(self.fg)
            // short tips stay on one line; a long one (a full error) wraps inside the 400 px panel
            .max_w(px(360.))
            .child(self.text.clone())
    }
}

/// The builder `.tooltip()` takes.
pub fn tip(text: impl Into<SharedString>, t: &Theme) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    let (text, bg, border, fg) = (text.into(), t.surface2, t.border, t.fg);
    move |_, cx| cx.new(|_| Tip { text: text.clone(), bg, border, fg }).into()
}

/// Motion. GPUI skips every `with_animation` to its end state under reduced motion (Windows
/// "Animation effects" off, read at start).
pub mod motion {
    use std::time::Duration;

    use gpui::{Animation, AnimationElement, AnimationExt as _, ElementId, IntoElement, Rgba, Styled, px};

    /// cubic-bezier(.2,.8,.2,1), the sheet and page easing (close to an ease-out quint).
    pub fn emphasized(t: f32) -> f32 {
        1. - (1. - t).powi(5)
    }

    pub fn ease_out(t: f32) -> f32 {
        1. - (1. - t).powi(3)
    }

    /// CSS `ease`, roughly (0.44 / 0.75 / 0.94 at a quarter, half, three quarters).
    pub fn ease(t: f32) -> f32 {
        1. - (1. - t).powi(2)
    }

    /// Popups (menus, listboxes, dialogs, toasts): 12 px rise and fade in over 0.16 s.
    pub fn rise<E: IntoElement + Styled + 'static>(id: impl Into<ElementId>, el: E) -> AnimationElement<E> {
        el.with_animation(id, Animation::new(Duration::from_millis(160)).with_easing(ease_out), |d, k| d.opacity(k).mt(px(12. * (1. - k))))
    }

    pub fn mix(a: Rgba, b: Rgba, k: f32) -> Rgba {
        let m = |x: f32, y: f32| x + (y - x) * k;
        Rgba::new(m(a.red, b.red), m(a.green, b.green), m(a.blue, b.blue), m(a.alpha, b.alpha))
    }

    #[test]
    fn mixes() {
        let (a, b) = (gpui::rgb(0x000000), gpui::rgb(0xffffff));
        assert_eq!(mix(a, b, 0.5).red, 0.5);
        assert_eq!(mix(a, b, 1.), b);
        assert!((emphasized(1.) - 1.).abs() < 1e-6 && emphasized(0.) == 0.);
    }
}

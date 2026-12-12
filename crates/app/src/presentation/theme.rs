//! Design tokens (`.t-dark` / `.t-light`), and the three glass
//! recipes (`.glass`, `.bar-solid`, `.glass-strong`).

use gpui::{Hsla, Rgba, rgb, rgba};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
}

/// Fonts. One place to swap them.
pub const SANS: &str = "Geist";
pub const MONO: &str = "Geist Mono";
/// Persian text: Vazirmatn first, Geist for Latin runs.
pub const SANS_FA: &str = "Vazirmatn";

/// One glass recipe: a 145° white gradient over a tint of `--bg`, a light border, an inset top
/// highlight, a faint inset bottom line and a drop shadow.
#[derive(Clone, Copy, Debug)]
pub struct GlassRecipe {
    pub from: Rgba,
    pub to: Rgba,
    pub blur: f32,
    pub border: Rgba,
    pub highlight: Rgba,
    pub lowlight: Rgba,
    /// (offset y, blur, colour)
    pub drop: (f32, f32, Rgba),
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub mode: Mode,
    pub bg: Rgba,
    pub surface2: Rgba,
    pub raised: Rgba,
    pub border: Rgba,
    pub line: Rgba,
    pub fg: Rgba,
    pub fg2: Rgba,
    pub muted: Rgba,
    pub brand: Rgba,
    pub brand_soft: Rgba,
    /// `--brand-soft-fg`: orange text and focus ring.
    pub brand_fg: Rgba,
    pub ok: Rgba,
    pub ok_soft: Rgba,
    pub warn: Rgba,
    pub warn_soft: Rgba,
    pub err: Rgba,
    pub err_soft: Rgba,
    pub upload: Rgba,
    /// Faint control fill/border used on glass (`rgba(127,140,160,.10/.20)`).
    pub field: Rgba,
    pub field_border: Rgba,
    pub glass: GlassRecipe,
    pub bar: GlassRecipe,
    pub strong: GlassRecipe,
    /// Card sheet under the cards: `color-mix(--bg 16%)`, blur 18.
    pub card_sheet: Rgba,
    /// Flat controls on glass (never nest glass).
    pub flat: Rgba,
    pub flat_hover: Rgba,
    pub scrim: Rgba,
    pub focus: Rgba,
    /// `--btnglow` colour.
    pub glow: Rgba,
    /// Solid fallback when transparency is reduced.
    pub solid: Rgba,
    pub reduced_transparency: bool,
    /// Set while a modal sheet covers this content: controls leave the tab order and the a11y tree.
    pub inert: bool,
}

/// Connected = bright green, with a dark icon (white fails contrast).
pub const CONNECTED: u32 = 0x22c55e;
pub const CONNECTED_BORDER: u32 = 0x4ade80;
pub const CONNECTED_ICON: u32 = 0x052e16;

/// `top` (white at alpha `a`) composited over `--bg` at alpha `tint`: one colour, so a gradient over a
/// tint stays one background.
fn white_over(bg: Rgba, a: f32, tint: f32) -> Rgba {
    let out_a = a + tint * (1. - a);
    if out_a <= 0. {
        return rgba(0);
    }
    let mix = |c: f32| (a + c * tint * (1. - a)) / out_a;
    Rgba::new(mix(bg.red), mix(bg.green), mix(bg.blue), out_a)
}

fn a(hex: u32, alpha: f32) -> Rgba {
    let mut c = rgb(hex);
    c.alpha = alpha;
    c
}

impl Theme {
    pub fn dark() -> Self {
        let bg = rgb(0x070b12);
        // 3-stop gradients (e.g. .11 → .03@55% → .06) as 2 stops.
        let recipe = |from, to, tint, blur, border, hi, drop: (f32, f32, f32)| GlassRecipe {
            from: white_over(bg, from, tint),
            to: white_over(bg, to, tint),
            blur,
            border: a(0xffffff, border),
            highlight: a(0xffffff, hi),
            lowlight: a(0xffffff, 0.05),
            drop: (drop.0, drop.1, a(0x000000, drop.2)),
        };
        Theme {
            mode: Mode::Dark,
            bg,
            surface2: rgb(0x141a22),
            raised: rgb(0x1d232c),
            border: rgb(0x313843),
            line: rgb(0x1a212b),
            fg: rgb(0xe3e8ef),
            fg2: rgb(0xc3ccd8),
            muted: rgb(0x92a0b3),
            brand: rgb(0xd73f00),
            brand_soft: rgb(0x2f120a),
            brand_fg: rgb(0xfc7852),
            ok: rgb(0x5dbc75),
            ok_soft: rgb(0x0c2111),
            warn: rgb(0xdf9200),
            warn_soft: rgb(0x291700),
            err: rgb(0xfd7467),
            err_soft: rgb(0x2f110e),
            upload: rgb(0x8e9aff),
            field: a(0x7f8ca0, 0.10),
            field_border: a(0x7f8ca0, 0.20),
            glass: recipe(0.11, 0.045, 0., 16., 0.14, 0.22, (10., 30., 0.28)),
            bar: recipe(0.13, 0.06, 0.30, 22., 0.15, 0.24, (10., 30., 0.30)),
            strong: recipe(0.12, 0.05, 0.48, 28., 0.16, 0.26, (-12., 40., 0.40)),
            card_sheet: a(0x070b12, 0.16),
            flat: rgba(0xffffff0f),
            flat_hover: rgba(0xffffff1f),
            scrim: rgba(0x03060a9e),
            focus: rgb(0xfc7852),
            glow: a(0xe3e8ef, 0.22),
            solid: rgb(0x151b24),
            reduced_transparency: false,
            inert: false,
        }
    }

    pub fn light() -> Self {
        let bg = rgb(0xffffff);
        let ink = |x: f32| a(0x1d2736, x);
        let recipe = |from, to, tint, blur, low: f32, drop: (f32, f32, f32)| GlassRecipe {
            from: white_over(bg, from, tint),
            to: white_over(bg, to, tint),
            blur,
            border: a(0xffffff, 0.95),
            highlight: a(0xffffff, 1.),
            lowlight: ink(low),
            drop: (drop.0, drop.1, ink(drop.2)),
        };
        Theme {
            mode: Mode::Light,
            bg,
            surface2: rgb(0xeff5fd),
            raised: rgb(0xe2eaf6),
            border: rgb(0xdbe5f2),
            line: rgb(0xe9eff7),
            fg: rgb(0x1d2736),
            fg2: rgb(0x455468),
            muted: rgb(0x59697e),
            brand: rgb(0xd73f00),
            brand_soft: rgb(0xfff0eb),
            brand_fg: rgb(0xbe3600),
            ok: rgb(0x017835),
            ok_soft: rgb(0xe6fae9),
            warn: rgb(0x905d00),
            warn_soft: rgb(0xfff1e0),
            err: rgb(0xc92323),
            err_soft: rgb(0xffefed),
            upload: rgb(0x4f46e5),
            field: a(0x7f8ca0, 0.10),
            field_border: a(0x7f8ca0, 0.20),
            glass: recipe(0.82, 0.57, 0., 16., 0.04, (10., 30., 0.10)),
            bar: recipe(0.80, 0.53, 0.30, 22., 0., (10., 30., 0.12)),
            strong: recipe(0.85, 0.62, 0.48, 28., 0., (-12., 40., 0.14)),
            card_sheet: a(0xffffff, 0.16),
            flat: rgba(0x1d27360d),
            flat_hover: rgba(0x1d27361a),
            scrim: ink(0.38),
            focus: rgb(0xbe3600),
            glow: ink(0.16),
            solid: rgb(0xf2f6fc),
            reduced_transparency: false,
            inert: false,
        }
    }

    pub fn for_mode(mode: Mode, reduced_transparency: bool) -> Self {
        let mut t = match mode {
            Mode::Dark => Self::dark(),
            Mode::Light => Self::light(),
        };
        t.reduced_transparency = reduced_transparency;
        t
    }

    pub fn dark_mode(&self) -> bool {
        self.mode == Mode::Dark
    }

    pub fn hsla(c: Rgba) -> Hsla {
        gpui::rgb_to_hsla(c)
    }
}

/// `color` at `alpha` (for glows and tints built from tokens).
pub fn with_alpha(mut c: Rgba, alpha: f32) -> Rgba {
    c.alpha = alpha;
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_over_tint_composites() {
        let c = white_over(rgb(0x000000), 0.5, 0.5);
        assert!((c.alpha - 0.75).abs() < 1e-6);
        assert!((c.red - 0.5 / 0.75).abs() < 1e-6);
        assert_eq!(white_over(rgb(0x000000), 0.2, 0.).alpha, 0.2);
    }
}

//! The page background (`--bggrad`): three elliptical radial gradients over `--bg`, rendered once per theme
//! into an image (drawing large blurred layers every globe frame cost several % of a core).

use std::sync::Arc;

use gpui::{Image, ImageFormat};

use super::theme::{Mode, Theme};

/// Half resolution of the 400×800 panel; the gradients are smooth.
const W: u32 = 200;
const H: u32 = 400;

/// A CSS `radial-gradient(<rx%> <ry%> at <cx%> <cy%>, rgba(c, a), rgba(c, 0) <stop%>)`.
struct Glow {
    rx: f32,
    ry: f32,
    cx: f32,
    cy: f32,
    rgb: [f32; 3],
    alpha: f32,
    stop: f32,
}

fn glows(mode: Mode) -> [Glow; 3] {
    let brand = [215., 63., 0.];
    let g = |rx, ry, cx, cy, rgb: [f32; 3], alpha, stop| Glow { rx, ry, cx, cy, rgb: rgb.map(|c| c / 255.), alpha, stop };
    // Top layer first, as in CSS.
    match mode {
        Mode::Dark => [
            g(1.30, 0.55, 0.50, -0.08, brand, 0.30, 0.62),
            g(0.90, 0.45, 1.05, 1.02, brand, 0.18, 0.70),
            g(0.70, 0.40, -0.10, 0.70, [190., 54., 0.], 0.10, 0.70),
        ],
        Mode::Light => [
            g(1.30, 0.55, 0.50, -0.08, brand, 0.16, 0.62),
            g(0.90, 0.45, 1.05, 1.02, [255., 138., 92.], 0.20, 0.70),
            g(0.70, 0.40, -0.10, 0.70, brand, 0.07, 0.70),
        ],
    }
}

/// Colour of one pixel at (fx, fy) in 0..1 of the panel.
fn pixel(base: [f32; 3], glows: &[Glow; 3], fx: f32, fy: f32) -> [f32; 3] {
    let mut out = base;
    for g in glows.iter().rev() {
        let d = (((fx - g.cx) / g.rx).powi(2) + ((fy - g.cy) / g.ry).powi(2)).sqrt();
        let a = g.alpha * (1. - d / g.stop).max(0.);
        for c in 0..3 {
            out[c] = g.rgb[c] * a + out[c] * (1. - a);
        }
    }
    out
}

pub fn image(t: &Theme) -> Arc<Image> {
    let base = [t.bg.red, t.bg.green, t.bg.blue];
    let glows = glows(t.mode);
    let mut px = Vec::with_capacity((W * H * 3) as usize);
    for y in 0..H {
        for x in 0..W {
            let p = pixel(base, &glows, (x as f32 + 0.5) / W as f32, (y as f32 + 0.5) / H as f32);
            px.extend(p.map(|c| (c * 255.).round() as u8));
        }
    }
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, W, H);
        enc.set_color(png::ColorType::Rgb);
        let mut w = enc.write_header().expect("png header");
        w.write_image_data(&px).expect("png data");
    }
    Arc::new(Image::from_bytes(ImageFormat::Png, png))
}

/// The average colour of the top row: the native title bar's colour, so it meets the panel without a seam.
pub fn top_edge(t: &Theme) -> [u8; 3] {
    let base = [t.bg.red, t.bg.green, t.bg.blue];
    let glows = glows(t.mode);
    let mut sum = [0f32; 3];
    for x in 0..W {
        let p = pixel(base, &glows, (x as f32 + 0.5) / W as f32, 0.);
        (0..3).for_each(|c| sum[c] += p[c]);
    }
    sum.map(|c| (c / W as f32 * 255.).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glow_is_strongest_at_top_centre_and_gone_far_away() {
        let g = glows(Mode::Dark);
        let base = [0.; 3];
        let top = pixel(base, &g, 0.5, 0.0);
        let mid = pixel(base, &g, 0.5, 0.5);
        assert!(top[0] > 0.15 && top[0] > mid[0]);
    }

    #[test]
    fn top_edge_is_the_base_warmed_by_the_top_glow() {
        for mode in [Mode::Dark, Mode::Light] {
            let t = Theme::for_mode(mode, false);
            let [r, g, b] = top_edge(&t);
            // brand orange over the base: more red than blue, and still a dark (or light) colour
            assert!(r > b, "{mode:?}");
            let lum = (r as u32 + g as u32 + b as u32) / 3;
            assert!(if mode == Mode::Dark { lum < 90 } else { lum > 160 }, "{mode:?} {r} {g} {b}");
        }
    }
}

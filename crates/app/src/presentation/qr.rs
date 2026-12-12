//! Share QR codes: rxing's encoder at level H (the Foxy logo covers the centre), drawn as one SVG path in the
//! sheet and as a PNG with the logo for "Save image…".

use rxing::qrcode::{common::ErrorCorrectionLevel, encoder::qrcode_encoder};

/// The module colour on the white tile.
const INK: (u8, u8, u8) = (0x0B, 0x0F, 0x16);

pub struct Qr {
    pub n: u32,
    dark: Vec<bool>,
}

impl Qr {
    /// `None` when `text` doesn't fit one QR code at level H (no multi-part QR, decision).
    pub fn encode(text: &str) -> Option<Qr> {
        let code = qrcode_encoder::encode(text, ErrorCorrectionLevel::H).ok()?;
        let m = code.getMatrix().as_ref()?;
        let n = m.getWidth();
        Some(Qr { n, dark: (0..n * n).map(|i| m.get(i % n, i / n) == 1).collect() })
    }

    /// The modules row by row (true = dark), without the logo's hole (foxyctl's terminal QR has no logo).
    pub fn rows(&self) -> Vec<Vec<bool>> {
        self.dark.chunks(self.n as usize).map(<[bool]>::to_vec).collect()
    }

    /// The logo's hole: modules in the centre 22 % (a 48 px tile on a 208 px code) stay white.
    fn hole(&self) -> std::ops::Range<u32> {
        (self.n as f32 * 0.39).floor() as u32..(self.n as f32 * 0.61).ceil() as u32
    }

    fn on(&self, x: u32, y: u32) -> bool {
        let h = self.hole();
        self.dark[(y * self.n + x) as usize] && !(h.contains(&x) && h.contains(&y))
    }

    /// The modules as one path (viewBox `0 0 n n`), runs per row.
    pub fn svg(&self) -> String {
        let mut d = String::new();
        for y in 0..self.n {
            let mut run: Option<u32> = None;
            for x in 0..=self.n {
                let on = x < self.n && self.on(x, y);
                match (on, run) {
                    (true, None) => run = Some(x),
                    (false, Some(s)) => {
                        d.push_str(&format!("M{s} {y}h{}v1h-{}z", x - s, x - s));
                        run = None;
                    }
                    _ => {}
                }
            }
        }
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {n} {n}" shape-rendering="crispEdges"><path d="{d}" fill="#000"/></svg>"##,
            n = self.n
        )
    }

    /// A PNG: `scale` px per module, a 4-module quiet zone, the Foxy logo in the centre.
    pub fn png(&self, scale: u32) -> Vec<u8> {
        self.pixmap(scale).encode_png().expect("png")
    }

    fn pixmap(&self, scale: u32) -> resvg::tiny_skia::Pixmap {
        use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};
        let quiet = 4 * scale;
        let size = self.n * scale + 2 * quiet;
        let mut pm = Pixmap::new(size, size).expect("qr size");
        pm.fill(Color::WHITE);
        let mut paint = Paint::default();
        paint.set_color_rgba8(INK.0, INK.1, INK.2, 255);
        paint.anti_alias = false;
        let mut pb = PathBuilder::new();
        for y in 0..self.n {
            for x in 0..self.n {
                if self.on(x, y) {
                    pb.push_rect(Rect::from_xywh((quiet + x * scale) as f32, (quiet + y * scale) as f32, scale as f32, scale as f32).expect("rect"));
                }
            }
        }
        if let Some(path) = pb.finish() {
            pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
        // the logo at 38/208 of the code, centred
        let tree = resvg::usvg::Tree::from_data(include_bytes!("../../assets/logo.svg"), &resvg::usvg::Options::default()).expect("logo.svg");
        let box_px = (self.n * scale) as f32 * 38. / 208.;
        let s = tree.size();
        let k = box_px / s.width().max(s.height());
        let (dx, dy) = ((size as f32 - s.width() * k) / 2., (size as f32 - s.height() * k) / 2.);
        resvg::render(&tree, Transform::from_row(k, 0., 0., k, dx, dy), &mut pm.as_mut());
        pm
    }
}

/// Every part of a multi-part QR in one PNG, top to bottom, each under its caption ("Foxy link · part 1 of 3").
pub fn png_parts(codes: &[(Qr, String)], scale: u32) -> Vec<u8> {
    use resvg::tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
    let tiles: Vec<_> = codes.iter().map(|(q, _)| q.pixmap(scale)).collect();
    let w = tiles.iter().map(|p| p.width()).max().unwrap_or(1);
    let cap = 56;
    let h = tiles.iter().map(|p| p.height() + cap).sum::<u32>().max(1);
    let mut pm = Pixmap::new(w, h).expect("parts size");
    pm.fill(Color::WHITE);
    let mut opt = resvg::usvg::Options::default();
    let db = opt.fontdb_mut();
    db.load_system_fonts();
    db.load_font_data(include_bytes!("../../assets/fonts/Geist-SemiBold.ttf").to_vec());
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
    let mut y = 0;
    for ((_, caption), tile) in codes.iter().zip(&tiles) {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{cap}"><text x="{x}" y="38" text-anchor="middle" font-family="Geist, Segoe UI, Tahoma, sans-serif" font-weight="600" font-size="24" fill="#0B0F16">{t}</text></svg>"##,
            x = w / 2,
            t = esc(caption)
        );
        if let Ok(tree) = resvg::usvg::Tree::from_str(&svg, &opt) {
            resvg::render(&tree, Transform::from_translate(0., y as f32), &mut pm.as_mut());
        }
        pm.draw_pixmap(((w - tile.width()) / 2) as i32, (y + cap) as i32, tile.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        y += cap + tile.height();
    }
    pm.encode_png().expect("png")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_refuses_too_big() {
        let q = Qr::encode("vless://c1f0e7a2-5b3d-4e8f-9a61-2d7c4b8e0f13@fra1.example:443?type=tcp#F").unwrap();
        assert!(q.n >= 21 && q.svg().starts_with("<svg"));
        assert!(q.png(4).starts_with(b"\x89PNG"));
        // level H holds about 1.2 KB of bytes
        assert!(Qr::encode(&"x".repeat(3000)).is_none());
    }
}

/// Every QR code in an RGBA picture (each text once, in reading order); also inverted codes.
pub fn decode(f: &crate::application::ports::Frame) -> Vec<String> {
    use rxing::{BarcodeFormat, DecodeHints};
    if f.w == 0 || f.h == 0 || f.rgba.len() < (f.w * f.h * 4) as usize {
        return Vec::new();
    }
    let luma: Vec<u8> = f.rgba.chunks_exact(4).map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8).collect();
    let mut hints = DecodeHints {
        PossibleFormats: Some([BarcodeFormat::QR_CODE].into_iter().collect()),
        TryHarder: Some(true),
        AlsoInverted: Some(true),
        ..Default::default()
    };
    let mut found = rxing::helpers::detect_multiple_in_luma_with_hints(luma, f.w, f.h, &mut hints).unwrap_or_default();
    found.sort_by(|a, b| {
        let k = |r: &rxing::RXingResult| r.getPoints().first().map(|p| (p.y as i32 / 64, p.x as i32)).unwrap_or_default();
        k(a).cmp(&k(b))
    });
    let mut out: Vec<String> = Vec::new();
    for r in found {
        let t = r.getText().trim().to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// `(x, y, w, h)` of `f`, clamped to the picture.
pub fn crop(f: &crate::application::ports::Frame, x: u32, y: u32, w: u32, h: u32) -> crate::application::ports::Frame {
    let x = x.min(f.w.saturating_sub(1));
    let y = y.min(f.h.saturating_sub(1));
    let (w, h) = (w.clamp(1, f.w - x), h.clamp(1, f.h - y));
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let s = ((row * f.w + x) * 4) as usize;
        rgba.extend_from_slice(&f.rgba[s..s + (w * 4) as usize]);
    }
    crate::application::ports::Frame { w, h, rgba }
}

/// A GPUI image of `f` no wider or taller than `max` px (box-sampled), for the scan frame.
/// `mirror` flips it left to right (the camera preview).
pub fn thumbnail(f: &crate::application::ports::Frame, max: u32, mirror: bool) -> std::sync::Arc<gpui::RenderImage> {
    let k = f.w.max(f.h).div_ceil(max.max(1)).max(1);
    let (w, h) = ((f.w / k).max(1), (f.h / k).max(1));
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 4];
            for dy in 0..k {
                for dx in 0..k {
                    let s = (((y * k + dy).min(f.h - 1) * f.w + (x * k + dx).min(f.w - 1)) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += f.rgba[s + c] as u32;
                    }
                }
            }
            let d = ((y * w + if mirror { w - 1 - x } else { x }) * 4) as usize;
            let n = k * k;
            bgra[d] = (acc[2] / n) as u8;
            bgra[d + 1] = (acc[1] / n) as u8;
            bgra[d + 2] = (acc[0] / n) as u8;
            bgra[d + 3] = 255;
        }
    }
    let buf = image::RgbaImage::from_raw(w, h, bgra).expect("sized");
    std::sync::Arc::new(gpui::RenderImage::new([image::Frame::new(buf)]))
}

#[cfg(any(test, feature = "fixtures"))]
impl Qr {
    /// Draws the code (no logo hole, black on white, 4-module quiet zone) into `f` at `(x, y)`.
    pub fn paint(&self, f: &mut crate::application::ports::Frame, x: u32, y: u32, scale: u32) {
        let size = (self.n + 8) * scale;
        for py in 0..size {
            for px in 0..size {
                let (mx, my) = ((px / scale) as i64 - 4, (py / scale) as i64 - 4);
                let dark = mx >= 0 && my >= 0 && (mx as u32) < self.n && (my as u32) < self.n && self.dark[(my as u32 * self.n + mx as u32) as usize];
                let (fx, fy) = (x + px, y + py);
                if fx < f.w && fy < f.h {
                    let i = ((fy * f.w + fx) * 4) as usize;
                    let v = if dark { 0x0B } else { 0xFF };
                    f.rgba[i..i + 4].copy_from_slice(&[v, v, v, 255]);
                }
            }
        }
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;
    use crate::application::ports::Frame;

    #[test]
    fn finds_every_code_on_a_screen() {
        let mut f = Frame { w: 900, h: 500, rgba: vec![60; 900 * 500 * 4] };
        let parts = foxy_core::share::qr_parts(&"foxy://import?v=1&d=".repeat(30));
        for (i, p) in parts.iter().take(2).enumerate() {
            Qr::encode(p).unwrap().paint(&mut f, 40 + i as u32 * 430, 40, 3);
        }
        assert_eq!(decode(&f), parts[..2].to_vec());
        let c = crop(&f, 0, 0, 450, 500);
        assert_eq!(decode(&c), parts[..1].to_vec());
    }

    #[test]
    fn saves_every_part_in_one_image() {
        let parts = foxy_core::share::qr_parts(&"foxy://import?v=1&d=".repeat(30));
        let codes: Vec<(Qr, String)> = parts.iter().map(|p| (Qr::encode(p).unwrap(), "Foxy link · part 1 of 2".into())).collect();
        let png = png_parts(&codes, 4);
        assert_eq!(&png[1..4], b"PNG");
        // the stacked image reads back as every part
        let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png);
        if let Ok(img) = img {
            let rgba = img.to_rgba8();
            let f = Frame { w: rgba.width(), h: rgba.height(), rgba: rgba.into_raw() };
            assert_eq!(decode(&f), parts);
        }
    }
}

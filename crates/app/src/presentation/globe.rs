//! The dotted globe: a 2.2° lat/lon grid of land dots,
//! sparse sea specks, a faint far side, a 1px outline, R = 165 in a 380×380 box. Its own view with its own
//! 30 fps timer (never request_animation_frame), so a tick redraws only the globe. The timer runs only while
//! the globe moves: it stops when connected (still globe), when the window is inactive or hidden, and with
//! reduced motion. All dots are painted inside one `paint_layer`.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use country_boundaries::{BOUNDARIES_ODBL_60X30, CountryBoundaries, LatLon};
use gpui::{Bounds, Context, Hsla, PaintQuad, Pixels, Rgba, Task, Window, canvas, div, point, prelude::*, px, size};

const FRAME: Duration = Duration::from_millis(33);
/// Radians per second (0.0025 and 0.01 per 60 Hz frame).
const SPIN_IDLE: f32 = 0.15;
const SPIN_CONNECTING: f32 = 0.6;
const TILT: f32 = 0.35;
/// Globe radius in a 380 px box.
const R: f32 = 165.;
pub const BOX: f32 = 380.;

#[derive(Clone, Debug, PartialEq)]
pub enum GlobeState {
    Idle,
    Connecting,
    /// Faces the server's position (or its country's centre) and highlights its country.
    Connected { position: Option<(f32, f32)>, country: String },
    Error,
}

pub struct Globe {
    state: GlobeState,
    /// Radians added to longitude, and the tilt.
    ang: f32,
    tilt: f32,
    highlight: Arc<Vec<(f32, f32)>>,
    pin: bool,
    active: bool,
    visible: bool,
    reduce_motion: bool,
    dark: bool,
    tick: Option<Task<()>>,
}

fn boundaries() -> &'static CountryBoundaries {
    static B: OnceLock<CountryBoundaries> = OnceLock::new();
    B.get_or_init(|| CountryBoundaries::from_reader(BOUNDARIES_ODBL_60X30).expect("bundled boundaries"))
}

fn country_at(lat: f32, lon: f32) -> Option<&'static str> {
    let ll = LatLon::new(lat as f64, lon as f64).ok()?;
    boundaries().ids(ll).into_iter().find(|id| id.len() == 2)
}

/// Grid points (lat, lon in degrees) `step` apart, longitude spacing widened towards the poles.
fn grid(step: f32) -> impl Iterator<Item = (f32, f32)> {
    let mut lat = -84f32;
    std::iter::from_fn(move || {
        if lat > 84. {
            return None;
        }
        let la = lat;
        lat += step;
        let lstep = step / la.to_radians().cos().max(0.2);
        let n = (360. / lstep).ceil() as usize;
        Some((0..n).map(move |i| (la, -180. + i as f32 * lstep)))
    })
    .flatten()
}

/// (land, sea) dots in radians.
fn dots() -> &'static (Vec<(f32, f32)>, Vec<(f32, f32)>) {
    static D: OnceLock<(Vec<(f32, f32)>, Vec<(f32, f32)>)> = OnceLock::new();
    D.get_or_init(|| {
        let (mut land, mut sea) = (Vec::new(), Vec::new());
        for (lat, lon) in grid(2.2) {
            let p = (lat.to_radians(), lon.to_radians());
            if country_at(lat, lon).is_some() {
                land.push(p);
            } else if ((lat + lon) / 2.2).round().rem_euclid(3.) == 0. {
                sea.push(p);
            }
        }
        (land, sea)
    })
}

impl Globe {
    pub fn new(dark: bool, reduce_motion: bool, cx: &mut Context<Self>) -> Self {
        let _ = dots();
        let mut g = Globe {
            state: GlobeState::Idle,
            ang: (-10f32).to_radians(),
            tilt: TILT,
            highlight: Arc::default(),
            pin: false,
            active: true,
            visible: true,
            reduce_motion,
            dark,
            tick: None,
        };
        g.retick(cx);
        g
    }

    pub fn set_state(&mut self, state: GlobeState, cx: &mut Context<Self>) {
        if self.state == state {
            return;
        }
        self.pin = false;
        self.highlight = Arc::default();
        if let GlobeState::Connected { position, country } = &state {
            let code = country.to_uppercase();
            let highlight: Vec<(f32, f32)> = grid(0.8)
                .filter(|&(la, lo)| country_at(la, lo) == Some(code.as_str()))
                .map(|(la, lo)| (la.to_radians(), lo.to_radians()))
                .collect();
            let centre = position.map(|(la, lo)| (la.to_radians(), lo.to_radians())).or_else(|| centre(&highlight));
            if let Some((lat, lon)) = centre {
                self.ang = -lon;
                self.tilt = lat;
                self.pin = true;
            }
            self.highlight = Arc::new(highlight);
        } else {
            self.tilt = TILT;
        }
        self.state = state;
        self.retick(cx);
        cx.notify();
    }

    pub fn set_window(&mut self, active: bool, visible: bool, cx: &mut Context<Self>) {
        self.active = active;
        self.visible = visible;
        self.retick(cx);
    }

    pub fn set_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.dark = dark;
        cx.notify();
    }

    fn spin(&self) -> Option<f32> {
        if !self.active || !self.visible || self.reduce_motion {
            return None;
        }
        match self.state {
            GlobeState::Idle | GlobeState::Error => Some(SPIN_IDLE),
            GlobeState::Connecting => Some(SPIN_CONNECTING),
            GlobeState::Connected { .. } => None,
        }
    }

    /// Runs the 30 fps timer only while the globe moves.
    fn retick(&mut self, cx: &mut Context<Self>) {
        let Some(speed) = self.spin() else {
            self.tick = None;
            return;
        };
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let ok = this.update(cx, |g, cx| {
                    g.ang += speed * FRAME.as_secs_f32();
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        }));
    }

    /// Dot colour per state.
    fn rgb(&self) -> [u8; 3] {
        let l = !self.dark;
        match self.state {
            GlobeState::Connected { .. } => if l { [10, 150, 70] } else { [110, 231, 160] },
            GlobeState::Connecting => if l { [190, 54, 0] } else { [252, 120, 82] },
            GlobeState::Error => if l { [201, 35, 35] } else { [253, 116, 103] },
            GlobeState::Idle => if l { [89, 105, 126] } else { [146, 160, 179] },
        }
    }
}

/// The mean direction of a country's dots, as (lat, lon) in radians.
fn centre(points: &[(f32, f32)]) -> Option<(f32, f32)> {
    let s = points.iter().fold([0f32; 3], |a, &(la, lo)| [a[0] + la.cos() * lo.sin(), a[1] + la.sin(), a[2] + la.cos() * lo.cos()]);
    let n = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
    (n > 1e-6).then(|| ((s[1] / n).asin(), s[0].atan2(s[2])))
}

fn colour(rgb: [u8; 3], a: f32) -> Hsla {
    gpui::rgb_to_hsla(Rgba::new(rgb[0] as f32 / 255., rgb[1] as f32 / 255., rgb[2] as f32 / 255., a))
}

struct Frame {
    ang: f32,
    tilt: f32,
    rgb: [u8; 3],
    light: bool,
    highlight: Arc<Vec<(f32, f32)>>,
    pin: bool,
}

fn circle(window: &mut Window, x: Pixels, y: Pixels, r: f32, color: Hsla) {
    let d = px(r * 2.);
    window.paint_quad(PaintQuad::new(Bounds::new(point(x - px(r), y - px(r)), size(d, d))).corner_radii(px(r)).background(color));
}

fn paint(bounds: Bounds<Pixels>, f: &Frame, window: &mut Window) {
    let c = bounds.center();
    let (ct, st) = (f.tilt.cos(), f.tilt.sin());
    let proj = |la: f32, lo: f32| {
        let l = lo + f.ang;
        let (x, y, z) = (la.cos() * l.sin(), la.sin(), la.cos() * l.cos());
        (c.x + px(x * R), c.y - px((y * ct - z * st) * R), y * st + z * ct)
    };
    window.paint_quad(
        PaintQuad::new(Bounds::new(point(c.x - px(R), c.y - px(R)), size(px(2. * R), px(2. * R))))
            .corner_radii(px(R))
            .border_widths(px(1.))
            .border_color(colour(f.rgb, if f.light { 0.18 } else { 0.14 })),
    );
    let (land, sea) = dots();
    for &(la, lo) in sea {
        let (x, y, z) = proj(la, lo);
        if z > 0. {
            window.paint_quad(PaintQuad::new(Bounds::new(point(x - px(0.5), y - px(0.5)), size(px(1.), px(1.)))).background(colour(f.rgb, 0.07 * z)));
        }
    }
    let k = if f.light { 0.95 } else { 1. };
    for &(la, lo) in land {
        let (x, y, z) = proj(la, lo);
        let (a, r) = if z > 0. { (0.25 + 0.65 * z, 1. + 0.6 * z) } else { (0.04 + 0.06 * (1. + z), 0.7) };
        circle(window, x, y, r, colour(f.rgb, a * k));
    }
    let hl = if f.light { [5, 120, 55] } else { [134, 239, 172] };
    for &(la, lo) in f.highlight.iter() {
        let (x, y, z) = proj(la, lo);
        if z > 0. {
            circle(window, x, y, 1.9, colour(hl, 0.95));
        }
    }
    if f.pin {
        // The server faces the viewer, so the pin is at the centre. Static: the globe doesn't animate when
        // connected (no pulse).
        let ring = px(5.5 * 2. + 2.);
        window.paint_quad(
            PaintQuad::new(Bounds::new(point(c.x - ring / 2., c.y - ring / 2.), size(ring, ring)))
                .corner_radii(ring / 2.)
                .border_widths(px(2.))
                .border_color(colour([0x22, 0xc5, 0x5e], 1.)),
        );
        circle(window, c.x, c.y, 3.6, if f.light { colour([0x05, 0x2e, 0x16], 1.) } else { colour([255, 255, 255], 1.) });
    }
}

impl Render for Globe {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let frame = Frame {
            ang: self.ang,
            tilt: self.tilt,
            rgb: self.rgb(),
            light: !self.dark,
            highlight: self.highlight.clone(),
            pin: self.pin,
        };
        div().id("globe").size_full().aria_hidden().child(
            canvas(|_, _, _| {}, move |bounds, _, window, _| window.paint_layer(bounds, |w| paint(bounds, &frame, w)))
                .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_has_land_and_sea() {
        let (land, sea) = dots();
        assert!(land.len() > 1000 && sea.len() > 500, "{} land, {} sea", land.len(), sea.len());
    }
}

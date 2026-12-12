//! The speed test card (idle, running gauge, results, failed). `ports::SpeedTest`
//! runs core's plan on a background thread; its live values are read ten times a second.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use foxy_core::speedtest::SpeedResult;
use futures::future::{Either, select};
use gpui::{AnyElement, AnimationExt as _, Context, FontWeight, Role, SharedString, div, prelude::*, px, rgba};

use super::{
    panel::Panel,
    theme,
    widgets::{Icon, btn_glow, control, glass, icon},
};
use crate::application::ports::SpeedPhase;

#[derive(Default)]
pub enum Speed {
    #[default]
    Idle,
    /// Live values: phase, ping ms, download and upload bits per second.
    /// `pings`: latency samples so far; `since`: when this phase started (the progress bar).
    Running { phase: SpeedPhase, ping: Option<u64>, down: u64, up: u64, pings: u32, since: Instant, cancel: Arc<AtomicBool> },
    /// The result, the server it went through (None: direct) and when.
    Done { r: SpeedResult, via: Option<String>, at: Instant },
    /// A catalog id (`speed-unreachable`, `speed-off`) or an error text.
    Failed(String),
}

type Live = (SpeedPhase, Option<u64>, u64, u64, u32);

/// The gauge's arcs (viewBox 220 x 165): outer = download, inner = upload: (start x, y, end x, radius).
const OUTER: (f32, f32, f32, f32) = (33.79, 148.0, 186.21, 88.);
const INNER: (f32, f32, f32, f32) = (51.11, 138.0, 168.89, 68.);

/// Paints `share` (0–1) of a gauge arc into `b` (viewBox 220 x 165 scaled to it) with round caps, as GPUI paths:
/// one SVG per live value grew GPUI's SVG cache without bound.
fn paint_arc(window: &mut gpui::Window, b: gpui::Bounds<gpui::Pixels>, a: (f32, f32, f32, f32), rtl: bool, width: f32, share: f32, color: gpui::Rgba) {
    use gpui::{PathBuilder, point, px};
    use std::f32::consts::PI;
    if share <= 0. {
        return;
    }
    // SVG's default "meet": the viewBox scales to fit and is centred (the box changes aspect while it grows)
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let k = (w / 220.).min(h / 165.);
    let b = gpui::Bounds::new(point(b.origin.x + px((w - 220. * k) / 2.), b.origin.y + px((h - 165. * k) / 2.)), b.size);
    let (cx, r, half) = (110., a.3, (a.2 - a.0) / 2.);
    let cy = a.1 - (r * r - half * half).sqrt();
    let t0 = (a.1 - cy).atan2(a.0 - cx);
    let total = 2. * PI - (t0 - (a.1 - cy).atan2(a.2 - cx));
    let sweep = share.min(1.) * total;
    // mirrored in RTL: start on the right, sweep the other way
    let at = |t: f32| {
        let x = cx + r * t.cos();
        let x = if rtl { 220. - x } else { x };
        point(b.origin.x + px(x * k), b.origin.y + px((cy + r * t.sin()) * k))
    };
    let (p0, p1) = (at(t0), at(t0 + sweep));
    // one stroke with round caps: separate cap discs blended twice over the translucent track
    let caps = gpui::StrokeOptions::default().with_line_width(width * k).with_line_cap(lyon_tessellation::LineCap::Round);
    let mut pb = PathBuilder::stroke(px(width * k)).with_style(gpui::PathStyle::Stroke(caps));
    pb.move_to(p0);
    pb.arc_to(point(px(r * k), px(r * k)), px(0.), sweep > PI, !rtl, p1);
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Share of the arc for `mbps` (a square-root scale, 100 Mb/s full).
fn frac(mbps: f32) -> f32 {
    (mbps.clamp(0., 100.) / 100.).sqrt()
}

fn mbps(bps: u64) -> f32 {
    bps as f32 / 1e6
}

/// The card's layout at one moment of a state change.
#[derive(Debug, PartialEq)]
pub(super) struct Motion {
    /// The gauge box (72 round button ↔ 250 x 188 gauge) and the row gap.
    pub w: f32,
    pub h: f32,
    pub gap: f32,
    /// The arcs and tracks, and the scale labels on them.
    pub svg: f32,
    pub labels: f32,
    /// The text / results column: width, opacity, physical x offset.
    pub res_w: f32,
    pub res_op: f32,
    pub res_x: f32,
    /// Retest's entry (foxyFade): opacity and scale.
    pub retest: f32,
}

/// Modes: 0 idle (or failed), 1 running, 2 done. `ms` since the change; every transition ends by 900 ms.
/// Limitation: a change mid-transition starts from the old end state, not from where it was (CSS would); fine for
/// a 0.6 s move.
pub(super) fn speed_motion(from: u8, to: u8, ms: f32) -> Motion {
    use super::widgets::motion::{ease, emphasized};
    // progress of a CSS transition with `delay` and `dur` (ms), eased
    let at = |delay: f32, dur: f32, e: fn(f32) -> f32| e(((ms - delay) / dur).clamp(0., 1.));
    let mix = |a: f32, b: f32, k: f32| a + (b - a) * k;
    let run = |m: u8| m == 1;
    let size = |m: u8| if run(m) { (250., 188.) } else { (72., 72.) };
    let res_w = |m: u8| [210., 0., 196.][m as usize];
    let on = |b: bool| if b { 1. } else { 0. };
    let (a, b) = (size(from), size(to));
    let grow = at(0., 600., emphasized);
    let r = at(500., 400., ease);
    Motion {
        w: mix(a.0, b.0, grow),
        h: mix(a.1, b.1, grow),
        gap: mix(on(!run(from)) * 16., on(!run(to)) * 16., grow),
        svg: mix(on(run(from)), on(run(to)), at(150., 400., ease)),
        labels: mix(on(from != 2), on(to != 2), at(0., 300., ease)),
        res_w: mix(res_w(from), res_w(to), grow),
        res_op: mix(on(!run(from)), on(!run(to)), at(200., 450., ease)),
        res_x: mix(on(run(from)) * 16., on(run(to)) * 16., at(100., 600., emphasized)),
        retest: if to == 2 && from != 2 { r } else { 1. },
    }
}

#[test]
fn motion_follows_the_design() {
    // settled states
    let idle = speed_motion(0, 0, 0.);
    assert_eq!((idle.w, idle.h, idle.gap, idle.svg, idle.res_w, idle.res_op, idle.res_x), (72., 72., 16., 0., 210., 1., 0.));
    let run = speed_motion(0, 1, 900.);
    assert_eq!((run.w, run.h, run.gap, run.svg, run.labels, run.res_w, run.res_op, run.res_x), (250., 188., 0., 1., 1., 0., 0., 16.));
    let done = speed_motion(1, 2, 900.);
    assert_eq!((done.w, done.svg, done.labels, done.res_w, done.res_op, done.res_x, done.retest), (72., 0., 0., 196., 1., 0., 1.));
    // the delays: arcs wait 0.15 s, results 0.2 s (opacity) and 0.1 s (slide), Retest 0.5 s
    let m = speed_motion(0, 1, 150.);
    assert_eq!(m.svg, 0.);
    assert!(m.w > 72. && m.w < 250.);
    let m = speed_motion(1, 2, 200.);
    assert_eq!((m.res_op, m.retest), (0., 0.));
    assert!(m.res_x < 16. && m.res_w > 0.);
    assert_eq!(speed_motion(1, 2, 500.).retest, 0.);
    assert!(speed_motion(1, 2, 700.).retest > 0.);
}

impl Panel {
    /// Starts the test (the card's button, the speed shortcut, the palette). Running: nothing.
    pub(super) fn run_speed(&mut self, cx: &mut Context<Self>) {
        if matches!(self.speed, Speed::Running { .. }) {
            return;
        }
        let Some(port) = self.ports.speed.clone() else {
            self.speed = Speed::Failed("speed-off".into());
            cx.notify();
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.speed = Speed::Running { phase: SpeedPhase::Ping, ping: None, down: 0, up: 0, pings: 0, since: Instant::now(), cancel: cancel.clone() };
        let live: Arc<Mutex<Live>> = Arc::new(Mutex::new((SpeedPhase::Ping, None, 0, 0, 0)));
        let via_at = |p: &Panel| (p.store.conn == crate::application::model::Conn::Connected).then(|| p.store.selected.as_ref().map(|s| s.name.clone())).flatten();
        let start = via_at(self);
        let (l2, c2) = (live.clone(), cancel.clone());
        let job = cx.background_spawn(async move {
            port.run(&c2, &move |ph, v| {
                let mut l = l2.lock().unwrap();
                l.0 = ph;
                match ph {
                    SpeedPhase::Ping => {
                        l.1 = Some(v);
                        l.4 += 1;
                    }
                    SpeedPhase::Download => l.2 = v,
                    SpeedPhase::Upload => l.3 = v,
                }
            })
        });
        self.speed_task = Some(cx.spawn(async move |this, cx| {
            let mut job = job;
            loop {
                let tick = cx.background_executor().timer(Duration::from_millis(100));
                match select(&mut job, tick).await {
                    Either::Left((r, _)) => {
                        let _ = this.update(cx, |this, cx| {
                            // the server it went through; a session that changed mid-run makes it unknown
                            let via = if via_at(this) == start { start.clone() } else { None };
                            this.speed = match r {
                                Ok((_, r)) => Speed::Done { r, via, at: Instant::now() },
                                Err(_) if cancel.load(Ordering::Relaxed) => Speed::Idle,
                                Err(e) => Speed::Failed(format!("{e:#}")),
                            };
                            cx.notify();
                        });
                        break;
                    }
                    Either::Right(_) => {
                        let v = *live.lock().unwrap();
                        let alive = this.update(cx, |this, cx| {
                            if let Speed::Running { phase, ping, down, up, pings, since, .. } = &mut this.speed {
                                if *phase != v.0 {
                                    *since = Instant::now();
                                }
                                (*phase, *ping, *down, *up, *pings) = v;
                            }
                            cx.notify();
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                }
            }
        }));
        cx.notify();
    }

    pub(super) fn cancel_speed(&mut self, cx: &mut Context<Self>) {
        if let Speed::Running { cancel, .. } = &self.speed {
            cancel.store(true, Ordering::Relaxed);
        }
        self.speed = Speed::Idle;
        cx.notify();
    }

    fn speed_when(&self, at: Instant) -> String {
        match at.elapsed().as_secs() / 60 {
            0 => self.s.t("ui-speed-now"),
            n if n < 60 => self.s.t_with("ui-speed-min-ago", &[("n", &self.s.num(&n.to_string()))]),
            n => self.s.t_with("ui-speed-h-ago", &[("n", &self.s.num(&(n / 60).to_string()))]),
        }
    }

    /// The card's motion now: stamps a state change on the first render after it (Running, Done or Idle set
    /// anywhere), and whether a transition still plays. Reduced motion jumps to the end.
    fn speed_motion_now(&self, reduce: bool) -> (Motion, Option<usize>) {
        let mode = match self.speed {
            Speed::Running { .. } => 1,
            Speed::Done { .. } => 2,
            _ => 0,
        };
        let (last, mut from, mut at) = self.speed_anim.get();
        if mode != last {
            (from, at) = (last, Some(Instant::now()));
            self.speed_anim.set((mode, from, at));
        }
        let ms = match at {
            Some(at) if !reduce => at.elapsed().as_secs_f32() * 1000.,
            _ => f32::INFINITY,
        };
        (speed_motion(from, mode, ms), (ms < 900.).then_some(usize::from(from) * 3 + usize::from(mode)))
    }

    pub(super) fn speed_card(&self, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let note = match &self.speed {
            Speed::Done { via: Some(name), at, .. } => s.t_with("ui-speed-note-through", &[("name", name), ("when", &self.speed_when(*at))]),
            Speed::Done { via: None, at, .. } => s.t_with("ui-speed-note-direct-done", &[("when", &self.speed_when(*at))]),
            _ if on => s.t("ui-speed-note-tunnel"),
            _ => s.t("ui-speed-note-direct"),
        };
        let title = s.t("ui-speed-title");
        let (m, playing) = self.speed_motion_now(cx.reduce_motion());
        // the arcs: live values while running, the result while done (they fade out holding it), empty when idle
        let (d, u) = match &self.speed {
            Speed::Running { down, up, .. } => (mbps(*down), mbps(*up)),
            Speed::Done { r, .. } => (r.down_bps.map_or(0., mbps), r.up_bps.map_or(0., mbps)),
            _ => (0., 0.),
        };
        let running = matches!(self.speed, Speed::Running { .. });
        let (arcs, easing) = self.speed_arcs(frac(d), frac(u), cx.reduce_motion());
        // one row: the gauge box (button <-> gauge) and the text / results column
        let row = div()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(m.gap))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .child(self.speed_gauge(d, u, arcs, &m, cx))
                    .when(running, |c| c.child(self.speed_legend())),
            )
            .child(
                // a fixed-width inner, so the text doesn't re-wrap while the column's width moves
                div()
                    .flex_none()
                    .overflow_hidden()
                    .w(px(m.res_w))
                    // (opacity draws as a viewport layer: only while it fades, and never over the empty column)
                    .when(m.res_op < 1. && !running, |d| d.opacity(m.res_op))
                    .relative()
                    .left(px(m.res_x))
                    .child(match &self.speed {
                        Speed::Idle | Speed::Failed(_) => self.speed_idle(on),
                        Speed::Done { r, .. } => self.speed_done(r),
                        Speed::Running { .. } => div().into_any_element(),
                    }),
            );
        let bar = match &self.speed {
            Speed::Running { phase, pings, since, .. } => {
                let ms = since.elapsed().as_millis() as u64;
                // reduced motion: the bar steps once a second
                let ms = if cx.reduce_motion() { ms / 1000 * 1000 } else { ms };
                let (fill, left) = speed_progress(*phase, *pings, ms);
                Some(self.speed_bar(*phase, fill, left))
            }
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().id("speed-title").role(Role::Heading).aria_label(title.clone()).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_size(px(11.)).text_color(t.muted).child(note)),
            )
            .child(glass(t).rounded(px(18.)).pt(px(16.)).px(px(12.)).pb(px(14.)).flex().flex_col().items_center().gap(px(12.)).child(row).children(bar))
            // keeps frames coming while a transition plays (each frame re-renders the panel, which re-reads the clock)
            .when_some(playing, |d, id| d.child(div().absolute().with_animation(("speed-tick", id), gpui::Animation::new(Duration::from_millis(900)), |d, _| d)))
            // frames while the arcs still ease toward the live values
            .when(easing, |d| d.child(div().absolute().with_animation("speed-ease", gpui::Animation::new(Duration::from_millis(1000)).repeat(), |d, _| d)))
            .into_any_element()
    }

    /// The 72 px round button of the idle and done states.
    fn speed_button(&self, id: &'static str, label: String, ic: Icon, size: f32, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let t = &self.theme;
        control(id, Role::Button, label, t)
            .track_focus(&self.speed_focus)
            .size(px(72.))
            .flex_none()
            .rounded_full()
            .border(px(1.5))
            .border_color(t.muted)
            .shadow(btn_glow(t))
            .flex()
            .items_center()
            .justify_center()
            .child(icon(ic, size, t.fg))
            .on_click(cx.listener(|this, _, _, cx| this.run_speed(cx)))
    }

    fn speed_idle(&self, on: bool) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let (title, sub, fg) = match &self.speed {
            Speed::Failed(e) if e.contains(foxy_core::speedtest::SPEED_OFF) => (s.t("ui-speed-off-title"), self.ports.catalog.text(foxy_core::speedtest::SPEED_OFF), t.err),
            Speed::Failed(e) if e.contains(foxy_core::speedtest::SPEED_UNREACHABLE) => (s.t("ui-speed-fail-title"), s.t("ui-speed-fail-sub"), t.err),
            Speed::Failed(e) => (s.t("ui-speed-failed"), e.clone(), t.err),
            _ => (s.t("ui-speed-check"), s.t(if on { "ui-speed-sub-tunnel" } else { "ui-speed-sub-direct" }), t.fg),
        };
        let failed = matches!(self.speed, Speed::Failed(_));
        div()
            .id("speed-text")
            .when(failed, |d| d.role(Role::Alert).aria_label(format!("{title}. {sub}")))
            .w(px(210.))
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(fg).child(title))
            .child(div().text_size(px(12.)).line_height(px(17.4)).text_color(t.muted).child(sub))
            .into_any_element()
    }

    /// The box that is the 72 px button when idle or done and grows into the 240 degree dual-arc gauge while running.
    /// The arcs eased toward `(down, up)` (gauge fractions): a critically damped follow, so a jumpy sample glides
    /// instead of snapping. Returns them and whether they are still moving. The digits stay raw.
    fn speed_arcs(&self, down: f32, up: f32, reduce: bool) -> ((f32, f32), bool) {
        const TAU: f32 = 0.25; // seconds to cover ~63 % of the gap
        let (d0, u0, at) = self.speed_ease.get();
        let now = Instant::now();
        let k = match at {
            Some(at) if !reduce => 1. - (-at.elapsed().as_secs_f32() / TAU).exp(),
            _ => 1.,
        };
        let (d1, u1) = (d0 + (down - d0) * k, u0 + (up - u0) * k);
        self.speed_ease.set((d1, u1, Some(now)));
        ((d1, u1), (down - d1).abs() > 0.002 || (up - u1).abs() > 0.002)
    }

    fn speed_gauge(&self, d: f32, u: f32, arcs: (f32, f32), m: &Motion, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let rtl = s.rtl();
        let dark = t.dark_mode();
        let track = if dark { rgba(0xe3e8ef29) } else { rgba(0x1d27361a) };
        // the tracks' glow (a CSS drop-shadow of the translucent track): GPUI has no filters,
        // so two wider, fainter strokes under each track stand in for its two blurs
        let glow = if dark { [(10., rgba(0xe3e8ef05)), (28., rgba(0xe3e8ef02))] } else { [(4., rgba(0x1d273605)), (20., rgba(0x1d273602))] };
        // scale labels at fixed spots in the viewBox (220 x 165); 100 sits on the left in RTL
        let marks = ["0", "6", "25", "56", "100"];
        let spots = [(22.53, 157.5), (22.53, 56.5), (110., 6.), (197.47, 56.5), (197.47, 157.5)];
        let label_c = gpui::Rgba::new(t.muted.red, t.muted.green, t.muted.blue, t.muted.alpha * m.svg * m.labels);
        let labels = spots.iter().enumerate().map(|(i, (x, y))| {
            let mk = if rtl { marks[4 - i] } else { marks[i] };
            div()
                .absolute()
                .left(gpui::relative(x / 220.))
                .top(gpui::relative(y / 165.))
                .ml(px(-15.))
                .mt(px(-9.))
                .w(px(30.))
                .flex()
                .justify_center()
                .font_family(theme::MONO)
                .text_size(px(9.))
                .text_color(label_c)
                .child(s.num(mk))
        });
        let center: AnyElement = match &self.speed {
            Speed::Idle | Speed::Failed(_) => div().absolute().inset_0().flex().items_center().justify_center().child(self.speed_button("speed", s.t("ui-speed-start"), Icon::Speed, 28., cx)).into_any_element(),
            // foxyFade: 0.4 s after 0.5 s, from 80 % and transparent
            Speed::Done { .. } => div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(self.speed_button("speed", s.t("ui-speed-retest"), Icon::Refresh, 26., cx).size(px(72. * (0.8 + 0.2 * m.retest))).when(m.retest < 1., |b| b.opacity(m.retest)))
                .into_any_element(),
            Speed::Running { phase, ping, .. } => self.speed_live(*phase, *ping, d, u, cx),
        };
        div()
            .id("speed-gauge")
            .relative()
            .flex_none()
            .w(px(m.w))
            .h(px(m.h))
            // the arcs exist only while visible
            .when(m.svg > 0., |g| g.child(
                div()
                    .id("g")
                    .aria_hidden()
                    .absolute()
                    .inset_0()
                    .child({
                        // the fade goes into each colour's alpha, not a parent opacity layer: paths aren't
                        // guaranteed to draw inside this GPUI's opacity groups
                        let op = m.svg;
                        let fade = move |c: gpui::Rgba| gpui::Rgba::new(c.red, c.green, c.blue, c.alpha * op);
                        let (down_c, up_c, track) = (fade(t.brand_fg), fade(t.upload), fade(track));
                        let glow = glow.map(|(w, c)| (w, fade(c)));
                        gpui::canvas(|_, _, _| {}, move |b, _, window, _| {
                            for (grow, c) in glow {
                                paint_arc(window, b, OUTER, rtl, 11. + grow, 1., c);
                                paint_arc(window, b, INNER, rtl, 8. + grow, 1., c);
                            }
                            paint_arc(window, b, OUTER, rtl, 11., 1., track);
                            paint_arc(window, b, INNER, rtl, 8., 1., track);
                            paint_arc(window, b, OUTER, rtl, 11., arcs.0, down_c);
                            paint_arc(window, b, INNER, rtl, 8., arcs.1, up_c);
                        })
                        .absolute()
                        .inset_0()
                    })
                    .when(m.labels > 0., |d| d.child(div().absolute().inset_0().children(labels))),
            ))
            .child(center)
            .into_any_element()
    }

    /// The gauge's centre while running: phase, down big, up smaller, Cancel; centred at 63 % of the box's height.
    fn speed_live(&self, phase: SpeedPhase, ping: Option<u64>, d: f32, u: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let latin = !s.rtl();
        let phase_label = match phase {
            SpeedPhase::Ping => s.t("ui-speed-phase-ping"),
            SpeedPhase::Download => s.t("ui-speed-phase-down"),
            SpeedPhase::Upload => s.t("ui-speed-phase-up"),
        };
        let num = |v: f32| s.num(&format!("{v:.1}"));
        let live = format!("↓ {} ↑ {} {}{}", num(d), num(u), s.t("ui-unit-mbps"), ping.map_or(String::new(), |p| format!(", {} {}", s.num(&p.to_string()), s.t("ui-unit-ms"))));
        div()
            .id("speed-live")
            .absolute()
            .top_0()
            // the full gauge width centred on the box, so the text doesn't wrap while the box grows from 72 px
            .left(gpui::relative(0.5))
            .ml(px(-125.))
            .w(px(250.))
            // 2 x 63 % tall from the top with its content centred: the middle sits at 63 % (a translateY(-50%))
            .h(gpui::relative(1.26))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            // letter spacing only in Latin script: it would pull Persian's joined letters apart
            .child(div().id("speed-phase").role(Role::Status).aria_label(phase_label.clone()).text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).when(latin, |d| d.letter_spacing(px(0.8))).text_color(t.muted).child(phase_label))
            .child(
                div()
                    .id("speed-values")
                    .role(Role::Group)
                    .aria_label(live)
                    .text_size(px(30.))
                    .font_weight(FontWeight::BOLD)
                    .line_height(px(33.))
                    .when(latin, |d| d.letter_spacing(px(-0.9)))
                    .font_features(super::main_screen::tabular())
                    .text_color(t.brand_fg)
                    .child(format!("↓ {}", num(d))),
            )
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).font_features(super::main_screen::tabular()).text_color(t.upload).child(format!("↑ {}", num(u))))
            .child(
                control("speed-cancel", Role::Button, s.t("ui-cancel"), t)
                    .track_focus(&self.speed_focus)
                    .mt(px(4.))
                    .px(px(6.))
                    .min_h(px(24.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.fg2)
                    .underline()
                    .child(s.t("ui-cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_speed(cx))),
            )
            .into_any_element()
    }

    /// Download / Upload swatches under the running gauge.
    fn speed_legend(&self) -> impl IntoElement {
        let t = &self.theme;
        let s = &self.s;
        let legend = |c: gpui::Rgba, label: String| div().flex().items_center().gap(px(5.)).child(div().w(px(10.)).h(px(3.)).rounded(px(2.)).bg(c)).child(label);
        div()
            .id("speed-legend")
            .aria_hidden()
            .flex()
            .gap(px(14.))
            .text_size(px(11.))
            .text_color(t.muted)
            .child(legend(t.brand_fg, s.t("ui-speed-legend-down")))
            .child(legend(t.upload, s.t("ui-speed-legend-up")))
    }

    fn speed_done(&self, r: &SpeedResult) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let latin = !s.rtl();
        let dash = || "—".to_string();
        let said = |v: &str| if v == "—" { s.t("ui-speed-not-measured") } else { v.to_string() };
        let tiles = [
            ("ui-speed-res-down", r.down_bps.map_or_else(dash, |b| s.num(&format!("{:.1}", mbps(b)))), "ui-unit-mbps", t.brand_fg),
            ("ui-speed-res-up", r.up_bps.map_or_else(dash, |b| s.num(&format!("{:.1}", mbps(b)))), "ui-unit-mbps", t.upload),
            ("ui-speed-res-ping", r.ping_ms.map_or_else(dash, |p| s.num(&p.to_string())), "ui-unit-ms", t.muted),
            ("ui-speed-res-jitter", r.jitter_ms.map_or_else(dash, |p| s.num(&p.to_string())), "ui-unit-ms", t.muted),
        ];
        let tile = |(k, v, unit, c): (&str, String, &str, gpui::Rgba)| {
            let (k, unit) = (s.t(k), s.t(unit));
            div()
                .id(SharedString::from(format!("speed-res-{k}")))
                .role(Role::Group)
                .aria_label(format!("{k} {} {unit}", said(&v)))
                .w(px(95.))
                .py(px(8.))
                .px(px(10.))
                .rounded(px(12.))
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(div().text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).when(latin, |d| d.letter_spacing(px(0.5))).text_color(c).child(k))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).font_features(super::main_screen::tabular()).child(v))
                        .child(div().text_size(px(10.)).text_color(t.muted).child(format!(" {unit}"))),
                )
        };
        div().id("speed-results").role(Role::Status).aria_label(s.t("ui-speed-results")).w(px(196.)).flex().flex_wrap().gap(px(6.)).children(tiles.into_iter().map(tile)).into_any_element()
    }
}

/// Each segment's share of the bar: ping, download, upload.
const SEGMENTS: [f32; 3] = [0.10, 0.45, 0.45];

/// The progress bar's segment fills (0–1 each) and whole seconds of budget left. Ping counts samples; the
/// throughput phases are time-boxed, so they fill with the time spent in them; a finished phase is full.
pub(super) fn speed_progress(phase: SpeedPhase, pings: u32, in_phase_ms: u64) -> ([f32; 3], u64) {
    use foxy_core::speedtest::{LATENCY_SAMPLES, PHASE_BUDGET_MS};
    let budget = u64::from(PHASE_BUDGET_MS);
    let part = (in_phase_ms.min(budget) as f32) / budget as f32;
    let (fill, left_ms) = match phase {
        SpeedPhase::Ping => ([(pings as f32 / LATENCY_SAMPLES as f32).min(1.), 0., 0.], 2 * budget),
        SpeedPhase::Download => ([1., part, 0.], 2 * budget - in_phase_ms.min(budget)),
        SpeedPhase::Upload => ([1., 1., part], budget - in_phase_ms.min(budget)),
    };
    // never "0 s left" while it runs: a phase can finish a little after its budget
    (fill, left_ms.div_ceil(1000).max(1))
}

#[test]
fn progress_by_phase() {
    assert_eq!(speed_progress(SpeedPhase::Ping, 5, 400), ([0.5, 0., 0.], 16));
    assert_eq!(speed_progress(SpeedPhase::Download, 10, 2000), ([1., 0.25, 0.], 14));
    assert_eq!(speed_progress(SpeedPhase::Upload, 10, 9000), ([1., 1., 1.], 1));
    // overall value for the progressbar
    let (f, _) = speed_progress(SpeedPhase::Upload, 10, 4000);
    assert!((f.iter().zip(SEGMENTS).map(|(f, s)| f * s).sum::<f32>() - 0.775).abs() < 1e-6);
}

impl Panel {
    /// One overall bar under the gauge: three segments (ping 10 %, download 45 %, upload 45 %), the phase and the
    /// seconds left under it. A progressbar named by its value text; the phase Status (91) stays the announcement.
    fn speed_bar(&self, phase: SpeedPhase, fill: [f32; 3], left: u64) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let track = if t.dark_mode() { rgba(0xe3e8ef29) } else { rgba(0x1d27361a) };
        let name = s.t(match phase {
            SpeedPhase::Ping => "ui-speed-bar-ping",
            SpeedPhase::Download => "ui-speed-legend-down",
            SpeedPhase::Upload => "ui-speed-legend-up",
        });
        let n = s.num(&left.to_string());
        let value = fill.iter().zip(SEGMENTS).map(|(f, w)| f * w).sum::<f32>() * 100.;
        div()
            .id("speed-progress")
            .role(Role::ProgressIndicator)
            .aria_label(s.t("ui-speed-progress-label"))
            .aria_numeric_value(f64::from(value.round()))
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .aria_value(s.t_with("ui-speed-progress", &[("phase", &name), ("n", &n)]))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().id("speed-bar").aria_hidden().w_full().h(px(4.)).flex().gap(px(2.)).children(fill.into_iter().zip(SEGMENTS).map(|(f, w)| {
                div().w(gpui::relative(w)).h_full().rounded(px(2.)).bg(track).overflow_hidden().child(div().w(gpui::relative(f)).h_full().bg(t.fg))
            })))
            .child(
                div()
                    .id("speed-left")
                    .aria_hidden()
                    .flex()
                    .justify_between()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(name)
                    .child(div().font_features(super::main_screen::tabular()).child(s.t_with("ui-speed-left", &[("n", &n)]))),
            )
            .into_any_element()
    }
}

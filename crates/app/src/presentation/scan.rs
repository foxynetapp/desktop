//! Add › Scan a QR code: Screen and Camera tabs, the
//! 264 px frame, auto-scan of every monitor once a second, the in-frame area picker, the live camera preview and
//! multi-part Foxy QR progress. A scan lands in the Paste step, so it goes through the same `catalog.preview`.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use foxy_core::share::{PartEvent, PartSet, is_part};
use gpui::{
    AnyElement, Bounds, Context, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage,
    Role, Task, Window, AnimationExt as _, canvas, div, img, prelude::*, px, rgb, rgba, svg,
};

use super::{
    panel::{AddStep, Panel, Popup, Sheet},
    qr,
    share::svg_icon,
    widgets::{Icon, control, glass_strong, icon},
};
use crate::application::ports::Frame;

/// The frame's size (264 × 264, 22 px corners).
const BOX: f32 = 264.;
const SCREEN_ICON: &str = "M3 5h18v12H3zM8 21h8M12 17v4";
const CAMERA_ICON: &str = "M4 8h3l2-3h6l2 3h3v11H4zM12 17a4 4 0 1 0 0-8 4 4 0 0 0 0 8z";

/// The area picker: a frozen capture of one monitor shown in the frame, and the selection in frame pixels.
pub struct Picker {
    shot: Frame,
    thumb: Arc<RenderImage>,
    /// The capture's size in the frame (contained, centred).
    dw: f32,
    dh: f32,
    /// x, y, w, h within the shown capture.
    sel: [f32; 4],
    drag: Option<(f32, f32)>,
}

/// What the camera thread hands the UI.
#[derive(Default)]
struct Shared {
    img: Option<Arc<RenderImage>>,
    found: Vec<String>,
    error: Option<String>,
}

pub struct ScanState {
    pub camera: bool,
    pub monitors: Vec<String>,
    pub monitor: usize,
    pub cameras: Vec<String>,
    pub cam: usize,
    /// The status line: (text, alert); `None` = "Looking for a QR code…" (or "Starting the camera…").
    pub status: Option<(String, bool)>,
    /// Windows blocks camera access: the status offers its settings page.
    pub denied: bool,
    pub parts: PartSet,
    pub picker: Option<Picker>,
    preview: Option<Arc<RenderImage>>,
    stop: Arc<AtomicBool>,
    task: Option<Task<()>>,
    pub frame_focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl Panel {
    /// Starts the scanner when the QR step shows and stops it (camera off) when it doesn't (render, hide).
    pub(super) fn sync_scan(&mut self, visible: bool, cx: &mut Context<Self>) {
        let want = visible && self.sheet == Some(Sheet::Add) && self.add_step == AddStep::Qr;
        match (want, self.scan.is_some()) {
            (true, false) => {
                let ports = self.ports.clone();
                let monitors = ports.scanner.monitors().unwrap_or_default();
                let cameras = ports.scanner.cameras().unwrap_or_default();
                let last = ports.catalog.last_camera();
                let cam = cameras.iter().position(|c| Some(c) == last.as_ref()).unwrap_or(0);
                self.scan = Some(ScanState {
                    camera: false,
                    monitors,
                    monitor: 0,
                    cameras,
                    cam,
                    status: None,
                    denied: false,
                    parts: PartSet::default(),
                    picker: None,
                    preview: None,
                    stop: Arc::new(AtomicBool::new(false)),
                    task: None,
                    frame_focus: cx.focus_handle().tab_stop(true).tab_index(1),
                    bounds: Rc::new(Cell::new(Bounds::default())),
                });
                self.scan_restart(cx);
            }
            (false, true) => self.scan_stop(cx),
            _ => {}
        }
    }

    pub(super) fn scan_stop(&mut self, cx: &mut Context<Self>) {
        if let Some(mut s) = self.scan.take() {
            s.stop.store(true, Ordering::Relaxed);
            s.task = None;
            for i in s.preview.take().into_iter().chain(s.picker.take().map(|p| p.thumb)) {
                cx.drop_image(i, None);
            }
        }
    }

    /// (Re)starts the current tab's loop: screens every second, or the camera stream.
    fn scan_restart(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.scan.as_mut() else { return };
        s.stop.store(true, Ordering::Relaxed);
        s.stop = Arc::new(AtomicBool::new(false));
        s.denied = false;
        if let Some(i) = s.preview.take() {
            cx.drop_image(i, None);
        }
        let ports = self.ports.clone();
        let stop = s.stop.clone();
        if !s.camera {
            if s.picker.is_some() {
                s.task = None;
                return;
            }
            let n = s.monitors.len().max(1);
            s.task = Some(cx.spawn(async move |this, cx| {
                loop {
                    let p = ports.clone();
                    let found = cx
                        .background_spawn(async move {
                            let mut all = Vec::new();
                            for i in 0..n {
                                all.extend(qr::decode(&p.scanner.capture(i)?));
                            }
                            anyhow::Ok(all)
                        })
                        .await;
                    let go = this
                        .update(cx, |this, cx| match found {
                            Ok(texts) => this.scan_found(texts, cx),
                            Err(e) => {
                                let msg = this.s.t_with("ui-qr-capture-failed", &[("error", &format!("{e:#}"))]);
                                if let Some(s) = this.scan.as_mut() {
                                    s.status = Some((msg, true));
                                }
                                cx.notify();
                                true
                            }
                        })
                        .unwrap_or(false);
                    if !go {
                        return;
                    }
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
            }));
            return;
        }
        if s.cameras.is_empty() {
            s.status = Some((self.s.t("ui-qr-nocam"), true));
            s.task = None;
            return;
        }
        s.status = None;
        let i = s.cam.min(s.cameras.len() - 1);
        let shared = Arc::new(Mutex::new(Shared::default()));
        let sh = shared.clone();
        let st = stop.clone();
        std::thread::spawn(move || {
            let mut n = 0u64;
            let r = ports.scanner.stream(i, &st, &mut |f: Frame| {
                // the preview is mirrored like a mirror; decoding reads the frame as the camera sees it
                let thumb = qr::thumbnail(&f, 2 * BOX as u32, true);
                let found = if n.is_multiple_of(3) { qr::decode(&f) } else { Vec::new() };
                n += 1;
                let mut g = sh.lock().unwrap();
                g.img = Some(thumb);
                g.found.extend(found);
            });
            if let Err(e) = r {
                sh.lock().unwrap().error = Some(format!("{e:#}"));
            }
        });
        s.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(66)).await;
                let (img, found, error) = {
                    let mut g = shared.lock().unwrap();
                    (g.img.take(), std::mem::take(&mut g.found), g.error.take())
                };
                let go = this
                    .update(cx, |this, cx| {
                        if let Some(i) = img
                            && let Some(s) = this.scan.as_mut()
                            && let Some(old) = s.preview.replace(i)
                        {
                            cx.drop_image(old, None);
                        }
                        if let Some(e) = error {
                            let (msg, denied) = match e.as_str() {
                                "scan-camera-denied" => (this.s.t("ui-qr-denied"), true),
                                "scan-no-camera" => (this.s.t("ui-qr-nocam"), false),
                                e => (this.s.t_with("ui-qr-camera-failed", &[("error", e)]), false),
                            };
                            if let Some(s) = this.scan.as_mut() {
                                s.status = Some((msg, true));
                                s.denied = denied;
                            }
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        found.is_empty() || this.scan_found(found, cx)
                    })
                    .unwrap_or(false);
                if !go {
                    return;
                }
            }
        }));
    }

    /// Texts read from codes: parts go into the set, a joined set or plain codes finish the scan.
    /// `false` when the scan finished (the loop stops).
    fn scan_found(&mut self, texts: Vec<String>, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.scan.as_mut() else { return false };
        let mut plain = Vec::new();
        for t in texts {
            if !is_part(&t) {
                plain.push(t);
                continue;
            }
            let have_before = s.parts.have();
            match s.parts.push(&t) {
                PartEvent::Joined(text) => {
                    self.scan_done(text, cx);
                    return false;
                }
                PartEvent::Progress { have, n } if have != have_before || s.status.is_none() => {
                    s.status = Some((self.s.num(&self.s.t_with("ui-qr-part-progress", &[("have", &have.to_string()), ("n", &n.to_string())])), false));
                }
                PartEvent::NewSet { have, n } => {
                    s.status = Some((self.s.num(&self.s.t_with("ui-qr-new-set", &[("have", &have.to_string()), ("n", &n.to_string())])), false));
                }
                PartEvent::Mismatch => s.status = Some((self.s.t("ui-qr-mismatch"), true)),
                PartEvent::Newer => s.status = Some((self.s.t("ui-qr-newer"), true)),
                _ => {}
            }
        }
        cx.notify();
        if !plain.is_empty() && s.parts.n() > 0 {
            s.status = Some((self.s.t("ui-qr-not-in-set"), true));
        }
        // codes that aren't parts: one, or several joined like a pasted list
        if !plain.is_empty() && s.parts.n() == 0 {
            self.scan_done(plain.join("\n"), cx);
            return false;
        }
        true
    }

    fn scan_done(&mut self, text: String, cx: &mut Context<Self>) {
        self.scan_stop(cx);
        self.add_scanned = Some(text.clone());
        self.open_step(AddStep::Paste, cx);
        self.add_text.update(cx, |s, cx| s.emplace(&text, cx));
    }

    fn scan_tab(&mut self, camera: bool, cx: &mut Context<Self>) {
        let Some(s) = self.scan.as_mut() else { return };
        if s.camera == camera {
            return;
        }
        s.camera = camera;
        // parts carry over between the tabs
        s.status = None;
        if let Some(p) = s.picker.take() {
            cx.drop_image(p.thumb, None);
        }
        self.scan_restart(cx);
        cx.notify();
    }

    /// Enters the area picker on the chosen monitor's capture (auto-scan pauses), or scans the selection.
    fn scan_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scan.as_ref().is_some_and(|s| s.picker.is_some()) {
            self.scan_area(cx);
            return;
        }
        self.scan_capture(cx);
        if let Some(f) = self.scan.as_ref().filter(|s| s.picker.is_some()).map(|s| s.frame_focus.clone()) {
            window.focus(&f, cx);
        }
    }

    /// Freezes the chosen monitor into the picker (auto-scan pauses meanwhile).
    fn scan_capture(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.scan.as_mut() else { return };
        s.stop.store(true, Ordering::Relaxed);
        s.task = None;
        let shot = match self.ports.scanner.capture(s.monitor) {
            Ok(f) => f,
            Err(e) => {
                s.status = Some((self.s.t_with("ui-qr-capture-failed", &[("error", &format!("{e:#}"))]), true));
                cx.notify();
                return;
            }
        };
        let k = (BOX / shot.w as f32).min(BOX / shot.h as f32);
        let (dw, dh) = (shot.w as f32 * k, shot.h as f32 * k);
        let side = dw.min(dh) * 0.5;
        let thumb = qr::thumbnail(&shot, 2 * BOX as u32, false);
        s.picker = Some(Picker { shot, thumb, dw, dh, sel: [(dw - side) / 2., (dh - side) / 2., side, side], drag: None });
        s.status = None;
        cx.notify();
    }

    fn scan_leave_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.scan.as_mut().and_then(|s| s.picker.take()) {
            cx.drop_image(p.thumb, None);
        }
        self.scan_restart(cx);
        cx.notify();
    }

    /// Decodes the selection at the capture's full resolution.
    fn scan_area(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.scan.as_ref().and_then(|s| s.picker.as_ref()) else { return };
        let k = p.shot.w as f32 / p.dw;
        let [x, y, w, h] = p.sel.map(|v| (v * k).round().max(0.) as u32);
        let texts = qr::decode(&qr::crop(&p.shot, x, y, w, h));
        if texts.is_empty() {
            if let Some(s) = self.scan.as_mut() {
                s.status = Some((self.s.t("ui-qr-none-in-area"), true));
            }
            cx.notify();
            return;
        }
        if self.scan_found(texts, cx) {
            // parts are still missing: back to auto-scan for the rest
            self.scan_leave_picker(cx);
        }
    }

    fn picker_keys(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(p) = self.scan.as_mut().and_then(|s| s.picker.as_mut()) else { return };
        if p.drag.is_some() {
            return;
        }
        let m = &ev.keystroke.modifiers;
        let step = if m.control { 1. } else { 8. };
        let rtl = self.s.rtl();
        let (dx, dy) = match ev.keystroke.key.as_str() {
            "left" => (if rtl { step } else { -step }, 0.),
            "right" => (if rtl { -step } else { step }, 0.),
            "up" => (0., -step),
            "down" => (0., step),
            "enter" | "space" => {
                cx.stop_propagation();
                self.scan_area(cx);
                return;
            }
            "escape" => {
                cx.stop_propagation();
                self.scan_leave_picker(cx);
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        let [x, y, w, h] = &mut p.sel;
        if m.shift {
            *w = (*w + dx).clamp(16., (p.dw - *x).max(16.));
            *h = (*h + dy).clamp(16., (p.dh - *y).max(16.));
        } else {
            *x = (*x + dx).clamp(0., p.dw - *w);
            *y = (*y + dy).clamp(0., p.dh - *h);
        }
        cx.notify();
    }

    /// A pointer position in the shown capture's pixels.
    fn picker_point(&self, pos: gpui::Point<Pixels>) -> Option<(f32, f32)> {
        let s = self.scan.as_ref()?;
        let p = s.picker.as_ref()?;
        let b = s.bounds.get();
        let ox = f32::from(b.origin.x) + (BOX - p.dw) / 2.;
        let oy = f32::from(b.origin.y) + (BOX - p.dh) / 2.;
        Some(((f32::from(pos.x) - ox).clamp(0., p.dw), (f32::from(pos.y) - oy).clamp(0., p.dh)))
    }

    pub(super) fn scan_popup_items(&self, m: Popup) -> Vec<(String, gpui::SharedString, bool)> {
        let Some(s) = self.scan.as_ref() else { return Vec::new() };
        let (list, on) = if m == Popup::QrCamera { (&s.cameras, s.cam) } else { (&s.monitors, s.monitor) };
        list.iter().enumerate().map(|(i, n)| (i.to_string(), n.clone().into(), i == on)).collect()
    }

    pub(super) fn scan_popup_pick(&mut self, m: Popup, key: &str, cx: &mut Context<Self>) {
        let Some(s) = self.scan.as_mut() else { return };
        let i = key.parse().unwrap_or(0);
        if m == Popup::QrCamera {
            // saved even when unchanged, so re-picking the fallback replaces an unplugged camera's name
            // Limitation: keyed by name, so of two identical cameras only the first is remembered
            if let Some(name) = s.cameras.get(i) {
                self.ports.catalog.set_last_camera(name);
            }
            if s.cam != i {
                s.cam = i;
                self.scan_restart(cx);
            }
        } else {
            s.monitor = i;
            // the picker re-captures on the new monitor; auto-scan covers every monitor anyway
            if let Some(p) = s.picker.take() {
                cx.drop_image(p.thumb, None);
                self.scan_capture(cx);
            }
        }
    }

    pub(super) fn scan_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let Some(s) = self.scan.as_ref() else { return div().into_any_element() };
        let (fl, bd) = super::add_sheet::flat(t);
        let tabs = [(false, "ui-qr-screen"), (true, "ui-qr-camera")];
        let tabs = div()
            .id("qr-tabs")
            .role(Role::Group)
            .aria_label(self.s.t("ui-qr-source"))
            .grid()
            .grid_cols(2)
            .gap(px(4.))
            .p(px(4.))
            .rounded(px(12.))
            .bg(fl)
            .border_1()
            .border_color(bd)
            .children(tabs.into_iter().map(|(cam, id)| {
                let on = s.camera == cam;
                control(if cam { "qr-tab-camera" } else { "qr-tab-screen" }, Role::Button, self.s.t(id), t)
                    .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                    .when(!cam, |d| d.track_focus(&self.sheet_focus))
                    .when(on, |d| d.bg(t.raised))
                    .min_h(px(36.))
                    .rounded(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                    .child(self.s.t(id))
                    .on_click(cx.listener(move |this, _, _, cx| this.scan_tab(cam, cx)))
            }));
        // a monitor or camera select above the frame when there are several
        let (pop, list, on, label) = if s.camera {
            (Popup::QrCamera, &s.cameras, s.cam, self.s.t("ui-qr-camera-pick"))
        } else {
            (Popup::QrMonitor, &s.monitors, s.monitor, self.s.t("ui-qr-monitor"))
        };
        let select = (list.len() > 1).then(|| {
            let name = list.get(on).cloned().unwrap_or_default();
            control("qr-device", Role::ComboBox, format!("{label}: {name}"), t)
                .aria_expanded(self.popup == Some(pop))
                .min_h(px(40.))
                .px(px(12.))
                .rounded(px(12.))
                .bg(t.field)
                .border_1()
                .border_color(t.field_border)
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().text_size(px(12.)).text_color(t.muted).child(label))
                .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(name))
                .child(icon(Icon::ChevronDown, 14., t.fg))
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_popup(pop, window, cx)))
        });
        // the camera frame is dark in both themes: its corner marks stay light
        let mark = if s.camera { rgb(0xFFFFFF) } else { t.fg };
        let corner = |top: bool, left: bool| {
            let c = div().absolute().size(px(34.)).border_color(mark);
            let c = if top { c.top(px(14.)).border_t(px(3.)) } else { c.bottom(px(14.)).border_b(px(3.)) };
            let c = if left { c.left(px(14.)).border_l(px(3.)) } else { c.right(px(14.)).border_r(px(3.)) };
            match (top, left) {
                (true, true) => c.rounded_tl(px(10.)),
                (true, false) => c.rounded_tr(px(10.)),
                (false, true) => c.rounded_bl(px(10.)),
                (false, false) => c.rounded_br(px(10.)),
            }
        };
        let reduce = cx.reduce_motion();
        let line = div().absolute().left(px(BOX * 0.1)).w(px(BOX * 0.8)).h(px(2.)).bg(rgb(0x4ADE80)).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), rgba(0x4ADE80ff)).blur_radius(px(12.))]);
        // the line moves only while a scan runs
        let running = !s.status.as_ref().is_some_and(|st| st.1) && !(s.camera && s.cameras.is_empty());
        let line = if reduce || !running {
            line.top(px(BOX * 0.48)).into_any_element()
        } else {
            // 2.4 s ease-in-out, 8 % → 88 % → 8 %
            line.with_animation("qr-scanline", gpui::Animation::new(Duration::from_millis(2400)).repeat(), |d, k| {
                let k = gpui::ease_in_out(if k < 0.5 { k * 2. } else { 2. - k * 2. });
                d.top(px(BOX * (0.08 + 0.8 * k)))
            })
            .into_any_element()
        };
        let picking = s.picker.as_ref();
        let bounds = s.bounds.clone();
        let mut frame = div()
            .id("qr-frame")
            .relative()
            .self_center()
            .size(px(BOX))
            .flex_none()
            .rounded(px(22.))
            .overflow_hidden()
            .bg(if s.camera { rgba(0x0000008c) } else { fl })
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().inset_0());
        let hint = |path: &str, text: String| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .p(px(30.))
                .text_center()
                .child(svg().data(svg_icon(path, 1.6).as_bytes()).size(px(30.)).text_color(t.muted))
                .child(div().text_size(px(13.)).line_height(px(18.85)).text_color(t.fg2).child(text))
        };
        if let Some(p) = picking {
            let [x, y, w, h] = p.sel;
            let (ox, oy) = ((BOX - p.dw) / 2., (BOX - p.dh) / 2.);
            let shade = rgba(0x00000080);
            frame = frame
                .track_focus(&s.frame_focus)
                .role(Role::Group)
                .aria_label(self.s.t_with("ui-qr-selection", &[("x", &format!("{x:.0}")), ("y", &format!("{y:.0}")), ("w", &format!("{w:.0}")), ("h", &format!("{h:.0}"))]))
                .aria_description(self.s.t("ui-qr-pick-help"))
                .focus_visible_style({
                    let f = t.focus;
                    move |st| st.border_2().border_color(f)
                })
                .cursor_crosshair()
                .child(img(p.thumb.clone()).absolute().left(px(ox)).top(px(oy)).w(px(p.dw)).h(px(p.dh)))
                // the dimmed outside and the selection's outline
                .child(div().absolute().left(px(ox)).top(px(oy)).w(px(p.dw)).h(px(y)).bg(shade))
                .child(div().absolute().left(px(ox)).top(px(oy + y + h)).w(px(p.dw)).h(px((p.dh - y - h).max(0.))).bg(shade))
                .child(div().absolute().left(px(ox)).top(px(oy + y)).w(px(x)).h(px(h)).bg(shade))
                .child(div().absolute().left(px(ox + x + w)).top(px(oy + y)).w(px((p.dw - x - w).max(0.))).h(px(h)).bg(shade))
                .child(div().absolute().left(px(ox + x)).top(px(oy + y)).w(px(w)).h(px(h)).border_2().border_color(rgb(0x4ADE80)))
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.picker_keys(ev, cx)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        let pt = this.picker_point(ev.position);
                        if let (Some(pt), Some(p)) = (pt, this.scan.as_mut().and_then(|s| s.picker.as_mut())) {
                            p.drag = Some(pt);
                            p.sel = [pt.0, pt.1, 0., 0.];
                        }
                        if let Some(f) = this.scan.as_ref().map(|s| s.frame_focus.clone()) {
                            window.focus(&f, cx);
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    let pt = this.picker_point(ev.position);
                    if let (Some((x1, y1)), Some(p)) = (pt, this.scan.as_mut().and_then(|s| s.picker.as_mut()))
                        && let Some((x0, y0)) = p.drag
                    {
                        p.sel = [x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()];
                        cx.notify();
                    }
                }))
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        if let Some(p) = this.scan.as_mut().and_then(|s| s.picker.as_mut())
                            && p.drag.take().is_some()
                        {
                            this.scan_area(cx);
                        }
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        let Some(p) = this.scan.as_mut().and_then(|s| s.picker.as_mut()) else { return };
                        if p.drag.take().is_some() {
                            if p.sel[2] < 16. || p.sel[3] < 16. {
                                // a click, not a drag: a 50 % square around it
                                let side = p.dw.min(p.dh) * 0.5;
                                p.sel = [(p.sel[0] - side / 2.).clamp(0., p.dw - side), (p.sel[1] - side / 2.).clamp(0., p.dh - side), side, side];
                            }
                            this.scan_area(cx);
                        }
                    }),
                );
        } else {
            frame = frame
                .role(Role::Image)
                .aria_label(self.s.t(if s.camera { "ui-qr-frame-camera" } else { "ui-qr-frame-screen" }));
            match (&s.preview, s.camera) {
                (Some(i), true) => frame = frame.child(img(i.clone()).absolute().inset_0().size(px(BOX)).rounded(px(22.)).object_fit(gpui::ObjectFit::Cover)),
                (None, true) => frame = frame.child(hint(CAMERA_ICON, self.s.t("ui-qr-hint-camera"))),
                // auto-scan needs no selection
                _ => frame = frame.child(hint(SCREEN_ICON, self.s.t("ui-qr-hint-auto"))),
            }
            frame = frame
                .child(corner(true, true))
                .child(corner(true, false))
                .child(corner(false, true))
                .child(corner(false, false))
                .child(line);
        }
        let looking = if picking.is_some() {
            "ui-qr-pick-help"
        } else if s.camera && s.preview.is_none() {
            "ui-qr-starting"
        } else {
            "ui-qr-looking"
        };
        let progress = (s.parts.n() > 0).then(|| self.s.num(&self.s.t_with("ui-qr-part-progress", &[("have", &s.parts.have().to_string()), ("n", &s.parts.n().to_string())])));
        let (status, alert) = s.status.clone().unwrap_or_else(|| (progress.unwrap_or_else(|| self.s.t(looking)), false));
        let status = div()
            .id("qr-status")
            .role(if alert { Role::Alert } else { Role::Status })
            .aria_label(status.clone())
            .self_center()
            .max_w(px(320.))
            .text_center()
            .text_size(px(12.))
            .line_height(px(17.4))
            .text_color(if alert { t.err } else { t.muted })
            .child(status);
        let n = s.parts.n();
        let chips = (n > 0).then(|| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(
                    div().id("qr-parts").role(Role::List).aria_label(self.s.t("ui-qr-parts")).flex().flex_wrap().justify_center().gap(px(6.)).children((1..=n).map(|i| {
                        let done = s.parts.scanned(i);
                        let label = self.s.num(&self.s.t_with(if done { "ui-qr-part-done" } else { "ui-qr-part-todo" }, &[("i", &i.to_string())]));
                        div()
                            .id(("qr-part", i))
                            .role(Role::ListItem)
                            .aria_label(label)
                            .size(px(26.))
                            .rounded_full()
                            .border_1()
                            .border_color(if done { rgb(0x22C55E) } else { bd })
                            .when(done, |d| d.bg(rgb(0x22C55E)).text_color(rgb(0x05210F)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.s.num(&i.to_string()))
                    })),
                )
                .child(
                    control("qr-start-over", Role::Button, self.s.t("ui-qr-start-over"), t)
                        .min_h(px(36.))
                        .px(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(bd)
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.s.t("ui-qr-start-over"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(s) = this.scan.as_mut() {
                                s.parts.clear();
                                s.status = None;
                            }
                            cx.notify();
                        })),
                )
        });
        let pill = |id: &'static str, label: String| {
            control(id, Role::Button, label.clone(), t)
                .self_center()
                .min_h(px(44.))
                .px(px(20.))
                .rounded_full()
                .border(px(1.5))
                .border_color(t.muted)
                .shadow(super::widgets::btn_glow(t))
                .flex()
                .items_center()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label)
        };
        let action = if s.camera {
            s.denied.then(|| {
                pill("qr-settings", self.s.t("ui-qr-open-settings")).on_click(cx.listener(|_, _, _, cx| cx.open_url("ms-settings:privacy-webcam")))
            })
        } else {
            let label = self.s.t(if picking.is_some() { "ui-qr-scan-area" } else { "ui-qr-pick" });
            Some(pill("qr-pick", label).on_click(cx.listener(|this, _, window, cx| this.scan_pick(window, cx))))
        };
        let foot = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(4.))
            .text_size(px(12.))
            .text_color(t.muted)
            .child(self.s.t("ui-qr-local"))
            .child(
                control("qr-to-paste", Role::Link, self.s.t("ui-qr-paste-instead"), t)
                    .text_color(t.fg2)
                    .underline()
                    .child(self.s.t("ui-qr-paste-instead"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_step(AddStep::Paste, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(tabs)
            .children(select)
            .child(frame)
            .child(status)
            .children(chips)
            .children(action)
            .child(foot)
            .into_any_element()
    }

    /// The monitor / camera select's listbox, under the select (the add sheet's dropdown look).
    pub(super) fn scan_popup(&self, m: Popup, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let items = self.scan_popup_items(m);
        glass_strong(t)
            .id("qr-popup")
            .key_context("Popup")
            .role(Role::ListBox)
            .occlude()
            .absolute()
            // the select sits under the header (64 px) and the tabs (46 + 14 px gap)
            .top(px(4. + 64. + 46. + 14. + 40. + 4.))
            .left(px(14.))
            .right(px(14.))
            .p(px(6.))
            .rounded(px(12.))
            .shadow(vec![gpui::BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))])
            .flex()
            .flex_col()
            .children(items.into_iter().enumerate().map(|(i, (key, label, on))| {
                let hover = t.flat;
                control(("qr-opt", i), Role::ListBoxOption, label.clone(), t)
                    .track_focus(&self.menu_focus[i])
                    .aria_selected(on)
                    .aria_position_in_set(i + 1)
                    .min_h(px(34.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(13.))
                    .when(on, |d| d.bg(t.flat_hover))
                    .hover_style(move |s| s.bg(hover))
                    .child(label)
                    .when(on, |d| d.child(icon(Icon::Check, 14., t.fg)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.scan_popup_pick(m, &key, cx);
                        this.close_popup(window, cx);
                    }))
            }))
            .into_any_element()
    }
}

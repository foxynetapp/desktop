//! Add › Receive from another device: a LAN-only receiver (infrastructure/receive.rs)
//! while the step shows. What arrives goes to the paste step and its preview: nothing is added without the
//! Add button.
//! Add › Send to a device (desktop: type only): finds receivers on the Wi-Fi while the
//! step shows and sends to the one that shows the typed code.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use gpui::{AnyElement, BoxShadow, Context, FontWeight, Role, Task, div, img, prelude::*, px, rgb, rgba, svg};
use gpui_ce_elements::editable_text::{text_area, text_input};

use super::{
    add_sheet::flat,
    panel::{AddStep, Panel, Sheet, logo},
    qr::Qr,
    theme::{self, Theme},
    widgets::{Icon, control, icon},
};
use crate::infrastructure::receive::{Outcome, ReceiveServer, discover, send_typed};
use foxy_core::share::receive::{fits, normalize};

pub struct RxState {
    /// (QR text, code under it, expiry in Unix ms); `None` = no LAN address.
    code: Option<(String, String, i64)>,
    expired: bool,
    stop: Arc<AtomicBool>,
    _tasks: Vec<Task<()>>,
}

impl Drop for RxState {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed); // the listener thread ends within 50 ms
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
pub enum TxStatus {
    #[default]
    Idle,
    Sending,
    Sent,
    /// It didn't go: the message's string id.
    NotFound(&'static str),
}

/// Add › Send to a device: receivers found so far (`None` = still looking) and the send's outcome.
#[derive(Default)]
pub struct Tx {
    found: Option<usize>,
    pub(super) status: TxStatus,
    looking: Option<Task<()>>,
    sending: Option<Task<()>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

impl Panel {
    /// Starts the receiver (or the sender's search) when its step shows and stops it when it doesn't.
    pub(super) fn sync_receive(&mut self, visible: bool, cx: &mut Context<Self>) {
        let add = visible && self.sheet == Some(Sheet::Add);
        let want = add && self.add_step == AddStep::Receive;
        match (want, self.rx.is_some()) {
            (true, false) => self.rx_start(cx),
            (false, true) => self.rx = None,
            _ => {}
        }
        let look = add && self.add_step == AddStep::Send && self.tx.status != TxStatus::Sent;
        match (look, self.tx.looking.is_some()) {
            (true, false) => self.tx_look(cx),
            (false, true) => {
                self.tx.looking = None;
                self.tx.found = None;
            }
            _ => {}
        }
    }

    fn rx_start(&mut self, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        let Ok(server) = ReceiveServer::start() else {
            self.rx = Some(RxState { code: None, expired: false, stop, _tasks: Vec::new() });
            return;
        };
        let code = Some((server.qr.clone(), server.shown.clone(), server.expires_ms()));
        let flag = stop.clone();
        let task = cx.spawn(async move |this, cx| {
            let got = cx.background_spawn(async move { server.run(&flag) }).await;
            this.update(cx, |this, cx| match got {
                Some(text) => {
                    this.rx = None;
                    this.open_step(AddStep::Paste, cx);
                    this.add_text.update(cx, |s, cx| s.emplace(&text, cx));
                }
                None => {
                    if let Some(r) = this.rx.as_mut() {
                        r.expired = true;
                    }
                    cx.notify();
                }
            })
            .ok();
        });
        // the countdown repaints once a second while the step shows
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.rx.as_ref().map(|_| cx.notify())).ok().flatten().is_none() {
                    break;
                }
            }
        });
        self.rx = Some(RxState { code, expired: false, stop, _tasks: vec![task, tick] });
    }

    /// Probes the Wi-Fi every few seconds while the Send step shows, for "1 Foxy device waiting".
    fn tx_look(&mut self, cx: &mut Context<Self>) {
        self.tx.looking = Some(cx.spawn(async move |this, cx| {
            loop {
                let n = cx.background_spawn(async { discover().len() }).await;
                if this.update(cx, |this, cx| {
                    this.tx.found = Some(n);
                    cx.notify();
                })
                .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        }));
    }

    pub(super) fn on_tx_code_changed(&mut self, cx: &mut Context<Self>) {
        if matches!(self.tx.status, TxStatus::NotFound(_)) {
            self.tx.status = TxStatus::Idle;
        }
        cx.notify();
    }

    fn tx_send(&mut self, cx: &mut Context<Self>) {
        let text = self.tx_text.read(cx).as_str().trim().to_string();
        let Some(code) = normalize(self.tx_code.read(cx).as_str()) else { return };
        if text.is_empty() || !fits(&text) || self.tx.status == TxStatus::Sending {
            return;
        }
        self.tx.status = TxStatus::Sending;
        self.tx.sending = Some(cx.spawn(async move |this, cx| {
            let outcome = cx.background_spawn(async move { send_typed(&code, &text) }).await;
            this.update(cx, |this, cx| {
                this.tx.status = match outcome {
                    Outcome::Sent => TxStatus::Sent,
                    Outcome::Unconfirmed => TxStatus::NotFound("ui-tx-unconfirmed"),
                    Outcome::WrongCode => TxStatus::NotFound("ui-tx-not-found"),
                    Outcome::Unreachable => TxStatus::NotFound("ui-tx-failed"),
                    Outcome::NoDevice => TxStatus::NotFound("ui-tx-none"),
                };
                if outcome == Outcome::Sent {
                    this.tx.looking = None;
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Opens Add › Send to a device with `text` to send (the Share sheet's row).
    pub(super) fn open_send(&mut self, text: &str, cx: &mut Context<Self>) {
        self.tx_text.update(cx, |s, cx| s.emplace(text, cx));
        self.tx.status = TxStatus::Idle;
        self.sheet = Some(Sheet::Add);
        self.open_step(AddStep::Send, cx);
    }

    pub(super) fn receive_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let note = |id: &str| div().text_size(px(12.)).line_height(px(17.)).text_color(t.muted).child(s.t(id));
        let col = div().flex().flex_col().items_center().gap(px(12.));
        let Some(rx) = self.rx.as_ref() else { return col.into_any_element() };
        let Some((url, shown, expires)) = rx.code.clone() else {
            return col
                .pt(px(40.))
                .child(icon(Icon::Device, 32., t.muted))
                .child(div().id("rx-no-lan").role(Role::Status).text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(s.t("ui-rx-no-lan")))
                .child(note("ui-rx-no-lan-hint"))
                .child(self.rx_button("rx-retry", s.t("ui-retry"), false, cx))
                .into_any_element();
        };
        let expired = rx.expired;
        let left = ((expires - now_ms()).max(0) / 1000) as u32;
        let status = if expired {
            s.t("ui-rx-expired")
        } else {
            // English digits on the Receive and Send pages in every language
            s.t_with("ui-rx-waiting", &[("time", &format!("{}:{:02}", left / 60, left % 60))])
        };
        let qr = Qr::encode(&url).map(|q| {
            div()
                .id("rx-qr")
                .role(Role::Image)
                .aria_label(s.t("ui-rx-qr-label"))
                .relative()
                .size(px(232.))
                .p(px(12.))
                .rounded(px(20.))
                .bg(rgb(0xFFFFFF))
                .shadow(vec![BoxShadow::new(px(0.), px(8.), rgba(0x00000040)).blur_radius(px(28.))])
                .when(expired, |d| d.opacity(0.18))
                .child(svg().data(q.svg().as_bytes()).size(px(208.)).text_color(rgb(0x0B0F16)))
                .child(div().absolute().top(px(92.)).left(px(92.)).size(px(48.)).rounded(px(12.)).bg(rgb(0xFFFFFF)).flex().items_center().justify_center().child(img(logo()).size(px(38.))))
        });
        // read digit by digit ("4 8 2 1 …"), not as a number
        let spoken: String = shown.chars().filter(|c| c.is_ascii_digit()).map(|c| format!("{c} ")).collect();
        col.child(div().w_full().text_size(px(13.)).line_height(px(19.)).text_color(t.fg2).child(s.t("ui-rx-how")))
            .children(qr)
            .child(div().text_size(px(12.)).text_color(t.muted).child(s.t("ui-rx-or-open")))
            .child(
                div()
                    .id("rx-code")
                    .role(Role::Group)
                    .aria_label(s.t_with("ui-rx-code-label", &[("code", spoken.trim())]))
                    .font_family(theme::MONO)
                    .text_size(px(30.))
                    .font_weight(FontWeight::MEDIUM)
                    .when(expired, |d| d.opacity(0.18))
                    // two boxes, first on the left in every language: as one RTL text the bidi algorithm puts the
                    // groups in reverse order, and an RTL flex row reverses its children (so they go in reversed)
                    .flex()
                    .gap(px(16.))
                    .children({
                        let mut g: Vec<_> = shown.split(' ').map(|g| div().child(g.to_string())).collect();
                        if s.rtl() {
                            g.reverse();
                        }
                        g
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().size(px(8.)).rounded_full().bg(if expired { t.muted } else { rgb(0x22C55E).into() }))
                    // only the expiry is announced, not every second of the countdown
                    .child(div().id("rx-status").when(expired, |d| d.role(Role::Status)).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(status)),
            )
            .when(expired, |d| d.child(self.rx_button("rx-new", s.t("ui-rx-new-code"), true, cx)))
            .child(note("ui-rx-same-wifi").w_full())
            .child(note("ui-rx-confirm").w_full())
            // installed, the service's firewall rule lets the LAN in; portable has none until its first Connect
            .when(cfg!(windows) && crate::infrastructure::paths::is_portable(), |d| d.child(note("ui-rx-firewall").w_full()))
            .into_any_element()
    }

    pub(super) fn send_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let s = &self.s;
        let (fl, bd) = flat(t);
        let tx = &self.tx;
        if tx.status == TxStatus::Sent {
            return div()
                .pt(px(60.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.))
                .child(div().size(px(72.)).rounded_full().bg(rgb(0x22C55E)).flex().items_center().justify_center().child(icon(Icon::Check, 34., rgb(0x04210F).into())))
                .child(div().id("tx-sent").role(Role::Status).text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child(s.t("ui-tx-sent")))
                .child(div().text_size(px(13.)).text_color(t.muted).child(s.t("ui-tx-sent-hint")))
                .child(self.tx_button("tx-done", s.t("ui-tx-done"), cx))
                .into_any_element();
        }
        let code = self.tx_code.read(cx).as_str().to_string();
        let digits = code.chars().filter(|c| c.is_numeric()).count().min(8);
        let what = self.tx_text.read(cx).as_str().trim().to_string();
        let too_long = !fits(&what);
        let ready = normalize(&code).is_some() && !what.is_empty() && !too_long;
        let not_found = matches!(tx.status, TxStatus::NotFound(_)) || too_long;
        let (find, dot) = match (tx.status, tx.found) {
            _ if too_long => (s.t("ui-tx-too-long"), t.err),
            (TxStatus::NotFound(why), _) => (s.t(why), t.err),
            (TxStatus::Sending, _) => (s.t("ui-tx-sending"), t.muted),
            (_, None) => (s.t("ui-tx-searching"), t.muted),
            (_, Some(0)) => (s.t("ui-tx-none"), t.muted),
            (_, Some(n)) => (s.t_with("ui-tx-found", &[("count", &n.to_string())]), rgb(0x22C55E)),
        };
        let label = |id: &str| div().px(px(4.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(s.t(id));
        let go = control("tx-go", Role::Button, s.t("ui-tx-send"), t)
            .flex_none()
            .size(px(48.))
            .rounded(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .when(ready, |d| d.bg(t.fg).on_click(cx.listener(|this, _, _, cx| this.tx_send(cx))))
            .when(!ready, |d| d.bg(fl).aria_disabled(true).cursor_default())
            .child(icon(if s.rtl() { Icon::ChevronLeft } else { Icon::ChevronRight }, 20., if ready { t.bg } else { t.muted }));
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().mx(px(6.)).text_size(px(13.)).line_height(px(19.)).text_color(t.fg2).child(s.t("ui-tx-how-type")))
            .child(
                div().flex().flex_col().gap(px(6.)).child(label("ui-tx-what")).child(
                    div().h(px(74.)).p(px(12.)).rounded(px(14.)).bg(fl).border_1().border_color(bd).overflow_hidden().child(
                        text_area("tx-text")
                            .state(self.tx_text.downgrade())
                            .aria_label(s.t("ui-tx-what"))
                            .tab_index(1)
                            .placeholder(s.t("ui-tx-what-ph"))
                            .placeholder_color(t.muted)
                            .caret_color(Theme::hsla(t.fg))
                            .size_full()
                            .ltr()
                            .font_family(theme::MONO)
                            .text_size(px(12.))
                            .line_height(px(18.)),
                    ),
                ),
            )
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(16.))
                    .bg(fl)
                    .border_1()
                    .border_color(bd)
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(s.t("ui-tx-code")))
                            .child(div().font_family(theme::MONO).text_size(px(12.)).text_color(t.muted).child(format!("{digits}/8"))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(48.))
                                    .px(px(14.))
                                    .rounded(px(12.))
                                    .bg(t.bg)
                                    .border_1()
                                    .border_color(if not_found { t.err } else { bd })
                                    .flex()
                                    .items_center()
                                    // Enter sends, like the arrow
                                    .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                                        if ev.keystroke.key == "enter" {
                                            cx.stop_propagation();
                                            this.tx_send(cx);
                                        }
                                    }))
                                    .child(
                                    text_input("tx-code")
                                        .state(self.tx_code.downgrade())
                                        .aria_label(s.t("ui-tx-code"))
                                        .tab_index(1)
                                        .placeholder(s.t("ui-tx-code-ph"))
                                        .placeholder_color(t.muted)
                                        .caret_color(Theme::hsla(t.fg))
                                        .flex_1()
                                        .ltr()
                                        .font_family(theme::MONO)
                                        .text_size(px(22.))
                                        .whitespace_nowrap()
                                        .overflow_hidden(),
                                ),
                            )
                            .child(go),
                    )
                    .child(
                        div()
                            .pt(px(10.))
                            .border_t_1()
                            .border_color(bd)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
                            .child(div().id("tx-find").role(Role::Status).flex_1().min_w_0().text_size(px(12.)).line_height(px(17.)).text_color(if not_found { t.err } else { t.muted }).child(find)),
                    ),
            )
            .child(div().mx(px(6.)).text_size(px(12.)).line_height(px(17.)).text_color(t.muted).child(s.t("ui-tx-sealed")))
            .into_any_element()
    }

    fn tx_button(&self, id: &'static str, label: String, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        control(id, Role::Button, label.clone(), t)
            .min_h(px(44.))
            .px(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(13.))
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .bg(t.fg)
            .text_color(t.bg)
            .child(label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.tx.status = TxStatus::Idle;
                this.tx_code.update(cx, |s, cx| s.emplace("", cx));
                this.sheet = None;
                cx.notify();
            }))
    }

    fn rx_button(&self, id: &'static str, label: String, primary: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        control(id, Role::Button, label.clone(), t)
            .min_h(px(44.))
            .px(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(13.))
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .when(primary, |d| d.bg(t.fg).text_color(t.bg))
            .when(!primary, |d| d.border_1().border_color(t.field_border).bg(t.field))
            .child(label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.rx = None;
                this.rx_start(cx);
                cx.notify();
            }))
    }
}

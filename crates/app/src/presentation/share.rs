//! The Share sheet and the row menu's Share submenu. Core decides what a server offers (`share::ShareOptions`); this file lays it out, copies, saves
//! and hands text to Windows' share flyout.

use foxy_core::share::{CopyFormat, ShareLine, ShareOptions, mask};
use gpui::{AnyElement, BoxShadow, ClipboardItem, Context, Div, FocusHandle, FontWeight, Role, SharedString, Stateful, Task, Toggled, Window, div, img, prelude::*, px, rgb, rgba, svg};

use super::{
    panel::{Panel, Sheet, logo},
    qr::Qr,
    theme::{self, Theme},
    widgets::{Icon, code_chip, control, ghost_button, glass_strong, icon},
};
use crate::application::model::ServerView;

const SHEET_H: f32 = 660.;

#[derive(Clone, PartialEq)]
pub enum ShareTarget {
    Server(ServerView),
    /// A user group (id, name).
    Group(String, String),
    /// A subscription group (id, name).
    Subscription(String, String),
}

/// One action button of a row: (flash key, label, icon, primary, what it does).
#[derive(Clone)]
enum Act {
    Copy(String),
    Save { name: String, bytes: Vec<u8> },
    /// Add › Send to a device with this text (the Foxy link: every setting).
    Send(String),
}

pub struct ShareState {
    pub target: ShareTarget,
    /// The sheet to go back to on close (the server sheet or the editor it was opened from).
    pub back_to: Option<Sheet>,
    opts: Option<ShareOptions>,
    lines: Vec<ShareLine>,
    /// Secrets of every line in a group list.
    list_secrets: Vec<String>,
    url: String,
    error: Option<String>,
    pub copy_as: bool,
    pub fmt: usize,
    pub reveal: bool,
    pub full: bool,
    pub idx: usize,
    /// The action that just copied or saved (its label reads "Copied" / "Saved" for 1.5 s).
    flash: Option<(String, bool)>,
    flash_task: Option<Task<()>>,
    pub full_focus: FocusHandle,
    pub qr_focus: FocusHandle,
    pub scroll: gpui::ScrollHandle,
    /// The "Copy as" row: focus returns there from the Copy as page.
    pub drill_focus: FocusHandle,
    /// A multi-part QR: the part shown, paused, and the 2 s auto-advance.
    pub part: usize,
    pub paused: bool,
    cycle: Option<Task<()>>,
}

fn flat(t: &Theme) -> (gpui::Rgba, gpui::Rgba) {
    (t.field, t.field_border)
}

/// "HL" for "Home lab", "N" for "Nimbus".
fn initials(name: &str) -> String {
    let w: Vec<char> = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    w.into_iter().collect::<String>().to_uppercase()
}

impl Panel {
    /// Opens the Share sheet over the main screen (or over the server sheet / editor it was opened from).
    pub(super) fn open_share(&mut self, target: ShareTarget, full: bool, window: &mut Window, cx: &mut Context<Self>) {
        let back_to = self.sheet.filter(|s| *s != Sheet::Share);
        let mut st = ShareState {
            target: target.clone(),
            back_to,
            opts: None,
            lines: Vec::new(),
            list_secrets: Vec::new(),
            url: String::new(),
            error: None,
            copy_as: false,
            fmt: 0,
            reveal: false,
            full,
            idx: 0,
            flash: None,
            flash_task: None,
            full_focus: cx.focus_handle().tab_stop(true).tab_index(1),
            qr_focus: cx.focus_handle().tab_stop(true).tab_index(1),
            scroll: gpui::ScrollHandle::new(),
            drill_focus: cx.focus_handle().tab_stop(true).tab_index(1),
            part: 0,
            // reduced motion starts paused
            paused: cx.reduce_motion(),
            cycle: None,
        };
        let fail = |e: anyhow::Error| self.s.t_with("ui-sh-fail", &[("error", &format!("{e:#}"))]);
        match &target {
            ShareTarget::Server(s) => match self.ports.catalog.share_options(&s.id) {
                Ok(o) => st.opts = Some(o),
                Err(e) => st.error = Some(fail(e)),
            },
            ShareTarget::Group(id, _) => match self.ports.catalog.share_lines(id) {
                Ok(lines) => {
                    st.list_secrets = lines.iter().filter_map(|l| self.ports.catalog.share_options(&l.server.0.to_string()).ok()).flat_map(|o| o.secrets).collect();
                    st.lines = lines;
                }
                Err(e) => st.error = Some(fail(e)),
            },
            ShareTarget::Subscription(id, _) => match self.ports.catalog.group_doc(id) {
                Ok(d) => st.url = d.sub.map(|s| s.url).unwrap_or_default(),
                Err(e) => st.error = Some(fail(e)),
            },
        }
        st.full = full && self.share_qr_of(&st).is_some();
        if self.share_parts(&st).len() > 1 {
            st.cycle = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                    let alive = this
                        .update(cx, |this, cx| {
                            let n = this.share.as_ref().map_or(0, |s| this.share_parts(s).len());
                            let Some(s) = this.share.as_mut() else { return false };
                            if !s.paused && n > 0 {
                                s.part = (s.part + 1) % n;
                                cx.notify();
                            }
                            true
                        })
                        .unwrap_or(false);
                    if !alive {
                        return;
                    }
                }
            }));
        }
        self.share = Some(st);
        self.popup = None;
        self.menu_opener = None;
        self.sheet = Some(Sheet::Share);
        if let Some(s) = &self.share {
            window.focus(if s.full { &s.full_focus } else { &self.sheet_focus }, cx);
        }
        cx.notify();
    }

    /// Close: back to the sheet it came from (the server sheet, the editor), else the main screen.
    pub(super) fn close_share(&mut self, cx: &mut Context<Self>) {
        self.sheet = self.share.take().and_then(|s| s.back_to);
        cx.notify();
    }

    /// Escape: the full-screen QR, then Copy as, then the sheet.
    pub(super) fn share_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.share.as_mut() else { return };
        if s.full {
            s.full = false;
            window.focus(&s.qr_focus.clone(), cx);
        } else if s.copy_as {
            s.copy_as = false;
            window.focus(&s.drill_focus.clone(), cx);
        } else {
            self.close_share(cx);
        }
        cx.notify();
    }

    /// A server whose QR payload doesn't fit one code: its Foxy link as parts; else empty.
    pub(super) fn share_parts(&self, s: &ShareState) -> Vec<String> {
        match (&s.target, &s.opts) {
            (ShareTarget::Server(_), Some(o)) if Qr::encode(&o.qr).is_none() => foxy_core::share::qr_parts(&o.foxy),
            _ => Vec::new(),
        }
    }

    /// The QR payload of the current item and whether it's a Foxy link; `None` when nothing fits QR codes.
    fn share_qr_of(&self, s: &ShareState) -> Option<(String, bool)> {
        let parts = self.share_parts(s);
        if !parts.is_empty() {
            return Some((parts[s.part % parts.len()].clone(), true));
        }
        let (text, foxy) = match &s.target {
            ShareTarget::Server(_) => s.opts.as_ref().map(|o| (o.qr.clone(), o.qr_is_foxy))?,
            ShareTarget::Group(..) => s.lines.get(s.idx).map(|l| (l.line.clone(), l.foxy))?,
            ShareTarget::Subscription(..) => (s.url.clone(), false),
        };
        (!text.is_empty() && Qr::encode(&text).is_some()).then_some((text, foxy))
    }

    /// Previous / next in the stepper: a part of a multi-part QR, else a server of the group list (wraps).
    pub(super) fn share_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(st) = self.share.as_ref() else { return };
        let parts = self.share_parts(st).len();
        let n = if parts > 0 { parts } else { st.lines.len() };
        let Some(s) = self.share.as_mut() else { return };
        if n == 0 {
            return;
        }
        let at = if parts > 0 { &mut s.part } else { &mut s.idx };
        *at = (*at as isize + by).rem_euclid(n as isize) as usize;
        cx.notify();
    }

    fn share_flash(&mut self, key: String, saved: bool, cx: &mut Context<Self>) {
        let Some(s) = self.share.as_mut() else { return };
        s.flash = Some((key, saved));
        s.error = None;
        s.flash_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.share.as_mut() {
                    s.flash = None;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn share_act(&mut self, key: String, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Copy(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.share_flash(key, false, cx);
            }
            Act::Save { name, bytes } => self.save_bytes(key, name, bytes, cx),
            Act::Send(text) => {
                self.close_share(cx);
                self.open_send(&text, cx);
            }
        }
    }

    /// "Save…": the save dialog, then the file. The fixtures build never opens a dialog: it writes into
    /// `%TEMP%\foxy-fixture-save\`.
    pub(super) fn save_bytes(&mut self, key: String, name: String, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if cfg!(feature = "fixtures") {
            let dir = std::env::temp_dir().join("foxy-fixture-save");
            let r = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(&name), &bytes));
            match r {
                Ok(()) => self.share_flash(key, true, cx),
                Err(e) => self.share_fail(anyhow::anyhow!(e), cx),
            }
            return;
        }
        let dir = std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let r = std::fs::write(&path, &bytes);
                let _ = this.update(cx, |this, cx| match r {
                    Ok(()) => this.share_flash(key, true, cx),
                    Err(e) => this.share_fail(anyhow::anyhow!(e), cx),
                });
            }
        })
        .detach();
    }

    fn share_fail(&mut self, e: anyhow::Error, cx: &mut Context<Self>) {
        let msg = self.s.t_with("ui-sh-fail", &[("error", &format!("{e:#}"))]);
        match self.share.as_mut() {
            Some(s) => s.error = Some(msg),
            None => self.sheet_error = Some(msg),
        }
        cx.notify();
    }

    /// Windows' share flyout with `text`.
    fn share_os(&mut self, text: String, cx: &mut Context<Self>) {
        let title = match self.share.as_ref().map(|s| &s.target) {
            Some(ShareTarget::Server(s)) => s.name.clone(),
            Some(ShareTarget::Group(_, n) | ShareTarget::Subscription(_, n)) => n.clone(),
            None => String::new(),
        };
        if let Err(e) = crate::infrastructure::os::share_text("Foxy", &title, &text) {
            self.share_fail(e, cx);
        }
    }

    /// The QR PNG's file name: `frankfurt-1-qr.png`.
    fn qr_png(&self, text: &str, stem: &str) -> Act {
        // a multi-part QR saves every part in one tall image, captioned
        let parts = self.share.as_ref().map(|s| self.share_parts(s)).unwrap_or_default();
        if foxy_core::share::is_part(text) && !parts.is_empty() {
            return Act::Save { name: format!("{stem}-qr.png"), bytes: self.parts_png(&parts) };
        }
        let bytes = Qr::encode(text).map(|q| q.png(12)).unwrap_or_default();
        Act::Save { name: format!("{stem}-qr.png"), bytes }
    }

    fn parts_png(&self, parts: &[String]) -> Vec<u8> {
        let n = parts.len().to_string();
        let codes: Vec<(Qr, String)> = parts
            .iter()
            .enumerate()
            .filter_map(|(i, p)| Some((Qr::encode(p)?, self.s.num(&self.s.t_with("ui-sh-part", &[("i", &(i + 1).to_string()), ("n", &n)])))))
            .collect();
        super::qr::png_parts(&codes, 8)
    }

    // ---- the row menu's Share submenu ----

    /// The submenu's items for the row menu's server: (key, label, unavailable reason).
    pub(super) fn share_sub_items(&self, server_id: &str) -> Vec<(String, SharedString, Option<String>)> {
        let Ok(o) = self.ports.catalog.share_options(server_id) else { return vec![("sh-all".into(), self.s.t("ui-sh-m-all").into(), None)] };
        let link = o.exports.iter().any(|e| e.kind == foxy_core::module::ExportKind::Link);
        // a payload over one code still fits as a multi-part QR
        let fits = Qr::encode(&o.qr).is_some() || !foxy_core::share::qr_parts(&o.foxy).is_empty();
        let too_big = (!fits).then(|| self.s.t("ui-sh-qr-too-big"));
        let mut v = vec![
            if link { ("sh-copy-link".to_string(), self.s.t("ui-sh-m-copy-link").into(), None) } else { ("sh-copy-foxy".to_string(), self.s.t("ui-sh-m-copy-foxy").into(), None) },
            ("sh-os".into(), self.s.t("ui-sh-os").into(), None),
            ("sh-qr".into(), self.s.t("ui-sh-m-show-qr").into(), too_big.clone()),
            ("sh-save-qr".into(), self.s.t("ui-sh-m-save-qr").into(), too_big),
        ];
        for (i, f) in o.copy_as.iter().enumerate() {
            v.push((format!("sh-as-{i}"), self.s.t_with("ui-sh-m-copy-as", &[("format", fmt_label(f.format))]).into(), None));
        }
        v.push(("sh-all".into(), self.s.t("ui-sh-m-all").into(), None));
        v
    }

    /// A submenu item was picked for `server`.
    pub(super) fn pick_share_sub(&mut self, server: ServerView, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let opts = self.ports.catalog.share_options(&server.id);
        let o = match opts {
            Ok(o) => o,
            Err(e) => {
                self.close_popup(window, cx);
                self.share_fail(e, cx);
                return;
            }
        };
        match key {
            "sh-copy-link" => {
                if let Some(l) = o.exports.iter().find(|e| e.kind == foxy_core::module::ExportKind::Link) {
                    cx.write_to_clipboard(ClipboardItem::new_string(l.text.clone()));
                }
            }
            "sh-copy-foxy" => cx.write_to_clipboard(ClipboardItem::new_string(o.foxy.clone())),
            "sh-os" => {
                let title = server.name.clone();
                if let Err(e) = crate::infrastructure::os::share_text("Foxy", &title, &o.qr) {
                    self.share_fail(e, cx);
                }
            }
            // too large for one QR: the sheet opens at its too-large note and the file
            "sh-qr" => return self.open_share(ShareTarget::Server(server), true, window, cx),
            "sh-save-qr" if Qr::encode(&o.qr).is_none() => {
                let parts = foxy_core::share::qr_parts(&o.foxy);
                if parts.is_empty() {
                    return self.open_share(ShareTarget::Server(server), false, window, cx);
                }
                let bytes = self.parts_png(&parts);
                self.close_popup(window, cx);
                self.save_bytes(String::new(), format!("{}-qr.png", o.file_stem), bytes, cx);
                return;
            }
            "sh-all" => return self.open_share(ShareTarget::Server(server), false, window, cx),
            "sh-save-qr" => {
                if let Act::Save { name, bytes } = self.qr_png(&o.qr, &o.file_stem) {
                    self.close_popup(window, cx);
                    self.save_bytes(String::new(), name, bytes, cx);
                    return;
                }
            }
            k => {
                if let Some(f) = k.strip_prefix("sh-as-").and_then(|i| i.parse::<usize>().ok()).and_then(|i| o.copy_as.get(i)) {
                    cx.write_to_clipboard(ClipboardItem::new_string(f.text.clone()));
                }
            }
        }
        if key.starts_with("sh-copy") || key.starts_with("sh-as-") {
            // the server sheet's notice line confirms the copy
            self.sheet_notice = Some(self.s.t("ui-sh-copied"));
        }
        self.close_popup(window, cx);
    }

    // ---- the sheet ----

    pub(super) fn share_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.share.as_ref() else { return div().into_any_element() };
        let t = &self.theme;
        let (_, bd) = flat(t);
        let rtl = self.s.rtl();
        let copy_as = s.copy_as && s.opts.as_ref().is_some_and(|o| !o.copy_as.is_empty());
        let title = if copy_as {
            self.s.t("ui-sh-copy-as")
        } else {
            match &s.target {
                ShareTarget::Server(_) => self.s.t("ui-share"),
                ShareTarget::Group(_, n) | ShareTarget::Subscription(_, n) => self.s.t_with("ui-share-server", &[("name", n)]),
            }
        };
        let chevron = if rtl { Icon::ChevronRight } else { Icon::ChevronLeft };
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .pt(px(6.))
            .px(px(10.))
            .pb(px(2.))
            .when(copy_as, |d| {
                d.child(
                    ghost_button("sh-back", self.s.t("ui-sh-back"), t)
                        .track_focus(&self.sheet_focus)
                        .size(px(40.))
                        .rounded(px(10.))
                        .child(icon(chevron, 20., t.fg))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(s) = this.share.as_mut() {
                                s.copy_as = false;
                                window.focus(&s.drill_focus.clone(), cx);
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("sh-title")
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .flex_1()
                    .min_w_0()
                    .when(!copy_as && !rtl, |d| d.pl(px(8.)))
                    .when(!copy_as && rtl, |d| d.pr(px(8.)))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(title.clone()),
            )
            .child(
                ghost_button("sh-close", self.s.t("ui-close"), t)
                    .when(!copy_as, |d| d.track_focus(&self.sheet_focus))
                    .size(px(40.))
                    .rounded(px(10.))
                    .child(icon(Icon::Close, 18., t.fg))
                    .on_click(cx.listener(|this, _, _, cx| this.close_share(cx))),
            );
        let crumbs = copy_as.then(|| {
            let back = self.s.t("ui-share");
            div()
                .id("sh-crumbs")
                .role(Role::Navigation)
                .aria_label(self.s.t("ui-ed-breadcrumb"))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .pb(px(4.))
                .when(!rtl, |d| d.pl(px(54.)).pr(px(16.)))
                .when(rtl, |d| d.pr(px(54.)).pl(px(16.)))
                .text_size(px(12.))
                .child(
                    control("sh-crumb", Role::Link, back.clone(), t)
                        .min_h(px(24.))
                        .px(px(2.))
                        .flex()
                        .items_center()
                        .text_color(t.fg2)
                        .underline()
                        .child(back)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(s) = this.share.as_mut() {
                                s.copy_as = false;
                                window.focus(&s.drill_focus.clone(), cx);
                            }
                            cx.notify();
                        })),
                )
                .child(div().id("sh-sep").aria_hidden().px(px(4.)).text_color(t.muted).child("›"))
                .child(div().text_color(t.muted).child(self.s.t("ui-sh-copy-as")))
        });
        let body = div()
            .id("sh-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&s.scroll)
            .pt(px(6.))
            .px(px(16.))
            .pb(px(20.))
            .child(if copy_as { self.share_copy_as(s, cx) } else { self.share_main(s, cx) })
            // "Copied" / "Saved" announced
            .child(div().id("sh-live").role(Role::Status).aria_label(match &s.flash {
                Some((_, false)) => self.s.t("ui-sh-copied"),
                Some((_, true)) => self.s.t("ui-sh-saved"),
                None => String::new(),
            }).size_0().overflow_hidden());
        let sheet = glass_strong(t)
            .id("sh-sheet")
            .role(Role::Dialog)
            .aria_label(title)
            .aria_modal(true)
            .occlude()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .h(px(SHEET_H + 2.))
            .rounded_t(px(24.))
            .flex()
            .flex_col()
            .child(div().flex_none().self_center().mt(px(8.)).w(px(36.)).h(px(4.)).rounded(px(2.)).bg(bd))
            .child(header)
            .children(crumbs)
            .child(body);
        let scrim = div().bg(t.scrim);
        let scrim = if t.reduced_transparency { scrim } else { scrim.backdrop_blur(px(6.)) };
        div()
            .absolute()
            .inset_0()
            .child(scrim.id("sh-scrim").absolute().inset_0().top(px(-24.)).aria_hidden().on_click(cx.listener(|this, _, _, cx| this.close_share(cx))))
            .child(sheet)
            .when(s.full, |d| d.children(self.share_full(s, cx)))
            .into_any_element()
    }

    /// Who is shared: the badge, the name and the line under it.
    fn share_who(&self, s: &ShareState) -> (String, String, String, Option<String>) {
        match &s.target {
            ShareTarget::Server(v) => {
                let group = self.store.groups.iter().find(|g| g.id == v.group_id);
                let gname = group.map_or_else(String::new, |g| g.name.clone());
                let note = group.filter(|g| g.subscription).map(|g| self.s.t_with("ui-sh-sub-note", &[("name", &g.name)]));
                (v.country.clone(), v.name.clone(), format!("{} · {gname}", v.protocol), note)
            }
            ShareTarget::Group(_, n) => (initials(n), n.clone(), self.s.num(&self.s.t_with("ui-sh-group-meta", &[("n", &s.lines.len().to_string())])), Some(self.s.t("ui-sh-group-note"))),
            ShareTarget::Subscription(id, n) => {
                let count = self.store.servers.get(id).map_or(0, Vec::len);
                (initials(n), n.clone(), self.s.num(&self.s.t_with("ui-sh-sub-meta", &[("n", &count.to_string())])), Some(self.s.t_with("ui-sh-sub-warn", &[("name", n)])))
            }
        }
    }

    fn share_main(&self, s: &ShareState, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (badge, name, meta, note) = self.share_who(s);
        let mut col = div().flex().flex_col().gap(px(14.));
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(code_chip(&badge, t).min_w(px(34.)).h(px(30.)).px(px(6.)).items_center().rounded(px(8.)).text_color(t.fg).font_weight(FontWeight::SEMIBOLD))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                        .child(div().text_size(px(12.)).text_color(t.muted).truncate().child(meta)),
                ),
        );
        if let Some(n) = note {
            col = col.child(div().mt(px(-6.)).mx(px(2.)).text_size(px(12.)).line_height(px(17.4)).text_color(t.muted).child(n));
        }
        if let Some(e) = &s.error {
            col = col.child(div().id("sh-error").role(Role::Alert).text_size(px(12.)).text_color(t.err).child(e.clone()));
        }
        let qr = self.share_qr_of(s);
        match &qr {
            Some((text, foxy)) => col = col.child(self.share_qr_block(s, text, *foxy, cx)),
            None => {
                col = col.child(
                    div()
                        .flex()
                        .gap(px(12.))
                        .items_center()
                        .p(px(14.))
                        .rounded(px(14.))
                        .bg(t.field)
                        .border_1()
                        .border_dashed()
                        .border_color(t.field_border)
                        .child(svg().data(QR_OFF.as_bytes()).size(px(34.)).flex_none().text_color(t.muted))
                        .child(div().flex_1().text_size(px(13.)).line_height(px(19.5)).text_color(t.fg2).child(self.s.t("ui-sh-too-big"))),
                )
            }
        }
        // Share…: the QR payload (server), the list (group) or the URL (subscription)
        let (os_label, os_text) = match &s.target {
            ShareTarget::Server(_) => ("ui-sh-os", s.opts.as_ref().map(|o| o.qr.clone()).unwrap_or_default()),
            ShareTarget::Group(..) => ("ui-sh-os-list", s.lines.iter().map(|l| l.line.as_str()).collect::<Vec<_>>().join("\n")),
            ShareTarget::Subscription(..) => ("ui-sh-os-url", s.url.clone()),
        };
        let os_label = self.s.t(os_label);
        col = col.child(
            control("sh-os", Role::Button, os_label.clone(), t)
                .w_full()
                .min_h(px(46.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .rounded(px(13.))
                .bg(t.fg)
                .text_color(t.bg)
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(svg().data(svg_icon(UPLOAD, 2.).as_bytes()).size(px(16.)).flex_none().text_color(t.bg))
                .child(os_label)
                .on_click(cx.listener(move |this, _, _, cx| this.share_os(os_text.clone(), cx))),
        );
        col = col.child(div().flex().flex_col().gap(px(8.)).children(self.share_rows(s, qr.as_ref().map(|q| q.0.as_str()), cx)));
        col.into_any_element()
    }

    fn share_qr_block(&self, s: &ShareState, text: &str, foxy: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let label = self.share_qr_label(s, foxy);
        let q = Qr::encode(text).expect("checked");
        let parts = self.share_parts(s).len();
        let multi = parts > 1 || (matches!(s.target, ShareTarget::Group(..)) && s.lines.len() > 1);
        let (prev, next) = if parts > 1 { ("ui-sh-prev-part", "ui-sh-next-part") } else { ("ui-sh-prev", "ui-sh-next") };
        let rtl = self.s.rtl();
        let step = |id: &'static str, label: String, back: bool, off: bool| {
            let ic = if back != rtl { Icon::ChevronLeft } else { Icon::ChevronRight };
            control(id, Role::Button, label, t)
                .size(px(40.))
                .rounded(px(12.))
                .border_1()
                .border_color(t.field_border)
                .bg(t.field)
                .flex()
                .items_center()
                .justify_center()
                .when(off, |d| d.opacity(0.35).aria_disabled(true).cursor_default())
                .child(icon(ic, 18., t.fg))
        };
        let tile = control("sh-qr", Role::Button, self.s.t_with("ui-sh-open-full", &[("what", &label)]), t)
            .track_focus(&s.qr_focus)
            .relative()
            .size(px(232.))
            .p(px(12.))
            .rounded(px(20.))
            .bg(rgb(0xFFFFFF))
            .shadow(vec![BoxShadow::new(px(0.), px(8.), rgba(0x00000040)).blur_radius(px(28.))])
            .child(svg().data(q.svg().as_bytes()).size(px(208.)).text_color(rgb(0x0B0F16)))
            .child(div().absolute().top(px(116. - 24.)).left(px(116. - 24.)).size(px(48.)).rounded(px(12.)).bg(rgb(0xFFFFFF)).flex().items_center().justify_center().child(img(logo()).size(px(38.))))
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(s) = this.share.as_mut() {
                    s.full = true;
                    window.focus(&s.full_focus.clone(), cx);
                }
                cx.notify();
            }));
        let mut row = div().flex().items_center().gap(px(8.));
        if multi {
            // the stepper wraps around
            row = row.child(step("sh-prev", self.s.t(prev), true, false).on_click(cx.listener(|this, _, _, cx| this.share_step(-1, cx))));
        }
        row = row.child(tile);
        if multi {
            row = row.child(step("sh-next", self.s.t(next), false, false).on_click(cx.listener(|this, _, _, cx| this.share_step(1, cx))));
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(row)
            .child(div().id("sh-qr-label").role(Role::Status).aria_label(label.clone()).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.fg2).child(label))
            .when(parts > 1, |d| {
                let (id, ic) = if s.paused { ("ui-sh-play", Icon::Play) } else { ("ui-sh-pause", Icon::Pause) };
                d.child(
                    control("sh-play", Role::Button, self.s.t(id), t)
                        .min_h(px(36.))
                        .px(px(12.))
                        .rounded_full()
                        .border_1()
                        .border_color(t.field_border)
                        .bg(t.field)
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon(ic, 14., t.fg))
                        .child(self.s.t(id))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(s) = this.share.as_mut() {
                                s.paused = !s.paused;
                            }
                            cx.notify();
                        })),
                )
                .child(div().max_w(px(300.)).text_center().text_size(px(12.)).line_height(px(17.4)).text_color(t.muted).child(self.s.t("ui-sh-parts-note")))
            })
            .when(foxy && parts == 0, |d| d.child(div().max_w(px(300.)).text_center().text_size(px(12.)).line_height(px(17.4)).text_color(t.muted).child(self.s.t("ui-sh-foxy-only"))))
            .into_any_element()
    }

    fn share_qr_label(&self, s: &ShareState, foxy: bool) -> String {
        let parts = self.share_parts(s).len();
        if parts > 0 {
            return self.s.num(&self.s.t_with("ui-sh-part", &[("i", &(s.part % parts + 1).to_string()), ("n", &parts.to_string())]));
        }
        match &s.target {
            ShareTarget::Server(v) if foxy => {
                let _ = v;
                self.s.t("ui-sh-foxy")
            }
            ShareTarget::Server(v) => match s.opts.as_ref().and_then(|o| o.exports.first()).map(|e| e.kind) {
                Some(foxy_core::module::ExportKind::Link) => self.s.t_with("ui-sh-link-label", &[("proto", &v.protocol)]),
                _ => self.s.t_with("ui-sh-conf-label", &[("proto", &v.protocol)]),
            },
            ShareTarget::Group(..) => s.lines.get(s.idx).map_or_else(String::new, |l| {
                let proto = self.store.servers.values().flatten().find(|v| v.id == l.server.0.to_string()).map_or_else(|| l.protocol.clone(), |v| v.protocol.clone());
                self.s.num(&self.s.t_with("ui-sh-item-label", &[("name", &l.name), ("proto", &proto), ("i", &(s.idx + 1).to_string()), ("n", &s.lines.len().to_string())]))
            }),
            ShareTarget::Subscription(..) => self.s.t("ui-sh-sub-url"),
        }
    }

    /// The rows under the QR, in order: link, file, QR image, Amnezia key, Foxy link, profiles,
    /// details, Copy as.
    fn share_rows(&self, s: &ShareState, qr: Option<&str>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let hide = !s.reveal;
        let masked = |text: &str, secrets: &[String]| if hide { mask(text, secrets) } else { text.to_string() };
        match &s.target {
            ShareTarget::Server(v) => {
                let Some(o) = s.opts.as_ref() else { return rows };
                for e in &o.exports {
                    match e.kind {
                        foxy_core::module::ExportKind::Link => {
                            let scheme = e.text.split("://").next().unwrap_or_default().to_string();
                            rows.push(self.share_row(
                                "link",
                                Icon::Link,
                                self.s.t("ui-sh-link"),
                                self.s.t_with("ui-sh-link-desc", &[("scheme", &scheme)]),
                                Some((masked(&e.text, &o.secrets), false)),
                                true,
                                vec![("link".into(), self.s.t("ui-sh-copy-link"), Icon::Duplicate, true, Act::Copy(e.text.clone()))],
                                s,
                                cx,
                            ));
                        }
                        _ => {
                            // lower-case names from the stem, the module's extension (e.g. home-router.conf)
                            let ext = e.file_name.as_deref().and_then(|n| n.rsplit_once('.')).map_or("txt", |(_, x)| x);
                            let name = format!("{}.{ext}", o.file_stem);
                            let ovpn = name.ends_with(".ovpn");
                            let desc = match v.protocol.as_str() {
                                "WireGuard" => self.s.t("ui-sh-wg-desc"),
                                "AmneziaWG" => self.s.t("ui-sh-awg-desc"),
                                _ => self.s.num(&self.s.t_with("ui-sh-ovpn-desc", &[("size", &format!("{:.1} KB", e.text.len() as f64 / 1024.))])),
                            };
                            let copy = ("conf".to_string(), self.s.t("ui-sh-copy"), Icon::Duplicate, !ovpn, Act::Copy(e.text.clone()));
                            let save = ("save".to_string(), self.s.t("ui-sh-save"), Icon::Download, ovpn, Act::Save { name: name.clone(), bytes: e.text.clone().into_bytes() });
                            rows.push(self.share_row(
                                "file",
                                Icon::File,
                                name,
                                desc,
                                // an .ovpn preview shows its head only (no eye, nothing masked)
                                Some((if ovpn { e.text.clone() } else { masked(&e.text, &o.secrets) }, true)),
                                !ovpn,
                                if ovpn { vec![save, copy] } else { vec![copy, save] },
                                s,
                                cx,
                            ));
                        }
                    }
                }
                if let Some(q) = qr {
                    rows.push(self.share_row("png", Icon::Image, self.s.t("ui-sh-qr-image"), self.s.t("ui-sh-qr-image-desc"), None, false, vec![("png".into(), self.s.t("ui-sh-save-image"), Icon::Download, false, self.qr_png(q, &o.file_stem))], s, cx));
                }
                if let Some(k) = &o.amnezia_key {
                    let preview: String = k.chars().take(96).chain("…".chars()).collect();
                    rows.push(self.share_row("awgkey", Icon::Key, self.s.t("ui-sh-amnezia"), self.s.t("ui-sh-amnezia-desc"), Some((preview, false)), false, vec![("awgkey".into(), self.s.t("ui-sh-copy"), Icon::Duplicate, false, Act::Copy(k.clone()))], s, cx));
                }
                if o.qr_is_foxy || qr.is_none() {
                    let preview: String = o.foxy.chars().take(64).chain("…".chars()).collect();
                    rows.push(self.share_row("foxy", Icon::Link, self.s.t("ui-sh-foxy"), self.s.t("ui-sh-foxy-desc"), Some((preview, false)), false, vec![("foxy".into(), self.s.t("ui-sh-copy"), Icon::Duplicate, true, Act::Copy(o.foxy.clone()))], s, cx));
                }
                rows.push(self.share_row("send", Icon::SendTo, self.s.t("ui-tx-title"), self.s.t("ui-tx-row-desc"), None, false, vec![("send".into(), self.s.t("ui-tx-title"), Icon::SendTo, false, Act::Send(o.foxy.clone()))], s, cx));
                for (i, p) in o.profiles.iter().enumerate() {
                    let name = p.file_name.clone().unwrap_or_default();
                    let desc = if name.ends_with(".mobileconfig") { self.s.t("ui-sh-apple") } else { self.s.t("ui-sh-sswan") };
                    let key: &'static str = if i == 0 { "prof0" } else { "prof1" };
                    rows.push(self.share_row(key, Icon::File, name.clone(), desc, None, false, vec![(key.into(), self.s.t("ui-sh-save"), Icon::Download, true, Act::Save { name, bytes: p.text.clone().into_bytes() })], s, cx));
                }
                if !o.details.is_empty() {
                    rows.push(self.share_details(s, o, cx));
                }
                if !o.copy_as.is_empty() {
                    let desc = o.copy_as.iter().map(|f| self.s.t(fmt_desc(f.format))).collect::<Vec<_>>().join(" · ");
                    let label = self.s.t("ui-sh-copy-as-row");
                    let (fl, bd) = flat(&self.theme);
                    let t = &self.theme;
                    let chevron = if self.s.rtl() { Icon::ChevronLeft } else { Icon::ChevronRight };
                    rows.push(
                        control("sh-drill", Role::Button, format!("{label}, {desc}"), t)
                            .track_focus(&s.drill_focus)
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .min_h(px(56.))
                            .py(px(8.))
                            .when(!self.s.rtl(), |d| d.pl(px(12.)).pr(px(10.)))
                            .when(self.s.rtl(), |d| d.pr(px(12.)).pl(px(10.)))
                            .rounded(px(14.))
                            .bg(fl)
                            .border_1()
                            .border_color(bd)
                            .child(svg().data(svg_icon(CODE, 1.8).as_bytes()).size(px(18.)).flex_none().text_color(t.fg2))
                            .child(two_lines(label, desc, t))
                            .child(icon(chevron, 18., t.muted))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(s) = this.share.as_mut() {
                                    s.copy_as = true;
                                    s.fmt = 0;
                                }
                                window.focus(&this.sheet_focus, cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
            }
            ShareTarget::Group(..) => {
                if let Some(q) = qr {
                    let stem = foxy_core::share::file_stem(&s.lines.get(s.idx).map_or_else(String::new, |l| l.name.clone()));
                    rows.push(self.share_row("png", Icon::Image, self.s.t("ui-sh-qr-image"), self.s.t("ui-sh-qr-image-desc"), None, false, vec![("png".into(), self.s.t("ui-sh-save-image"), Icon::Download, false, self.qr_png(q, &stem))], s, cx));
                }
                let list = s.lines.iter().map(|l| l.line.as_str()).collect::<Vec<_>>().join("\n");
                let stem = self.share_who(s).1;
                let stem = foxy_core::share::file_stem(&stem);
                let n = s.lines.len().to_string();
                rows.push(self.share_row(
                    "list",
                    Icon::Link,
                    self.s.num(&self.s.t_with("ui-sh-all", &[("n", &n)])),
                    self.s.t("ui-sh-list-desc"),
                    Some((masked(&list, &s.list_secrets), true)),
                    true,
                    vec![
                        ("list".into(), self.s.t("ui-sh-copy-list"), Icon::Duplicate, true, Act::Copy(list.clone())),
                        ("txt".into(), self.s.t("ui-sh-save-txt"), Icon::Download, false, Act::Save { name: format!("{stem}.txt"), bytes: list.clone().into_bytes() }),
                    ],
                    s,
                    cx,
                ));
                rows.push(self.share_row("send", Icon::SendTo, self.s.t("ui-tx-title"), self.s.t("ui-tx-row-desc"), None, false, vec![("send".into(), self.s.t("ui-tx-title"), Icon::SendTo, false, Act::Send(list))], s, cx));
            }
            ShareTarget::Subscription(..) => {
                // the host stays readable; the path and query carry the token
                let shown = if hide {
                    let path_end = s.url.find(['?', '#']).unwrap_or(s.url.len());
                    let keep = s.url[..path_end].rfind('/').filter(|&i| i > s.url.find("://").map_or(0, |j| j + 2)).map_or(s.url.len(), |i| i + 1);
                    format!("{}••••••••", &s.url[..keep])
                } else {
                    s.url.clone()
                };
                if let Some(q) = qr {
                    let stem = foxy_core::share::file_stem(&self.share_who(s).1);
                    rows.push(self.share_row("png", Icon::Image, self.s.t("ui-sh-qr-image"), self.s.t("ui-sh-qr-image-desc"), None, false, vec![("png".into(), self.s.t("ui-sh-save-image"), Icon::Download, false, self.qr_png(q, &stem))], s, cx));
                }
                rows.push(self.share_row("sub", Icon::Link, self.s.t("ui-sh-sub-url"), self.s.t("ui-sh-sub-url-desc"), Some((shown, false)), true, vec![("sub".into(), self.s.t("ui-sh-copy-url"), Icon::Duplicate, true, Act::Copy(s.url.clone()))], s, cx));
                rows.push(self.share_row("send", Icon::SendTo, self.s.t("ui-tx-title"), self.s.t("ui-tx-row-desc"), None, false, vec![("send".into(), self.s.t("ui-tx-title"), Icon::SendTo, false, Act::Send(s.url.clone()))], s, cx));
            }
        }
        rows
    }

    /// A row card: icon, title and description, the reveal eye, a preview, then its buttons.
    #[allow(clippy::too_many_arguments)]
    fn share_row(
        &self,
        id: &'static str,
        ic: Icon,
        title: String,
        desc: String,
        preview: Option<(String, bool)>,
        reveal: bool,
        acts: Vec<(String, String, Icon, bool, Act)>,
        s: &ShareState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let mut head = div().flex().items_center().gap(px(10.)).child(row_icon(ic, t)).child(two_lines(title.clone(), desc, t));
        if reveal {
            head = head.child(self.reveal_button(SharedString::from(format!("sh-eye-{id}")), s, cx));
        }
        let mut card = div().id(SharedString::from(format!("sh-row-{id}"))).role(Role::Group).aria_label(title).flex().flex_col().gap(px(8.)).p(px(12.)).rounded(px(14.)).bg(fl).border_1().border_color(bd).child(head);
        if let Some((text, multi)) = preview {
            card = card.child(
                div()
                    // max-height 92 px content box + 2 × 8 padding
                    .max_h(px(108.))
                    .overflow_hidden()
                    .py(px(8.))
                    .px(px(10.))
                    .rounded(px(9.))
                    .bg(fl)
                    .font_family(theme::MONO)
                    .text_size(px(11.))
                    .line_height(px(16.5))
                    .text_color(t.fg2)
                    .ltr()
                    .text_left()
                    .when(!multi, |d| d.child(break_anywhere(&text)))
                    // only the head is in the tree (an .ovpn's key block never reaches a screen reader)
                    .when(multi, |d| d.child(div().flex().flex_col().children(text.lines().take(6).map(|l| div().child(if l.is_empty() { " ".to_string() } else { break_anywhere(l) })).collect::<Vec<_>>()))),
            );
        }
        let mut buttons = div().flex().flex_wrap().gap(px(6.));
        for (key, label, ic, primary, act) in acts {
            buttons = buttons.child(self.act_button(key, label, ic, primary, act, s, cx));
        }
        card.child(buttons).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn act_button(&self, key: String, label: String, ic: Icon, primary: bool, act: Act, s: &ShareState, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.theme;
        let flashed = s.flash.as_ref().filter(|(k, _)| *k == key).map(|(_, saved)| *saved);
        let label = match flashed {
            Some(false) => self.s.t("ui-sh-copied"),
            Some(true) => self.s.t("ui-sh-saved"),
            None => label,
        };
        let ic = if flashed.is_some() { Icon::Check } else { ic };
        let (fg, bg) = if primary { (t.bg, t.fg) } else { (t.fg, rgba(0x00000000)) };
        let k = key.clone();
        control(SharedString::from(format!("sh-act-{key}")), Role::Button, label.clone(), t)
            .flex_1()
            .min_w_0()
            .min_h(px(38.))
            .px(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(px(10.))
            .when(!primary, |d| d.border_1().border_color(t.field_border))
            .bg(bg)
            .text_color(fg)
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .child(icon(ic, 14., fg))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.share_act(k.clone(), act.clone(), cx)))
    }

    fn reveal_button(&self, id: SharedString, s: &ShareState, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.theme;
        let label = self.s.t(if s.reveal { "ui-sh-hide" } else { "ui-sh-show" });
        ghost_button(id, label, t)
            .aria_toggled(if s.reveal { Toggled::True } else { Toggled::False })
            .flex_none()
            .size(px(34.))
            .rounded(px(9.))
            .child(icon(if s.reveal { Icon::EyeOff } else { Icon::Eye }, 17., t.muted))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(s) = this.share.as_mut() {
                    s.reveal = !s.reveal;
                }
                cx.notify();
            }))
    }

    /// System VPNs: the values for setting it up by hand, the password masked until revealed.
    fn share_details(&self, s: &ShareState, o: &ShareOptions, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let title = self.s.t("ui-sh-details");
        let all = o.details.iter().map(|d| format!("{}: {}", self.s.t(d.label), d.value)).collect::<Vec<_>>().join("\n");
        let mut grid = div().flex().flex_col().gap(px(4.)).text_size(px(12.));
        for (i, d) in o.details.iter().enumerate() {
            let v = if d.secret && !s.reveal { "••••••••".to_string() } else { d.value.clone() };
            grid = grid.child(
                div()
                    .id(("sh-kv", i))
                    .flex()
                    .gap(px(14.))
                    .child(div().w(px(96.)).flex_none().text_color(t.muted).child(self.s.t(d.label)))
                    .child(div().flex_1().min_w_0().font_family(theme::MONO).text_color(t.fg).ltr().child(break_anywhere(&v))),
            );
        }
        div()
            .id("sh-row-details")
            .role(Role::Group)
            .aria_label(title.clone())
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .rounded(px(14.))
            .bg(fl)
            .border_1()
            .border_color(bd)
            .child(div().flex().items_center().gap(px(10.)).child(row_icon(Icon::IdCard, t)).child(two_lines(title, self.s.t("ui-sh-details-desc"), t)).child(self.reveal_button("sh-eye-details".into(), s, cx)))
            .child(grid)
            .child(div().flex().gap(px(6.)).mt(px(4.)).child(self.act_button("details".into(), self.s.t("ui-sh-copy-all"), Icon::Duplicate, false, Act::Copy(all), s, cx)))
            .into_any_element()
    }

    fn share_copy_as(&self, s: &ShareState, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let Some(o) = s.opts.as_ref() else { return div().into_any_element() };
        let i = s.fmt.min(o.copy_as.len().saturating_sub(1));
        let f = &o.copy_as[i];
        let label = fmt_label(f.format);
        let wg = matches!(&s.target, ShareTarget::Server(v) if v.protocol == "WireGuard" || v.protocol == "AmneziaWG");
        let hint = match f.format {
            CopyFormat::Clash => "ui-sh-hint-clash",
            CopyFormat::SingBox if wg => "ui-sh-hint-endpoint",
            _ => "ui-sh-hint-outbound",
        };
        let seg = div().id("sh-formats").role(Role::Group).aria_label(self.s.t("ui-sh-format")).flex().gap(px(4.)).p(px(4.)).rounded(px(12.)).bg(fl).border_1().border_color(bd).children(o.copy_as.iter().enumerate().map(|(j, g)| {
            let on = j == i;
            control(("sh-fmt", j), Role::Button, fmt_label(g.format), t)
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .flex_1()
                .min_w_0()
                .min_h(px(36.))
                .px(px(6.))
                .rounded(px(9.))
                .when(on, |d| d.bg(t.raised))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .whitespace_nowrap()
                .child(fmt_label(g.format))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(s) = this.share.as_mut() {
                        s.fmt = j;
                    }
                    cx.notify();
                }))
        }));
        let text = if s.reveal { f.text.clone() } else { mask(&f.text, &o.secrets) };
        let ext = f.format.ext();
        let name = format!("{}{ext}", o.file_stem);
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(s.error.clone().map(|e| div().id("sh-error").role(Role::Alert).text_size(px(12.)).text_color(t.err).child(e)))
            .child(seg)
            // sing-box has no AmneziaWG
            .when(matches!(&s.target, ShareTarget::Server(v) if v.protocol == "AmneziaWG"), |d| d.child(div().px(px(2.)).text_size(px(12.)).text_color(t.muted).child(self.s.t("ui-sh-awg-no-singbox"))))
            .child(div().flex().items_center().justify_between().px(px(2.)).child(div().text_size(px(12.)).text_color(t.muted).child(self.s.t(hint))).child(self.reveal_button("sh-eye-fmt".into(), s, cx)))
            .child(
                control("sh-pre", Role::Document, self.s.t_with("ui-sh-preview", &[("format", label)]), t)
                    .cursor_default()
                    .p(px(12.))
                    .rounded(px(12.))
                    .bg(fl)
                    .border_1()
                    .border_color(bd)
                    .overflow_x_scroll()
                    .font_family(theme::MONO)
                    .text_size(px(11.))
                    .line_height(px(17.6))
                    .text_color(t.fg2)
                    .ltr()
                    .text_left()
                    .whitespace_nowrap()
                    .child(div().flex().flex_col().children(text.lines().map(|l| div().whitespace_nowrap().child(if l.is_empty() { " ".to_string() } else { l.to_string() })).collect::<Vec<_>>())),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(self.big_button("fmt", self.s.t("ui-sh-copy"), true, Act::Copy(f.text.clone()), s, cx))
                    .child(self.big_button("fmt-save", self.s.t_with("ui-sh-save-ext", &[("ext", ext)]), false, Act::Save { name, bytes: f.text.clone().into_bytes() }, s, cx)),
            )
            .into_any_element()
    }

    fn big_button(&self, key: &'static str, label: String, primary: bool, act: Act, s: &ShareState, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.theme;
        let label = match s.flash.as_ref().filter(|(k, _)| k == key) {
            Some((_, false)) => self.s.t("ui-sh-copied"),
            Some((_, true)) => self.s.t("ui-sh-saved"),
            None => label,
        };
        control(key, Role::Button, label.clone(), t)
            .flex_1()
            .min_h(px(44.))
            .rounded(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.))
            .font_weight(FontWeight::SEMIBOLD)
            .when(primary, |d| d.bg(t.fg).text_color(t.bg))
            .when(!primary, |d| d.bg(t.field).border_1().border_color(t.field_border).text_color(t.fg))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.share_act(key.to_string(), act.clone(), cx)))
    }

    /// The full-screen QR over the whole panel; any click or Escape closes it.
    fn share_full(&self, s: &ShareState, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, foxy) = self.share_qr_of(s)?;
        let q = Qr::encode(&text)?;
        let label = self.share_qr_label(s, foxy);
        let t = &self.theme;
        Some(
            control("sh-full", Role::Button, self.s.t("ui-sh-close-full"), t)
                .track_focus(&s.full_focus)
                // a multi-part QR: Left/Right step, Space pauses
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                    let Some(st) = this.share.as_ref() else { return };
                    if this.share_parts(st).len() < 2 {
                        return;
                    }
                    let rtl = this.s.rtl();
                    match ev.keystroke.key.as_str() {
                        "left" => this.share_step(if rtl { 1 } else { -1 }, cx),
                        "right" => this.share_step(if rtl { -1 } else { 1 }, cx),
                        "space" => {
                            if let Some(s) = this.share.as_mut() {
                                s.paused = !s.paused;
                            }
                            cx.notify();
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba(0x03060ae0))
                .cursor_pointer()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(18.))
                .child(
                    div()
                        .relative()
                        .size(px(360.))
                        .p(px(18.))
                        .rounded(px(26.))
                        .bg(rgb(0xFFFFFF))
                        .child(svg().data(q.svg().as_bytes()).size(px(324.)).text_color(rgb(0x0B0F16)))
                        .child(div().absolute().top(px(180. - 37.)).left(px(180. - 37.)).size(px(74.)).rounded(px(18.)).bg(rgb(0xFFFFFF)).flex().items_center().justify_center().child(img(logo()).size(px(58.)))),
                )
                .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(0xE3E8EF)).child(label))
                .when(self.share_parts(s).len() > 1, |d| {
                    // previous / pause-play / next for a multi-part QR; clicks here don't close the view
                    let rtl = self.s.rtl();
                    let btn = |id: &'static str, label: String, ic: Icon| {
                        control(id, Role::Button, label, t)
                            .size(px(44.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgba(0xffffff33))
                            .bg(rgba(0xffffff14))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(ic, 18., gpui::rgba(0xE3E8EFff)))
                    };
                    let (pl, pi) = if s.paused { ("ui-sh-play", Icon::Play) } else { ("ui-sh-pause", Icon::Pause) };
                    d.child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(btn("sh-full-prev", self.s.t("ui-sh-prev-part"), if rtl { Icon::ChevronRight } else { Icon::ChevronLeft }).on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.share_step(-1, cx)
                            })))
                            .child(btn("sh-full-play", self.s.t(pl), pi).on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(s) = this.share.as_mut() {
                                    s.paused = !s.paused;
                                }
                                cx.notify();
                            })))
                            .child(btn("sh-full-next", self.s.t("ui-sh-next-part"), if rtl { Icon::ChevronLeft } else { Icon::ChevronRight }).on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.share_step(1, cx)
                            }))),
                    )
                })
                .child(div().text_size(px(12.)).text_color(rgb(0x92A0B3)).child(self.s.t("ui-sh-full-hint")))
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(s) = this.share.as_mut() {
                        s.full = false;
                        window.focus(&s.qr_focus.clone(), cx);
                    }
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The Share submenu next to the row menu (ShareSubmenu: under the parent's Share item, at the other edge).
    pub(super) fn share_submenu(&self, top: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let rtl = self.s.rtl();
        let Some(server) = self.menu_server.clone() else { return div().into_any_element() };
        let name = self.store.servers.values().flatten().find(|s| s.id == server).map_or_else(String::new, |s| s.name.clone());
        let items = self.share_sub_items(&server);
        let hover = t.flat;
        let menu = glass_strong(t)
            .id("sh-sub")
            .key_context("Popup")
            .role(Role::Menu)
            .aria_label(self.s.t_with("ui-share-server", &[("name", &name)]))
            .occlude()
            .absolute()
            .top(px(top))
            .when(!rtl, |d| d.left(px(16.)))
            .when(rtl, |d| d.right(px(16.)))
            .w(px(200.))
            .p(px(6.))
            .rounded(px(14.))
            .shadow(vec![BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))])
            .flex()
            .flex_col()
            .children(items.into_iter().enumerate().map(|(i, (key, label, reason))| {
                let sep = key == "sh-as-0" || key == "sh-all";
                let ic = match key.as_str() {
                    "sh-copy-link" | "sh-copy-foxy" => svg_icon(LINK, 1.8),
                    "sh-os" => svg_icon(UPLOAD, 1.8),
                    "sh-qr" => svg_icon(QR, 1.8),
                    "sh-save-qr" => svg_icon(IMAGE, 1.8),
                    "sh-all" => svg_icon(DOTS, 1.8),
                    _ => svg_icon(CODE, 1.8),
                };
                let fg = t.fg;
                let picked = key.clone();
                let el = control(("sh-sub-opt", i), Role::MenuItem, label.clone(), t)
                    .track_focus(&self.menu_focus[i])
                    .when_some(reason.clone(), |d, r| d.aria_description(r))
                    .hover_style(move |s| s.bg(hover))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(38.))
                    .px(px(10.))
                    .rounded(px(9.))
                    .text_size(px(13.))
                    .text_color(fg)
                    .child(svg().data(ic.as_bytes()).size(px(15.)).flex_none().text_color(fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().child(label))
                            .children(reason.map(|r| div().text_size(px(11.)).text_color(t.muted).child(r))),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(row) = this.store.servers.values().flatten().find(|s| Some(&s.id) == this.menu_server.as_ref()).cloned() {
                            this.pick_share_sub(row, &picked, window, cx);
                        }
                    }));
                div().flex().flex_col().when(sep, |d| d.child(div().id(("sh-sep", i)).aria_hidden().h(px(1.)).my(px(4.)).mx(px(6.)).bg(t.field_border))).child(el)
            }));
        super::widgets::motion::rise("sh-sub-rise", menu).into_any_element()
    }

    /// Popup items for `Popup::ShareSub` (arrow keys walk them).
    pub(super) fn share_sub_popup_items(&self) -> Vec<(String, SharedString, bool)> {
        self.menu_server.as_ref().map(|id| self.share_sub_items(id).into_iter().map(|(k, l, _)| (k, l, false)).collect()).unwrap_or_default()
    }
}

impl Panel {
    /// Fixtures: FOXY_SHARE=server:<id>|group:<id>|sub:<id>, then `:full`, `:copyas`, `:reveal`, `:fmt<n>`, `:item<n>`.
    #[cfg(feature = "fixtures")]
    pub(super) fn open_fixture_share(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut parts = spec.split(':');
        let kind = parts.next().unwrap_or("server");
        let id = parts.next().unwrap_or("1").to_string();
        let flags: Vec<&str> = parts.collect();
        let name = self.store.groups.iter().find(|g| g.id == id).map_or_else(String::new, |g| g.name.clone());
        let target = match kind {
            "group" => ShareTarget::Group(id, name),
            "sub" => ShareTarget::Subscription(id, name),
            _ => match self.store.servers.values().flatten().find(|s| s.id == id).cloned() {
                Some(s) => ShareTarget::Server(s),
                None => return,
            },
        };
        self.open_share(target, flags.contains(&"full"), window, cx);
        if let Some(s) = self.share.as_mut() {
            s.copy_as = flags.contains(&"copyas");
            s.reveal = flags.contains(&"reveal");
            for f in &flags {
                if let Some(n) = f.strip_prefix("fmt").and_then(|n| n.parse().ok()) {
                    s.fmt = n;
                }
                if let Some(n) = f.strip_prefix("item").and_then(|n| n.parse().ok()) {
                    s.idx = n;
                }
                if let Some(y) = f.strip_prefix("scroll").and_then(|n| n.parse::<f32>().ok()) {
                    s.scroll.set_offset(gpui::point(px(0.), px(-y)));
                }
            }
        }
    }
}

fn fmt_label(f: CopyFormat) -> &'static str {
    match f {
        CopyFormat::Clash => "Clash / mihomo",
        CopyFormat::SingBox => "sing-box",
        CopyFormat::Xray => "Xray",
    }
}

fn fmt_desc(f: CopyFormat) -> &'static str {
    match f {
        CopyFormat::Clash => "ui-sh-fmt-clash",
        CopyFormat::SingBox => "ui-sh-fmt-singbox",
        CopyFormat::Xray => "ui-sh-fmt-xray",
    }
}

fn two_lines(title: String, desc: String, t: &Theme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(1.))
        .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().text_size(px(11.)).text_color(t.muted).child(desc))
}

fn row_icon(ic: Icon, t: &Theme) -> AnyElement {
    let path = match ic {
        Icon::Link => LINK,
        Icon::Image => IMAGE,
        Icon::IdCard => ID,
        Icon::Key => KEY,
        _ => FILE,
    };
    svg().data(svg_icon(path, 1.8).as_bytes()).size(px(18.)).flex_none().text_color(t.fg2).into_any_element()
}

/// Long tokens wrap anywhere (`overflow-wrap: anywhere`): a zero-width space after every character.
fn break_anywhere(s: &str) -> String {
    s.chars().flat_map(|c| [c, '\u{200B}']).collect()
}

pub(super) fn svg_icon(path: &str, stroke: f32) -> String {
    format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round"><path d="{path}"/></svg>"##)
}

// icon paths
const LINK: &str = "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1";
const FILE: &str = "M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9zM14 3v6h6";
const CODE: &str = "m8 7-5 5 5 5M16 7l5 5-5 5";
const ID: &str = "M4 5h16v14H4zM8 10h4M8 14h8";
const KEY: &str = "M15 7a4 4 0 1 1-3.9 5H3v3h3v3h3v-3h2.1A4 4 0 0 1 15 7z";
const IMAGE: &str = "M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4";
const UPLOAD: &str = "M12 3v12M8 7l4-4 4 4M5 12v7a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-7";
const QR: &str = "M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h2v2h-2zM18 18h2v2";
const DOTS: &str = "M5 12h.01M12 12h.01M19 12h.01";
const QR_OFF: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h2v2h-2zM18 18h2v2"/><path d="M3 21 21 3"/></svg>"##;

#[cfg(test)]
mod tests {
    #[test]
    fn initials_of_names() {
        assert_eq!(super::initials("Home lab"), "HL");
        assert_eq!(super::initials("Nimbus"), "N");
    }
}

//! The Add sheet: the menu (520 px) and the paste, file and
//! create-manually steps (740 px), with the footer's target group and action. The QR step is in scan.rs.

use gpui::{AnyElement, BoxShadow, Context, Div, ExternalPaths, FontWeight, Rgba, Role, SharedString, div, prelude::*, px, rgba};
use gpui_ce_elements::editable_text::{text_area, text_input};

use super::{
    panel::{Popup, AddStep, Panel},
    theme::{self, Theme},
    widgets::{Icon, control, country_mark, ghost_button, glass_strong, icon},
};
use crate::application::model::ImportPreview;

/// Core's protocol id for a grid name: "IKEv2 / IPsec" -> "ikev2".
fn proto_id(name: &str) -> String {
    let id = name.split(' ').next().unwrap_or(name).chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    // the grid shows the common names; core's ids are shorter for two of them
    match id.as_str() {
        "socks5" => "socks".into(),
        "naiveproxy" => "naive".into(),
        _ => id,
    }
}

/// `--flat` / `--flatbd` of the Add sheet.
pub(super) fn flat(t: &Theme) -> (Rgba, Rgba) {
    if t.dark_mode() { (rgba(0x7f8ca01a), rgba(0x7f8ca033)) } else { (rgba(0x1d27360d), rgba(0x1d27361f)) }
}

fn badge(text: impl Into<SharedString>, t: &Theme) -> Div {
    let (_, bd) = flat(t);
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .border_1()
        .border_color(bd)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.fg2)
        .child(text.into())
}

impl Panel {
    pub(super) fn add_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (_, bd) = flat(t);
        let menu = self.add_step == AddStep::Menu;
        let title = self.s.t(match self.add_step {
            AddStep::Menu => "ui-add-title",
            AddStep::Paste => "ui-add-paste",
            AddStep::Qr => "ui-add-qr",
            AddStep::Receive => "ui-add-receive",
            AddStep::Send => "ui-tx-title",
            AddStep::File => "ui-add-file",
            AddStep::Manual => "ui-add-manual",
            AddStep::Login => "ui-add-login",
        });
        let header = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .pt(px(6.))
            .px(px(10.))
            .pb(px(4.))
            .when(!menu, |d| {
                d.child(
                    ghost_button("add-back", self.s.t("ui-back"), t)
                        .size(px(40.))
                        .rounded(px(10.))
                        .child(icon(if self.s.rtl() { Icon::ChevronRight } else { Icon::ChevronLeft }, 20., t.fg))
                        .on_click(cx.listener(|this, _, _, cx| this.open_step(AddStep::Menu, cx))),
                )
            })
            .child(
                div()
                    .id("add-title")
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .flex_1()
                    .when(menu && !self.s.rtl(), |d| d.ml(px(8.)))
                    .when(menu && self.s.rtl(), |d| d.mr(px(8.)))
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.clone()),
            )
            .child(
                ghost_button("add-close", self.s.t("ui-close"), t).size(px(40.)).rounded(px(10.)).child(icon(Icon::Close, 18., t.fg)).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.sheet = None;
                        cx.notify();
                    }),
                ),
            );
        let body = div().id("add-body").flex_1().min_h_0().overflow_y_scroll().pt(px(4.)).px(px(14.)).pb(px(18.)).flex().flex_col().gap(px(14.));
        let body = match self.add_step {
            AddStep::Menu => body.child(self.add_menu_body(cx).into_any_element()),
            AddStep::Paste => body.child(self.paste_body(cx).into_any_element()),
            AddStep::Qr => body.child(self.scan_body(cx)),
            AddStep::Receive => body.child(self.receive_body(cx)),
            AddStep::Send => body.child(self.send_body(cx)),
            AddStep::File => body.child(self.file_body(cx)),
            AddStep::Manual => body.child(self.manual_body(cx)),
            AddStep::Login => body.child(self.login_body(cx)),
        };
        let sheet = glass_strong(t)
            .id("add-sheet")
            .role(Role::Dialog)
            .aria_label(title)
            .aria_modal(true)
            .occlude()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            // 644/740 content box + 1 px borders; the login entry adds a 62 px row to the menu
            .h(px(if menu { 708. } else { 742. }))
            .rounded_t(px(24.))
            .flex()
            .flex_col()
            .child(div().flex_none().self_center().mt(px(8.)).w(px(36.)).h(px(4.)).rounded(px(2.)).bg(bd))
            .child(header)
            .child(body)
            .when(!menu && !matches!(self.add_step, AddStep::Qr | AddStep::Login | AddStep::Receive | AddStep::Send), |d| d.child(self.add_footer(cx)))
            .when_some(self.popup, |d, m| d.child(self.add_popup(m, cx)));
        let scrim = div().bg(t.scrim);
        let scrim = if t.reduced_transparency { scrim } else { scrim.backdrop_blur(px(6.)) };
        div()
            .absolute()
            .inset_0()
            .child(scrim.id("scrim").absolute().inset_0().top(px(-24.)).aria_hidden().on_click(cx.listener(|this, _, _, cx| {
                this.sheet = None;
                cx.notify();
            })))
            .child(sheet)
            .into_any_element()
    }

    fn add_menu_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let entries = [
            ("add-paste", Icon::Paste, "ui-add-paste", "ui-add-paste-menu-hint", "Ctrl+V", true),
            ("add-qr", Icon::Qr, "ui-add-qr", "ui-add-qr-hint", "Q", true),
            ("add-receive", Icon::Device, "ui-add-receive", "ui-add-receive-hint", "R", true),
            ("add-file", Icon::File, "ui-add-file", "ui-add-file-hint", "O", true),
            ("add-manual", Icon::Pencil, "ui-add-manual", "ui-add-manual-hint", "N", true),
            ("add-login", Icon::Key, "ui-add-login", "ui-add-login-hint", "L", true),
        ];
        div()
            .key_context("AddMenu")
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().mt(px(2.)).mx(px(6.)).text_size(px(13.)).line_height(px(19.5)).text_color(t.muted).child(self.s.t("ui-add-intro")))
            .child(div().flex().flex_col().gap(px(2.)).children(entries.into_iter().map(|(id, i, label, hint, key, built)| {
                let step = match id {
                    "add-file" => AddStep::File,
                    "add-manual" => AddStep::Manual,
                    "add-qr" => AddStep::Qr,
                    "add-login" => AddStep::Login,
                    "add-receive" => AddStep::Receive,
                    _ => AddStep::Paste,
                };
                let hover = t.flat;
                control(id, Role::Button, self.s.t(label), t)
                    .when(id == "add-paste", |d| d.track_focus(&self.sheet_focus))
                    .when(!built, |d| d.aria_disabled(true).aria_description(self.s.t("ui-not-built")).cursor_default())
                    .when(built, |d| d.hover_style(move |s| s.bg(hover)))
                    .w_full()
                    .min_h(px(60.))
                    .px(px(8.))
                    .rounded(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_none().size(px(40.)).rounded(px(12.)).bg(fl).border_1().border_color(bd).flex().items_center().justify_center().child(icon(i, 20., t.fg)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(self.s.t(label)))
                            .child(div().text_size(px(12.)).text_color(t.muted).truncate().child(self.s.t(hint))),
                    )
                    .child(div().font_family(theme::MONO).text_size(px(11.)).px(px(6.)).py(px(2.)).border_1().border_color(bd).rounded(px(5.)).text_color(t.muted).child(key))
                    .when(built, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            if step == AddStep::Login {
                                this.open_login("", None, cx);
                            } else {
                                this.open_step(step, cx);
                            }
                        }))
                    })
            })))
    }

    fn paste_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let preview = &self.store.preview;
        let (status, color): (String, Rgba) = match preview {
            ImportPreview::Empty => (self.s.t("ui-paste-waiting"), t.muted),
            ImportPreview::Detecting => (self.s.t("ui-paste-detecting"), t.muted),
            ImportPreview::Subscription(sp) => (self.s.num(&self.s.t_with("ui-paste-sub-found", &[("count", &sp.servers.len().to_string())])), t.ok),
            // one server: "VLESS link · 1 server" / "OpenVPN config · 1 server"
            ImportPreview::Servers(v) if v.len() == 1 => {
                let text = self.add_text.read(cx);
                let link = text.as_str().trim().lines().count() == 1 && text.as_str().contains("://");
                (self.s.num(&self.s.t_with(if link { "ui-paste-link-one" } else { "ui-paste-config-one" }, &[("proto", &v[0].protocol)])), t.ok)
            }
            ImportPreview::Servers(v) => {
                let lines = self.add_text.read(cx).as_str().lines().filter(|l| !l.trim().is_empty()).count().max(1).to_string();
                (self.s.num(&self.s.t_with("ui-paste-links-found", &[("count", &lines), ("servers", &v.len().to_string())])), t.ok)
            }
            ImportPreview::NotRecognised => (self.s.t("ui-paste-unknown"), t.err),
            ImportPreview::Failed(e) => (e.clone(), t.err),
        };
        // a scan landed here: say so ahead of the detection
        let scanned = self.add_scanned.as_deref().is_some_and(|s| s == self.add_text.read(cx).as_str());
        let status = if scanned { format!("{} {status}", self.s.t("ui-qr-scanned")) } else { status };
        let input = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().px(px(4.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(self.s.t("ui-paste-label")))
            .child(
                div().h(px(98.)).p(px(12.)).rounded(px(14.)).bg(fl).border_1().border_color(bd).overflow_hidden().child(
                    text_area("add-text")
                        .state(self.add_text.downgrade())
                        .aria_label(self.s.t("ui-paste-label"))
                        .tab_index(1)
                        .placeholder(self.s.t("ui-paste-placeholder"))
                        .placeholder_color(t.muted)
                        .caret_color(Theme::hsla(t.fg))
                        .size_full()
                        .ltr()
                        .font_family(theme::MONO)
                        .text_size(px(12.))
                        .line_height(px(18.)),
                ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px(px(4.))
                    .child(div().id("add-status").role(Role::Status).aria_label(status.clone()).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(status)),
            );
        let card = |d: Div| d.rounded(px(16.)).bg(fl).border_1().border_color(bd);
        let result: Option<AnyElement> = match preview {
            ImportPreview::Subscription(sp) => {
                let initial = sp.title.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                let fact = |k: &str, v: String| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_size(px(11.)).text_color(t.muted).child(self.s.t(k)))
                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(self.s.num(&v)))
                };
                let interval = match self.add_interval {
                    None => sp.update_hours.map_or_else(|| self.s.t("ui-update-default"), |h| self.s.num(&self.s.t_with("ui-update-provider", &[("hours", &h.to_string())]))),
                    Some(None) => self.s.t("ui-update-manual"),
                    Some(Some(1)) => self.s.t("ui-update-hourly"),
                    Some(Some(6)) => self.s.t("ui-update-6h"),
                    Some(Some(_)) => self.s.t("ui-update-daily"),
                };
                Some(
                    card(div())
                        .id("sub-card")
                        .role(Role::Group)
                        .aria_label([Some(self.s.t("ui-sub-found")), sp.key_fingerprint.as_ref().map(|fp| self.s.t_with("usub-import-key", &[("fp", fp)]))].into_iter().flatten().collect::<Vec<_>>().join(". "))
                        .p(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(div().flex_none().size(px(38.)).rounded(px(11.)).bg(t.raised).flex().items_center().justify_center().text_size(px(15.)).font_weight(FontWeight::BOLD).child(initial))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child(sp.title.clone()))
                                        .child(div().font_family(theme::MONO).text_size(px(11.)).text_color(t.muted).truncate().ltr().child(sp.host.clone())),
                                )
                                .child(badge(self.s.t("ui-sub-badge"), t)),
                        )
                        // a usub:// link with a key: only a body signed by it was accepted
                        .children(sp.key_fingerprint.as_ref().map(|fp| {
                            div().id("sub-key").font_family(theme::MONO).text_size(px(11.)).text_color(t.fg2).ltr().child(self.s.t_with("usub-import-key", &[("fp", fp)]))
                        }))

                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(fact("ui-sub-servers", sp.servers.len().to_string()))
                                .child(fact("ui-sub-data-left", sp.data_left.map_or_else(|| "—".into(), |b| self.s.num(&self.s.t_with("ui-gb", &[("n", &format!("{:.1}", b as f64 / 1e9))])))))
                                .child(fact("ui-sub-expires", sp.expires_days.map_or_else(|| "—".into(), |d| self.s.t_with("ui-days", &[("count", &d.to_string())])))),
                        )
                        .child(div().flex().flex_wrap().gap(px(6.)).children(sp.protocols.iter().map(|p| {
                            div().px(px(8.)).py(px(3.)).rounded_full().bg(t.raised).text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(t.fg2).child(p.clone())
                        })))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(self.s.t("ui-sub-name")))
                                        .child(
                                            div().h(px(38.)).px(px(10.)).rounded(px(10.)).bg(fl).border_1().border_color(bd).flex().items_center().child(
                                                text_input("sub-name")
                                                    .state(self.add_name.downgrade())
                                                    .aria_label(self.s.t("ui-sub-name"))
                                                    .tab_index(1)
                                                    .placeholder(sp.title.clone())
                                                    .placeholder_color(t.muted)
                                                    .caret_color(Theme::hsla(t.fg))
                                                    .flex_1()
                                                    .when(self.s.rtl(), |d| d.text_right())
                                                    .text_size(px(13.))
                                                    .whitespace_nowrap()
                                                    .overflow_hidden(),
                                            ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(self.s.t("ui-sub-update")))
                                        .child(
                                            control("sub-update", Role::ComboBox, format!("{}: {interval}", self.s.t("ui-sub-update")), t)
                                                .aria_expanded(self.popup == Some(Popup::Update))
                                                .h(px(38.))
                                                .px(px(8.))
                                                .rounded(px(10.))
                                                .bg(fl)
                                                .border_1()
                                                .border_color(bd)
                                                .flex()
                                                .items_center()
                                                .gap(px(4.))
                                                .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).child(interval))
                                                .child(icon(Icon::ChevronDown, 12., t.fg2))
                                                .on_click(cx.listener(|this, _, window, cx| this.toggle_popup(Popup::Update, window, cx))),
                                        ),
                                ),
                        )
                        .children(self.geo_card())
                        .into_any_element(),
                )
            }
            ImportPreview::Servers(v) => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(card(div()).id("found").role(Role::List).aria_label(self.s.t("ui-servers-found")).py(px(6.)).px(px(10.)).flex().flex_col().children(v.iter().enumerate().map(|(i, s)| {
                        div()
                            .id(("found-row", i))
                            .role(Role::ListItem)
                            .aria_label(format!("{} {}", s.name, s.protocol))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .min_h(px(48.))
                            .px(px(4.))
                            .when(i > 0, |d| d.border_t_1().border_color(bd))
                            .child(country_mark(("add-cc", i), &s.country, 32., t, |c| c.w(px(32.)).py(px(4.)).rounded(px(7.))))
                            .child(div().flex_1().min_w_0().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).truncate().child(s.name.clone()))
                            .child(badge(s.protocol.clone(), t))
                    })))
                    .child(div().mx(px(6.)).text_size(px(12.)).text_color(t.muted).child(self.s.t("ui-links-later")))
                    .into_any_element(),
            ),
            ImportPreview::NotRecognised => Some(
                div()
                    .id("unknown")
                    .role(Role::Alert)
                    .p(px(14.))
                    .rounded(px(16.))
                    .bg(t.err_soft)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(t.err).child(self.s.t("ui-paste-unknown-title")))
                    .child(div().text_size(px(12.)).line_height(px(18.)).text_color(t.fg2).child(self.s.t("ui-paste-unknown-body")))
                    .into_any_element(),
            ),
            _ => None,
        };
        div().flex().flex_col().gap(px(14.)).child(input).children(result)
    }

    fn add_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(f) = self.geo_footer(cx) {
            return f;
        }
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let (count, is_sub) = match &self.store.preview {
            ImportPreview::Subscription(sp) => (sp.servers.len(), true),
            ImportPreview::Servers(v) => (v.len(), false),
            _ => (0, false),
        };
        let manual = self.add_step == AddStep::Manual;
        // an empty paste box: the button reads "Paste from clipboard" and pastes (no separate Paste link)
        let paste = self.add_step == AddStep::Paste && !self.busy && self.add_text.read(cx).as_str().trim().is_empty();
        let can = (count > 0 && !self.busy && !manual) || (manual && self.add_proto.is_some()) || paste;
        let label = if manual {
            self.add_proto.map_or_else(|| self.s.t("ui-proto-choose"), |p| self.s.t_with("ui-proto-continue", &[("protocol", p)]))
        } else if self.busy {
            self.s.t("ui-adding")
        } else if paste {
            self.s.t("ui-paste-clipboard")
        } else if count == 0 && self.add_step != AddStep::File {
            self.s.t("ui-add")
        } else if is_sub {
            self.s.t("ui-add-subscription")
        } else if count > 1 {
            self.s.num(&self.s.t_with("ui-add-n-servers", &[("count", &count.to_string())]))
        } else {
            self.s.t("ui-add-one-server")
        };
        let group = self.add_group.as_ref().and_then(|g| self.store.groups.iter().find(|x| &x.id == g)).map_or_else(|| self.s.t("ui-my-servers"), |g| g.name.clone());
        div()
            .flex_none()
            .flex()
            .gap(px(8.))
            .pt(px(12.))
            .px(px(14.))
            .pb(px(18.))
            .border_t_1()
            .border_color(bd)
            .when(count > 0 && !is_sub && !manual, |d| {
                d.child(
                    control("add-group", Role::ComboBox, format!("{} {group}", self.s.t("ui-add-to")), t)
                        .aria_expanded(self.popup == Some(Popup::Group))
                        // flex 1 vs 1.4 for the button
                        .flex_none()
                        .w(px(151.))
                        .min_h(px(48.))
                        .px(px(12.))
                        .rounded(px(14.))
                        .bg(fl)
                        .border_1()
                        .border_color(bd)
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(div().text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).letter_spacing(px(0.5)).text_color(t.muted).child(self.s.t("ui-add-to")))
                                .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).truncate().child(group)),
                        )
                        .child(icon(Icon::ChevronDown, 14., t.fg))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_popup(Popup::Group, window, cx))),
                )
            })
            .children(self.geo_retry_button(cx))
            .child(
                control("add-confirm", Role::Button, label.clone(), t)
                    .flex_1()
                    .min_h(px(48.))
                    .rounded(px(14.))
                    .bg(t.fg)
                    .text_color(t.bg)
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(label)
                    .aria_disabled(!can)
                    .when(!can, |d| d.opacity(0.4).cursor_default())
                    .when(paste, |d| d.on_click(cx.listener(|this, _, _, cx| this.paste_into_add(cx))))
                    .when(can && !manual && !paste, |d| d.on_click(cx.listener(|this, _, _, cx| this.confirm_import(cx))))
                    .when(can && manual, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = this.add_proto {
                                this.open_new_server(&proto_id(p), p, cx);
                            }
                        }))
                    }),
            )
    }

    /// The dropdown's options: (key, label, selected). "New group…" (key `+new`) waits for the group editor.
    pub(super) fn popup_items(&self, m: Popup) -> Vec<(String, SharedString, bool)> {
        match m {
            Popup::Group => std::iter::once((String::new(), self.s.t("ui-my-servers").into(), self.add_group.is_none()))
                .chain(self.store.groups.iter().filter(|g| !g.subscription).map(|g| (g.id.clone(), g.name.clone().into(), self.add_group.as_ref() == Some(&g.id))))
                .chain(std::iter::once(("+new".to_string(), self.s.t("ui-new-group").into(), false)))
                .collect(),
            Popup::Update => [("p", "ui-update-default"), ("1", "ui-update-hourly"), ("6", "ui-update-6h"), ("24", "ui-update-daily"), ("0", "ui-update-manual")]
                .into_iter()
                .map(|(k, id)| {
                    let v = match k {
                        "p" => None,
                        "0" => Some(None),
                        h => Some(h.parse().ok()),
                    };
                    (k.to_string(), self.s.t(id).into(), self.add_interval == v)
                })
                .collect(),
            Popup::LogLevel => {
                let on = self.logs.as_ref().map_or(0, |l| l.level);
                super::logs::LEVELS.iter().map(|(k, id)| (k.to_string(), self.s.t(id).into(), *k == on)).collect()
            }
            Popup::QrMonitor | Popup::QrCamera => self.scan_popup_items(m),
            // the options are drawn by the control itself; only their count matters here
            Popup::Editor => vec![(String::new(), SharedString::default(), false); self.editor.as_ref().map_or(0, |e| e.list_n)],
            m => self.sheet_items(m),
        }
    }

    /// The open dropdown (target group, or the subscription's update interval), as a menu over the sheet.
    /// Up/Down/Home/End move between options, Enter/Space picks, Escape closes; focus returns to the combobox.
    fn add_popup(&self, m: Popup, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let items = self.popup_items(m);
        let (bottom, inset) = match m {
            Popup::Group => (px(84.), (px(14.), px(140.))),
            Popup::Update => (px(220.), (px(180.), px(30.))),
            Popup::QrMonitor | Popup::QrCamera => return self.scan_popup(m, cx),
            _ => return div().into_any_element(),
        };
        glass_strong(t)
            .id("add-popup")
            .key_context("Popup")
            .role(Role::ListBox)
            .occlude()
            .absolute()
            .bottom(bottom)
            // mirrored in RTL, where the combobox sits on the right
            .left(if self.s.rtl() { inset.1 } else { inset.0 })
            .right(if self.s.rtl() { inset.0 } else { inset.1 })
            .p(px(6.))
            .rounded(px(12.))
            .shadow(vec![BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))])
            .flex()
            .flex_col()
            .children(items.into_iter().enumerate().map(|(i, (key, label, on))| {
                let hover = t.flat;
                control(("add-opt", i), Role::ListBoxOption, label.clone(), t)
                    .track_focus(&self.menu_focus[i])
                    .aria_selected(on)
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
                        if key == "+new" {
                            // the group editor replaces the Add sheet and comes back with the new group picked
                            this.close_popup(window, cx);
                            this.open_group_editor(None, super::panel::Sheet::Add, cx);
                            return;
                        }
                        match m {
                            Popup::Group => this.add_group = (!key.is_empty()).then(|| key.clone()),
                            Popup::Update => {
                                this.add_interval = match key.as_str() {
                                    "p" => None,
                                    "0" => Some(None),
                                    h => Some(h.parse().ok()),
                                }
                            }
                            _ => {}
                        }
                        this.close_popup(window, cx);
                    }))
            }))
            .into_any_element()
    }

    fn file_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let Some((name, size)) = self.add_file.clone() else {
            let hover = t.focus;
            let zone = div()
                .id("file-drop")
                .min_h(px(303.)) // min-height 260 + padding + border (content box)
                .rounded(px(18.))
                .border(px(1.5))
                .border_dashed()
                .border_color(bd)
                .bg(fl)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .p(px(20.))
                .on_drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(hover))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    if let Some(p) = paths.paths().first() {
                        this.read_file(p.clone(), cx);
                    }
                }))
                .child(icon(Icon::FileUp, 34., t.muted))
                .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(self.s.t("ui-file-drop")))
                .child(div().text_size(px(12.)).text_color(t.muted).child(self.s.t("ui-or")))
                .child(
                    control("file-choose", Role::Button, self.s.t("ui-file-choose"), t)
                        .track_focus(&self.sheet_focus)
                        .min_h(px(42.))
                        .px(px(20.))
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(t.muted)
                        .shadow(super::widgets::btn_glow(t))
                        .flex()
                        .items_center()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.s.t("ui-file-choose"))
                        .on_click(cx.listener(|this, _, _, cx| this.choose_file(cx))),
                );
            let types = div().flex().flex_wrap().justify_center().gap(px(6.)).children(
                [".conf", ".ovpn", ".json", ".yaml", ".mobileconfig", ".sswan", ".vpn", ".xml"]
                    .map(|ext| div().font_family(theme::MONO).text_size(px(11.)).px(px(8.)).py(px(3.)).rounded_full().border_1().border_color(bd).text_color(t.muted).child(ext)),
            );
            return div().flex().flex_col().gap(px(14.)).child(zone).child(types).into_any_element();
        };
        let servers: &[crate::application::model::ServerView] = match &self.store.preview {
            ImportPreview::Servers(v) => v,
            ImportPreview::Subscription(sp) => &sp.servers,
            _ => &[],
        };
        let (unit, n) = if size < 1024 { ("ui-size-b", size.to_string()) } else if size < 1 << 20 { ("ui-size-kb", format!("{:.1}", size as f64 / 1024.)) } else { ("ui-size-mb", format!("{:.1}", size as f64 / 1048576.)) };
        let size = self.s.t_with(unit, &[("n", &n)]);
        let summary = match (&self.store.preview, servers.first()) {
            (_, Some(first)) => self.s.num(&self.s.t_with("ui-file-summary",&[("size", &format!("\u{2068}{size}\u{2069}")), ("protocol", &format!("\u{2068}{}\u{2069}", first.protocol)), ("count", &servers.len().to_string())])),
            (ImportPreview::Detecting, _) => self.s.t("ui-paste-detecting"),
            _ => self.s.num(&size),
        };
        // Limitation: guessed from the protocol name (cert-only OpenVPN needs no sign-in).
        let signin = servers.iter().any(|s| ["OpenVPN", "OpenConnect", "IKEv2", "L2TP", "SSTP", "PPTP"].iter().any(|p| s.protocol.starts_with(p)));
        let error = match &self.store.preview {
            ImportPreview::NotRecognised => Some(self.s.t("ui-paste-unknown-title")),
            ImportPreview::Failed(e) => Some(e.clone()),
            _ => None,
        };
        div()
            .id("file-read")
            .role(Role::Group)
            .aria_label(self.s.t("ui-file-read"))
            .p(px(14.))
            .rounded(px(16.))
            .bg(fl)
            .border_1()
            .border_color(bd)
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_none().size(px(38.)).rounded(px(11.)).bg(t.raised).flex().items_center().justify_center().child(icon(Icon::File, 18., t.fg)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                            .child(div().text_size(px(11.)).text_color(t.muted).child(summary)),
                    )
                    .child(
                        ghost_button("file-change", self.s.t("ui-file-change"), t)
                            .track_focus(&self.sheet_focus)
                            .min_h(px(30.))
                            .px(px(8.))
                            .rounded(px(8.))
                            .text_size(px(12.))
                            .text_color(t.fg2)
                            .underline()
                            .child(self.s.t("ui-file-change"))
                            .on_click(cx.listener(|this, _, _, cx| this.clear_file(cx))),
                    ),
            )
            .children(error.map(|e| div().id("file-error").role(Role::Alert).text_size(px(12.)).line_height(px(18.)).text_color(t.err).child(e)))
            .when(!servers.is_empty(), |d| {
                d.child(div().id("file-servers").role(Role::List).aria_label(self.s.t("ui-servers-found")).flex().flex_col().mx(px(-4.)).children(servers.iter().enumerate().map(|(i, s)| {
                    div()
                        .id(("file-row", i))
                        .role(Role::ListItem)
                        .aria_label(format!("{} {}", s.name, s.protocol))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .min_h(px(48.))
                        .px(px(4.))
                        .when(i > 0, |d| d.border_t_1().border_color(bd))
                        .child(country_mark(("add-cc", i), &s.country, 32., t, |c| c.w(px(32.)).py(px(4.)).rounded(px(7.))))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).truncate().child(s.name.clone()))
                                .when(!s.detail.is_empty(), |d| d.child(div().font_family(theme::MONO).text_size(px(11.)).text_color(t.muted).truncate().ltr().child(s.detail.clone()))),
                        )
                        .child(badge(s.protocol.clone(), t))
                })))
            })
            .when(signin, |d| d.child(div().text_size(px(12.)).text_color(t.muted).child(self.s.t("ui-file-signin"))))
            .into_any_element()
    }

    fn manual_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let l2tp = self.s.t("ui-proto-l2tp-desc");
        let pptp = self.s.t("ui-proto-pptp-desc");
        let groups: [(&str, Vec<(&'static str, &str)>); 3] = [
            ("ui-proto-proxy", vec![("VLESS", "Reality, XTLS, WS, gRPC"), ("VMess", "WS, gRPC, TCP"), ("Trojan", "TLS, WS, gRPC"), ("Shadowsocks", "2022 and AEAD ciphers"), ("Hysteria2", "QUIC, port hopping"), ("TUIC", "QUIC, v5"),
                ("Hysteria", "QUIC v1, port hopping"), ("AnyTLS", "TLS with padding"), ("Snell", "v4 and v6, ShadowTLS"), ("NaiveProxy", "Chromium network stack"),
                ("SOCKS5", "Username and password"), ("HTTP / HTTPS", "CONNECT proxy, TLS"), ("SSH", "Port forwarding"), ("MASQUE", "CONNECT-IP, WARP")]),
            ("ui-proto-vpn", vec![("WireGuard", "Fast, key based"), ("AmneziaWG", "WireGuard with obfuscation"), ("OpenVPN", "UDP or TCP, certificates"), ("OpenConnect", "AnyConnect compatible"),
                ("Tailscale", "Exit node, Headscale"), ("Tailcat", "Relayed over DERP")]),
            ("ui-proto-system", vec![("IKEv2 / IPsec", "Certificate or EAP"), ("L2TP / IPsec", &l2tp), ("SSTP", "Over HTTPS"), ("PPTP", &pptp)]),
        ];
        let mut first = true;
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().mx(px(4.)).text_size(px(13.)).line_height(px(19.5)).text_color(t.muted).child(self.s.t("ui-manual-intro")))
            .children(groups.into_iter().map(|(gid, items)| {
                let name = self.s.t(gid);
                div()
                    .id(gid)
                    .role(Role::Group)
                    .aria_label(name.clone())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().mt(px(4.)).mx(px(4.)).text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).letter_spacing(px(0.66)).text_color(t.muted).child(name))
                    .child(div().grid().grid_cols(2).gap(px(6.)).children(items.into_iter().map(|(proto, desc)| {
                        let id = proto_id(proto);
                        // Not every protocol has a core module yet; those are listed but can't be picked.
                        let built = self.store.protocols.iter().any(|p| *p == id);
                        let on = self.add_proto == Some(proto);
                        let focus = built && std::mem::take(&mut first);
                        control(gpui::ElementId::Name(format!("proto-{id}").into()), Role::Button, proto, t)
                            .when(focus, |d| d.track_focus(&self.sheet_focus))
                            .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                            .aria_description(desc.to_string())
                            .when(!built, |d| d.aria_disabled(true).aria_description(format!("{desc} · {}", self.s.t("ui-not-built"))).opacity(0.5).cursor_default())
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(2.))
                            .min_h(px(58.))
                            .px(px(11.))
                            .py(px(9.))
                            .rounded(px(12.))
                            .border_1()
                            .bg(if on { rgba(0x4ade801a) } else { fl })
                            .border_color(if on { rgba(0x4ade8099) } else { bd })
                            .child(div().text_size(px(14.)).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).ltr().child(proto))
                            .child(div().text_size(px(11.)).line_height(px(14.)).text_color(t.muted).truncate().when(built && proto != "L2TP / IPsec" && proto != "PPTP", |d| d.ltr()).child(if built { desc.to_string() } else { format!("{desc} · {}", self.s.t("ui-not-built")) }))
                            .when(built, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    this.add_proto = Some(proto);
                                    cx.notify();
                                }))
                            })
                    })))
            }))
            .into_any_element()
    }
}


//! USUB in the panel: the Add sheet's login step (§10), the server sheet's subscription block (logged out, key
//! changed, moved, account, announcement), the main view's critical banner, and `usub://` links from the OS.

use std::sync::{Arc, atomic::AtomicBool};

use foxy_core::model::AnnouncementLevel;
use gpui::{AnyElement, Context, Div, FontWeight, Role, SharedString, div, prelude::*, px};
use gpui_ce_elements::editable_text::text_input;

use super::{
    add_sheet::flat,
    panel::{AddStep, Panel, Sheet},
    theme::{self, Theme},
    widgets::{control, ghost_button},
};
use crate::application::model::{GroupView, LoginPrompt, UsubView};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum LoginPhase {
    /// The provider address field.
    #[default]
    Input,
    /// Fetching and checking the provider's login metadata.
    Checking,
    /// What the user sees before the browser opens.
    Confirm(LoginPrompt),
    /// The browser is open; the loopback waits for it (Cancel).
    Waiting,
    Failed(String),
}

/// A `usub://login` link or an https login URL (`/.well-known/oauth-authorization-server`): the login step's.
pub fn is_login_text(text: &str) -> bool {
    let t = text.trim();
    foxy_core::import::deep_link(t).is_some_and(|l| l.login)
        || (t.starts_with("https://") && t.contains("/.well-known/oauth-authorization-server"))
}

/// `nimbus.example` of an https URL.
fn host(url: &str) -> String {
    url.split("://").nth(1).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("").rsplit('@').next().unwrap_or("").to_string()
}

impl Panel {
    /// The Add sheet on its login step; `input` (a link, a login URL) starts checking at once, as does `again`
    /// (log in again to that subscription).
    pub(super) fn open_login(&mut self, input: &str, again: Option<&str>, cx: &mut Context<Self>) {
        self.stop_login();
        self.sheet = Some(Sheet::Add);
        self.add_step = AddStep::Login;
        self.popup = None;
        self.login_again = again.map(str::to_string);
        self.login = LoginPhase::Input;
        let input = input.trim().to_string();
        self.login_text.update(cx, |s, cx| s.emplace(&input, cx));
        self.login_label.update(cx, |s, cx| s.emplace("", cx));
        if !input.is_empty() || again.is_some() {
            self.login_next(cx);
        }
        cx.notify();
    }

    /// Cancels a waiting login and drops any late result of an earlier attempt.
    pub(super) fn stop_login(&mut self) {
        if let Some(c) = self.login_cancel.take() {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.login_gen += 1;
    }

    fn login_error(&self, e: &anyhow::Error) -> String {
        let m = format!("{e:#}");
        if m.starts_with("usub-") { self.s.t(&m) } else { self.s.t_with("usub-login-failed", &[("error", &m)]) }
    }

    /// Step 1: the provider's metadata, checked; then the confirm card.
    pub(super) fn login_next(&mut self, cx: &mut Context<Self>) {
        let input = self.login_text.read(cx).as_str().trim().to_string();
        let again = self.login_again.clone();
        if input.is_empty() && again.is_none() {
            return;
        }
        self.stop_login();
        let attempt = self.login_gen;
        self.login = LoginPhase::Checking;
        cx.notify();
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { ports.catalog.login_start(&input, again.as_deref()) }).await;
            this.update(cx, |this, cx| {
                if this.login_gen != attempt {
                    return;
                }
                this.login = match r {
                    Ok(p) => LoginPhase::Confirm(p),
                    Err(e) => LoginPhase::Failed(this.login_error(&e)),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Step 2: the loopback listener, the browser, then the wait for the callback and the first body.
    pub(super) fn login_continue(&mut self, cx: &mut Context<Self>) {
        let LoginPhase::Confirm(p) = &self.login else { return };
        let label = self.login_label.read(cx).as_str().trim().to_string();
        // a new subscription is named after the login's label, else the provider's host
        let name = if label.is_empty() { p.unicode.clone().unwrap_or_else(|| p.host.clone()) } else { label.clone() };
        self.stop_login();
        let attempt = self.login_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.login_cancel = Some(cancel.clone());
        self.login = LoginPhase::Waiting;
        cx.notify();
        let page = crate::infrastructure::loopback::page(&self.s.locale, self.s.rtl(), &self.s.t("usub-login-return"));
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let p = ports.clone();
            let url = cx.background_spawn(async move { p.catalog.login_authorize(&label) }).await;
            let opened = this
                .update(cx, |this, cx| {
                    if this.login_gen != attempt {
                        return false;
                    }
                    match url {
                        Ok(u) => {
                            cx.open_url(&u);
                            true
                        }
                        Err(e) => {
                            this.login = LoginPhase::Failed(this.login_error(&e));
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if !opened {
                return;
            }
            let r = cx.background_spawn(async move { ports.catalog.login_wait(&name, &page, &cancel) }).await;
            this.update(cx, |this, cx| {
                if this.login_gen != attempt {
                    return;
                }
                this.login_cancel = None;
                match r {
                    Ok(group) => {
                        this.login = LoginPhase::Input;
                        this.login_again = None;
                        this.store.active_group = Some(group);
                        if this.sheet == Some(Sheet::Add) {
                            this.sheet = Some(Sheet::Servers);
                        }
                        this.reload_catalog(cx);
                    }
                    Err(e) => this.login = LoginPhase::Failed(this.login_error(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Where focus goes in the current login phase: the field to fill, else the phase's one button.
    pub(super) fn login_focus(&self, cx: &gpui::App) -> gpui::FocusHandle {
        use gpui::Focusable;
        match (&self.login, self.login_again.is_some()) {
            (LoginPhase::Input | LoginPhase::Failed(_), false) => self.login_text.focus_handle(cx),
            (LoginPhase::Confirm(_), false) => self.login_label.focus_handle(cx),
            _ => self.sheet_focus.clone(),
        }
    }

    pub(super) fn login_cancel_wait(&mut self, cx: &mut Context<Self>) {
        self.stop_login();
        self.login = LoginPhase::Input;
        cx.notify();
    }

    /// A `usub://` (or other import) link the OS opened Foxy with: never imported silently, always a preview or
    /// the login's confirm card.
    pub fn open_link(&mut self, link: &str, cx: &mut Context<Self>) {
        let Some(l) = foxy_core::import::deep_link(link) else { return };
        if l.login {
            self.open_login(link, None, cx);
            return;
        }
        self.open_sheet(Sheet::Add, cx);
        self.open_step(AddStep::Paste, cx);
        self.add_text.update(cx, |s, cx| s.emplace(link.trim(), cx));
    }

    fn primary(&self, id: &'static str, label: String, cx: &mut Context<Self>, f: impl Fn(&mut Self, &mut Context<Self>) + 'static) -> impl IntoElement {
        let t = &self.theme;
        // one primary button shows at a time: it takes the step's focus when no field does
        control(id, Role::Button, label.clone(), t)
            .track_focus(&self.sheet_focus)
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
            .on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
    }

    fn field_box(&self, id: &'static str, label: String, placeholder: String, state: &gpui::Entity<gpui_ce_elements::editable_text::EditableTextState>, mono: bool) -> Div {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let input = text_input(id)
            .state(state.downgrade())
            .aria_label(label.clone())
            .tab_index(1)
            .placeholder(placeholder)
            .placeholder_color(t.muted)
            .caret_color(Theme::hsla(t.fg))
            .flex_1()
            .text_size(px(13.))
            .whitespace_nowrap()
            .overflow_hidden();
        let input = if mono { input.ltr().font_family(theme::MONO) } else if self.s.rtl() { input.text_right() } else { input };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().px(px(4.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(label))
            .child(div().h(px(44.)).px(px(12.)).rounded(px(12.)).bg(fl).border_1().border_color(bd).flex().items_center().child(input))
    }

    /// Add › Log in to a provider.
    pub(super) fn login_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let muted = |text: String| div().text_size(px(12.)).line_height(px(18.)).text_color(t.muted).child(text);
        match &self.login {
            LoginPhase::Confirm(p) => {
                let shown = p.unicode.clone().unwrap_or_else(|| p.host.clone());
                let ascii = p.unicode.as_ref().map(|_| self.s.t_with("usub-login-ascii", &[("host", &p.host)]));
                let key = p.key_fingerprint.as_ref().map(|fp| self.s.t_with("usub-login-key", &[("fp", fp)]));
                let label = [Some(self.s.t("usub-login-confirm")), Some(shown.clone()), ascii.clone(), key.clone()].into_iter().flatten().collect::<Vec<_>>().join(" ");
                let card = div()
                    .id("login-confirm")
                    .role(Role::Group)
                    .aria_label(label)
                    .p(px(14.))
                    .rounded(px(16.))
                    .bg(fl)
                    .border_1()
                    .border_color(bd)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(muted(self.s.t("usub-login-confirm")))
                    .child(div().id("login-host").text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).ltr().child(shown))
                    // an IDN: the form the browser will show too, so a lookalike can't pass as the real one
                    .children(ascii.map(|a| div().font_family(theme::MONO).text_size(px(12.)).text_color(t.fg2).ltr().child(a)))
                    .children(key.map(|k| div().id("login-key").font_family(theme::MONO).text_size(px(11.)).text_color(t.muted).ltr().child(k)));
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(card)
                    .when(self.login_again.is_none(), |d| d.child(self.field_box("login-label", self.s.t("usub-login-label"), self.s.t("usub-login-label-ph"), &self.login_label, false)))
                    .child(self.primary("login-continue", self.s.t("usub-login-continue"), cx, |this, cx| this.login_continue(cx)))
                    .into_any_element()
            }
            LoginPhase::Waiting => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .id("login-waiting")
                        .role(Role::Status)
                        .aria_label(format!("{} {}", self.s.t("usub-login-waiting"), self.s.t("usub-login-waiting-d")))
                        .p(px(14.))
                        .rounded(px(16.))
                        .bg(fl)
                        .border_1()
                        .border_color(bd)
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(self.s.t("usub-login-waiting")))
                        .child(muted(self.s.t("usub-login-waiting-d"))),
                )
                .child(
                    ghost_button("login-cancel", self.s.t("ui-cancel"), t)
                        .track_focus(&self.sheet_focus)
                        .min_h(px(44.))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(bd)
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.s.t("ui-cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.login_cancel_wait(cx))),
                )
                .into_any_element(),
            phase => {
                let status = match phase {
                    LoginPhase::Checking => Some((self.s.t("usub-login-checking"), t.muted, Role::Status)),
                    LoginPhase::Failed(e) => Some((e.clone(), t.err, Role::Alert)),
                    _ => None,
                };
                let failed = matches!(phase, LoginPhase::Failed(_));
                let busy = *phase == LoginPhase::Checking;
                let again = self.login_again.as_ref().and_then(|g| self.store.groups.iter().find(|x| &x.id == g)).map(|g| g.name.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(muted(self.s.t("usub-login-address-hint")))
                    .children(again.map(|n| div().px(px(4.)).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(n)))
                    .when(self.login_again.is_none(), |d| d.child(self.field_box("login-address", self.s.t("usub-login-address"), self.s.t("usub-login-address-ph"), &self.login_text, true)))
                    .children(status.map(|(text, color, role)| div().id("login-status").role(role).aria_label(text.clone()).px(px(4.)).text_size(px(12.)).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(text)))
                    .when(!busy, |d| d.child(self.primary("login-next", self.s.t(if failed { "usub-login-retry" } else { "usub-login-next" }), cx, |this, cx| this.login_next(cx))))
                    .into_any_element()
            }
        }
    }

    // ---------- the subscription block (server sheet) ----------

    fn small_button(&self, id: impl Into<gpui::ElementId>, label: String, cx: &mut Context<Self>, f: impl Fn(&mut Self, &mut Context<Self>) + 'static) -> impl IntoElement {
        let t = &self.theme;
        ghost_button(id, label.clone(), t)
            .flex_none()
            .min_h(px(30.))
            .px(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.border)
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
    }

    /// A link to a provider page: its label and host; opens in the browser.
    fn host_link(&self, id: impl Into<gpui::ElementId>, label: String, url: String, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let h = host(&url);
        let text = format!("{label} · {h}");
        control(id, Role::Link, text.clone(), t)
            .min_h(px(26.))
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(12.))
            .child(div().font_weight(FontWeight::MEDIUM).text_color(t.fg2).underline().child(label))
            .child(div().font_family(theme::MONO).text_size(px(11.)).text_color(t.muted).ltr().child(h))
            .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
    }

    /// Plan, state, devices and the renew / account / support links (server sheet and group editor).
    pub(super) fn account_rows(&self, u: &UsubView, cx: &mut Context<Self>) -> Option<Div> {
        let t = &self.theme;
        let mut facts: Vec<String> = Vec::new();
        if let Some(p) = &u.plan {
            facts.push(format!("{}: {p}", self.s.t("usub-plan")));
        }
        if !u.state.is_empty() {
            facts.push(format!("{}: {}", self.s.t("usub-state"), self.s.t(&format!("usub-state-{}", u.state))));
        }
        if let Some((used, total)) = u.devices {
            let total = if total == 0 { "∞".to_string() } else { total.to_string() };
            facts.push(format!("{}: {}", self.s.t("usub-devices"), self.s.num(&self.s.t_with("usub-devices-n", &[("used", &used.to_string()), ("total", &total)]))));
        }
        let links: Vec<AnyElement> = [("usub-renew", &u.renew_url), ("usub-panel", &u.panel_url), ("usub-support", &u.support_url)]
            .into_iter()
            .filter_map(|(id, url)| url.clone().map(|url| self.host_link(SharedString::from(format!("acct-{id}")), self.s.t(id), url, cx).into_any_element()))
            .collect();
        if facts.is_empty() && links.is_empty() && u.state_message.is_none() {
            return None;
        }
        let bad = !u.state.is_empty();
        Some(div().child(
            div()
                .id("usub-account")
                .role(Role::Group)
                .aria_label(facts.join(", "))
                .flex()
                .flex_col()
                .gap(px(2.))
                .when(!facts.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(if bad { t.warn } else { t.fg2 }).child(facts.join(" · "))))
                .children(u.state_message.clone().map(|m| div().text_size(px(12.)).text_color(t.warn).child(m)))
                .when(!links.is_empty(), |d| d.child(div().flex().flex_wrap().gap_x(px(12.)).children(links))),
        ))
    }

    /// A notice line: a title, optional detail lines and one action.
    fn notice(&self, id: &'static str, title: String, lines: Vec<(String, bool)>, action: Option<AnyElement>, color: gpui::Rgba) -> Div {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let label = std::iter::once(title.clone()).chain(lines.iter().map(|l| l.0.clone())).collect::<Vec<_>>().join(" ");
        div().child(
            div()
                .id(id)
                .role(Role::Group)
                .aria_label(label)
                .p(px(10.))
                .rounded(px(12.))
                .bg(fl)
                .border_1()
                .border_color(bd)
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(title))
                        .children(lines.into_iter().map(|(l, mono)| {
                            let d = div().text_size(px(11.)).line_height(px(16.)).text_color(t.muted);
                            if mono { d.font_family(theme::MONO).ltr().child(l) } else { d.child(l) }
                        })),
                )
                .children(action),
        )
    }

    /// The announcement as a card: title, text, its https buttons and Dismiss.
    fn announcement_card(&self, gid: &str, a: &foxy_core::model::Announcement, id: &'static str, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let color = match a.level {
            AnnouncementLevel::Critical => t.err,
            AnnouncementLevel::Warning => t.warn,
            AnnouncementLevel::Info => t.fg,
        };
        let (g, aid) = (gid.to_string(), a.id.clone());
        div().child(
            div()
                .id(id)
                .role(if a.level == AnnouncementLevel::Critical { Role::Alert } else { Role::Group })
                .aria_label(format!("{}. {}", a.title, a.text))
                .p(px(10.))
                .rounded(px(12.))
                .bg(fl)
                .border_1()
                .border_color(if a.level == AnnouncementLevel::Info { bd } else { color })
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(a.title.clone()))
                .when(!a.text.is_empty(), |d| d.child(div().text_size(px(12.)).line_height(px(17.)).text_color(t.fg2).child(a.text.clone())))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .children(a.buttons.iter().enumerate().map(|(i, (label, url))| self.host_link(SharedString::from(format!("{id}-btn-{i}")), label.clone(), url.clone(), cx).into_any_element()))
                        .child(div().flex_1())
                        .child(self.small_button(SharedString::from(format!("{id}-dismiss")), self.s.t("usub-dismiss"), cx, move |this, cx| {
                            let (ports, g, aid) = (this.ports.clone(), g.clone(), aid.clone());
                            this.run_catalog(move || ports.catalog.dismiss_announcement(&g, &aid), cx);
                        })),
                ),
        )
    }

    /// Runs a catalog change in the background and reloads; a failure shows in the server sheet.
    pub(super) fn run_catalog(&mut self, f: impl FnOnce() -> anyhow::Result<()> + Send + 'static, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { f() }).await;
            this.update(cx, |this, cx| {
                if let Err(e) = r {
                    this.sheet_error = Some(format!("{e:#}"));
                }
                this.reload_catalog(cx);
                // a refresh (or a moved key) may ask for newer geo files
                this.run_due(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The subscription block under the usage line: notices first, then the account and the announcement.
    /// Its height is measured each paint (`usub_h`), so the filter popups below it stay aligned.
    pub(super) fn usub_block(&self, g: &GroupView, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = &self.theme;
        let u = g.usub.as_ref()?;
        let gid = g.id.clone();
        let mut items: Vec<Div> = Vec::new();
        if u.logged_out {
            let gid = gid.clone();
            let again = self.small_button("usub-login-again", self.s.t("usub-login-again"), cx, move |this, cx| this.open_login("", Some(&gid), cx));
            items.push(self.notice("usub-logged-out", self.s.t("usub-logged-out"), vec![(self.s.t("usub-logged-out-d"), false)], Some(again.into_any_element()), t.warn));
        }
        if let Some((old, new)) = &u.key_change {
            let gid = gid.clone();
            let confirm = self.small_button("usub-key-confirm", self.s.t("usub-key-confirm"), cx, move |this, cx| {
                let (ports, g) = (this.ports.clone(), gid.clone());
                this.run_catalog(move || ports.catalog.accept_new_key(&g), cx);
            });
            let lines = vec![
                (self.s.t("usub-key-changed-d"), false),
                (self.s.t_with("usub-key-old", &[("fp", &old.join(", "))]), true),
                (self.s.t_with("usub-key-new", &[("fp", &new.join(", "))]), true),
            ];
            items.push(self.notice("usub-key", self.s.t("usub-key-changed"), lines, Some(confirm.into_any_element()), t.warn));
        }
        if let Some(h) = &u.moved_to {
            let gid = gid.clone();
            let undo = self.small_button("usub-undo", self.s.t("usub-undo"), cx, move |this, cx| {
                let (ports, g) = (this.ports.clone(), gid.clone());
                this.run_catalog(move || ports.catalog.undo_move(&g), cx);
            });
            items.push(self.notice("usub-moved", self.s.t_with("usub-moved", &[("host", h)]), vec![], Some(undo.into_any_element()), t.fg));
        }
        if let Some(st) = &u.status {
            let mut lines = vec![(self.s.t(&format!("usub-answer-{}-d", st.answer)), false)];
            // the provider's own words (plain text, cut by core)
            lines.extend(st.title.iter().chain(&st.detail).map(|x| (x.clone(), false)));
            let action = match (&st.url, st.stopped) {
                (Some(url), _) => Some(self.host_link("usub-status-link", self.s.t("usub-answer-open"), url.clone(), cx).into_any_element()),
                (None, true) => {
                    let gid = gid.clone();
                    Some(
                        self.small_button("usub-status-update", self.s.t("usub-answer-update"), cx, move |this, cx| {
                            let (ports, g) = (this.ports.clone(), gid.clone());
                            this.run_catalog(move || ports.catalog.refresh(&g), cx);
                        })
                        .into_any_element(),
                    )
                }
                _ => None,
            };
            let color = if st.answer == "maintenance" { t.fg } else { t.warn };
            items.push(self.notice("usub-status", self.s.t(&format!("usub-answer-{}", st.answer)), lines, action, color));
        }
        if let Some(a) = self.account_rows(u, cx) {
            items.push(a.px(px(2.)));
        }
        if let Some(a) = &u.announcement {
            items.push(self.announcement_card(&gid, a, "usub-announcement", cx));
        }
        if items.is_empty() {
            self.usub_h.set(0.);
            return None;
        }

        let h = self.usub_h.clone();
        Some(
            div()
                .relative()
                .child(div().id("usub-block").max_h(px(230.)).overflow_y_scroll().flex().flex_col().gap(px(8.)).children(items))
                .child(gpui::canvas(move |b, _, _| h.set(f32::from(b.size.height)), |_, _, _, _| {}).absolute().inset_0())
                .into_any_element(),
        )
    }

    /// Critical announcements as banners on the main view (never modal); Dismiss works as on the group.
    pub(super) fn critical_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let groups: Vec<GroupView> = self.store.groups.clone();
        groups
            .iter()
            .filter_map(|g| Some((g.id.clone(), g.usub.as_ref()?.announcement.clone().filter(|a| a.level == AnnouncementLevel::Critical)?)))
            .take(1)
            .map(|(gid, a)| self.announcement_card(&gid, &a, "critical-banner", cx).w_full().into_any_element())
            .collect()
    }
}

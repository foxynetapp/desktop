//! The group editor. It is the server editor's sheet with a
//! group in it: name, subscription settings, the server list, the same override pages
//! (`overrides_form`, inherited from the provider and Global) and Delete. Saving goes through core in one step.

use gpui::{App, Render, SharedString};

use super::*;
use crate::application::editor::GroupDoc;
use crate::application::model::ServerView;

/// The group being edited, beside the shared editor state (`Editor.doc` holds its name and overrides).
pub struct GroupEd {
    pub doc: GroupDoc,
    saved: GroupDoc,
    /// The server list in its draft order.
    pub members: Vec<ServerView>,
    saved_order: Vec<String>,
    /// (server id, target group id; "" = My servers), applied on Save.
    pub moves: Vec<(String, String)>,
    /// Delete dialog: move a user group's servers to My servers (else delete them).
    pub keep: bool,
}

impl GroupEd {
    pub fn dirty(&self) -> bool {
        let strip = |d: &GroupDoc| GroupDoc { name: String::new(), overrides: Value::Null, ..d.clone() };
        strip(&self.doc) != strip(&self.saved) || self.order() != self.saved_order || !self.moves.is_empty()
    }
    fn order(&self) -> Vec<String> {
        self.members.iter().map(|m| m.id.clone()).collect()
    }
}

/// A server row being dragged in the list (its index).
#[derive(Clone, Copy)]
struct DragMember(usize);

/// What follows the pointer while a server row is dragged.
struct DragGhost {
    name: SharedString,
    fg: gpui::Rgba,
    bg: gpui::Rgba,
    bd: gpui::Rgba,
}

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px(px(12.)).py(px(8.)).rounded(px(10.)).bg(self.bg).border_1().border_color(self.bd).text_color(self.fg).text_size(px(13.)).child(self.name.clone())
    }
}


impl Panel {
    /// Opens a group (`None`: a new one). `back` is where Save, Delete and Close return to.
    pub(in crate::presentation) fn open_group_editor(&mut self, group_id: Option<&str>, back: Sheet, cx: &mut Context<Self>) {
        let c = self.ports.catalog.clone();
        let doc = match group_id {
            Some(id) => c.group_doc(id),
            None => Ok(GroupDoc { overrides: json!({}), auto_show: true, retest_minutes: Some(5), switch_ms: 30, ..Default::default() }),
        };
        let (Ok(doc), Ok(ov_form)) = (doc, c.overrides_form()) else {
            self.sheet_error = Some(self.s.t("ui-ed-no-form"));
            cx.notify();
            return;
        };
        let members = doc.id.as_deref().map(|id| c.servers(id).unwrap_or_default()).unwrap_or_default();
        // the list in its stored order (the server sheet's "current first" is a view choice)
        let order: Vec<String> = members.iter().map(|m| m.id.clone()).collect();
        let badge = self.s.t(if doc.sub.is_some() { "ui-grp-badge-sub" } else { "ui-grp-badge" });
        let edoc = EditorDoc { protocol_label: badge, name: doc.name.clone(), overrides: doc.overrides.clone(), ..Default::default() };
        let new = doc.id.is_none();
        let inherited = c.group_inherited(doc.id.as_deref(), &doc.overrides).unwrap_or(Value::Null);
        let group = GroupEd { saved: doc.clone(), doc, members, saved_order: order, moves: vec![], keep: true };
        self.inputs_reset();
        self.editor = Some(Editor {
            mode: if new { EdMode::New } else { EdMode::Edit },
            saved: (edoc.name.clone(), String::new(), Value::Null, edoc.overrides.clone()),
            doc: edoc,
            form: FormSchema { sections: vec![] },
            ov_form,
            template: Value::Null,
            inherited,
            stack: vec![],
            scrolls: vec![],
            inputs: HashMap::new(),
            jump: None,
            issues: vec![],
            touched: HashSet::new(),
            tried: false,
            shown: HashSet::new(),
            overlay: None,
            test: Test::Idle,
            why: false,
            keys_made: false,
            open_list: None,
            anchors: Default::default(),
            list_n: 0,
            back_to: Some(back),
            error: None,
            group_name: String::new(),
            settings: None,
            group: Some(group),
        });
        self.grp_check(cx);
        self.popup = None;
        self.sheet = Some(Sheet::Editor);
        cx.notify();
    }

    pub(super) fn grp_title(&self, mode: EdMode) -> String {
        let sub = self.editor.as_ref().and_then(|e| e.group.as_ref()).is_some_and(|g| g.doc.sub.is_some());
        self.s.t(match (mode, sub) {
            (EdMode::New, _) => "ui-grp-new",
            (_, true) => "ui-grp-edit-sub",
            _ => "ui-grp-edit",
        })
    }

    /// The shell's checks: a name, an https URL, a whole number of milliseconds.
    fn grp_check(&mut self, cx: &mut Context<Self>) {
        let name = self.ed_name(cx);
        let Some(e) = self.editor.as_mut() else { return };
        let Some(g) = &e.group else { return };
        let mut issues = Vec::new();
        // the name input exists only after the first frame; until then the doc's name counts
        let name = if e.inputs.contains_key("n") { name } else { e.doc.name.clone() };
        if name.trim().is_empty() {
            issues.push(("n".to_string(), "ui-grp-name-required".to_string()));
        }
        if g.doc.sub.as_ref().is_some_and(|s| !s.url.trim().starts_with("https://")) {
            issues.push(("/url".into(), "ui-grp-url-https".into()));
        }
        if g.doc.sub.as_ref().is_some_and(|s| s.fetch_via == "pick") {
            issues.push(("/fetch".into(), "ui-grp-fetch-pick-req".into()));
        }
        if let Some(i) = e.inputs.get("d/switch_ms")
            && i.read(cx).as_str().trim().parse::<u32>().is_err()
        {
            issues.push(("/switch_ms".into(), "ui-grp-ms".into()));
        }
        e.issues = issues;
    }

    /// A group text input changed (name, URL, switch threshold).
    pub(super) fn grp_input(&mut self, key: &str, text: String, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        let Some(g) = e.group.as_mut() else { return };
        match key {
            "d/url" => {
                if let Some(s) = g.doc.sub.as_mut() {
                    s.url = text.trim().to_string();
                }
            }
            "d/switch_ms" => {
                if let Ok(ms) = text.trim().parse() {
                    g.doc.switch_ms = ms;
                }
            }
            _ => {}
        }
        e.touched.insert(if key == "n" { "n".into() } else { key[1..].to_string() });
        e.error = None;
        self.grp_check(cx);
        cx.notify();
    }

    fn grp_mut(&mut self, f: impl FnOnce(&mut GroupEd), cx: &mut Context<Self>) {
        if let Some(g) = self.editor.as_mut().and_then(|e| e.group.as_mut()) {
            f(g);
        }
        cx.notify();
    }

    // ---- root page ----

    pub(super) fn grp_root(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let g = e.group.as_ref().expect("group");
        let t = &self.theme;
        let mut col = div().flex().flex_col().gap(px(12.));
        if let Some(s) = &g.doc.sub {
            if let Some(a) = &s.announce {
                col = col.child(note(Icon::Megaphone, a.clone(), t));
            }
            col = col.child(self.grp_provider_card(cx));
        }
        let sub = g.doc.sub.is_some();
        col = col.child(heading(self.s.t(if sub { "ui-grp-badge-sub" } else { "ui-grp-badge" }), t));
        let name_hint = if sub {
            Some(self.s.t("ui-grp-name-sub-hint"))
        } else if g.doc.builtin {
            Some(self.s.t("ui-grp-builtin-hint"))
        } else {
            None
        };
        col = col.child(self.ed_text_field("n", self.s.t("ui-ed-name"), name_hint, false, false, Some(self.s.t("ui-grp-name-ph")), cx));
        if let Some(s) = &g.doc.sub {
            col = col.child(div().flex().flex_col().gap(px(5.)).child(self.ed_secret("/url", self.s.t("ui-grp-url"), false, cx)).children(self.ed_error("d/url", "")).child(hint_el(self.s.t("ui-grp-url-hint"), t)));
            col = col.child(self.grp_pair(self.grp_update(s, cx), self.grp_fetch(s, cx)));
            col = col.child(self.grp_update_now_button(cx));
            if s.fetch_via.parse::<u64>().is_ok() || s.fetch_via == "pick" {
                col = col.child(self.grp_fetch_server(s, cx));
            }
            if let Some(err) = &s.last_error {
                col = col.child(div().id("grp-last-error").role(Role::Alert).text_size(px(12.)).text_color(t.err).child(self.s.t_with("ui-grp-last-error", &[("error", err)])));
            }
        }
        if g.doc.id.is_some() {
            col = col.child(heading(self.s.t("ui-grp-servers"), t));
            let summary = match &g.doc.sub {
                Some(s) => self.s.num(&self.s.t_with("ui-grp-managed", &[("n", &g.members.len().max(s.servers).to_string()), ("name", &e.doc.name)])),
                None if g.members.is_empty() => self.s.t("ui-grp-no-servers"),
                None => self.s.num(&format!("{} · {}", g.members.len(), g.members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "))),
            };
            col = col.child(self.grp_drill(summary, cx));
        }
        col = col.child(heading(self.s.t("ui-ed-overrides"), t));
        for s in &e.ov_form.sections {
            col = col.child(self.ed_drill(s.id, true, s.label, self.ed_summary(s, true), 0, cx));
        }
        // a login subscription: Log out; once it
        // ended, the sheet's notice offers Log in again
        let login = g.doc.id.as_ref().and_then(|id| self.store.groups.iter().find(|x| &x.id == id)).and_then(|x| x.usub.as_ref()).is_some_and(|u| u.login && !u.logged_out);
        if login {
            let (fl, bd) = flat(t);
            let label = self.s.t("usub-logout");
            col = col.child(heading(label.clone(), t)).child(div().text_size(px(12.)).text_color(t.muted).child(self.s.t("usub-logout-d"))).child(
                control("grp-logout", Role::Button, label.clone(), t)
                    .w_full()
                    .min_h(px(46.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(13.))
                    .bg(fl)
                    .border_1()
                    .border_color(bd)
                    .text_color(t.err)
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let Some(id) = this.editor.as_ref().and_then(|e| e.group.as_ref()).and_then(|g| g.doc.id.clone()) else { return };
                        let ports = this.ports.clone();
                        cx.spawn(async move |this, cx| {
                            let r = cx.background_spawn(async move { ports.catalog.logout(&id) }).await;
                            this.update(cx, |this, cx| {
                                if let (Err(err), Some(e)) = (r, this.editor.as_mut()) {
                                    e.error = Some(format!("{err:#}"));
                                }
                                this.reload_catalog(cx);
                            })
                            .ok();
                        })
                        .detach();
                    })),
            );
        }
        if g.doc.id.is_some() && !g.doc.builtin {
            let label = self.s.t(if sub { "ui-grp-delete-sub" } else { "ui-grp-delete" });
            let (fl, bd) = flat(t);
            col = col.child(heading(self.s.t("ui-grp-danger"), t)).child(
                control("grp-delete", Role::Button, label.clone(), t)
                    .w_full()
                    .min_h(px(46.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .rounded(px(13.))
                    .bg(fl)
                    .border_1()
                    .border_color(bd)
                    .text_color(t.err)
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(Icon::Trash, 16., t.err))
                    .child(label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(e) = this.editor.as_mut() {
                            e.overlay = Some(Overlay::Delete);
                        }
                        window.focus(&this.sheet_focus, cx);
                        cx.notify();
                    })),
            );
        }
        col.into_any_element()
    }

    fn grp_pair(&self, a: AnyElement, b: AnyElement) -> AnyElement {
        div().flex().items_start().gap(px(10.)).child(div().flex_1().min_w_0().child(a)).child(div().flex_1().min_w_0().child(b)).into_any_element()
    }

    fn grp_update(&self, s: &crate::application::editor::SubDoc, cx: &mut Context<Self>) -> AnyElement {
        let provider = s.provider_hours.map_or_else(|| self.s.t("ui-update-default"), |h| self.s.num(&self.s.t_with("ui-grp-upd-provider", &[("hours", &h.to_string())])));
        let opts: Vec<(String, String, bool)> = [("p", provider), ("1", self.s.t("ui-update-hourly")), ("6", self.s.t("ui-update-6h")), ("24", self.s.t("ui-update-daily")), ("0", self.s.t("ui-update-manual"))]
            .into_iter()
            .map(|(k, l)| {
                let v = if k == "p" { None } else { k.parse().ok() };
                (k.to_string(), l, v == s.interval_hours)
            })
            .collect();
        let current = opts.iter().find(|o| o.2).map_or_else(|| self.s.num(&self.s.t_with("ui-grp-every-h", &[("hours", &s.interval_hours.unwrap_or(0).to_string())])), |o| o.1.clone());
        self.ed_combo("grp-update".into(), self.s.t("ui-grp-update"), current, opts, None, false, cx, |this, v, cx| {
            this.grp_mut(
                |g| {
                    if let Some(s) = g.doc.sub.as_mut() {
                        s.interval_hours = v.parse().ok();
                    }
                },
                cx,
            )
        })
    }

    fn grp_fetch(&self, s: &crate::application::editor::SubDoc, cx: &mut Context<Self>) -> AnyElement {
        let server = s.fetch_via.parse::<u64>().is_ok() || s.fetch_via == "pick";
        let opts = vec![
            ("direct".to_string(), self.s.t("ui-grp-fetch-direct"), s.fetch_via == "direct"),
            ("current".to_string(), self.s.t("ui-grp-fetch-current"), s.fetch_via == "current"),
            ("pick".to_string(), self.s.t("ui-grp-fetch-server"), server),
        ];
        let current = opts.iter().find(|o| o.2).map_or_else(String::new, |o| o.1.clone());
        self.ed_combo("grp-fetch".into(), self.s.t("ui-grp-fetch"), current, opts, None, false, cx, |this, v, cx| {
            this.grp_mut(
                |g| {
                    if let Some(s) = g.doc.sub.as_mut()
                        && !(v == "pick" && s.fetch_via.parse::<u64>().is_ok())
                    {
                        s.fetch_via = v;
                    }
                },
                cx,
            )
        })
    }

    /// "A specific server…": any server outside this subscription.
    fn grp_fetch_server(&self, s: &crate::application::editor::SubDoc, cx: &mut Context<Self>) -> AnyElement {
        let me = self.editor.as_ref().and_then(|e| e.group.as_ref()).and_then(|g| g.doc.id.clone()).unwrap_or_default();
        let mut opts = Vec::new();
        for grp in self.store.groups.iter().filter(|g| g.id != me) {
            for sv in self.ports.catalog.servers(&grp.id).unwrap_or_default() {
                let on = sv.id == s.fetch_via;
                opts.push((sv.id.clone(), format!("{} · {}", sv.name, grp.name), on));
            }
        }
        let current = opts.iter().find(|o| o.2).map_or_else(|| self.s.t("ui-grp-fetch-pick"), |o| o.1.clone());
        self.ed_combo("grp-fetch-server".into(), self.s.t("ui-grp-fetch-server-l"), current, opts, None, false, cx, |this, v, cx| {
            this.grp_mut(
                |g| {
                    if let Some(s) = g.doc.sub.as_mut() {
                        s.fetch_via = v;
                    }
                },
                cx,
            )
        })
    }

    /// The provider's card: avatar, host, data used, expiry, last update and links.
    fn grp_provider_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let s = e.group.as_ref().and_then(|g| g.doc.sub.as_ref()).expect("subscription");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let title = s.title.clone().unwrap_or_else(|| e.doc.name.clone());
        let letter = title.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        let gb = |b: u64| format!("{:.1}", b as f64 / 1e9).trim_end_matches(".0").to_string();
        let mut card = div().flex().flex_col().gap(px(10.)).p(px(14.)).rounded(px(16.)).bg(fl).border_1().border_color(bd).child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(match provider_logo(s, t.dark_mode()) {
                    // the provider's logo (USUB §4.9; checked by core), on a neutral tile
                    Some(image) => div().flex_none().size(px(44.)).rounded(px(12.)).bg(fl).border_1().border_color(bd).overflow_hidden().flex().items_center().justify_center().id("grp-avatar").aria_hidden().child(gpui::img(image).size(px(36.))),
                    None => div().flex_none().size(px(44.)).rounded(px(12.)).bg(gpui::linear_gradient(135., gpui::linear_color_stop(rgba(0x6366f1ff), 0.), gpui::linear_color_stop(rgba(0xa855f7ff), 1.))).flex().items_center().justify_center().text_color(rgba(0xffffffff)).text_size(px(18.)).font_weight(FontWeight::BOLD).id("grp-avatar").aria_hidden().child(letter),
                })
                .child(div().flex().flex_col().gap(px(2.)).child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().text_size(px(12.)).text_color(t.muted).font_family(theme::MONO).ltr().child(s.host.clone()))),
        );
        if let Some(used) = s.used_bytes {
            let (used_t, left) = match s.total_bytes {
                Some(total) => (self.s.t_with("ui-grp-used-of", &[("used", &gb(used)), ("total", &gb(total))]), Some(self.s.t_with("ui-grp-left", &[("left", &gb(total.saturating_sub(used)))]))),
                None => (self.s.t_with("ui-grp-used", &[("used", &gb(used))]), None),
            };
            let frac = s.total_bytes.map(|tot| (used as f32 / tot as f32).clamp(0., 1.));
            card = card
                .child(div().flex().justify_between().items_baseline().gap(px(8.)).child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(self.s.num(&used_t))).children(left.map(|l| div().text_size(px(12.)).text_color(t.muted).child(self.s.num(&l)))))
                .children(frac.map(|f| {
                    div().id("grp-usage").role(Role::Image).aria_label(self.s.t("ui-grp-data-used")).h(px(6.)).rounded_full().bg(bd).flex().when(self.s.rtl(), |d| d.justify_end()).child(div().h_full().rounded_full().bg(t.fg2).w(gpui::relative(f)))
                }));
        }
        let col = |label: String, value: AnyElement| div().flex_1().flex().flex_col().gap(px(2.)).child(div().text_size(px(11.)).text_color(t.muted).child(label)).child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(value));
        let expires = s.expire_days.map(|d| {
            let days = self.s.num(&self.s.t_with("ui-grp-expires-in", &[("days", &d.to_string())]));
            div().flex().flex_wrap().gap(px(4.)).child(days).children(s.expire_date.map(|x| self.s.date(x))).into_any_element()
        });
        let updated = s.updated_mins.map(|m| {
            let ago = if m < 60 { self.s.t_with("ui-grp-mins-ago", &[("n", &m.to_string())]) } else if m < 2880 { self.s.t_with("ui-grp-hours-ago", &[("n", &(m / 60).to_string())]) } else { self.s.t_with("ui-grp-days-ago", &[("n", &(m / 1440).to_string())]) };
            self.s.num(&self.s.t_with("ui-grp-updated-n", &[("ago", &ago), ("n", &s.servers.to_string())])).into_any_element()
        });
        if expires.is_some() || updated.is_some() {
            card = card.child(div().flex().gap(px(12.)).children(expires.map(|v| col(self.s.t("ui-grp-expires"), v))).children(updated.map(|v| col(self.s.t("ui-grp-updated"), v))));
        }
        let link = |id: &'static str, label: String, url: String| control(id, Role::Link, label.clone(), t).min_h(px(28.)).flex().items_center().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(t.fg2).underline().child(label).on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)));
        // a USUB subscription: plan, state, devices and its links (with their hosts) replace the plain links
        let usub = e.group.as_ref().and_then(|g| g.doc.id.clone()).and_then(|id| self.store.groups.iter().find(|x| x.id == id)).and_then(|g| g.usub.clone());
        if let Some(u) = usub {
            if let Some(a) = self.account_rows(&u, cx) {
                card = card.child(a);
            }
            return card.into_any_element();
        }
        let links: Vec<_> = [s.web_page.clone().map(|u| link("grp-web", self.s.t("ui-grp-provider-page"), u)), s.support.clone().map(|u| link("grp-support", self.s.t("ui-grp-support"), u))].into_iter().flatten().collect();
        if !links.is_empty() {
            card = card.child(div().flex().gap(px(16.)).children(links));
        }
        card.into_any_element()

    }

    /// "Update now": the subscription's fetch, as the server sheet's ⋯ action.
    fn grp_update_now_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let bd = flat(t).1;
        let url_edited = e.group.as_ref().is_some_and(|g| g.doc.sub.as_ref().map(|s| &s.url) != g.saved.sub.as_ref().map(|s| &s.url));
        let busy = url_edited || (self.updating.is_some() && self.updating.as_deref() == e.group.as_ref().and_then(|g| g.doc.id.as_deref()));
        let label = self.s.t(if busy { "ui-grp-updating" } else { "ui-act-update" });
        control("grp-update-now", Role::Button, label.clone(), t)
            .self_start()
            .min_h(px(34.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(bd)
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(Icon::Refresh, 14., t.fg2))
            .child(label)
            .aria_disabled(busy)
            .when(busy, |d| d.opacity(0.5).cursor_default())
            .when(!busy, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    let Some(id) = this.editor.as_ref().and_then(|e| e.group.as_ref()).and_then(|g| g.doc.id.clone()) else { return };
                    this.grp_update_now(id, cx);
                }))
            })
        .into_any_element()
    }

    fn grp_update_now(&mut self, id: String, cx: &mut Context<Self>) {
        self.updating = Some(id.clone());
        let catalog = self.ports.catalog.clone();
        let fail = self.s.t("ui-grp-update-failed");
        cx.spawn(async move |this, cx| {
            let i = id.clone();
            let c = catalog.clone();
            let r = cx.background_spawn(async move { c.refresh(&i).and_then(|_| c.group_doc(&i)) }).await;
            this.update(cx, |this, cx| {
                this.updating = None;
                if let Some(g) = this.editor.as_mut().and_then(|e| e.group.as_mut()).filter(|g| g.doc.id.as_deref() == Some(&id)) {
                    match r {
                        // keep the user's unsaved choices; take what the provider reported
                        Ok(fresh) => {
                            if let (Some(s), Some(f)) = (g.doc.sub.as_mut(), fresh.sub) {
                                *s = crate::application::editor::SubDoc { url: s.url.clone(), interval_hours: s.interval_hours, fetch_via: s.fetch_via.clone(), ..f };
                            }
                        }
                        Err(err) => {
                            if let Some(s) = g.doc.sub.as_mut() {
                                s.last_error = Some(format!("{err:#}"));
                            }
                            if let Some(e) = this.editor.as_mut() {
                                e.error = Some(fail);
                            }
                        }
                    }
                }
                this.reload_catalog(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn grp_drill(&self, summary: String, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let label = self.s.t("ui-grp-servers");
        control("grp-members", Role::Button, format!("{label}, {summary}"), t)
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(56.))
            .py(px(8.))
            .px(px(14.))
            .rounded(px(14.))
            .bg(fl)
            .border_1()
            .border_color(bd)
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(label)).child(div().text_size(px(12.)).text_color(t.muted).truncate().child(summary)))
            .child(icon(if self.s.rtl() { Icon::ChevronLeft } else { Icon::ChevronRight }, 16., t.muted))
            .on_click(cx.listener(|this, _, window, cx| this.ed_go(Some(Page::Members), window, cx)))
            .into_any_element()
    }

    // ---- the server list ----

    pub(super) fn grp_members(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let g = e.group.as_ref().expect("group");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let managed = g.doc.sub.is_some();
        let mut col = div().flex().flex_col().gap(px(10.));
        col = col.child(if managed { note(Icon::Info, self.s.t("ui-grp-members-sub"), t) } else { self.grp_members_note() });
        let n = g.members.len();
        for (i, m) in g.members.iter().enumerate() {
            let chip = if m.country.is_empty() { "?".to_string() } else { m.country.to_uppercase() };
            let name: SharedString = m.name.clone().into();
            let (fg, bg) = (t.fg, if t.dark_mode() { rgba(0x1b2130f2) } else { rgba(0xffffffF2) });
            let mut row = control(("grp-row", i), Role::ListItem, format!("{}, {}", m.name, m.protocol), t)
                .aria_position_in_set(i + 1)
                .aria_size_of_set(n)
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(54.))
                .px(px(12.))
                .rounded(px(13.))
                .bg(fl)
                .border_1()
                .border_color(bd)
                .when(!managed, |d| d.child(div().id(("grp-grip", i)).flex_none().aria_hidden().cursor_grab().child(icon(Icon::Grip, 14., t.muted))))
                .child(div().flex_none().min_w(px(30.)).text_size(px(11.)).font_weight(FontWeight::BOLD).text_color(t.fg2).font_family(theme::MONO).child(chip))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.)).child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).truncate().child(m.name.clone())).child(div().text_size(px(11.)).text_color(t.muted).child(m.protocol.clone())));
            if !managed {
                let label = self.s.t_with("ui-grp-row-actions", &[("name", &m.name)]);
                row = row
                    .child(
                        ghost_button(("grp-more", i), label, t)
                            .when_some(self.row_focus.get(i), |d, h| d.track_focus(h))
                            .aria_expanded(e.overlay == Some(Overlay::Member(i)))
                            .size(px(36.))
                            .rounded(px(9.))
                            .relative()
                            .child(icon(Icon::Dots, 16., t.fg2))
                            .child({
                                let rb = self.row_bounds.clone();
                                canvas(move |b, _, _| {
                                    let mut v = rb.borrow_mut();
                                    if v.len() <= i {
                                        v.resize(i + 1, Default::default());
                                    }
                                    v[i] = b;
                                }, |_, _, _, _| {})
                                .absolute()
                                .size_full()
                            })
                            .on_click(cx.listener(move |this, _, window, cx| this.grp_open_menu(Overlay::Member(i), window, cx))),
                    )
                    // Alt+Up / Alt+Down move the row, as Move up / Move down do
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.modifiers.alt && matches!(ev.keystroke.key.as_str(), "up" | "down") {
                            this.grp_move(i, if ev.keystroke.key == "up" { -1 } else { 1 }, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_drag(DragMember(i), move |_, _, _, cx: &mut App| cx.new(|_| DragGhost { name: name.clone(), fg, bg, bd }))
                    .on_drop(cx.listener(move |this, d: &DragMember, _, cx| this.grp_move(d.0, i as isize - d.0 as isize, cx)));
            }
            col = col.child(row);
        }
        if !managed {
            col = col.child(self.add_button("grp-add-server".into(), self.s.t("ui-grp-add-server"), cx, |this, cx| this.grp_add_server(cx)));
        }
        col.into_any_element()
    }

    /// The note with the rows' ⋯ icon inline in the text (Geist has no ⋯ glyph).
    /// Words flow as wrapping items; the accessible name says "the row menu" where the icon is.
    fn grp_members_note(&self) -> Stateful<Div> {
        let t = &self.theme;
        let spoken = self.s.t_with("ui-grp-members-note", &[("menu", &self.s.t("ui-grp-members-menu"))]);
        let marked = self.s.t_with("ui-grp-members-note", &[("menu", "\u{1}")]);
        let words: Vec<AnyElement> = marked.split(' ').filter(|w| !w.is_empty()).map(|w| match w.split_once('\u{1}') {
            Some((a, b)) => div().flex().items_center().child(a.to_string()).child(icon(Icon::Dots, 14., t.fg2)).child(b.to_string()).into_any_element(),
            None => div().child(w.to_string()).into_any_element(),
        }).collect();
        let (fl, bd) = flat(t);
        div().id("note-members").role(Role::Note).aria_label(spoken).flex().gap(px(10.)).py(px(11.)).px(px(12.)).rounded(px(12.)).bg(fl).border_1().border_color(bd).text_size(px(12.)).line_height(px(18.)).text_color(t.fg2)
            .child(icon(Icon::Info, 15., t.fg2))
            .child(div().flex_1().min_w_0().flex().flex_wrap().gap_x(px(3.5)).children(words))
    }

    /// Opens a row's menu (or its group list) with focus on the first item.
    fn grp_open_menu(&mut self, o: Overlay, window: &mut Window, cx: &mut Context<Self>) {
        // every Move target gets an item (the menu scrolls), never a fixed cap
        while self.menu_focus.len() < (self.store.groups.len() + 1).max(4) {
            self.menu_focus.push(cx.focus_handle());
        }
        if let Some(e) = self.editor.as_mut() {
            e.overlay = Some(o);
        }
        window.focus(&self.menu_focus[0], cx);
        cx.notify();
    }

    /// Closes a row's menu; focus returns to that row's button (the last row's when it left the list).
    pub(super) fn grp_close_menu(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.editor.as_mut().and_then(|e| {
            e.overlay = None;
            e.group.as_ref().map(|g| g.members.len())
        });
        match n.filter(|n| *n > 0).and_then(|n| self.row_focus.get(i.min(n - 1))) {
            Some(h) => window.focus(h, cx),
            None => window.focus(&self.sheet_focus, cx),
        }
        cx.notify();
    }

    /// Moves row `i` by `by` places (clamped).
    fn grp_move(&mut self, i: usize, by: isize, cx: &mut Context<Self>) {
        self.grp_mut(
            |g| {
                let n = g.members.len();
                if i < n && n > 1 {
                    let to = (i as isize + by).clamp(0, n as isize - 1) as usize;
                    let m = g.members.remove(i);
                    g.members.insert(to, m);
                }
            },
            cx,
        );
        if let Some(e) = self.editor.as_mut() {
            e.overlay = None;
        }
    }

    /// "Add server": the Add sheet with this group picked (through the discard dialog when there are changes).
    fn grp_add_server(&mut self, cx: &mut Context<Self>) {
        let name = self.ed_name(cx);
        let Some(e) = self.editor.as_mut() else { return };
        if e.dirty(&name) {
            e.overlay = Some(Overlay::Discard);
            cx.notify();
            return;
        }
        self.add_group = e.group.as_ref().and_then(|g| g.doc.id.clone()).filter(|id| !e.group.as_ref().is_some_and(|g| g.doc.builtin) && !id.is_empty());
        self.editor = None;
        self.sheet = Some(Sheet::Add);
        cx.notify();
    }

    /// A server's ⋯ menu in the list, or its "Move to group" list.
    pub(super) fn grp_member_menu(&self, pick: bool, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let g = e.group.as_ref().expect("group");
        let t = &self.theme;
        let n = g.members.len();
        let item = |id: (&'static str, usize), ic: Option<Icon>, text: String, enabled: bool| {
            let hover = t.flat;
            control(id, Role::MenuItem, text.clone(), t)
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(40.))
                .px(px(10.))
                .rounded(px(9.))
                .text_size(px(14.))
                .when(enabled, |d| d.hover_style(move |s| s.bg(hover)))
                .when(!enabled, |d| d.aria_disabled(true).opacity(0.45).cursor_default())
                .children(ic.map(|ic| icon(ic, 16., t.fg)))
                .child(text)
        };
        let name = g.members.get(i).map_or_else(String::new, |m| m.name.clone());
        let mut menu_len = 0;
        let mut menu = glass_strong(t)
            .id("grp-menu")
            .role(Role::Menu)
            .aria_label(if pick { self.s.t("ui-grp-move-to") } else { self.s.t_with("ui-grp-row-actions", &[("name", &name)]) })
            .absolute()
            .max_h(px(SHEET_H - 120.))
            .overflow_y_scroll()
            .when(!self.s.rtl(), |d| d.right(px(24.)))
            .when(self.s.rtl(), |d| d.left(px(24.)))
            .w(px(220.))
            .p(px(6.))
            .rounded(px(14.))
            .flex()
            .flex_col()
            .shadow(vec![BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))]);
        if pick {
            let me = g.doc.id.clone().unwrap_or_default();
            let mine = self.store.groups.iter().find(|x| x.builtin);
            let mine_id = mine.map(|x| x.id.clone());
            let mut targets: Vec<(String, String)> = Vec::new();
            if !g.doc.builtin {
                targets.push((String::new(), mine.map_or_else(|| self.s.t("ui-my-servers"), |x| x.name.clone())));
            }
            targets.extend(self.store.groups.iter().filter(|x| !x.subscription && x.id != me && Some(&x.id) != mine_id.as_ref()).map(|x| (x.id.clone(), x.name.clone())));
            menu_len = targets.len().clamp(1, self.menu_focus.len());
            for (k, (gid, gname)) in targets.into_iter().enumerate().take(self.menu_focus.len()) {
                menu = menu.child(item(("grp-to", k), Some(Icon::Folder), gname, true).track_focus(&self.menu_focus[k]).on_click(cx.listener(move |this, _, window, cx| {
                    this.grp_mut(
                        |g| {
                            if i < g.members.len() {
                                let m = g.members.remove(i);
                                g.moves.push((m.id, gid.clone()));
                            }
                        },
                        cx,
                    );
                    this.grp_close_menu(i, window, cx);
                })));
            }
        } else {
            menu = menu
                .child(item(("grp-up", i), None, self.s.t("ui-grp-move-up"), i > 0).track_focus(&self.menu_focus[0]).when(i > 0, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        this.grp_move(i, -1, cx);
                        this.grp_close_menu(i - 1, window, cx);
                    }))
                }))
                .child(item(("grp-down", i), None, self.s.t("ui-grp-move-down"), i + 1 < n).track_focus(&self.menu_focus[1]).when(i + 1 < n, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        this.grp_move(i, 1, cx);
                        this.grp_close_menu(i + 1, window, cx);
                    }))
                }))
                .child({
                    let any = !g.doc.builtin || self.store.groups.iter().any(|x| !x.subscription && !x.builtin);
                    item(("grp-move", i), Some(Icon::Folder), self.s.t("ui-grp-move-to"), any).track_focus(&self.menu_focus[2]).when(any, |d| d.on_click(cx.listener(move |this, _, window, cx| this.grp_open_menu(Overlay::MoveTo(i), window, cx))))
                });
            if !g.doc.builtin {
                menu = menu.child(div().h(px(1.)).mx(px(6.)).my(px(4.)).bg(flat(t).1)).child(item(("grp-remove", i), Some(Icon::Minus), self.s.t("ui-grp-remove"), true).track_focus(&self.menu_focus[3]).aria_description(self.s.t("ui-grp-remove-d")).on_click(cx.listener(move |this, _, window, cx| {
                    this.grp_mut(
                        |g| {
                            if i < g.members.len() {
                                let m = g.members.remove(i);
                                g.moves.push((m.id, String::new()));
                            }
                        },
                        cx,
                    );
                    this.grp_close_menu(i, window, cx);
                })));
            }
        }
        let count = if pick { menu_len } else if g.doc.builtin { 3 } else { 4 };
        // under the row's ⋯ button, or above it when it would run off the sheet
        let h = (count as f32 * 40. + 12. + if pick || g.doc.builtin { 0. } else { 9. }).min(SHEET_H - 120.);
        let b = self.row_bounds.borrow().get(i).copied().unwrap_or_default();
        let (btop, bbot) = (f32::from(b.origin.y) - self.ed_sheet_top.get(), f32::from(b.bottom()) - self.ed_sheet_top.get());
        let menu_top = if bbot + 4. + h <= SHEET_H - 8. { bbot + 4. } else { (btop - 4. - h).max(8.) };
        let menu = menu.top(px(menu_top));
        let menu = menu.on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
            let at = this.menu_focus[..count].iter().position(|h| h.is_focused(window)).map_or(-1, |x| x as isize);
            let next = match ev.keystroke.key.as_str() {
                "down" => (at + 1).rem_euclid(count as isize),
                "up" => (at - 1).rem_euclid(count as isize),
                "home" => 0,
                "end" => count as isize - 1,
                "tab" => {
                    this.grp_close_menu(i, window, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            };
            window.focus(&this.menu_focus[next as usize], cx);
            cx.stop_propagation();
        }));
        div()
            .absolute()
            .inset_0()
            .child(div().id("grp-menu-dismiss").absolute().inset_0().aria_hidden().on_click(cx.listener(|this, _, _, cx| {
                if let Some(e) = this.editor.as_mut() {
                    e.overlay = None;
                }
                cx.notify();
            })))
            .child(crate::presentation::widgets::motion::rise("grp-menu-rise", menu))
            .into_any_element()
    }

    // ---- footer, save, delete ----

    pub(super) fn grp_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let (_, bd) = flat(t);
        let n = e.issues.len();
        let can = n == 0 && !self.busy && (e.mode == EdMode::New || e.dirty(&self.ed_name(cx)));
        let label = self.s.t(if e.mode == EdMode::New { "ui-grp-create" } else { "ui-ed-save" });
        let status: Option<AnyElement> = if let Some(err) = &e.error {
            Some(div().text_color(t.err).truncate().child(err.clone()).into_any_element())
        } else if n > 0 {
            let text = self.s.num(&self.s.t_with("ui-ed-issues",&[("n", &n.to_string())]));
            Some(control("ed-issues", Role::Link, text.clone(), t).min_h(px(36.)).px(px(6.)).flex().items_center().text_color(t.err).underline().child(text).on_click(cx.listener(|this, _, window, cx| this.grp_jump_issue(window, cx))).into_any_element())
        } else {
            None
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pt(px(12.))
            .px(px(14.))
            .pb(px(18.))
            .border_t_1()
            .border_color(bd)
            .child(div().id("ed-status").role(Role::Status).flex_1().min_w_0().flex().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).children(status))
            .child(
                control("ed-save", Role::Button, label.clone(), t)
                    .flex_none()
                    .min_w(px(128.))
                    .min_h(px(48.))
                    .px(px(22.))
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
                    .when(!can, |d| d.opacity(0.45).cursor_default())
                    .when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.grp_save(cx)))),
            )
            .into_any_element()
    }

    fn grp_jump_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        e.tried = true;
        let Some((key, _)) = e.issues.first().cloned() else { return };
        e.stack.clear();
        e.overlay = None;
        let input = if key == "n" { "n".to_string() } else { format!("d{key}") };
        cx.notify();
        if key == "/url" {
            self.ed_reveal("/url", true, window, cx);
            return;
        }
        match self.editor.as_ref().and_then(|e| e.inputs.get(&input)).cloned() {
            Some(s) => window.focus(&s.focus_handle(cx), cx),
            None => window.focus(&self.sheet_focus, cx),
        }
    }

    pub(super) fn grp_save(&mut self, cx: &mut Context<Self>) {
        self.grp_check(cx);
        let name = self.ed_name(cx).trim().to_string();
        let Some(e) = self.editor.as_mut() else { return };
        e.tried = true;
        let Some(g) = e.group.as_ref() else { return };
        if !e.issues.is_empty() {
            cx.notify();
            return;
        }
        let mut doc = g.doc.clone();
        doc.name = name;
        doc.overrides = e.doc.overrides.clone();
        let order = if g.order() != g.saved_order { g.order() } else { vec![] };
        let moves = g.moves.clone();
        let catalog = self.ports.catalog.clone();
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { catalog.save_group(&doc, &order, &moves) }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match r {
                    Ok(id) => {
                        let back = this.editor.take().and_then(|e| e.back_to);
                        match back {
                            Some(Sheet::Add) => this.add_group = Some(id),
                            // the server sheet opens on the group just made or edited
                            Some(Sheet::Servers) => this.store.active_group = Some(id),
                            _ => {}
                        }
                        this.sheet = back.filter(|s| *s != Sheet::Editor);
                        this.reload_catalog(cx);
                    }
                    Err(err) => {
                        if let Some(e) = this.editor.as_mut() {
                            e.error = Some(format!("{err:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn grp_delete(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.editor.as_ref().and_then(|e| e.group.as_ref()) else { return };
        let Some(id) = g.doc.id.clone() else { return };
        let keep = g.keep;
        self.delete_group(id.clone(), keep, cx, move |this, r, cx| {
            match r {
                Ok(()) => {
                    this.editor = None;
                    if this.store.active_group.as_deref() == Some(&id) {
                        this.store.active_group = None;
                    }
                    this.sheet = Some(Sheet::Servers);
                    this.reload_catalog(cx);
                }
                Err(err) => {
                    if let Some(e) = this.editor.as_mut() {
                        e.overlay = None;
                        e.error = Some(format!("{err:#}"));
                    }
                }
            }
            cx.notify();
        });
    }

    /// Delete: a subscription's servers always go; a user group's can move to My servers (the default choice).
    pub(super) fn grp_delete_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let g = e.group.as_ref().expect("group");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let name = g.saved.name.clone();
        let n = g.saved_order.len().max(g.doc.sub.as_ref().map_or(0, |s| s.servers));
        let sub = g.doc.sub.is_some();
        let (title, body, yes) = if sub {
            (self.s.t_with("ui-grp-del-sub-q", &[("name", &name)]), self.s.num(&self.s.t_with("ui-grp-del-sub-d", &[("n", &n.to_string())])), self.s.t("ui-grp-delete-sub"))
        } else if n == 0 {
            (self.s.t_with("ui-grp-del-q", &[("name", &name)]), String::new(), self.s.t("ui-grp-delete"))
        } else {
            (self.s.t_with("ui-grp-del-q", &[("name", &name)]), self.s.num(&self.s.t_with("ui-grp-del-what", &[("n", &n.to_string())])), self.s.t(if g.keep { "ui-grp-delete" } else { "ui-grp-del-both" }))
        };
        let radios = (!sub && n > 0).then(|| {
            let radio = |id: &'static str, on: bool, label: String, keep: bool| {
                control(id, Role::RadioButton, label.clone(), t)
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(42.))
                    .px(px(14.))
                    .rounded(px(12.))
                    .bg(fl)
                    .border_1()
                    .border_color(if on { t.fg2 } else { bd })
                    .text_size(px(14.))
                    .child(div().flex_none().size(px(16.)).rounded_full().border_2().border_color(if on { t.fg } else { t.muted }).flex().items_center().justify_center().when(on, |d| d.child(div().size(px(7.)).rounded_full().bg(t.fg))))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.grp_mut(|g| g.keep = keep, cx)))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "up" | "down") {
                            this.grp_mut(|g| g.keep = !g.keep, cx);
                            cx.stop_propagation();
                        }
                    }))
            };
            div().id("grp-del-choice").role(Role::RadioGroup).aria_label(body.clone()).flex().flex_col().gap(px(8.)).mb(px(8.)).child(radio("grp-keep", g.keep, self.s.t("ui-grp-move-mine"), true)).child(radio("grp-drop", !g.keep, self.s.t("ui-grp-del-too"), false))
        });
        div()
            .absolute()
            .inset_0()
            .child(div().id("ed-dialog-scrim").absolute().inset_0().rounded_t(px(24.)).bg(t.scrim).aria_hidden().occlude())
            .child(crate::presentation::widgets::motion::rise(
                "ed-dialog-rise",
                glass_strong(t)
                    .id("ed-dialog")
                    .role(Role::AlertDialog)
                    .aria_modal(true)
                    .aria_label(title.clone())
                    .aria_description(body.clone())
                    .absolute()
                    .left(px(24.))
                    .right(px(24.))
                    .top(px(230.))
                    .p(px(20.))
                    .rounded(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .when(!body.is_empty(), |d| d.child(div().mb(px(4.)).text_size(px(13.)).line_height(px(19.5)).text_color(t.fg2).child(body)))
                    .children(radios)
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(control("ed-yes", Role::Button, yes.clone(), t).flex_1().min_h(px(46.)).rounded(px(13.)).border_1().border_color(bd).bg(fl).text_color(t.err).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).flex().items_center().justify_center().child(yes).on_click(cx.listener(|this, _, _, cx| this.grp_delete(cx))))
                            .child({
                                let keep = self.s.t("ui-cancel");
                                control("ed-keep", Role::Button, keep.clone(), t).track_focus(&self.sheet_focus).flex_1().min_h(px(46.)).rounded(px(13.)).bg(t.fg).text_color(t.bg).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).flex().items_center().justify_center().child(keep).on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(e) = this.editor.as_mut() {
                                        e.overlay = None;
                                    }
                                    cx.notify();
                                }))
                            }),
                    ),
            ))
            .into_any_element()
    }

    /// Fixtures: FOXY_GROUP=edit:<id>|new, with FOXY_EDITOR_PAGE=members|<override section> and
    /// FOXY_EDITOR_OVERLAY=delete|discard|override (the page's override switched on).
    #[cfg(feature = "fixtures")]
    pub(in crate::presentation) fn open_fixture_group(&mut self, cx: &mut Context<Self>) {
        let Ok(spec) = std::env::var("FOXY_GROUP") else { return };
        self.sheet = Some(Sheet::Servers);
        let id = spec.strip_prefix("edit:").map(str::to_string);
        self.open_group_editor(id.as_deref(), Sheet::Servers, cx);
        let page = std::env::var("FOXY_EDITOR_PAGE").unwrap_or_default();
        let overlay = std::env::var("FOXY_EDITOR_OVERLAY").unwrap_or_default();
        let Some(e) = self.editor.as_mut() else { return };
        if page == "members" {
            e.stack = vec![Page::Members];
        } else if let Some(id) = find_section(&e.ov_form.sections, &page).map(|s| s.id) {
            e.stack = vec![Page::Section { ov: true, id }];
            if overlay == "override" {
                let v = e.inherited.pointer(&format!("/{id}/value")).cloned().unwrap_or(Value::Null);
                set(&mut e.doc.overrides, &format!("/{id}"), v);
            }
        }
        match overlay.as_str() {
            "delete" => e.overlay = Some(Overlay::Delete),
            "discard" => {
                e.doc.name.push('!');
                e.overlay = Some(Overlay::Discard);
            }
            m if m.starts_with("menu:") => e.overlay = m[5..].parse().ok().map(Overlay::Member),
            _ => {}
        }
        if overlay != "errors" {
            self.grp_check(cx);
        }
    }
}

/// The provider's logo for the theme (dark: its dark variant, else the light one), when gpui can draw it (PNG,
/// SVG); an ICO favicon falls back to the letter.
fn provider_logo(s: &crate::application::editor::SubDoc, dark: bool) -> Option<std::sync::Arc<gpui::Image>> {
    let (mime, bytes) = if dark { s.logo_dark.as_ref().or(s.logo.as_ref()) } else { s.logo.as_ref() }?;
    let format = match mime.as_str() {
        "image/png" => gpui::ImageFormat::Png,
        "image/svg+xml" => gpui::ImageFormat::Svg,
        _ => return None,
    };
    Some(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes.clone())))
}

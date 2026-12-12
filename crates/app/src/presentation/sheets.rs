//! Sheets: the server sheet, with a + by the title (opens Add), the group
//! select with Edit / Update / Share, the usage bar and coloured expiry, Protocol / Country filters, the latency
//! button (asks the method once) and sort menu, and the rows with their ⋯ menus. The Add sheet draws itself
//! (add_sheet.rs).

use gpui::{AnyElement, BoxShadow, Context, Div, FocusHandle, FontWeight, KeyDownEvent, Role, SharedString, Toggled, Window, div, prelude::*, px, relative, rgba};

use super::{
    add_sheet::flat,
    panel::{Panel, Popup, Sheet},
    theme,
    widgets::{Icon, control, country_mark, flag, ghost_button, glass_strong, icon, motion, spinner},
};
use crate::application::model::{Conn, GroupView, Latency, ServerView};

const SHEET_H: f32 = 660.;
/// Header (12 + 40 + 6) plus the section's top padding: where the group select starts.
const TABS_TOP: f32 = 62.;
/// The group select row's height.
const GROUP_H: f32 = 40.;
const ROW_H: f32 = 50.;
const ROW_GAP: f32 = 2.;

const SORTS: [&str; 6] = ["provider", "lat-up", "lat-down", "name-up", "name-down", "load-up"];

/// How far down the list row `i` starts.
pub(super) fn row_offset(i: usize) -> f32 {
    i as f32 * (ROW_H + ROW_GAP)
}
/// The usage line under the bar (11 px × 1.3).
const USAGE_TEXT: f32 = 14.3;

pub fn sheet_frame(p: &mut Panel, sheet: Sheet, cx: &mut Context<Panel>) -> AnyElement {
    p.theme.inert = false;
    if sheet == Sheet::Add {
        return p.add_sheet(cx);
    }
    if sheet == Sheet::Share {
        return p.share_sheet(cx);
    }
    if sheet == Sheet::Logs {
        return p.log_sheet(cx);
    }
    if sheet == Sheet::Editor {
        p.ed_prepare(cx);
        return p.editor_sheet(cx);
    }
    let n = p.visible_rows().len();
    while p.row_focus.len() < n {
        p.row_focus.push(cx.focus_handle().tab_stop(true).tab_index(1));
    }
    let p = &*p;
    let t = &p.theme;
    let title = p.s.t("ui-servers-title");
    let scrim = if t.reduced_transparency { div().bg(t.scrim) } else { div().bg(t.scrim).backdrop_blur(px(6.)) };
    div()
        .absolute()
        .inset_0()
        .child(scrim.id("scrim").absolute().inset_0().top(px(-24.)).aria_hidden().on_click(cx.listener(|this, _, _, cx| {
            this.sheet = None;
            cx.notify();
        })))
        .child(
            glass_strong(t)
                .id("sheet")
                .role(Role::Dialog)
                .aria_label(p.s.t("ui-servers-dialog"))
                .aria_modal(true)
                .occlude()
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                // 660 px content box + 1 px borders
                .h(px(SHEET_H + 2.))
                .rounded_t(px(22.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pt(px(12.))
                        .pb(px(6.))
                        .when(p.s.rtl(), |d| d.pr(px(16.)).pl(px(12.)))
                        .when(!p.s.rtl(), |d| d.pl(px(16.)).pr(px(12.)))
                        .child(div().id("sheet-title").flex_1().role(Role::Heading).aria_label(title.clone()).text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(
                            ghost_button("sheet-add", p.s.t("ui-add-title"), t)
                                .size(px(40.))
                                .rounded(px(8.))
                                .child(icon(Icon::Plus, 18., t.fg))
                                .on_click(cx.listener(|this, _, _, cx| this.open_sheet(Sheet::Add, cx))),
                        )
                        .child(
                            ghost_button("close-sheet", p.s.t("ui-close"), t)
                                .track_focus(&p.sheet_focus)
                                .size(px(40.))
                                .rounded(px(8.))
                                .child(icon(Icon::Close, 18., t.fg))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sheet = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(p.servers_sheet(cx))
                .when_some(p.popup, |d, m| match m {
                    Popup::ShareSub(i) => d.child(p.sheet_popup(Popup::Server(i), true, cx)).child(p.share_submenu(p.share_sub_top(i), cx)),
                    m => d.child(p.sheet_popup(m, false, cx)),
                })
                .when_some(p.delete_ask.as_ref().map(|a| a.1.clone()), |d, name| d.child(p.delete_dialog(name, cx))),
        )
        .into_any_element()
}

/// `rgba(127,140,160,.10)` fill and `.20` border: the filter controls.
fn field(t: &theme::Theme) -> Div {
    div().bg(t.field).border_1().border_color(t.field_border)
}

impl Panel {
    pub(super) fn sheet_group(&self) -> Option<&GroupView> {
        let a = self.store.active_group.as_ref()?;
        self.store.groups.iter().find(|g| &g.id == a)
    }

    fn group_servers(&self) -> Vec<ServerView> {
        self.store.active_group.as_ref().and_then(|a| self.store.servers.get(a)).cloned().unwrap_or_default()
    }

    fn ms(&self, id: &str) -> Option<u32> {
        match self.store.latency.get(id) {
            Some(Latency::Ms { ms, .. }) => Some(*ms),
            _ => None,
        }
    }

    /// The open group's servers after the filters and the sort.
    pub(super) fn visible_rows(&self) -> Vec<ServerView> {
        let mut v: Vec<ServerView> = self
            .group_servers()
            .into_iter()
            .filter(|s| self.filter_proto.is_empty() || s.protocol == self.filter_proto)
            .filter(|s| self.filter_cc.is_empty() || s.country == self.filter_cc)
            .filter(|s| self.filter_tag.is_empty() || s.tags.contains(&self.filter_tag))
            .collect();
        match self.sort {
            // unmeasured servers last either way
            "lat-up" => v.sort_by_key(|s| self.ms(&s.id).unwrap_or(u32::MAX)),
            "lat-down" => v.sort_by_key(|s| self.ms(&s.id).map_or(i64::MAX, |m| -i64::from(m))),
            // Limitation: case-folded code point order, fine for Latin but not a locale collation (Persian).
            "name-up" => v.sort_by_cached_key(|s| s.name.to_lowercase()),
            "name-down" => v.sort_by_cached_key(|s| std::cmp::Reverse(s.name.to_lowercase())),
            "load-up" => v.sort_by_key(|s| s.load.unwrap_or(u8::MAX)),
            _ => {}
        }
        v
    }

    fn usage_h(&self) -> f32 {
        match self.sheet_group() {
            Some(g) if g.subscription && g.usage.as_ref().is_some_and(|u| self.expiry(u).is_some() || self.usage_line(u).is_some()) => USAGE_TEXT + if g.used.is_some() { 10. } else { 0. },
            _ => 0.,
        }
    }

    /// Top of the filter row, from the sheet's top edge.
    /// "32.4 of 100 GB · 21 days left · updated 8 min ago" in the UI locale (digits, units, dates); each part is a
    /// bidi isolate so Persian keeps this order.
    /// "5 min ago", "3 h ago", "2 days ago".
    pub(super) fn ago(&self, m: i64) -> String {
        if m < 60 {
            self.s.t_with("ui-grp-mins-ago", &[("n", &m.to_string())])
        } else if m < 2880 {
            self.s.t_with("ui-grp-hours-ago", &[("n", &(m / 60).to_string())])
        } else {
            self.s.t_with("ui-grp-days-ago", &[("n", &(m / 1440).to_string())])
        }
    }

    pub(super) fn usage_line(&self, u: &crate::application::model::Usage) -> Option<String> {
        let gb = |b: u64| format!("{:.1}", b as f64 / 1e9).trim_end_matches(".0").to_string();
        let mut parts = Vec::new();
        match (u.used_bytes, u.total_bytes) {
            (Some(used), Some(total)) => parts.push(self.s.t_with("ui-usage-of", &[("used", &gb(used)), ("total", &gb(total))])),
            (Some(used), None) => parts.push(self.s.t_with("ui-grp-used", &[("used", &gb(used))])),
            _ => {}
        }
        if u.failed {
            parts.push(self.s.t("ui-usage-failed"));
        } else if let Some(m) = u.updated_mins {
            parts.push(self.s.t_with("ui-usage-updated", &[("ago", &self.ago(m))]));
        }
        (!parts.is_empty()).then(|| self.s.num(&parts.iter().map(|p| format!("\u{2068}{p}\u{2069}")).collect::<Vec<_>>().join(" · ")))
    }

    /// The expiry, apart from the muted line: coloured by how near it is (`expiry_tone`).
    fn expiry(&self, u: &crate::application::model::Usage) -> Option<(String, gpui::Rgba)> {
        let d = u.expire_days?;
        let text = match u.expire_date {
            Some(at) if d < 0 => self.s.t_with("ui-usage-expired", &[("date", &self.s.date(at))]),
            Some(at) if d > 60 => self.s.t_with("ui-usage-until", &[("date", &self.s.date(at))]),
            _ => self.s.t_with("ui-usage-days-left", &[("days", &d.to_string())]),
        };
        let t = &self.theme;
        Some((self.s.num(&text), [t.ok, t.warn, t.err][expiry_tone(d)]))
    }

    fn filter_top(&self) -> f32 {
        let u = self.usage_h();
        let block = if self.sheet_group().is_some_and(|g| g.usub.is_some()) { self.usub_h.get() } else { 0. };
        TABS_TOP + GROUP_H + 10. + if u > 0. { u + 10. } else { 0. } + if block > 0. { block + 10. } else { 0. }
    }

    /// The open group's tags, in first-seen order (the Tag filter shows only when there are some).
    fn group_tags(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for t in self.group_servers().into_iter().flat_map(|s| s.tags) {
            if !seen.contains(&t) {
                seen.push(t);
            }
        }
        seen
    }

    /// Options of the server sheet's popups: (key, label, selected).
    pub(super) fn sheet_items(&self, m: Popup) -> Vec<(String, SharedString, bool)> {
        let it = |k: &str, id: &str| (k.to_string(), SharedString::from(self.s.t(id)), false);
        let radio = |keys: &[(&'static str, &str)], on: &str| keys.iter().map(|(k, id)| (k.to_string(), self.s.t(id).into(), *k == on)).collect();
        let servers = self.group_servers();
        match m {
            Popup::Proto => {
                let mut seen = Vec::new();
                for s in &servers {
                    if !seen.contains(&s.protocol) {
                        seen.push(s.protocol.clone());
                    }
                }
                std::iter::once((String::new(), self.s.t("ui-all-protocols").into(), self.filter_proto.is_empty()))
                    .chain(seen.into_iter().map(|p| (p.clone(), p.clone().into(), p == self.filter_proto)))
                    .collect()
            }
            Popup::Country => {
                let mut seen = Vec::new();
                for s in &servers {
                    if !seen.contains(&s.country) {
                        seen.push(s.country.clone());
                    }
                }
                std::iter::once((String::new(), self.s.t("ui-all-countries").into(), self.filter_cc.is_empty()))
                    .chain(seen.into_iter().map(|c| (c.clone(), self.s.country(&c).into(), c == self.filter_cc)))
                    .collect()
            }
            Popup::Tag => std::iter::once((String::new(), self.s.t("usub-all-tags").into(), self.filter_tag.is_empty()))
                .chain(self.group_tags().into_iter().map(|g| (g.clone(), g.clone().into(), g == self.filter_tag)))
                .collect(),
            Popup::Lat => radio(&[("tcp", "ui-lat-tcp"), ("icmp", "ui-lat-icmp"), ("http", "ui-lat-http")], self.lat_method),
            // Load only where the provider sends it
            Popup::Sort => SORTS
                .into_iter()
                .filter(|k| *k != "load-up" || servers.iter().any(|s| s.load.is_some()))
                .map(|k| (k.to_string(), self.s.t(&format!("ui-sort-{k}")).into(), self.sort == k))
                .collect(),
            // Move and Delete only where the user owns the rows: a subscription's come back on its next update
            Popup::Server(_) => {
                let mine = self.sheet_group().is_some_and(|g| !g.subscription);
                let move_to = mine && !self.move_targets().is_empty();
                [it("test", "ui-test-latency"), it("share", "ui-share")]
                    .into_iter()
                    .chain(move_to.then(|| it("move", "ui-act-move")))
                    .chain(mine.then(|| it("delete", "ui-act-delete")))
                    .collect()
            }
            Popup::MoveTo(_) => self.move_targets().into_iter().map(|(id, name)| (format!("m:{id}"), name.into(), false)).collect(),
            // the group select: "name · count", "New group…" last (keys carry a prefix so ids can't clash)
            Popup::GroupPick => self
                .store
                .groups
                .iter()
                .map(|g| {
                    let n = self.store.servers.get(&g.id).map_or(0, Vec::len);
                    (format!("g:{}", g.id), format!("{} · {}", g.name, self.s.num(&n.to_string())).into(), self.store.active_group.as_ref() == Some(&g.id))
                })
                .chain(std::iter::once(("+new".to_string(), self.s.t("ui-new-group").into(), false)))
                .collect(),
            Popup::ShareSub(_) => self.share_sub_popup_items(),
            Popup::Group | Popup::Update | Popup::LogLevel | Popup::QrMonitor | Popup::QrCamera | Popup::Editor => unreachable!("Add sheet, log and editor popups"),
        }
    }

    /// Why a menu item can't be used now, if it can't.
    fn item_reason(&self, m: Popup, key: &str) -> Option<String> {
        match (m, key) {
            // a row that can't connect can't be measured either
            (Popup::Server(_), "test") => self.menu_row().and_then(|s| s.unusable).map(|r| self.s.t_with("usub-unusable", &[("reason", &r)])),
            _ => None,
        }
    }

    /// Where Move to group can take a server of the shown group: the other user groups (never a subscription).
    fn move_targets(&self) -> Vec<(String, String)> {
        let here = self.sheet_group().map(|g| g.id.clone());
        self.store.groups.iter().filter(|g| !g.subscription && Some(&g.id) != here.as_ref()).map(|g| (g.id.clone(), g.name.clone())).collect()
    }

    /// The server the open ⋯ menu belongs to.
    fn menu_row(&self) -> Option<ServerView> {
        let id = self.menu_server.as_ref()?;
        self.group_servers().into_iter().find(|s| &s.id == id)
    }

    pub(super) fn open_row_menu(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.sheet_items(Popup::Server(i)).len() as f32;
        let h = n * 40. + 2. * 9. + 14.;
        let list_top = self.filter_top() + 40. + 10.;
        let row_top = list_top + row_offset(i) + f32::from(self.list_scroll.offset().y);
        // under the row, or above it when it would run off the sheet
        let below = row_top + 45. + 4.;
        self.popup_top = if below + h <= SHEET_H - 8. { below } else { (row_top + 5. - 4. - h).max(8.) };
        // the menu acts on this server even if rows move under it (latency sort, reloads)
        self.menu_server = self.visible_rows().get(i).map(|s| s.id.clone());
        self.toggle_popup(Popup::Server(i), window, cx);
    }

    #[cfg(feature = "fixtures")]
    pub(super) fn open_fixture_popup(&mut self, p: &str, window: &mut Window, cx: &mut Context<Self>) {
        let m = match p {
            "proto" => Popup::Proto,
            "country" => Popup::Country,
            "tag" => Popup::Tag,
            "lat" => Popup::Lat,
            "sort" => Popup::Sort,
            "group" => Popup::GroupPick,
            r if r.starts_with("server") => {
                let share = r.ends_with("-share");
                let i = r.trim_start_matches("server").trim_end_matches("-share").parse().unwrap_or(0);
                self.open_row_menu(i, window, cx);
                if share {
                    self.open_share_sub(i, window, cx);
                }
                return;
            }
            _ => return,
        };
        self.popup_top = TABS_TOP + GROUP_H + 4.;
        self.toggle_popup(m, window, cx);
    }

    /// An item of a server-sheet popup was picked (click, Enter or Space).
    pub(super) fn pick_sheet(&mut self, m: Popup, key: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.item_reason(m, &key).is_some() {
            return;
        }
        let row = match m {
            Popup::Server(_) | Popup::ShareSub(_) | Popup::MoveTo(_) => self.menu_row(),
            _ => None,
        };
        if matches!(m, Popup::Server(_) | Popup::ShareSub(_) | Popup::MoveTo(_)) && row.is_none() {
            self.close_popup(window, cx);
            return;
        }
        self.sheet_error = None;
        self.sheet_notice = None;
        if let (Popup::ShareSub(_), Some(r)) = (m, row.clone()) {
            self.pick_share_sub(r, &key, window, cx);
            return;
        }
        // a new group, filter or order starts at the top
        if !matches!(m, Popup::Server(_) | Popup::ShareSub(_) | Popup::MoveTo(_) | Popup::Lat) {
            self.list_scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
        match key.as_str() {
            "share" => {
                if let Popup::Server(i) = m {
                    self.open_share_sub(i, window, cx);
                }
                return;
            }
            // the group list takes the row menu's place; Escape still goes back to the row
            "move" => {
                if let Popup::Server(i) = m {
                    let n = self.sheet_items(Popup::MoveTo(i)).len();
                    while self.menu_focus.len() < n {
                        self.menu_focus.push(cx.focus_handle());
                    }
                    self.popup = Some(Popup::MoveTo(i));
                    window.focus(&self.menu_focus[0], cx);
                    cx.notify();
                }
                return;
            }
            // to the end of that group, ids kept: a session on the server goes on
            k if k.starts_with("m:") => {
                if let Some(s) = row {
                    let to = k[2..].to_string();
                    let fail = self.s.t_with("ui-fail-move", &[("name", &s.name)]);
                    let ports = self.ports.clone();
                    cx.spawn(async move |this, cx| {
                        let r = cx.background_spawn(async move { ports.catalog.move_server(&s.id, &to) }).await;
                        this.update(cx, |this, cx| {
                            if let Err(e) = r {
                                this.sheet_error = Some(format!("{fail} {e:#}"));
                            }
                            this.reload_catalog(cx);
                        })
                        .ok();
                    })
                    .detach();
                }
                self.close_popup(window, cx);
                return;
            }
            "delete" => {
                if let Some(s) = row {
                    self.popup = None;
                    self.delete_ask = Some((s.id, s.name, self.menu_opener.take()));
                    window.focus(&self.dialog_focus, cx);
                    cx.notify();
                }
                return;
            }
            "+new" => {
                self.popup = None;
                self.menu_opener = None;
                self.open_group_editor(None, Sheet::Servers, cx);
                return;
            }
            k if k.starts_with("g:") => {
                self.store.active_group = Some(k[2..].to_string());
                self.filter_proto.clear();
                self.filter_cc.clear();
                self.filter_tag.clear();
            }
            "test" => {
                if let Some(s) = row {
                    self.test_latency(vec![s.id], cx);
                }
            }
            k => match m {
                Popup::Proto => self.filter_proto = k.to_string(),
                Popup::Country => self.filter_cc = k.to_string(),
                Popup::Tag => self.filter_tag = k.to_string(),
                Popup::Sort => self.sort = SORTS.into_iter().find(|s| *s == k).unwrap_or("provider"),
                // picking a method (even the checked one) re-tests the rows shown, once it is saved
                Popup::Lat => {
                    self.lat_method = ["tcp", "icmp", "http"].into_iter().find(|s| *s == k).unwrap_or("http");
                    if !self.lat_chosen {
                        self.lat_chosen = true;
                        if let Err(e) = std::fs::write(super::panel::lat_chosen_path(), b"") {
                            eprintln!("latency-chosen: {e:#}");
                        }
                    }
                    let ports = self.ports.clone();
                    let method = self.lat_method;
                    cx.spawn(async move |this, cx| {
                        let r = cx.background_spawn(async move { ports.catalog.set_latency_method(method) }).await;
                        this.update(cx, |this, cx| {
                            if let Err(e) = r {
                                this.sheet_error = Some(format!("{} {e:#}", this.s.t("ui-fail-lat-method")));
                            }
                            let ids = this.visible_rows().into_iter().map(|s| s.id).collect();
                            this.test_latency(ids, cx);
                        })
                        .ok();
                    })
                    .detach();
                }
                _ => {}
            },
        }
        self.close_popup(window, cx);
    }

    /// Cancels the row menu's Delete; focus goes back to the row.
    pub(super) fn close_delete_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, _, Some(h))) = self.delete_ask.take() {
            window.focus(&h, cx);
        }
        cx.notify();
    }

    /// The Delete dialog's confirm: the editor's delete, from the list. Focus goes to the row's place (the next server).
    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name, back)) = self.delete_ask.take() else { return };
        if let Some(h) = back {
            window.focus(&h, cx);
        }
        self.delete_server(id, cx, move |this, r, cx| {
            match r {
                Ok(()) => this.reload_catalog(cx),
                Err(e) => this.sheet_error = Some(format!("{} {e:#}", this.s.t_with("ui-fail-delete", &[("name", &name)]))),
            }
            cx.notify();
        });
        cx.notify();
    }

    /// "Delete {name}? This can't be undone.", drawn as the editor's Delete dialog.
    fn delete_dialog(&self, name: String, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let title = self.s.t_with("ui-delete-server-q", &[("name", &name)]);
        let yes = self.s.t("ui-ed-delete");
        let no = self.s.t("ui-cancel");
        div()
            .absolute()
            .inset_0()
            .child(div().id("srv-del-scrim").absolute().inset_0().rounded_t(px(24.)).bg(t.scrim).aria_hidden().occlude().on_click(cx.listener(|this, _, window, cx| this.close_delete_ask(window, cx))))
            .child(motion::rise(
                "srv-del-rise",
                glass_strong(t)
                    .id("srv-del")
                    .role(Role::AlertDialog)
                    .aria_modal(true)
                    .aria_label(title.clone())
                    .absolute()
                    .left(px(28.))
                    .right(px(28.))
                    .top(px(270.))
                    .p(px(20.))
                    .rounded(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(div().text_size(px(17.)).line_height(px(23.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(control("srv-del-yes", Role::Button, yes.clone(), t).flex_1().min_h(px(46.)).rounded(px(13.)).border_1().border_color(bd).bg(fl).text_color(t.err).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).flex().items_center().justify_center().child(yes).on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx))))
                            .child(control("srv-del-no", Role::Button, no.clone(), t).track_focus(&self.dialog_focus).flex_1().min_h(px(46.)).rounded(px(13.)).bg(t.fg).text_color(t.bg).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).flex().items_center().justify_center().child(no).on_click(cx.listener(|this, _, window, cx| this.close_delete_ask(window, cx)))),
                    ),
            ))
            .into_any_element()
    }

    /// The Update button: refreshes the open subscription group (one update at a time).
    fn update_group(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.sheet_group().filter(|g| g.subscription).cloned() else { return };
        if self.updating.is_some() {
            return;
        }
        self.sheet_error = None;
        let ports = self.ports.clone();
        let fail = self.s.t_with("ui-fail-update", &[("name", &g.name)]);
        self.updating = Some(g.id.clone());
        self.run(move || ports.catalog.refresh(&g.id), fail, cx);
    }

    /// Runs a catalog change in the background, then reloads the catalog; a failure shows `fail` in the sheet.
    fn run(&mut self, f: impl FnOnce() -> anyhow::Result<()> + Send + 'static, fail: String, cx: &mut Context<Self>) {
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { f() }).await;
            this.update(cx, |this, cx| {
                let refreshed = this.updating.take().is_some();
                if let Err(e) = r {
                    this.sheet_error = Some(format!("{fail} {e:#}"));
                }
                this.reload_catalog(cx);
                // a refreshed subscription may ask for newer geo files: fetched now, not on a timer
                if refreshed {
                    this.run_due(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn servers_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let s = &self.store;
        let rtl = self.s.rtl();
        let active = s.active_group.clone();
        let group = self.sheet_group().cloned();
        let gname = group.as_ref().map_or_else(String::new, |g| g.name.clone());
        let count = active.as_ref().and_then(|a| s.servers.get(a)).map_or(0, Vec::len);
        let current = format!("{gname} · {}", self.s.num(&count.to_string()));
        let open = self.popup == Some(Popup::GroupPick);
        let pick = field(t)
            .id("group-pick")
            .role(Role::ComboBox)
            .aria_label(format!("{}: {current}", self.s.t("ui-groups")))
            .aria_expanded(open)
            .tab_index(1)
            .cursor_pointer()
            .focus_visible_style({
                let f = t.focus;
                move |s| s.ring_2().ring_color(f)
            })
            .flex_1()
            .min_w_0()
            .h(px(GROUP_H))
            .px(px(12.))
            .rounded(px(12.))
            .flex()
            .items_center()
            .gap(px(6.))
            .when(open, |d| d.border_color(t.fg))
            .child(div().flex_1().min_w_0().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(current))
            .child(icon(Icon::ChevronDown, 12., t.fg2))
            .on_click(cx.listener(|this, _, window, cx| {
                this.popup_top = TABS_TOP + GROUP_H + 4.;
                this.toggle_popup(Popup::GroupPick, window, cx);
            }));
        let sub = group.as_ref().is_some_and(|g| g.subscription);
        let busy = self.updating.is_some() && self.updating == active;
        let square = |id: &'static str, label: String| {
            field(t)
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .tab_index(1)
                .focus_visible_style({
                    let f = t.focus;
                    move |s| s.ring_2().ring_color(f)
                })
                .flex_none()
                .size(px(GROUP_H))
                .rounded(px(12.))
                .flex()
                .items_center()
                .justify_center()
        };
        let edit = square("group-edit", format!("{}: {gname}", self.s.t("ui-act-edit"))).cursor_pointer().child(icon(Icon::Pencil, 15., t.fg2)).on_click(cx.listener(|this, _, _, cx| {
            if let Some(g) = this.store.active_group.clone() {
                this.popup = None;
                this.open_group_editor(Some(&g), Sheet::Servers, cx);
            }
        }));
        // Update: subscriptions only (greyed otherwise), a spinner while it runs
        let update = square("group-update", self.s.t(if busy { "ui-busy" } else { "ui-act-update" }))
            .when(!sub, |d| d.aria_disabled(true).opacity(0.4))
            .when(busy, |d| d.aria_disabled(true))
            .when(sub && !busy, |d| d.cursor_pointer())
            .child(if busy { spinner("group-update-spin", 15., t.fg2, cx.reduce_motion()) } else { icon(Icon::Refresh, 15., t.fg2).into_any_element() })
            .on_click(cx.listener(|this, _, _, cx| this.update_group(cx)));
        // Share: the group, or the subscription link (the old ⋯ menu's Share entries)
        let share = square("group-share", self.s.t(if sub { "ui-act-share-sub" } else { "ui-act-share-group" })).cursor_pointer().child(icon(Icon::Share, 15., t.fg2)).on_click(cx.listener(|this, _, window, cx| {
            if let Some(g) = this.sheet_group().cloned() {
                let target = if g.subscription { super::share::ShareTarget::Subscription(g.id, g.name) } else { super::share::ShareTarget::Group(g.id, g.name) };
                this.open_share(target, false, window, cx);
            }
        }));
        let tab_row = div().flex().items_center().gap(px(6.)).child(pick).child(edit).child(update).child(share);
        let usub_block = group.as_ref().and_then(|g| self.usub_block(g, cx));
        let usage = group.as_ref().filter(|g| g.subscription).and_then(|g| {
            let u = g.usage.as_ref()?;
            let (exp, line) = (self.expiry(u), self.usage_line(u));
            (exp.is_some() || line.is_some()).then_some((exp, line, g.used))
        });
        let usage = usage.map(|(exp, line, used)| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(2.))
                .when_some(used, |d, f| {
                    // data used: green, amber past 70 %, red past 90 %
                    let tint = if f >= 0.9 { t.err } else if f >= 0.7 { t.warn } else { t.ok };
                    d.child(div().h(px(4.)).rounded(px(2.)).bg(t.raised).overflow_hidden().flex().child(div().h_full().w(relative(f)).bg(tint)))
                })
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .text_size(px(11.))
                        .children(exp.map(|(e, c)| div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(c).child(e)))
                        .children(line.map(|l| div().min_w_0().truncate().text_color(t.muted).child(l))),
                )
        });
        let select = |id: &'static str, label: String, value: String, m: Popup| {
            field(t)
                .id(id)
                .role(Role::ComboBox)
                .aria_label(format!("{label}: {value}"))
                .aria_expanded(self.popup == Some(m))
                .tab_index(1)
                .cursor_pointer()
                .focus_visible_style({
                    let f = t.focus;
                    move |s| s.ring_2().ring_color(f)
                })
                .flex_1()
                .min_w_0()
                .h(px(40.))
                .px(px(8.))
                .rounded(px(12.))
                .flex()
                .items_center()
                .gap(px(4.))
                .when(self.popup == Some(m), |d| d.border_color(t.fg))
                .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).child(value))
                .child(icon(Icon::ChevronDown, 12., t.fg2))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.popup_top = this.filter_top() + 44.;
                    this.toggle_popup(m, window, cx);
                }))
        };
        let tags = !self.group_tags().is_empty();
        let tag = if self.filter_tag.is_empty() { self.s.t("usub-all-tags") } else { self.filter_tag.clone() };
        let proto = if self.filter_proto.is_empty() { self.s.t("ui-all-protocols") } else { self.filter_proto.clone() };
        let cc = if self.filter_cc.is_empty() { self.s.t("ui-all-countries") } else { self.s.country(&self.filter_cc) };
        // the latency square asks for the method only the first time; afterwards a click tests the rows shown with
        // the method saved in Settings, and while any of them is under test it stops the run
        let lat_busy = self.visible_rows().iter().any(|r| self.lat_queued.contains(&r.id) || self.lat_testing.contains(&r.id));
        let lat_direct = self.lat_chosen || lat_busy;
        let square = |id: &'static str, label: String, ic: Icon, m: Popup, marked: bool| {
            let direct = m == Popup::Lat && lat_direct;
            let stop = m == Popup::Lat && lat_busy;
            field(t)
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .when(!direct, |d| d.aria_expanded(self.popup == Some(m)))
                .tab_index(1)
                .cursor_pointer()
                .focus_visible_style({
                    let f = t.focus;
                    move |s| s.ring_2().ring_color(f)
                })
                .flex_none()
                .size(px(40.))
                .rounded(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .when(marked || self.popup == Some(m), |d| d.border_color(t.fg))
                .child(icon(if stop { Icon::Close } else { ic }, 15., t.fg2))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if stop {
                        this.stop_latency();
                        cx.notify();
                    } else if direct {
                        let ids = this.visible_rows().into_iter().map(|s| s.id).collect();
                        this.test_latency(ids, cx);
                    }
                    if direct {
                        return;
                    }
                    this.popup_top = this.filter_top() + 44.;
                    this.toggle_popup(m, window, cx);
                }))
        };
        let filters = div()
            .flex()
            .gap(px(6.))
            .child(select("f-proto", self.s.t("ui-filter-protocol"), proto, Popup::Proto))
            .child(select("f-cc", self.s.t("ui-filter-country"), cc, Popup::Country))
            .when(tags, |d| d.child(select("f-tag", self.s.t("usub-filter-tag"), tag, Popup::Tag)))
            .child(square("f-lat", if lat_busy { self.s.t("ui-lat-stop") } else { format!("{}: {}", self.s.t("ui-test-latency"), self.s.t(&format!("ui-lat-{}", self.lat_method))) }, Icon::Bolt, Popup::Lat, false))
            .child(square("f-sort", format!("{}: {}", self.s.t("ui-sort-servers"), self.s.t(&format!("ui-sort-{}", self.sort))), Icon::Sort, Popup::Sort, self.sort != "provider"));

        let rows = self.visible_rows();
        let current = s.selected.as_ref().map(|x| x.id.clone());
        // a TCP connect or ICMP echo only says the server answers: such results carry a footnote
        let partial_note = rows.iter().any(|r| !self.lat_testing.contains(&r.id) && matches!(s.latency.get(&r.id), Some(Latency::Ms { method, .. }) if partial(*method).is_some()));
        let empty = rows.is_empty() && !self.group_servers().is_empty();
        let n_rows = rows.len();
        let list = rows.into_iter().enumerate().map(|(i, srv)| {
            let id = srv.id.clone();
            let edit_id = srv.id.clone();
            let is_cur = current.as_deref() == Some(srv.id.as_str());
            let is_live = is_cur && s.conn == Conn::Connected;
            // protocol · detail · members · city · entry→exit · tags (USUB display fields, when the provider sent them)
            let members = srv.members.map(|n| self.s.num(&self.s.t_with("usub-members", &[("n", &n.to_string())])));
            // a relay enters in one country and exits in another: both flags stand in for the one
            let entry = srv.entry_country.clone().filter(|e| *e != srv.country);
            let sub = [Some(srv.protocol.clone()), (!srv.detail.is_empty()).then(|| srv.detail.clone()), members, srv.city.clone(), (!srv.tags.is_empty()).then(|| srv.tags.join(", "))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            let status = (!srv.status.is_empty()).then(|| self.s.t(&format!("usub-status-{}", srv.status)));
            let mult = srv.multiplier.map(|m| format!("×{}", format!("{m:.2}").trim_end_matches('0').trim_end_matches('.')));
            let unusable = srv.unusable.is_some();
            // under test, queued, or the last result: ms (tagged TCP* / ICMP* when only the server's answer was
            // measured), or why there is none
            let word = |k: &str, c: gpui::Rgba| {
                let w = self.s.t(k);
                (div().font_family(theme::MONO).text_size(px(11.)).text_color(c).child(w.clone()), w)
            };
            let (lat, lat_name) = if self.lat_testing.contains(&srv.id) {
                word("ui-lat-testing", t.muted)
            } else if self.lat_queued.contains(&srv.id) {
                word("ui-lat-queued", t.muted)
            } else {
                match s.latency.get(&srv.id) {
                    Some(Latency::NotMeasurable) => word("ui-lat-na", t.muted),
                    Some(Latency::Failed { engine: true }) => word("ui-lat-engine-failed", t.err),
                    Some(Latency::Failed { engine: false }) => word("ui-lat-timeout", t.err),
                    Some(Latency::Ms { ms, method }) => {
                        let text = self.s.num(&format!("{ms} {}", self.s.t("ui-unit-ms")));
                        match partial(*method) {
                            Some(k) => {
                                let tag = self.s.t(k);
                                let name = self.s.t_with("ui-lat-partial-a11y", &[("ms", &self.s.num(&ms.to_string())), ("method", &tag)]);
                                let badge = div().flex_none().px(px(3.)).rounded(px(4.)).border_1().border_color(t.muted).text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(format!("{tag}*"));
                                (div().flex().items_center().gap(px(4.)).child(badge).child(bars(Some(*ms), text, t)), name)
                            }
                            None => (div().child(bars(Some(*ms), text.clone(), t)), text),
                        }
                    }
                    None => (div().child(bars(None, "—".into(), t)), "—".into()),
                }
            };
            let name = srv.name.clone();
            let warn = srv.unusable.as_ref().map(|r| self.s.t_with("usub-unusable", &[("reason", r)])).or_else(|| srv.warning.clone());
            let relay_name = entry.as_ref().map(|e| self.s.t_with("usub-entry-exit", &[("entry", &self.s.country(e)), ("exit", &self.s.country(&srv.country))]));
            let status_name = status.as_ref().map(|st| srv.status_message.as_ref().map_or_else(|| st.clone(), |m| format!("{st}: {m}")));
            let label = [Some(srv.name.clone()), status_name, mult.clone(), Some(sub.clone()), relay_name, warn.clone(), Some(lat_name), is_cur.then(|| self.s.t(if is_live { "ui-status-connected" } else { "ui-current" }))].into_iter().flatten().collect::<Vec<_>>().join(", ");
            let hover = t.flat;
            div()
                .flex()
                .items_center()
                .rounded(px(10.))
                // the selected server glows green instead of a tick
                .when(is_cur, |d| {
                    let ok = |a: f32| gpui::Rgba::new(t.ok.red, t.ok.green, t.ok.blue, a);
                    d.bg(ok(0.08)).border_1().border_color(ok(0.6)).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), ok(0.35)).blur_radius(px(14.))])
                })
                .child(
                    control(("srv", i), Role::Button, label, t)
                        .track_focus(&self.row_focus[i])
                        .flex_1()
                        .min_w_0()
                        .min_h(px(ROW_H))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .when(rtl, |d| d.pr(px(8.)).pl(px(4.)))
                        .when(!rtl, |d| d.pl(px(8.)).pr(px(4.)))
                        .rounded(px(10.))
                        .when(!is_cur, |d| d.hover_style(move |s| s.bg(hover)))
                        .child(match (&entry, flag(entry.as_deref().unwrap_or_default(), 15., 11., t.line), flag(&srv.country, 15., 11., t.line)) {
                            (Some(_), Some(a), Some(b)) => div().id(("srv-relay", i))
                                .flex_none()
                                .w(px(40.))
                                .flex()
                                .items_center()
                                .gap(px(1.))
                                .aria_hidden()
                                .child(a)
                                .child(icon(if self.s.rtl() { Icon::ChevronLeft } else { Icon::ChevronRight }, 9., t.muted))
                                .child(b)
                                .into_any_element(),
                            _ => country_mark(("srv-cc", i), &srv.country, 30., t, |c| c.w(px(30.)).py(px(3.))),
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(div().min_w_0().text_size(px(14.)).font_weight(FontWeight::MEDIUM).truncate().child(name.clone()))
                                        .children(status.filter(|_| !unusable).map(|st| status_pill(srv.status, st, t)))
                                        .children(mult.map(|m| div().flex_none().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.fg2).child(m)))
                                        // the live server: a green dot plus the word (colour is never the only signal)
                                        .when(is_live, |d| {
                                            d.child(div().flex_none().size(px(6.)).rounded_full().bg(gpui::rgb(theme::CONNECTED)))
                                                .child(div().flex_none().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.ok).child(self.s.t("ui-status-connected")))
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .text_size(px(11.))
                                        .text_color(t.muted)
                                        .child(div().min_w_0().truncate().child(sub))
                                        .children(srv.load.filter(|_| !unusable).map(|p| load_gauge(("srv-load", i), p, self.s.t_with("usub-load-a11y", &[("p", &self.s.num(&p.to_string()))]), t)))
                                        .children(warn.map(|w| div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(t.warn).child(format!("· {w}"))))
                                        // the provider's word on the status ("Back Sunday 04:00 UTC")
                                        .children(srv.status_message.clone().filter(|_| !srv.status.is_empty()).map(|m| div().flex_none().max_w(px(150.)).truncate().text_color(t.warn).child(format!("· {m}")))),

                                ),
                        )
                        .child(lat)
                        // an unusable row stays focusable (its label says why) but can't connect
                        .when(unusable, |d| d.aria_disabled(true).opacity(0.5).cursor_default())
                        .when(!unusable, |d| d.on_click(cx.listener(move |this, _, _, cx| this.connect(id.clone(), cx))))
                        // the row's menu (Test latency, Share, and Delete outside subscriptions): a right-click, or the Menu key / Shift+F10
                        .aria_expanded(self.popup == Some(Popup::Server(i)))
                        .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, _, window, cx| this.open_row_menu(i, window, cx)))
                        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                            let k = &ev.keystroke;
                            if k.key == "menu" || (k.key == "f10" && k.modifiers.shift) {
                                this.open_row_menu(i, window, cx);
                                cx.stop_propagation();
                            }
                        })),
                )
                .child(
                    ghost_button(("srv-edit", i), format!("{} {}", self.s.t("ui-act-edit"), name), t)
                        .w(px(34.))
                        .h(px(40.))
                        .rounded(px(8.))
                        .child(icon(Icon::Pencil, 15., t.muted))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_editor(&edit_id, false, cx))),
                )
        });
        // Up/Down/Home/End walk the server rows (no Auto row: groups mix ICMP and real delay)
        let walk: Vec<FocusHandle> = self.row_focus[..n_rows].to_vec();
        let section_pad = |d: Div| d.px(px(12.));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .pt(px(4.))
            .child(section_pad(tab_row))
            .children(usage.map(section_pad))
            .children(usub_block.map(|b| section_pad(div().child(b))))
            .child(section_pad(filters))
            .children(self.updating.as_ref().filter(|g| Some(*g) == active.as_ref()).map(|_| {
                let msg = self.s.t_with("ui-updating", &[("name", &gname)]);
                section_pad(div().child(div().id("sheet-busy").role(Role::Status).aria_label(msg.clone()).flex().items_center().gap(px(6.)).text_size(px(12.)).text_color(t.muted).child(icon(Icon::Refresh, 13., t.muted))
.child(msg)))
            }))
            .children(self.sheet_notice.clone().map(|e| section_pad(div().child(div().id("sheet-notice").role(Role::Status).aria_label(e.clone()).text_size(px(12.)).line_height(px(17.)).text_color(t.fg2).child(e)))))
            .children(self.sheet_error.clone().map(|e| section_pad(div().child(div().id("sheet-error").role(Role::Alert).aria_label(e.clone()).text_size(px(12.)).line_height(px(17.)).text_color(t.err).child(e)))))
            .child(
                div()
                    .id("server-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .on_key_down(cx.listener(move |_, ev: &KeyDownEvent, window, cx| {
                        let k = &ev.keystroke;
                        let Some(at) = walk.iter().position(|h| h.is_focused(window)) else { return };
                        if k.modifiers.modified() || walk.is_empty() {
                            return;
                        }
                        let next = match k.key.as_str() {
                            "down" => (at + 1) % walk.len(),
                            "up" => (at + walk.len() - 1) % walk.len(),
                            "home" => 0,
                            "end" => walk.len() - 1,
                            _ => return,
                        };
                        window.focus(&walk[next], cx);
                        cx.stop_propagation();
                    }))
                    .px(px(12.))
                    .pb(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(ROW_GAP))
                    .children(list)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .py(px(24.))
                                .px(px(8.))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(10.))
                                .text_size(px(13.))
                                .text_color(t.muted)
                                .child(self.s.t("ui-no-match"))
                                .child(
                                    ghost_button("clear-filters", self.s.t("ui-clear-filters"), t)
                                        .min_h(px(34.))
                                        .px(px(12.))
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(t.border)
                                        .text_color(t.fg)
                                        .child(self.s.t("ui-clear-filters"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.filter_proto.clear();
                                            this.filter_cc.clear();
                                            this.filter_tag.clear();
                                            cx.notify();
                                        })),
                                ),
                        )
                    }),
            )
            .when(partial_note, |d| d.child(section_pad(div().pb(px(10.)).text_size(px(11.)).text_color(t.muted).child(self.s.t("ui-lat-partial-note")))))
            .into_any_element()
    }

    /// The open popup of the server sheet, over the sheet. Up/Down/Home/End move, Enter/Space pick,
    /// Escape/Tab close; focus returns to the opener. A click outside closes it.
    /// The Share submenu opens from the row menu's Share item, its first item focused.
    pub(super) fn open_share_sub(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.share_sub_popup_items().len();
        while self.menu_focus.len() < n {
            self.menu_focus.push(cx.focus_handle());
        }
        self.popup = Some(Popup::ShareSub(i));
        window.focus(&self.menu_focus[0], cx);
        cx.notify();
    }

    /// Escape (or the arrow towards the start) in the submenu: back on the row menu's Share item.
    pub(super) fn share_sub_back(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = Some(Popup::Server(i));
        let at = self.sheet_items(Popup::Server(i)).iter().position(|it| it.0 == "share").unwrap_or(0);
        window.focus(&self.menu_focus[at], cx);
        cx.notify();
    }

    /// Left/Right in a menu: towards the inline end opens the Share submenu from its item, towards the start
    /// closes it.
    pub(super) fn menu_side(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.popup {
            Some(Popup::ShareSub(i)) if !forward => self.share_sub_back(i, window, cx),
            Some(Popup::Server(i)) if forward => {
                let items = self.sheet_items(Popup::Server(i));
                if let Some(at) = items.iter().position(|it| it.0 == "share")
                    && self.menu_focus[at].is_focused(window)
                {
                    self.open_share_sub(i, window, cx);
                }
            }
            _ => {}
        }
    }

    /// The submenu's top: 16 px above the parent's Share item (ShareSubmenu), kept inside the sheet.
    fn share_sub_top(&self, i: usize) -> f32 {
        let items = self.sheet_items(Popup::Server(i));
        let at = items.iter().position(|it| it.0 == "share").unwrap_or(0);
        let share_top = self.popup_top + 6. + at as f32 * 40.;
        let sub = self.share_sub_popup_items();
        let h = sub.len() as f32 * 38. + 12. + 2. * 9. + 2.;
        (share_top - 16.).min(SHEET_H - 8. - h).max(8.)
    }

    fn sheet_popup(&self, m: Popup, sub_open: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let rtl = self.s.rtl();
        let items = self.sheet_items(m);
        let ft = self.filter_top();
        // (top, inline-start, inline-end, width)
        let (top, start, end, w) = match m {
            // widths are content boxes: + 12 padding + 2 border
            // the selects share what the two squares leave (376 − 80 − gaps); a third (Tag) narrows them
            Popup::Proto => (ft + 44., Some(12.), None, 180.),
            Popup::Country => (ft + 44., Some(if self.group_tags().is_empty() { 157. } else { 108.7 }), None, 180.),
            Popup::Tag => (ft + 44., None, Some(12.), 180.),
            Popup::Lat => (ft + 44., None, Some(56.), 224.),
            Popup::Sort => (ft + 44., None, Some(12.), 214.),
            Popup::GroupPick => (TABS_TOP + GROUP_H + 4., Some(12.), None, 240.),
            _ => (self.popup_top, None, Some(16.), 224.),
        };
        let action = matches!(m, Popup::Server(_) | Popup::MoveTo(_));
        let title = match m {
            Popup::Lat => Some(self.s.t("ui-test-latency-with")),
            Popup::Sort => Some(self.s.t("ui-sort-by")),
            _ => None,
        };
        let name = match m {
            Popup::Server(_) | Popup::MoveTo(_) => self.menu_row().map_or_else(String::new, |s| s.name.clone()),
            _ => self.sheet_group().map_or_else(String::new, |g| g.name.clone()),
        };
        let menu_label = match m {
            Popup::Server(_) => self.s.t_with("ui-server-actions", &[("name", &name)]),
            Popup::MoveTo(_) => format!("{}: {name}", self.s.t("ui-act-move")),
            Popup::GroupPick => self.s.t("ui-groups"),
            Popup::Proto => self.s.t("ui-filter-protocol"),
            Popup::Country => self.s.t("ui-filter-country"),
            Popup::Tag => self.s.t("usub-filter-tag"),
            _ => title.clone().unwrap_or_default(),
        };
        let list = matches!(m, Popup::Proto | Popup::Country | Popup::Tag | Popup::GroupPick);
        let role = if list { Role::ListBox } else { Role::Menu };

        let pos = |d: gpui::Stateful<Div>| {
            let (l, r) = if rtl { (end, start) } else { (start, end) };
            let d = d.top(px(top)).w(px(w));
            let d = if let Some(l) = l { d.left(px(l)) } else { d };
            if let Some(r) = r { d.right(px(r)) } else { d }
        };
        let menu = pos(glass_strong(t)
            .id("sheet-popup")
            .key_context("Popup")
            .role(role)
            .aria_label(menu_label)
            .occlude()
            .absolute())
        .p(px(6.))
        .rounded(px(if action { 14. } else { 12. }))
        // long filter lists scroll inside the sheet
        .max_h(px(SHEET_H - top - 12.))
        .overflow_y_scroll()
        .shadow(vec![BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))])
        .flex()
        .flex_col()
        .children(title.map(|x| div().pt(px(6.)).px(px(8.)).pb(px(4.)).text_size(px(11.)).text_color(t.muted).child(x)))
        .children(items.into_iter().enumerate().map(|(i, (key, label, on))| {
            let reason = self.item_reason(m, &key);
            let sep = key == "+new";
            let hover = t.flat;
            let item_role = match m {
                _ if list => Role::ListBoxOption,
                Popup::Lat | Popup::Sort => Role::MenuItemRadio,
                _ => Role::MenuItem,
            };
            let fg = if reason.is_some() {
                t.muted
            } else if key == "delete" {
                t.err
            } else {
                t.fg
            };
            let ic = match key.as_str() {
                "test" => Some(Icon::Bolt),
                "share" => Some(Icon::Share),
                "move" => Some(Icon::Folder),
                "delete" => Some(Icon::Trash),
                "+new" => Some(Icon::Plus),
                _ => None,
            };
            let hint = match key.as_str() {
                "tcp" => Some(self.s.t("ui-lat-tcp-hint")),
                "icmp" => Some(self.s.t("ui-lat-icmp-hint")),
                "http" => Some(self.s.t("ui-lat-http-hint")),
                _ => None,
            };
            let picked = key.clone();
            let expanded = sub_open && key == "share";
            let el = control(("pop-opt", i), item_role, label.clone(), t)
                .when(!sub_open, |d| d.track_focus(&self.menu_focus[i]))
                .when(key == "share", |d| d.aria_expanded(sub_open))
                .when(expanded, |d| d.bg(t.raised))
                .when(list, |d| d.aria_selected(on))
                .when(matches!(m, Popup::Lat | Popup::Sort), |d| d.aria_toggled(if on { Toggled::True } else { Toggled::False }))
                .when_some(reason.clone(), |d, r| d.aria_disabled(true).aria_description(r).cursor_default())
                .when(reason.is_none(), |d| d.hover_style(move |s| s.bg(hover)))
                .flex()
                .items_center()
                .gap(px(10.))
                .text_color(fg)
                .when(on, |d| d.bg(t.flat_hover))
                .when(action, |d| d.min_h(px(40.)).px(px(10.)).rounded(px(9.)).text_size(px(14.)))
                .when(!action && hint.is_none(), |d| d.min_h(px(34.)).px(px(8.)).rounded(px(6.)).text_size(px(13.)))
                .when(hint.is_some(), |d| d.p(px(8.)).rounded(px(6.)))
                .children(ic.map(|ic| icon(ic, 16., fg)))
                // the Country filter: each country's flag by its name ("All countries" and codes without one have none)
                .children((m == Popup::Country).then(|| flag(&key, 20., 15., t.line)).flatten())
                .child(match hint {
                    Some(h) => div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(label.clone()))
                        .child(div().text_size(px(11.)).text_color(t.muted).child(h)),
                    None => div().flex_1().min_w_0().truncate().child(label.clone()),
                })
                .children(reason.map(|r| div().flex_none().text_size(px(11.)).text_color(t.muted).child(r)))
                .when(on, |d| d.child(icon(Icon::Check, 14., t.fg)))
                .when(key == "share" && matches!(m, Popup::Server(_)), |d| d.child(icon(if rtl { Icon::ChevronLeft } else { Icon::ChevronRight }, 14., t.muted)))
                .on_click(cx.listener(move |this, _, window, cx| this.pick_sheet(m, picked.clone(), window, cx)));
            div()
                .flex()
                .flex_col()
                .when(sep, |d| d.child(div().id(("sep", i)).aria_hidden().h(px(1.)).my(px(4.)).mx(px(6.)).bg(t.field_border)))
                .child(el)
        }));
        div()
            .absolute()
            .inset_0()
            .child(div().id("popup-away").absolute().inset_0().aria_hidden().on_click(cx.listener(|this, _, window, cx| this.close_popup(window, cx))))
            .child(motion::rise("sheet-popup-rise", menu))
            .into_any_element()
    }
}

/// 0 green, 1 amber (within 7 days), 2 red (within 3 days, or past).
fn expiry_tone(days: i64) -> usize {
    match days {
        ..=3 => 2,
        4..=7 => 1,
        _ => 0,
    }
}

#[test]
fn expiry_tones() {
    assert_eq!([-1, 3, 4, 7, 8].map(expiry_tone), [2, 2, 1, 1, 0]);
}

/// Latency as the number plus 3 bars (colour is never the only signal).
fn bars(ms: Option<u32>, text: String, t: &theme::Theme) -> Div {
    let (n, color) = match ms {
        None => (0, t.muted),
        Some(ms) if ms < 80 => (3, t.ok),
        Some(ms) if ms < 150 => (2, t.warn),
        Some(_) => (1, t.err),
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .font_family(theme::MONO)
        .text_size(px(11.))
        .text_color(t.fg2)
        .child(text)
        .child(div().flex().items_end().gap(px(2.)).h(px(11.)).children([4., 7., 11.].into_iter().enumerate().map(move |(i, h)| {
            div().w(px(3.)).h(px(h)).rounded(px(1.)).bg(if i < n { color } else { t.border })
        })))
}

/// The tag of a result that only shows the server answers (a TCP connect or an ICMP echo), not a request through it.
pub(super) fn partial(m: foxy_core::module::LatencyMethod) -> Option<&'static str> {
    use foxy_core::module::LatencyMethod::*;
    match m {
        TcpConnect => Some("ui-lat-tag-tcp"),
        Icmp => Some("ui-lat-tag-icmp"),
        RealDelay => None,
    }
}

/// A provider status after the server's name: ⭐ Recommended and ✨ New shine (a gradient, a light top edge, a soft
/// glow; white text at AA on every stop), 🛠️ Maintenance warns, ❌ Being retired steps back. The emoji is decoration:
/// the row's label carries the word.
fn status_pill(status: &str, label: String, t: &super::theme::Theme) -> Div {
    use gpui::{BoxShadow, linear_color_stop, linear_gradient, rgb, rgba};
    let pill = || div().flex_none().h(px(16.)).px(px(6.)).rounded_full().border_1().flex().items_center().gap(px(3.)).text_size(px(10.)).font_weight(FontWeight::SEMIBOLD);
    let shine = |from: u32, to: u32, glow: u32| {
        pill()
            .bg(linear_gradient(135., linear_color_stop(rgb(from), 0.), linear_color_stop(rgb(to), 1.)))
            .border_color(rgba(0xffffff73))
            .shadow(vec![BoxShadow::new(px(0.), px(0.), rgba(glow)).blur_radius(px(8.))])
            .text_color(rgb(0xffffff))
    };
    let (emoji, d) = match status {
        "recommended" => ("⭐", shine(0x047857, 0x0f766e, 0x22c55e73)),
        "new" => ("✨", shine(0x4f46e5, 0x2563eb, 0x6366f18c)),
        "maintenance" => ("🛠️", pill().bg(t.warn_soft).border_color(super::theme::with_alpha(t.warn, 0.55)).text_color(t.warn)),
        _ => ("❌", pill().border_color(t.border).text_color(t.muted)),
    };
    d.child(div().text_size(px(9.)).child(emoji)).child(label)
}

/// Server load as a small half-circle gauge, no number on screen (read out as "Server load 73 percent"): the arc
/// fills over the muted track, amber from 70 %, red from 90 %.
fn load_gauge(id: impl Into<gpui::ElementId>, percent: u8, label: String, t: &super::theme::Theme) -> gpui::Stateful<Div> {
    use gpui::{PathBuilder, point};
    let p = percent.min(100);
    let col = if p >= 90 { t.err } else if p >= 70 { t.warn } else { t.fg2 };
    let track = t.border;
    let paint = move |b: gpui::Bounds<gpui::Pixels>, window: &mut gpui::Window| {
        let (cx, cy, r) = (f32::from(b.origin.x) + 8., f32::from(b.origin.y) + 8.5, 5.5);
        // from the left end over the top: θ from π to π + share·π (screen y points down)
        let arc = |share: f32, color: gpui::Rgba, window: &mut gpui::Window| {
            let at = |a: f32| point(px(cx + r * a.cos()), px(cy + r * a.sin()));
            let caps = gpui::StrokeOptions::default().with_line_width(2.4).with_line_cap(lyon_tessellation::LineCap::Round);
            let mut pb = PathBuilder::stroke(px(2.4)).with_style(gpui::PathStyle::Stroke(caps));
            pb.move_to(at(std::f32::consts::PI));
            pb.arc_to(point(px(r), px(r)), px(0.), false, true, at(std::f32::consts::PI * (1. + share)));
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        };
        arc(1., track, window);
        if p > 0 {
            arc(f32::from(p) / 100., col, window);
        }
    };
    div()
        .id(id)
        .role(Role::Image)
        .aria_label(label)
        .flex_none()
        .w(px(16.))
        .h(px(10.))
        .child(gpui::canvas(|_, _, _| (), move |b, _, window, _| paint(b, window)).size_full())
}

//! The command palette: actions, every
//! server and every setting, filtered as you type. Up/Down move, Enter runs, Escape closes.

use gpui::{AnimationExt as _, AnyElement, Context, Entity, Focusable, FocusHandle, FontWeight, Role, ScrollHandle, SharedString, Task, Window, div, prelude::*, px, svg};
use gpui_ce_elements::editable_text::{EditableTextState, StringStorage, text_input};
use serde_json::Value;

use super::{
    editor::Page,
    panel::{Panel, Sheet},
    theme::{self, Theme},
    widgets::glass_strong,
};
use crate::application::{
    editor::{FieldKind, Section},
    model::{Conn, Latency},
};

pub struct PaletteState {
    pub query: Entity<EditableTextState>,
    pub sel: usize,
    /// The query the selection belongs to (a caret move keeps it).
    last: String,
    /// The last action's confirmation (bottom toast, 2.5 s).
    pub done: Option<String>,
    done_task: Option<Task<()>>,
    opener: Option<FocusHandle>,
    /// Up/Down/Enter reach the palette before its field's own bindings (they'd move the caret).
    _keys: gpui::Subscription,
    pub scroll: ScrollHandle,
}

#[derive(Clone, PartialEq)]
enum Act {
    Toggle,
    Add,
    Speed,
    Latency,
    Logs,
    Settings,
    Server(String),
    /// A switch in Settings: flips it at once.
    SetBool(&'static str),
    /// Any other setting: Settings opens on its page.
    SetOpen(&'static str, bool),
}

struct Item {
    group: usize,
    label: String,
    sub: String,
    icon: &'static str,
    right: Option<(String, gpui::Rgba)>,
    act: Act,
}

// icon paths
const POWER: &str = "M12 3v9M6.3 6.3a8 8 0 1 0 11.4 0";
const PLUS: &str = "M12 5v14M5 12h14";
const GAUGE: &str = "M12 14l4-4M4 18a9 9 0 1 1 16 0";
const LOG: &str = "M4 6h16M4 12h16M4 18h10";
const COG: &str = "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z";
const BARS: &str = "M5 20v-4M10 20v-8M15 20v-12M20 20V4";
const GLOBE: &str = "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18";
const SHIELD: &str = "M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z";
const KEY: &str = "M7 15h0M3 10h18v8H3zM7 14h1M11 14h1M15 14h1";
const SEARCH: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>"##;

/// Settings shown before anything is typed; typing searches every setting.
const FEATURED: &[&str] = &["/kill_switch", "/traffic_mode", "/theme", "/shortcuts"];
/// Settings fields that open a page of their own.
const PAGES: &[&str] = &["/shortcuts", "/rule_sets", "/notices"];

fn path_icon(p: &str, stroke: f32) -> String {
    format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round"><path d="{p}"/></svg>"##)
}

impl Panel {
    pub(super) fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        let query = cx.new(|cx| EditableTextState::new(StringStorage::default(), cx));
        cx.observe(&query, |this, q, cx| {
            let text = q.read(cx).as_str().to_string();
            if let Some(p) = this.palette.as_mut()
                && p.last != text
            {
                p.sel = 0;
                p.last = text;
            }
            cx.notify();
        })
        .detach();
        let opener = window.focused(cx);
        let this = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            let _ = this.update(cx, |p, cx| {
                if p.pal_key(&ev.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            });
        });
        window.focus(&query.focus_handle(cx), cx);
        self.palette = Some(PaletteState { query, sel: 0, last: String::new(), done: None, done_task: None, opener, _keys: keys, scroll: ScrollHandle::new() });
        self.popup = None;
        cx.notify();
    }

    pub(super) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.palette.take()
            && let Some(h) = p.opener
        {
            window.focus(&h, cx);
        }
        cx.notify();
    }

    fn pal_query(&self, cx: &Context<Self>) -> String {
        self.palette.as_ref().map(|p| p.query.read(cx).as_str().to_string()).unwrap_or_default()
    }

    /// Every item, filtered by the query (label, sub-line and group name, case-insensitive).
    fn pal_items(&self, q: &str) -> Vec<Item> {
        let t = &self.theme;
        let mut v = Vec::new();
        let sel = self.store.selected.as_ref();
        let live = matches!(self.store.conn, Conn::Connected | Conn::Connecting);
        let sel_name = sel.map_or_else(String::new, |s| s.name.clone());
        v.push(Item {
            group: 0,
            label: self.s.t(if live { "ui-disconnect" } else { "ui-connect" }),
            sub: sel.map_or_else(|| self.s.t("ui-pal-no-server"), |s| {
                let state = self.s.t(if live { "ui-pal-connected" } else { "ui-pal-disconnected" });
                format!("{} · {} · {state}", s.name, s.protocol)
            }),
            icon: POWER,
            right: None,
            act: Act::Toggle,
        });
        v.push(Item { group: 0, label: self.s.t("ui-pal-add"), sub: self.s.t("ui-pal-add-sub"), icon: PLUS, right: None, act: Act::Add });
        v.push(Item { group: 0, label: self.s.t("ui-pal-speed"), sub: self.s.t_with("ui-pal-speed-sub", &[("name", &sel_name)]), icon: GAUGE, right: None, act: Act::Speed });
        let method = match self.lat_method {
            "icmp" => "ui-lat-icmp",
            "http" => "ui-lat-http",
            _ => "ui-lat-tcp",
        };
        v.push(Item { group: 0, label: self.s.t("ui-pal-latency"), sub: self.s.t(method), icon: BARS, right: None, act: Act::Latency });
        v.push(Item { group: 0, label: self.s.t("ui-pal-logs"), sub: self.s.t("ui-pal-logs-sub"), icon: LOG, right: None, act: Act::Logs });
        v.push(Item { group: 0, label: self.s.t("ui-pal-settings"), sub: self.s.t("ui-pal-settings-sub"), icon: COG, right: None, act: Act::Settings });
        for g in &self.store.groups {
            for s in self.store.servers.get(&g.id).into_iter().flatten() {
                let current = sel.is_some_and(|c| c.id == s.id) && live;
                let right = match self.store.latency.get(&s.id) {
                    Some(Latency::Ms { ms, .. }) => {
                        Some((self.s.num(&format!("{ms} {}", self.s.t("ui-unit-ms"))), if current { t.ok } else { t.fg2 }))
                    }
                    _ => None,
                };
                let sub = if current { format!("{} · {} · {}", s.protocol, g.name, self.s.t("ui-pal-connected")) } else { format!("{} · {}", s.protocol, g.name) };
                v.push(Item { group: 1, label: s.name.clone(), sub, icon: GLOBE, right, act: Act::Server(s.id.clone()) });
            }
        }
        if let Ok((data, form)) = self.ports.catalog.settings() {
            fn walk(p: &Panel, sections: &[Section], place: Option<String>, data: &Value, q: &str, out: &mut Vec<Item>) {
                for s in sections {
                    let place = place.clone().unwrap_or_else(|| p.s.t(s.label));
                    for f in &s.fields {
                        if let FieldKind::Page(sub) = &f.kind {
                            walk(p, sub, Some(place.clone()), data, q, out);
                        }
                        if q.is_empty() && !FEATURED.contains(&f.key) {
                            continue;
                        }
                        let v = data.pointer(f.key).unwrap_or(&Value::Null);
                        let (value, right, act) = match (&f.kind, v) {
                            (FieldKind::Toggle, Value::Bool(b)) => {
                                let on = p.s.t(if *b { "ui-pal-on" } else { "ui-pal-off" });
                                (on.to_lowercase(), Some((on, p.theme.muted)), Act::SetBool(f.key))
                            }
                            (FieldKind::Choice(c), _) => (c.iter().find(|c| v.as_str() == Some(c.value)).map_or_else(String::new, |c| p.s.t(c.label)), None, Act::SetOpen(f.key, false)),
                            (_, Value::String(x)) if x.chars().count() <= 24 => (x.clone(), None, Act::SetOpen(f.key, PAGES.contains(&f.key))),
                            (_, Value::Number(n)) => (n.to_string(), None, Act::SetOpen(f.key, false)),
                            _ => (String::new(), None, Act::SetOpen(f.key, PAGES.contains(&f.key) || matches!(f.kind, FieldKind::Page(_)))),
                        };
                        let icon = match f.key {
                            "/kill_switch" => SHIELD,
                            "/shortcuts" => KEY,
                            "/traffic_mode" => GLOBE,
                            _ => COG,
                        };
                        let sub = if value.is_empty() { place.clone() } else { format!("{place} · {value}") };
                        out.push(Item { group: 2, label: p.s.t(f.label), sub, icon, right, act });
                    }
                }
            }
            walk(self, &form.sections, None, &data, q, &mut v);
        }
        let names = [self.s.t("ui-pal-actions"), self.s.t("ui-pal-servers"), self.s.t("ui-settings")];
        let q = q.trim().to_lowercase();
        v.retain(|it| q.is_empty() || format!("{} {} {}", it.label, it.sub, names[it.group]).to_lowercase().contains(&q));
        v
    }

    /// Up/Down/Enter/Escape in the palette's field.
    /// Up/Down/Enter/Escape while the palette is open; true when the key was the palette's.
    pub(super) fn pal_key(&mut self, k: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let q = self.pal_query(cx);
        let n = self.pal_items(&q).len();
        let Some(p) = self.palette.as_mut() else { return false };
        let m = &k.modifiers;
        if m.shift || m.alt || m.platform {
            return false;
        }
        match k.key.as_str() {
            "down" if !m.control => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            "up" if !m.control => p.sel = p.sel.saturating_sub(1),
            "pagedown" => p.sel = (p.sel + 5).min(n.saturating_sub(1)),
            "pageup" => p.sel = p.sel.saturating_sub(5),
            "home" if k.modifiers.control => p.sel = 0,
            "end" if k.modifiers.control => p.sel = n.saturating_sub(1),
            "enter" if !m.control => {
                let i = p.sel.min(n.saturating_sub(1));
                cx.stop_propagation();
                self.pal_run(i, window, cx);
                return true;
            }
            "escape" => {
                cx.stop_propagation();
                self.close_palette(window, cx);
                return true;
            }
            _ => return false,
        }
        let sel = p.sel;
        // keep the selection in view: headers sit between the items
        let at = sel + self.pal_headers_before(sel, &q);
        if let Some(p) = self.palette.as_ref() {
            p.scroll.scroll_to_item(at);
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    /// How many group headers come before item `i` in the list (each is a child of the list too).
    fn pal_headers_before(&self, i: usize, q: &str) -> usize {
        let items = self.pal_items(q);
        let mut groups: Vec<usize> = items.iter().take(i + 1).map(|it| it.group).collect();
        groups.dedup();
        groups.len()
    }

    fn pal_done(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_mut() else { return };
        p.done = Some(text);
        p.done_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(2500)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(p) = this.palette.as_mut() {
                    p.done = None;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn pal_run(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.pal_query(cx);
        let Some(it) = self.pal_items(&q).into_iter().nth(i) else { return };
        let sel = self.store.selected.clone();
        let live = matches!(self.store.conn, Conn::Connected | Conn::Connecting);
        match it.act {
            Act::Toggle if sel.is_none() => {
                self.close_palette(window, cx);
                self.run_shortcut("add", window, cx);
            }
            Act::Toggle => {
                let name = sel.as_ref().map_or_else(String::new, |s| s.name.clone());
                self.toggle(cx);
                self.pal_done(self.s.t_with(if live { "ui-pal-done-disconnected" } else { "ui-pal-done-connecting" }, &[("name", &name)]), cx);
            }
            Act::Add => {
                self.close_palette(window, cx);
                self.run_shortcut("add", window, cx);
            }
            Act::Settings => {
                self.close_palette(window, cx);
                self.run_shortcut("settings", window, cx);
            }
            Act::Speed => {
                self.run_shortcut("speed", window, cx);
                self.pal_done(self.s.t("ui-pal-done-speed"), cx);
            }
            Act::Logs => {
                self.close_palette(window, cx);
                self.run_shortcut("logs", window, cx);
            }
            Act::Latency => {
                let ids: Vec<String> = self.store.servers.values().flatten().map(|s| s.id.clone()).collect();
                let n = ids.len();
                self.test_latency(ids, cx);
                self.pal_done(self.s.num(&self.s.t_with("ui-pal-done-latency", &[("n", &n.to_string())])), cx);
            }
            Act::Server(id) => {
                if live && sel.as_ref().is_some_and(|s| s.id == id) {
                    self.pal_done(self.s.t_with("ui-pal-done-already", &[("name", &it.label)]), cx);
                } else {
                    self.connect(id, cx);
                    self.pal_done(self.s.t_with("ui-pal-done-connecting", &[("name", &it.label)]), cx);
                }
            }
            Act::SetBool(key) => {
                let Ok((mut data, _)) = self.ports.catalog.settings() else { return };
                let on = data.pointer(key) != Some(&Value::Bool(true));
                if let Some(v) = data.pointer_mut(key) {
                    *v = Value::Bool(on);
                }
                match self.ports.catalog.save_settings(&data) {
                    Ok(()) => {
                        self.set_apply(&data);
                        self.pal_done(self.s.t_with(if on { "ui-pal-done-on" } else { "ui-pal-done-off" }, &[("name", &it.label)]), cx);
                    }
                    Err(e) => self.pal_done(format!("{e:#}"), cx),
                }
            }
            Act::SetOpen(key, page) => {
                self.close_palette(window, cx);
                self.open_settings(cx);
                if let Some(e) = self.editor.as_mut() {
                    let mut stack = super::editor::path_to(&e.form.sections, key, false).unwrap_or_default();
                    if page {
                        stack.push(Page::Field(key));
                    }
                    e.stack = stack;
                    // the exact field takes focus once its page renders
                    if !page {
                        e.jump = Some(super::editor::Jump::new(key, cx));
                    }
                }
                self.sheet = Some(Sheet::Editor);
                window.focus(&self.sheet_focus, cx);
                cx.on_next_frame(window, |this, window, cx| this.ed_focus_jump(window, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn palette_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.as_ref()?;
        let t = &self.theme;
        let rtl = self.s.rtl();
        let q = p.query.read(cx).as_str().to_string();
        let items = self.pal_items(&q);
        let sel = p.sel.min(items.len().saturating_sub(1));
        let names = [self.s.t("ui-pal-actions"), self.s.t("ui-pal-servers"), self.s.t("ui-settings")];
        let title = self.s.t("ui-kb-palette");
        let ph = self.s.t("ui-pal-ph");
        let mut list = div().id("cp-list").role(Role::ListBox).aria_label(self.s.t("ui-pal-results")).flex_1().min_h_0().overflow_y_scroll().track_scroll(&p.scroll).px(px(8.)).pb(px(8.)).flex().flex_col();
        let mut last = usize::MAX;
        for (i, it) in items.iter().enumerate() {
            if it.group != last {
                last = it.group;
                list = list.child(div().id(SharedString::from(format!("cp-h{}", it.group))).aria_hidden().pt(px(10.)).px(px(10.)).pb(px(4.)).text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(names[it.group].clone()));
            }
            let on = i == sel;
            let kbd = |text: &'static str| div().flex_none().font_family(theme::MONO).text_size(px(11.)).px(px(6.)).py(px(2.)).border_1().border_color(t.field_border).rounded(px(5.)).text_color(t.muted).child(text);
            list = list.child(
                div()
                    .id(("cp", i))
                    .role(Role::ListBoxOption)
                    .aria_label(match &it.right {
                        Some((r, _)) => format!("{}, {}, {r}", it.label, it.sub),
                        None => format!("{}, {}", it.label, it.sub),
                    })
                    .aria_description(names[it.group].clone())
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(items.len())
                    .aria_selected(on)
                    .when(on, |d| d.aria_active_descendant())
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(48.))
                    .px(px(10.))
                    .rounded(px(11.))
                    .when(on, |d| d.bg(t.raised))
                    .child(
                        div().flex_none().size(px(30.)).rounded(px(9.)).bg(t.field).border_1().border_color(t.field_border).flex().items_center().justify_center().child(svg().data(path_icon(it.icon, 1.8).as_bytes()).size(px(15.)).text_color(t.fg)),
                    )
                    .child(div().flex_1().min_w_0().py(px(6.)).flex().flex_col().gap(px(1.)).child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(it.label.clone())).child(div().text_size(px(11.)).text_color(t.muted).child(it.sub.clone())))
                    .children(it.right.clone().map(|(r, c)| div().flex_none().font_family(theme::MONO).text_size(px(11.)).text_color(c).child(r)))
                    .when(on, |d| d.child(kbd("↵")))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = this.palette.as_mut()
                            && p.sel != i
                        {
                            p.sel = i;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.pal_run(i, window, cx))),
            );
        }
        if items.is_empty() {
            list = list.child(div().id("cp-empty").role(Role::Status).my(px(24.)).mx(px(10.)).text_center().text_size(px(13.)).text_color(t.muted).child(self.s.t_with("ui-pal-nothing", &[("q", &q)])));
        }
        let footer_key = |k: String, what: String| div().flex().gap(px(4.)).child(div().font_family(theme::MONO).child(k)).child(what);
        let palette_combo = self.shortcuts["palette"].as_str().unwrap_or("Ctrl+K").to_string();
        let dialog = glass_strong(t)
            .id("palette")
            .role(Role::Dialog)
            .aria_label(title)
            .aria_modal(true)
            .occlude()
            .absolute()
            .top(px(64.))
            .left(px(16.))
            .right(px(16.))
            .max_h(px(600.))
            .rounded(px(20.))
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .pt(px(10.))
                    .px(px(10.))
                    .pb(px(8.))
                    .child(
                        div()
                            .w_full()
                            .h(px(46.))
                            .rounded(px(13.))
                            .bg(t.field)
                            .border_1()
                            .border_color(t.field_border)
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(11.))
                            .child(svg().data(SEARCH.as_bytes()).size(px(18.)).flex_none().text_color(t.muted))
                            .child(
                                text_input("cp-input")
                                    .state(p.query.downgrade())
                                    .aria_label(ph.clone())
                                    .tab_index(1)
                                    .placeholder(ph)
                                    .placeholder_color(t.muted)
                                    .caret_color(Theme::hsla(t.fg))
                                    .flex_1()
                                    .when(rtl, |d| d.text_right())
                                    .text_size(px(15.))
                                    .whitespace_nowrap()
                                    .overflow_hidden(),
                            )
                            .child(div().flex_none().font_family(theme::MONO).text_size(px(11.)).px(px(6.)).py(px(2.)).border_1().border_color(t.field_border).rounded(px(5.)).text_color(t.muted).child("Esc")),
                    ),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .gap(px(14.))
                    .pt(px(10.))
                    .px(px(16.))
                    .pb(px(12.))
                    .border_t_1()
                    .border_color(t.field_border)
                    .text_size(px(11.))
                    .text_color(t.muted)
                    .child(footer_key("↑↓".into(), self.s.t("ui-pal-move")))
                    .child(footer_key("↵".into(), self.s.t("ui-pal-run")))
                    .child(footer_key("Esc".into(), self.s.t("ui-pal-close")))
                    .child(div().flex_1())
                    .child(footer_key(palette_combo, self.s.t("ui-pal-anywhere"))),
            );
        let scrim = div().bg(t.scrim);
        let scrim = if t.reduced_transparency { scrim } else { scrim.backdrop_blur(px(6.)) };
        Some(
            div()
                .absolute()
                .inset_0()
                .child(scrim.id("cp-scrim").absolute().inset_0().aria_hidden().on_click(cx.listener(|this, _, window, cx| this.close_palette(window, cx))))
                // 0.2 s ease (fade in from 10 px up); none under reduced motion
                .child(if cx.reduce_motion() {
                    dialog.into_any_element()
                } else {
                    dialog
                        .with_animation("cp-drop", gpui::Animation::new(std::time::Duration::from_millis(200)).with_easing(gpui::ease_in_out), |d, k| d.opacity(k).top(px(64. - 10. * (1. - k))))
                        .into_any_element()
                })
                // a persistent status node, so the confirmation is announced
                .child(div().id("cp-live").role(Role::Status).aria_label(p.done.clone().unwrap_or_default()).size_0().overflow_hidden())
                .children(p.done.clone().map(|d| {
                    glass_strong(t)
                        .id("cp-done")
                        .aria_hidden()
                        .absolute()
                        .left(px(16.))
                        .right(px(16.))
                        .bottom(px(20.))
                        .py(px(12.))
                        .px(px(16.))
                        .rounded(px(14.))
                        .text_size(px(13.))
                        .child(d)
                }))
                .into_any_element(),
        )
    }
}

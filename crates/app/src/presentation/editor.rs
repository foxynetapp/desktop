//! The server editor: a full-height sheet that replaces
//! its opener. Every form comes from core (`Catalog::form`, `overrides_form`): sections are inline or drill rows
//! (`Section.layout`), fields render by `FieldKind`; validation, saving, Generate and Test are core's.

use std::collections::{HashMap, HashSet};

use gpui::{AnyElement, BoxShadow, ClipboardItem, Context, Div, Entity, Focusable, FontWeight, KeyDownEvent, MouseButton, Role, SharedString, Stateful, Toggled, Window, canvas, div, prelude::*, px, rgba};
use gpui_ce_elements::editable_text::{EditableTextState, StringStorage, text_area, text_input};
use serde_json::{Value, json};

use super::{
    panel::{Panel, Sheet},
    theme::{self, Theme},
    widgets::{Icon, control, flag, ghost_button, glass_strong, icon},
};
use crate::application::editor::{DraftTest, EditorDoc, Field, FieldKind, FormSchema, Generate, Layout, Section, get, holds, set, text_of};

/// The ⋯ menu's items: Duplicate, Share, Delete.
const ED_MENU_N: usize = 3;

const SHEET_H: f32 = 768.;

#[path = "group_editor.rs"]
mod group;
pub use group::GroupEd;
#[path = "settings.rs"]
mod settings;
pub use settings::SettingsEd;
pub(super) use settings::mask_ips;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum EdMode {
    Edit,
    New,
    Copy,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Overlay {
    Menu,
    Discard,
    Delete,
    /// A drill row's context menu (Open, Reset): the section id.
    Ctx(&'static str),
    /// The group editor's server ⋯ menu, and its "Move to group" list (row index).
    Member(usize),
    MoveTo(usize),
}

/// A page under the root: a module section (`ov = false`) or override section, or a `Page` field.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Section { ov: bool, id: &'static str },
    Field(&'static str),
    /// About › Third-party notices: one licence (an index into the generated notices).
    Notice(usize),
    /// The group editor's server list.
    Members,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Test {
    Idle,
    Running,
    Done(DraftTest),
}

/// The palette's jump into Settings: the field, its control's handle, where it was painted, tries left.
pub struct Jump {
    pub key: &'static str,
    pub handle: gpui::FocusHandle,
    at: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    tries: u8,
}

impl Jump {
    pub fn new(key: &'static str, cx: &mut gpui::App) -> Self {
        Jump { key, handle: cx.focus_handle().tab_stop(true).tab_index(1), at: Default::default(), tries: 8 }
    }
}

pub struct Editor {
    pub mode: EdMode,
    pub doc: EditorDoc,
    /// (name, group, data, overrides) when opened: what "dirty" compares to.
    saved: (String, String, Value, Value),
    pub(super) form: FormSchema,
    ov_form: FormSchema,
    template: Value,
    inherited: Value,
    pub stack: Vec<Page>,
    /// The scroll offset of each page under the top one (restored on Back).
    scrolls: Vec<gpui::Point<gpui::Pixels>>,
    inputs: HashMap<String, Entity<EditableTextState>>,
    /// The field the palette jumped to: its control takes this handle and focus on the next render.
    pub(super) jump: Option<Jump>,
    issues: Vec<(String, String)>,
    touched: HashSet<String>,
    tried: bool,
    shown: HashSet<&'static str>,
    pub overlay: Option<Overlay>,
    pub test: Test,
    why: bool,
    keys_made: bool,
    /// The control whose floating list is open (`Popup::Editor`), and how many options it has.
    open_list: Option<String>,
    pub(super) list_n: usize,
    /// Where each list control was painted: its popup opens under it (or above, without room).
    anchors: std::rc::Rc<std::cell::RefCell<HashMap<String, gpui::Bounds<gpui::Pixels>>>>,
    pub back_to: Option<Sheet>,
    pub(super) error: Option<String>,
    group_name: String,
    /// Set when this is the group editor (the server parts stay empty).
    pub group: Option<GroupEd>,
    /// Set when this is the Settings screen (`doc.data` is `GlobalSettings`; every change saves at once).
    pub settings: Option<SettingsEd>,
}

fn flat(t: &Theme) -> (gpui::Rgba, gpui::Rgba) {
    if t.dark_mode() { (rgba(0x7f8ca01a), rgba(0x7f8ca033)) } else { (rgba(0x1d27360d), rgba(0x1d27361f)) }
}

/// Input keys: `n` the name, `d<ptr>` module data, `o<ptr>` overrides.
fn dkey(ov: bool, ptr: &str) -> String {
    format!("{}{ptr}", if ov { 'o' } else { 'd' })
}

/// The pages from the root to the field `key` (sub-keys of lists count), when it's in `sections`.
pub(super) fn path_to(sections: &[Section], key: &str, ov: bool) -> Option<Vec<Page>> {
    for s in sections {
        for f in &s.fields {
            let here = || if s.layout == Layout::Page { vec![Page::Section { ov, id: s.id }] } else { vec![] };
            if key == f.key || key.starts_with(&format!("{}/", f.key)) {
                if let FieldKind::Page(sub) = &f.kind
                    && let Some(mut p) = path_to(sub, key, ov)
                {
                    let mut v = here();
                    v.push(Page::Field(f.key));
                    v.append(&mut p);
                    return Some(v);
                }
                return Some(here());
            }
            if let FieldKind::Page(sub) = &f.kind
                && let Some(mut p) = path_to(sub, key, ov)
            {
                let mut v = here();
                v.push(Page::Field(f.key));
                v.append(&mut p);
                return Some(v);
            }
        }
    }
    None
}

fn find_section<'a>(sections: &'a [Section], id: &str) -> Option<&'a Section> {
    sections.iter().find(|s| s.id == id)
}

fn find_field<'a>(sections: &'a [Section], key: &str) -> Option<&'a Field> {
    for f in sections.iter().flat_map(|s| &s.fields) {
        if f.key == key {
            return Some(f);
        }
        if let FieldKind::Page(sub) = &f.kind
            && let Some(x) = find_field(sub, key)
        {
            return Some(x);
        }
    }
    None
}

impl Editor {
    fn dirty(&self, name: &str) -> bool {
        // settings save on every change
        self.settings.is_none() && ((name, self.doc.group_id.as_str(), &self.doc.data, &self.doc.overrides) != (self.saved.0.as_str(), self.saved.1.as_str(), &self.saved.2, &self.saved.3) || self.group.as_ref().is_some_and(GroupEd::dirty))
    }
    fn doc_of(&self, ov: bool) -> &Value {
        if ov { &self.doc.overrides } else { &self.doc.data }
    }
    fn issue(&self, key: &str) -> Option<&str> {
        let shown = self.tried || self.touched.contains(key);
        self.issues.iter().find(|(k, _)| k == key || k.starts_with(&format!("{key}/"))).filter(|_| shown).map(|(_, m)| m.as_str())
    }
    /// Sections of the page on top (the root shows the module's inline sections).
    fn page_sections(&self) -> (bool, Vec<&Section>) {
        match self.stack.last() {
            None => (false, self.form.sections.iter().filter(|s| s.layout == Layout::Inline).collect()),
            Some(Page::Section { ov, id }) => (*ov, find_section(if *ov { &self.ov_form.sections } else { &self.form.sections }, id).into_iter().collect()),
            Some(Page::Field(key)) => match find_field(&self.form.sections, key).map(|f| &f.kind) {
                Some(FieldKind::Page(sub)) => (false, sub.iter().collect()),
                _ => (false, vec![]),
            },
            Some(Page::Members | Page::Notice(_)) => (false, vec![]),
        }
    }
    fn page_title(&self, p: &Page, s: &crate::application::strings::Strings) -> String {
        match p {
            Page::Section { ov, id } => find_section(if *ov { &self.ov_form.sections } else { &self.form.sections }, id).map_or_else(String::new, |x| s.t(x.label)),
            Page::Field("/rule_sets") if self.settings.is_some() => {
                let i = self.settings.as_ref().map_or(0, |x| x.rule_set);
                text_of(self.doc.data.pointer(&format!("/rule_sets/{i}/name")))
            }
            Page::Field("/notices") => s.t("ui-set-notices"),
            Page::Field(key) => find_field(&self.form.sections, key).map_or_else(String::new, |f| s.t(f.label)),
            Page::Members => s.t("ui-grp-servers"),
            Page::Notice(i) => settings::notice_title(*i),
        }
    }
}

impl Panel {
    // ---- opening and closing ----

    /// Opens a saved server. Subscription servers open as an unsaved copy.
    pub(super) fn open_editor(&mut self, server_id: &str, copy: bool, cx: &mut Context<Self>) {
        let doc = match self.ports.catalog.editor_doc(server_id) {
            Ok(d) => d,
            Err(e) => {
                self.sheet_error = Some(format!("{e:#}"));
                cx.notify();
                return;
            }
        };
        let copy = copy || doc.read_only;
        self.start_editor(doc, if copy { EdMode::Copy } else { EdMode::Edit }, cx);
    }

    /// "Continue with X" from the Add sheet: a new server from the protocol's template.
    pub(super) fn open_new_server(&mut self, protocol: &str, label: &str, cx: &mut Context<Self>) {
        let data = match self.ports.catalog.template(protocol) {
            Ok(d) => d,
            Err(e) => {
                self.store.preview = crate::application::model::ImportPreview::Failed(format!("{e:#}"));
                cx.notify();
                return;
            }
        };
        let doc = EditorDoc { protocol: protocol.into(), protocol_label: label.into(), group_id: self.add_group.clone().unwrap_or_default(), data, overrides: json!({}), ..Default::default() };
        self.start_editor(doc, EdMode::New, cx);
    }

    fn start_editor(&mut self, mut doc: EditorDoc, mode: EdMode, cx: &mut Context<Self>) {
        let c = self.ports.catalog.clone();
        let (Ok(form), Ok(ov_form), Ok(template)) = (c.form(&doc.protocol), c.overrides_form(), c.template(&doc.protocol)) else {
            self.sheet_error = Some(self.s.t("ui-ed-no-form"));
            cx.notify();
            return;
        };
        if mode == EdMode::Copy {
            doc.server_id = None;
            if doc.read_only {
                doc.group_id = String::new();
            }
            doc.read_only = false;
            doc.name = self.s.t_with("ui-ed-copy-name", &[("name", &doc.name)]);
        }
        let saved = if mode == EdMode::Copy { (String::new(), String::new(), Value::Null, Value::Null) } else { (doc.name.clone(), doc.group_id.clone(), doc.data.clone(), doc.overrides.clone()) };
        let issues = c.validate(&doc.protocol, &doc.data).unwrap_or_default();
        let inherited = c.inherited(&doc.group_id, &doc.overrides).unwrap_or(Value::Null);
        let group_name = self.store.groups.iter().find(|g| g.id == doc.group_id).map_or_else(|| self.s.t("ui-my-servers"), |g| g.name.clone());
        let back_to = self.sheet;
        self.inputs_reset();
        self.editor = Some(Editor {
            mode,
            doc,
            saved,
            form,
            ov_form,
            template,
            inherited,
            stack: vec![],
            scrolls: vec![],
            inputs: HashMap::new(),
            jump: None,
            issues,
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
            back_to,
            error: None,
            group_name,
            group: None,
            settings: None,
        });
        self.popup = None;
        self.sheet = Some(Sheet::Editor);
        cx.notify();
    }

    fn inputs_reset(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.inputs.clear();
        }
    }

    fn ed_name(&self, cx: &gpui::App) -> String {
        // the name input exists only while the root page is shown; elsewhere the doc's name stands
        self.editor.as_ref().map_or_else(String::new, |e| e.inputs.get("n").map_or_else(|| e.doc.name.clone(), |s| s.read(cx).as_str().to_string()))
    }

    /// Back arrow / Escape at the root, and X: leave, through the discard dialog when there are unsaved changes.
    pub(super) fn ed_leave(&mut self, to_opener: bool, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.ed_name(cx);
        let Some(e) = self.editor.as_mut() else { return };
        if e.dirty(&name) && e.overlay != Some(Overlay::Discard) {
            e.overlay = Some(Overlay::Discard);
            // focus goes into the dialog ("Keep editing" tracks the sheet focus while it's open)
            window.focus(&self.sheet_focus, cx);
            cx.notify();
            return;
        }
        let back = if to_opener { e.back_to } else { None };
        self.editor = None;
        self.sheet = back.filter(|s| *s != Sheet::Editor);
        cx.notify();
    }

    /// The ⋯ menu: focus goes to its first item, as in the other menus.
    fn ed_open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while self.menu_focus.len() < ED_MENU_N {
            self.menu_focus.push(cx.focus_handle());
        }
        if let Some(e) = self.editor.as_mut() {
            e.overlay = Some(Overlay::Menu);
        }
        window.focus(&self.menu_focus[0], cx);
        cx.notify();
    }

    /// Closes the ⋯ menu, focus back on its button.
    fn ed_close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_mut() {
            e.overlay = None;
        }
        window.focus(&self.sheet_focus, cx);
        cx.notify();
    }

    /// Escape: an overlay, then an open list, then a page, then the editor.
    pub(super) fn ed_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        if let Some(st) = e.settings.as_mut()
            && (st.danger.is_some() || st.recording.is_some() || st.conflict.is_some())
        {
            st.danger = None;
            st.recording = None;
            st.conflict = None;
            cx.notify();
            return;
        }
        if let Some(Overlay::Member(i) | Overlay::MoveTo(i)) = e.overlay {
            self.grp_close_menu(i, window, cx);
            return;
        }
        if self.popup == Some(super::panel::Popup::Editor) {
            self.ed_close_list(window, cx);
            return;
        }
        if e.overlay == Some(Overlay::Menu) {
            self.ed_close_menu(window, cx);
            return;
        }
        if e.overlay.take().is_some() {
        } else if !e.stack.is_empty() {
            // like Back: the page under it gets its scroll back
            self.ed_go(None, window, cx);
        } else if matches!(e.test, Test::Done(DraftTest::Failed { .. })) {
            e.test = Test::Idle;
        } else {
            self.ed_leave(true, window, cx);
            return;
        }
        cx.notify();
    }

    /// Opens a page. Each page keeps its own scroll: a new page starts at the top, Back returns where the list was.
    pub(super) fn ed_push(&mut self, p: Page) {
        if let Some(e) = self.editor.as_mut() {
            e.scrolls.push(self.ed_scroll.offset());
            self.ed_scroll.set_offset(gpui::point(px(0.), px(0.)));
            e.stack.push(p);
        }
    }

    /// Back one page, to where its list was scrolled.
    pub(super) fn ed_pop(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.stack.pop();
            self.ed_scroll.set_offset(e.scrolls.pop().unwrap_or_default());
        }
    }

    pub(super) fn ed_go(&mut self, page: Option<Page>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = page {
            self.ed_push(p);
        }
        if page.is_none() {
            self.ed_pop();
        }
        if let Some(e) = self.editor.as_mut() {
            e.inputs.remove("nq");
            e.overlay = None;
            e.open_list = None;
        }
        window.focus(&self.sheet_focus, cx);
        cx.notify();
    }

    fn ed_crumb(&mut self, depth: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_mut() {
            e.stack.truncate(depth);
        }
        window.focus(&self.sheet_focus, cx);
        cx.notify();
    }

    // ---- values ----

    /// Writes a value at `ptr` (module data or overrides) and revalidates through core.
    fn ed_set(&mut self, ov: bool, ptr: &str, value: Value, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        if ov {
            set(&mut e.doc.overrides, ptr, value);
            e.inherited = inherit(&self.ports, e);
        } else if e.settings.is_some() {
            let prev = e.doc.data.clone();
            set(&mut e.doc.data, ptr, value);
            e.touched.insert(ptr.to_string());
            e.error = None;
            self.set_changed(ptr, prev, cx);
            cx.notify();
            return;
        } else {
            set(&mut e.doc.data, ptr, value);
            e.issues = self.ports.catalog.validate(&e.doc.protocol, &e.doc.data).unwrap_or_default();
        }
        e.touched.insert(ptr.to_string());
        e.error = None;
        if matches!(e.test, Test::Done(_)) {
            e.test = Test::Idle;
        }
        cx.notify();
    }

    /// A text input changed: parse by the field's kind.
    fn ed_input(&mut self, key: String, integer: bool, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_ref() else { return };
        let Some(state) = e.inputs.get(&key) else { return };
        let text = state.read(cx).as_str().to_string();
        if key == "q" || key == "nq" {
            cx.notify();
            return;
        }
        if key == "n" || e.group.is_some() {
            if e.group.is_some() {
                self.grp_input(&key, text, cx);
            } else {
                cx.notify();
            }
            return;
        }
        if false {
            self.grp_input(&key, text, cx);
            return;
        }
        let (ov, ptr) = (key.starts_with('o'), key[1..].to_string());
        if let Some(rest) = ptr.strip_suffix("/~v") {
            // a rule's value: the single matcher keeps its kind
            let kind = get(e.doc_of(ov), &format!("{rest}/matchers/0")).and_then(|m| m.as_object()).and_then(|o| o.keys().next().cloned()).unwrap_or_else(|| "Domain".into());
            if text_of(get(e.doc_of(ov), &format!("{rest}/matchers/0/{kind}"))) != text {
                self.ed_set(ov, &format!("{rest}/matchers"), json!([{ kind: text }]), cx);
            }
            return;
        }
        let new = if integer {
            if text.trim().is_empty() { Value::Null } else { text.trim().parse::<i64>().map_or(Value::String(text.clone()), Value::from) }
        } else {
            Value::String(text.clone())
        };
        let old = e.doc_of(ov).pointer(&ptr).cloned().unwrap_or(Value::Null);
        let same = old == new || (old.is_null() && text.is_empty());
        if !same {
            self.ed_set(ov, &ptr, new, cx);
        }
    }

    /// Text inputs for the fields on screen, created on first sight with the current value.
    pub(super) fn ed_prepare(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_ref() else { return };
        let mut want: Vec<(String, String, bool)> = Vec::new();
        // the group editor's row ⋯ buttons and menus need focus handles on every page
        let rows = e.group.as_ref().map_or(0, |g| g.members.len());
        while self.row_focus.len() < rows {
            self.row_focus.push(cx.focus_handle().tab_stop(true).tab_index(1));
        }
        while e.group.is_some() && self.menu_focus.len() < 12 {
            self.menu_focus.push(cx.focus_handle());
        }
        if e.settings.is_some() {
            match e.stack.last() {
                None => want.push(("q".into(), String::new(), false)),
                Some(Page::Notice(i)) if settings::notice_is_list(*i) => want.push(("nq".into(), String::new(), false)),
                Some(Page::Field("/rule_sets")) => {
                    let i = e.settings.as_ref().map_or(0, |s| s.rule_set);
                    for f in ["name", "url"] {
                        let k = format!("/rule_sets/{i}/{f}");
                        want.push((dkey(false, &k), text_of(e.doc.data.pointer(&k)), false));
                    }
                }
                _ => {}
            }
        } else if e.stack.is_empty() {
            want.push(("n".into(), e.doc.name.clone(), false));
            if let Some(g) = &e.group {
                want.push(("d/switch_ms".into(), g.doc.switch_ms.to_string(), true));
                if let Some(s) = &g.doc.sub {
                    want.push(("d/url".into(), s.url.clone(), false));
                }
            }
        }
        let (ov, sections) = e.page_sections();
        let doc = e.doc_of(ov);
        let source = if ov { e.inherited.clone() } else { Value::Null };
        for s in &sections {
            let base = ov_value(ov, s.id, doc, &source);
            let base = base.as_ref();
            for f in &s.fields {
                match &f.kind {
                    FieldKind::Text { .. } | FieldKind::Secret => want.push((dkey(ov, f.key), text_of(get(base, f.key)), false)),
                    FieldKind::Integer { .. } => want.push((dkey(ov, f.key), text_of(get(base, f.key)), true)),
                    FieldKind::TextList => {
                        for i in 0..get(base, f.key).and_then(Value::as_array).map_or(0, Vec::len) {
                            let k = format!("{}/{i}", f.key);
                            want.push((dkey(ov, &k), text_of(get(base, &k)), false));
                        }
                    }
                    FieldKind::List(item) => {
                        for i in 0..get(base, f.key).and_then(Value::as_array).map_or(0, Vec::len) {
                            for it in item.iter().filter(|x| matches!(x.kind, FieldKind::Text { .. } | FieldKind::Integer { .. } | FieldKind::Secret)) {
                                let k = format!("{}/{i}{}", f.key, it.key);
                                want.push((dkey(ov, &k), text_of(get(base, &k)), matches!(it.kind, FieldKind::Integer { .. })));
                            }
                        }
                    }
                    FieldKind::Rules { .. } => {
                        for (i, r) in get(base, f.key).and_then(Value::as_array).into_iter().flatten().enumerate() {
                            let v = r.pointer("/matchers/0").and_then(Value::as_object).and_then(|o| o.values().next()).map(|v| text_of(Some(v))).unwrap_or_default();
                            want.push((dkey(ov, &format!("{}/{i}/~v", f.key)), v, false));
                        }
                    }
                    _ => {}
                }
            }
        }
        let missing: Vec<_> = want.into_iter().filter(|(k, _, _)| !e.inputs.contains_key(k)).collect();
        for (key, text, integer) in missing {
            let state = cx.new(|cx| {
                let mut s = EditableTextState::new(StringStorage::default(), cx);
                s.emplace(&text, cx);
                s
            });
            let k = key.clone();
            cx.observe(&state, move |this, _, cx| this.ed_input(k.clone(), integer, cx)).detach();
            if let Some(e) = self.editor.as_mut() {
                e.inputs.insert(key, state);
            }
        }
    }

    /// Drops the inputs under `prefix` (after a list changed shape) so they're recreated from the data.
    fn ed_forget(&mut self, prefix: &str) {
        if let Some(e) = self.editor.as_mut() {
            e.inputs.retain(|k, _| !k.starts_with(prefix));
        }
    }

    fn ed_generate(&mut self, key: &'static str, what: Generate, cx: &mut Context<Self>) {
        let Ok(v) = self.ports.catalog.generate(what) else { return };
        if let Some(e) = self.editor.as_mut() {
            e.keys_made |= what == Generate::KeyPair;
            e.shown.remove(key);
            if let Some(s) = e.inputs.get(&dkey(false, key)).cloned() {
                s.update(cx, |s, cx| s.emplace(&v, cx));
            }
        }
        self.ed_set(false, key, Value::String(v), cx);
    }

    /// "Reset <section>": the template's values for that section's fields.
    fn ed_reset(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        e.overlay = None;
        if let Some(s) = find_section(&e.form.sections, id).cloned() {
            for f in s.fields {
                let v = e.template.pointer(f.key).cloned().unwrap_or(Value::Null);
                set(&mut e.doc.data, f.key, v);
            }
        } else if find_section(&e.ov_form.sections, id).is_some() {
            set(&mut e.doc.overrides, &format!("/{id}"), Value::Null);
        }
        if e.group.is_none() {
            e.issues = self.ports.catalog.validate(&e.doc.protocol, &e.doc.data).unwrap_or_default();
        }
        e.inherited = inherit(&self.ports, e);
        e.inputs.clear();
        cx.notify();
    }

    /// The palette's jump handle when `key` (a field key, with or without its leading `/`) is the target.
    fn jump_handle(&self, key: Option<&str>) -> Option<gpui::FocusHandle> {
        let j = self.editor.as_ref()?.jump.as_ref()?;
        let key = key?;
        (j.key.trim_start_matches('/') == key.trim_start_matches('/')).then(|| j.handle.clone())
    }

    /// Focuses the field the palette jumped to: its text input, else its control's handle.
    pub(super) fn ed_focus_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        let Some(j) = e.jump.as_mut() else { return };
        let key = j.key;
        // its page renders first: try again on the next frames until the field has been painted
        let Some(b) = j.at.get() else {
            j.tries = j.tries.saturating_sub(1);
            if j.tries > 0 {
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(40)).await;
                    this.update_in(cx, |this, window, cx| this.ed_focus_jump(window, cx)).ok();
                })
                .detach();
                cx.notify();
            }
            return;
        };
        let h = j.handle.clone();
        // scrolled to 24 px under the top of the page
        let vp = self.ed_scroll.bounds();
        let off = self.ed_scroll.offset();
        let y = (off.y - (b.origin.y - vp.origin.y - gpui::px(24.))).min(gpui::px(0.));
        self.ed_scroll.set_offset(gpui::point(off.x, y));
        let input = e.inputs.iter().find(|(k, _)| k[1..] == *key || k.as_str() == key).map(|(_, s)| s.clone());
        match input {
            Some(s) => {
                e.jump = None;
                window.focus(&s.focus_handle(cx), cx);
            }
            None => window.focus(&h, cx),
        }
        cx.notify();
    }

    fn ed_jump_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        e.tried = true;
        let Some((key, _)) = e.issues.first().cloned() else { return };
        e.stack = path_to(&e.form.sections, &key, false).unwrap_or_default();
        e.open_list = None;
        cx.notify();
        self.ed_prepare(cx);
        let Some(e) = self.editor.as_ref() else { return };
        let input = e.inputs.iter().find(|(k, _)| k[1..] == key || key.starts_with(&k[1..])).map(|(_, s)| s.clone());
        match input {
            Some(s) => window.focus(&s.focus_handle(cx), cx),
            None => window.focus(&self.sheet_focus, cx),
        }
    }

    fn ed_save(&mut self, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.group.is_some()) {
            self.grp_save(cx);
            return;
        }
        let name = self.ed_name(cx);
        let Some(e) = self.editor.as_mut() else { return };
        e.tried = true;
        if !e.issues.is_empty() {
            cx.notify();
            return;
        }
        e.doc.name = if name.trim().is_empty() { self.s.t("ui-ed-unnamed") } else { name.trim().to_string() };
        let doc = e.doc.clone();
        let copy = e.mode == EdMode::Copy;
        let catalog = self.ports.catalog.clone();
        self.busy = true;
        cx.spawn(async move |this, cx| {
            // a copy becomes the selection (core's last target, which the reload picks up)
            let r = cx.background_spawn(async move { if copy { catalog.save_copy(&doc) } else { catalog.save(&doc) } }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match r {
                    Ok(_) => {
                        let back = this.editor.take().and_then(|e| e.back_to);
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

    fn ed_test(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        if e.test == Test::Running || !e.issues.is_empty() {
            return;
        }
        e.test = Test::Running;
        e.why = false;
        let (protocol, data, group) = (e.doc.protocol.clone(), e.doc.data.clone(), e.doc.group_id.clone());
        let catalog = self.ports.catalog.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { catalog.test_draft(&protocol, &data, &group) }).await;
            this.update(cx, |this, cx| {
                let name = this.ed_name(cx);
                // a refused dialerProxy chain points at the Transport page, where Sockopt is
                let r = r.unwrap_or_else(|err| match this.dialer_text(&err, &name) {
                    Some(message) => DraftTest::Failed { message, section: Some("transport".into()) },
                    None => DraftTest::Failed { message: format!("{err:#}"), section: None },
                });
                if let Some(e) = this.editor.as_mut() {
                    e.test = Test::Done(r);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ed_delete(&mut self, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.group.is_some()) {
            self.grp_delete(cx);
            return;
        }
        let Some(id) = self.editor.as_ref().and_then(|e| e.doc.server_id.clone()) else { return };
        self.delete_server(id, cx, |this, r, cx| {
            match r {
                Ok(()) => {
                    let back = this.editor.take().and_then(|e| e.back_to);
                    this.sheet = back.filter(|s| *s != Sheet::Editor);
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

    // ---- rendering ----

    pub(super) fn editor_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(e) = self.editor.as_ref() else { return div().into_any_element() };
        let t = &self.theme;
        let (_, bd) = flat(t);
        let rtl = self.s.rtl();
        let root = e.stack.is_empty();
        let title = match (e.stack.last(), e.mode) {
            (Some(p), _) => e.page_title(p, &self.s),
            (None, _) if e.settings.is_some() => self.s.t("ui-settings"),
            (None, m) if e.group.is_some() => self.grp_title(m),
            (None, EdMode::Edit) => self.s.t("ui-ed-edit"),
            (None, EdMode::New) => self.s.t("ui-ed-new"),
            (None, EdMode::Copy) => self.s.t_with("ui-ed-copy-of", &[("name", &e.saved_source_name())]),
        };
        let parent = if e.stack.len() > 1 {
            e.page_title(&e.stack[e.stack.len() - 2], &self.s)
        } else if e.settings.is_some() {
            self.s.t("ui-settings")
        } else if e.group.is_some() {
            self.grp_title(e.mode)
        } else {
            self.s.t(if e.mode == EdMode::New { "ui-ed-protocols" } else { "ui-ed-edit" })
        };
        let back = !root || (e.mode == EdMode::New && e.group.is_none());
        let menu = root && e.mode == EdMode::Edit && e.group.is_none() && e.settings.is_none();
        let dialog = matches!(e.overlay, Some(Overlay::Discard | Overlay::Delete));
        let chevron = if rtl { Icon::ChevronRight } else { Icon::ChevronLeft };
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .pt(px(6.))
            .px(px(10.))
            .pb(px(2.))
            .when(back, |d| {
                d.child(
                    ghost_button("ed-back", self.s.t_with("ui-ed-back-to", &[("page", &parent)]), t)
                        .when(!dialog, |d| d.track_focus(&self.sheet_focus))
                        .size(px(40.))
                        .rounded(px(10.))
                        .child(icon(chevron, 20., t.fg))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if root {
                                // New server: back to the protocol grid
                                this.ed_leave(true, window, cx);
                            } else {
                                this.ed_go(None, window, cx);
                            }
                        })),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(!back && !rtl, |d| d.pl(px(8.)))
                    .when(!back && rtl, |d| d.pr(px(8.)))
                    .when(back && !rtl, |d| d.pl(px(4.)))
                    .when(back && rtl, |d| d.pr(px(4.)))
                    .child(div().id("ed-title").role(Role::Heading).aria_label(title.clone()).text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).truncate().child(title.clone()))
                    .when(root && e.settings.is_none(), |d| {
                        d.child(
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
                                .child(e.doc.protocol_label.clone()),
                        )
                    }),
            )
            .when(menu, |d| {
                d.child(
                    ghost_button("ed-more", self.s.t("ui-ed-more"), t)
                        .when(!back && !dialog, |d| d.track_focus(&self.sheet_focus))
                        .aria_expanded(e.overlay == Some(Overlay::Menu))
                        .size(px(40.))
                        .rounded(px(10.))
                        .child(icon(Icon::Dots, 18., t.fg))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let open = this.editor.as_ref().is_some_and(|e| e.overlay == Some(Overlay::Menu));
                            if open {
                                this.ed_close_menu(window, cx);
                            } else {
                                this.ed_open_menu(window, cx);
                            }
                        })),
                )
            })
            .child(
                ghost_button("ed-close", self.s.t("ui-close"), t)
                    .when(!back && !dialog && !menu, |d| d.track_focus(&self.sheet_focus))
                    .size(px(40.))
                    .rounded(px(10.))
                    .child(icon(Icon::Close, 18., t.fg))
                    .on_click(cx.listener(|this, _, window, cx| this.ed_leave(false, window, cx))),
            );
        let crumbs = if root {
            None
        } else {
            let first = if e.settings.is_some() {
                self.s.t("ui-settings")
            } else if e.group.is_some() {
                self.ed_name(cx)
            } else {
                e.doc.protocol_label.clone()
            };
            let mut items: Vec<(usize, String)> = vec![(0, first)];
            items.extend(e.stack.iter().enumerate().map(|(i, p)| (i + 1, e.page_title(p, &self.s))));
            let last = items.len() - 1;
            let mut row = div()
                .id("ed-crumbs")
                .role(Role::Navigation)
                .aria_label(self.s.t("ui-ed-breadcrumb"))
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(2.))
                .pb(px(4.))
                .when(!rtl, |d| d.pl(px(54.)).pr(px(16.)))
                .when(rtl, |d| d.pr(px(54.)).pl(px(16.)))
                .text_size(px(12.));
            for (depth, label) in items {
                    let sep = depth > 0;
                    let el = if depth == last {
                        div().text_color(t.muted).child(label).into_any_element()
                    } else {
                        control(("ed-crumb", depth), Role::Link, label.clone(), t)
                            .min_h(px(24.))
                            .px(px(2.))
                            .flex()
                            .items_center()
                            .text_color(t.fg2)
                            .underline()
                            .child(label)
                            .on_click(cx.listener(move |this, _, window, cx| this.ed_crumb(depth, window, cx)))
                            .into_any_element()
                    };
                    row = row.child(div().flex().items_center().gap(px(2.)).when(sep, |d| d.child(div().id(SharedString::from(format!("sep-{depth}"))).aria_hidden().px(px(2.)).text_color(t.muted).child("›"))).child(el));
            }
            Some(row)
        };
        let body = div().id("ed-body").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.ed_scroll).pt(px(8.)).px(px(16.)).pb(px(20.)).child(self.ed_page(cx));
        let sheet = glass_strong(t)
            .id("ed-sheet")
            .role(Role::Dialog)
            .aria_label(title)
            .aria_modal(true)
            // a licence text page has nothing to tab to in its body: arrows, PageUp/PageDown, Home/End scroll it
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let text_page = this.editor.as_ref().and_then(|e| e.stack.last()).is_some_and(|p| matches!(p, Page::Notice(i) if !settings::notice_is_list(*i)));
                let m = &ev.keystroke.modifiers;
                if !text_page || m.control || m.alt || m.shift {
                    return;
                }
                let y = -f32::from(this.ed_scroll.offset().y);
                let max = f32::from(this.ed_scroll.max_offset().y);
                let to = match ev.keystroke.key.as_str() {
                    "down" => y + 40.,
                    "up" => y - 40.,
                    "pagedown" => y + 400.,
                    "pageup" => y - 400.,
                    "home" => 0.,
                    "end" => max,
                    _ => return,
                };
                this.ed_scroll.set_offset(gpui::point(px(0.), px(-to.clamp(0., max))));
                cx.stop_propagation();
                cx.notify();
            }))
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
            .child(body)
            .when(e.settings.is_none(), |d| d.child(self.ed_footer(cx)))
            .child({
                let top = self.ed_sheet_top.clone();
                canvas(move |b, _, _| top.set(f32::from(b.origin.y)), |_, _, _, _| {}).absolute().size_full()
            })
            .children(self.ed_overlay(cx));
        let scrim = div().bg(t.scrim);
        let scrim = if t.reduced_transparency { scrim } else { scrim.backdrop_blur(px(6.)) };
        div()
            .absolute()
            .inset_0()
            .child(scrim.id("scrim").absolute().inset_0().top(px(-24.)).aria_hidden())
            .child(sheet)
            .into_any_element()
    }

    fn ed_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let mut col = div().flex().flex_col().gap(px(12.));
        if e.group.is_some() && matches!(e.stack.last(), None | Some(Page::Members)) {
            return if e.stack.is_empty() { self.grp_root(cx) } else { self.grp_members(cx) };
        }
        if e.settings.is_some() {
            match e.stack.last() {
                None => return self.set_root(cx),
                Some(Page::Field("/shortcuts")) => return self.set_keyboard(cx),
                Some(Page::Field("/rule_sets")) => return self.set_rule_set_page(cx),
                Some(Page::Field("/notices")) => return self.set_notices(cx),
                Some(Page::Notice(i)) => return self.set_notice(*i, cx),
                _ => {}
            }
        }
        if e.stack.is_empty() {
            // only a subscription server's copy: Duplicate of your own server has nothing to sync with
            if e.mode == EdMode::Copy
                && let Some(sub) = e.doc.source.as_deref()
            {
                col = col.child(note(Icon::Duplicate, self.s.t_with("ui-ed-copy-banner", &[("sub", sub)]), t));
            }
            col = col.child(heading(self.s.t("ui-ed-server"), t)).child(self.ed_text_field("n", self.s.t("ui-ed-name"), None, false, false, Some(self.s.t("ui-ed-name-ph")), cx)).child(self.ed_group(cx));
        }
        let (ov, sections) = e.page_sections();
        let page = e.stack.last().copied();
        if let Some(Page::Section { ov: true, id }) = page {
            col = col.child(self.ed_override_switch(id, cx));
        }
        let many = sections.len() > 1;
        for s in &sections {
            // a root section "connection" joins the Connection block, above the drill rows
            if e.stack.is_empty() && s.id == "connection" && e.settings.is_none() {
                continue;
            }
            // the module's own "Server" section continues the Name / Group block
            if (e.stack.is_empty() && s.label != "section-server") || (e.settings.is_some() && many) {
                col = col.child(heading(self.s.t(s.label), t));
            }
            let base = ov_value(ov, s.id, e.doc_of(ov), &e.inherited);
            let base = base.as_ref();
            let locked = ov && e.doc.overrides.get(s.id).is_none_or(Value::is_null);
            // Settings' engine numbers sit two to a row (each is half the row already)
            let mut pending: Option<AnyElement> = None;
            for f in s.fields.iter().filter(|f| holds(base, &f.visible_when)) {
                if let Some(h) = f.heading {
                    col = col.children(pending.take()).child(heading(self.s.t(h), t));
                }
                let el = match f.key {
                    "/rule_sets" if e.settings.is_some() => self.set_rule_sets(base, cx),
                    _ if e.settings.is_some() => {
                        let el = self.set_field(f, base, cx);
                        self.jump_wrap(f.key, el)
                    }
                    _ => self.ed_field(f, ov, base, locked, cx),
                };
                // a number with a hint keeps Settings' full row (its hint would wrap in half); the server editor pairs
                // numbers as half-width fields, a hint wrapping in its half
                match (matches!(f.kind, FieldKind::Integer { .. }) && (e.settings.is_none() || f.hint.is_none()), pending.take()) {
                    (true, None) => pending = Some(el),
                    (true, Some(p)) => col = col.child(div().flex().items_start().gap(px(10.)).child(p).child(el)),
                    (false, p) => col = col.children(p).child(el),
                }
            }
            col = col.children(pending);
        }
        if e.stack.is_empty() {
            let drills: Vec<&Section> = e.form.sections.iter().filter(|s| s.layout == Layout::Page && holds(&e.doc.data, &s.visible_when)).collect();
            let conn = e.form.sections.iter().any(|s| s.id == "connection" && s.layout == Layout::Inline && e.settings.is_none());
            if !drills.is_empty() || conn {
                col = col.child(heading(self.s.t("ui-ed-connection"), t));
                for s in e.form.sections.iter().filter(|s| s.id == "connection" && s.layout == Layout::Inline && e.settings.is_none()) {
                    for f in s.fields.iter().filter(|f| holds(&e.doc.data, &f.visible_when)) {
                        col = col.child(self.ed_field(f, false, &e.doc.data, false, cx));
                    }
                }
                for s in drills {
                    let badge = e.issues.iter().filter(|(k, _)| s.fields.iter().any(|f| k == f.key || k.starts_with(&format!("{}/", f.key)))).count();
                    col = col.child(self.ed_drill(s.id, false, s.label, self.ed_summary(s, false), badge, cx));
                }
            }
            col = col.child(heading(self.s.t("ui-ed-overrides"), t));
            for s in &e.ov_form.sections {
                col = col.child(self.ed_drill(s.id, true, s.label, self.ed_summary(s, true), 0, cx));
            }
        }
        let reference = match page {
            Some(Page::Section { ov, id }) => find_section(if ov { &e.ov_form.sections } else { &e.form.sections }, id).and_then(|s| s.reference.clone()),
            Some(Page::Field(_)) => sections.iter().find_map(|s| s.reference.clone()),
            _ => None,
        };
        if let Some(r) = reference {
            let url = r.url;
            col = col.child(
                div().mt(px(6.)).mx(px(2.)).flex().flex_wrap().items_center().gap(px(4.)).text_size(px(12.)).text_color(t.muted).child(self.s.t("ui-ed-reference")).child(
                    control("ed-docs", Role::Link, format!("{} ↗", r.label), t).text_color(t.fg2).underline().child(format!("{} ↗", r.label)).on_click(cx.listener(move |_, _, _, cx| cx.open_url(url))),
                ),
            );
        }
        col.into_any_element()
    }

    /// Group combobox (user groups; subscription groups can't hold copies).
    fn ed_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let my = self.s.t("ui-my-servers");
        let mut options: Vec<(String, String)> = vec![(String::new(), my.clone())];
        options.extend(self.store.groups.iter().filter(|g| !g.subscription && !g.builtin).map(|g| (g.id.clone(), g.name.clone())));
        let current = options.iter().find(|o| o.0 == e.doc.group_id).map_or_else(|| e.group_name.clone(), |o| o.1.clone());
        let hint = (e.mode == EdMode::Copy).then(|| self.s.t("ui-ed-copy-group"));
        let label = self.s.t("ui-ed-group");
        self.ed_combo("g".into(), label, current, options.into_iter().map(|(v, l)| (v.clone(), l, v == e.doc.group_id)).collect(), hint, false, cx, |this, v, cx| {
            if let Some(e) = this.editor.as_mut() {
                e.group_name = this.store.groups.iter().find(|g| g.id == v).map_or_else(|| this.s.t("ui-my-servers"), |g| g.name.clone());
                e.doc.group_id = v;
                e.inherited = this.ports.catalog.inherited(&e.doc.group_id, &e.doc.overrides).unwrap_or(Value::Null);
            }
            cx.notify();
        })
    }

    fn ed_field(&self, f: &Field, ov: bool, base: &Value, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let el = self.ed_field_inner(f, ov, base, locked, cx);
        self.jump_wrap(f.key, el)
    }

    /// The palette's target records where it was painted, so the jump can scroll to it.
    pub(super) fn jump_wrap(&self, key: &str, el: AnyElement) -> AnyElement {
        match self.editor.as_ref().and_then(|e| e.jump.as_ref()).filter(|j| j.key == key) {
            Some(j) => {
                let at = j.at.clone();
                div().relative().child(el).child(gpui::canvas(move |b, _, _| at.set(Some(b)), |_, _, _, _| {}).absolute().inset_0()).into_any_element()
            }
            None => el,
        }
    }

    fn ed_field_inner(&self, f: &Field, ov: bool, base: &Value, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let label = self.s.t(f.label);
        let hint = f.hint.map(|h| self.s.t(h));
        let key = f.key;
        match &f.kind {
            FieldKind::Text { max_len, .. } => {
                let long = max_len.is_some_and(|m| m > 4096);
                if long {
                    self.ed_area(dkey(ov, key), label, hint, locked, cx)
                } else {
                    self.ed_text_field(&dkey(ov, key), label, hint, true, locked, f.placeholder.map(|p| self.s.t(p)), cx)
                }
            }
            // numbers take half the row
            FieldKind::Integer { .. } => div().w(px(179.)).child(self.ed_text_field(&dkey(ov, key), label, hint, true, locked, f.placeholder.map(|p| self.s.t(p)), cx)).into_any_element(),
            FieldKind::Secret => {
                let mut col = div().flex().flex_col().gap(px(5.)).child(self.ed_secret(key, label.clone(), locked, cx));
                if let Some(g) = f.generate.filter(|_| !locked) {
                    let text = self.s.t(if g == Generate::Uuid { "ui-ed-generate-uuid" } else { "ui-ed-generate-keys" });
                    col = col.child(
                        control(SharedString::from(format!("gen-{key}")), Role::Button, text.clone(), t)
                            .self_start()
                            .min_h(px(30.))
                            .px(px(4.))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.fg2)
                            .underline()
                            .child(text)
                            .on_click(cx.listener(move |this, _, _, cx| this.ed_generate(key, g, cx))),
                    );
                }
                // the key-pair note says the same as the hint
                col = col.children(self.ed_error(&dkey(ov, key), &label)).children(hint.filter(|_| !e.keys_made).map(|h| hint_el(h, t)));
                if f.generate == Some(Generate::KeyPair)
                    && let Some(public) = get(&e.doc.data, key).and_then(Value::as_str).and_then(foxy_core::keygen::public_key)
                {
                    if e.keys_made {
                        col = col.child(note(Icon::Key, self.s.t("ui-ed-keys-made"), t));
                    }
                    col = col.child(self.ed_readonly_copy(key, self.s.t("ui-ed-public-key"), public, cx));
                }
                col.into_any_element()
            }
            FieldKind::Toggle => {
                let on = get(base, key).and_then(Value::as_bool).unwrap_or(false);
                self.ed_switch(SharedString::from(format!("sw-{key}")), label, hint, on, locked, cx, move |this, cx| this.ed_set(ov, key, Value::Bool(!on), cx))
            }
            FieldKind::Choice(options) => {
                // an absent value is the module's default, its first option (OpenVPN's unstored `dev tun`)
                let cur = Some(text_of(get(base, key))).filter(|c| !c.is_empty() || options.iter().any(|o| o.value.is_empty())).unwrap_or_else(|| options.first().map_or_else(String::new, |o| o.value.to_string()));
                let opts: Vec<(String, String, bool)> = options.iter().map(|c| (c.value.to_string(), self.s.t(c.label), c.value == cur)).collect();
                let short = opts.len() <= 3 && opts.iter().all(|o| o.1.chars().count() <= 12);
                if short {
                    self.ed_segmented(key, ov, label, hint, opts, locked, cx)
                } else {
                    let current = opts.iter().find(|o| o.2).map_or_else(|| cur.clone(), |o| o.1.clone());
                    self.ed_combo(dkey(ov, key), label, current, opts, hint, locked, cx, move |this, v, cx| this.ed_set(ov, key, Value::String(v), cx))
                }
            }
            FieldKind::TextList => self.ed_text_list(key, ov, label, hint, base, locked, cx),
            FieldKind::List(item) => self.ed_records(key, item, label, hint, base, cx),
            FieldKind::Rules { matchers, actions } => self.ed_rules(key, ov, matchers, actions, hint, base, locked, cx),
            FieldKind::Flags(options) => self.ed_flags(key, label, options, base, cx),
            FieldKind::Server { .. } => {
                let (current, opts) = self.server_options(f, base);
                // "p": a picker (server names aren't mono, and it can be cleared like an optional select)
                self.ed_combo(format!("p{key}"), label, current, opts, hint, locked, cx, move |this, v, cx| this.ed_set(ov, key, v.parse::<i64>().map_or(Value::Null, Value::from), cx))
            }
            FieldKind::Page(sub) => {
                let s = Section::new(key, f.label, sub.iter().flat_map(|s| s.fields.clone()).collect());
                // a page with a dialer reads "dialerProxy: Amsterdam · Trojan · AsIs" or "Defaults · AsIs"
                let summary = match s.fields.iter().find(|f| matches!(f.kind, FieldKind::Server { .. })) {
                    Some(sf) => {
                        let who = if get(base, sf.key).is_some_and(|v| !v.is_null()) { format!("{}: {}", self.s.t(sf.label), self.server_options(sf, base).0) } else { self.s.t("ui-ed-defaults") };
                        let choice = s.fields.iter().find_map(|f| match &f.kind {
                            FieldKind::Choice(c) => Some(c.iter().find(|c| c.value == text_of(get(base, f.key))).map_or_else(|| text_of(get(base, f.key)), |c| self.s.t(c.label))),
                            _ => None,
                        });
                        choice.map_or(who.clone(), |c| format!("{who} · {c}"))
                    }
                    None => self.ed_summary(&s, false),
                };
                self.ed_drill_field(key, label, summary, cx)
            }
        }
    }

    /// A server field's shown value and its options: None, then the user's servers of the allowed protocols in group
    /// order (never the one being edited). A deleted server shows as missing until the user picks again.
    fn server_options(&self, f: &Field, base: &Value) -> (String, Vec<(String, String, bool)>) {
        let e = self.editor.as_ref().expect("editor");
        let FieldKind::Server { protocols } = &f.kind else { return (String::new(), Vec::new()) };
        // ServerView carries the protocol's display name
        let names: Vec<String> = protocols.iter().map(|p| self.s.t(&format!("protocol-{p}"))).collect();
        let cur = get(base, f.key).and_then(Value::as_i64).map(|i| i.to_string());
        let none = self.s.t("ui-ed-none");
        let mut opts = vec![(String::new(), none.clone(), cur.is_none())];
        for g in &self.store.groups {
            for s in self.store.servers.get(&g.id).into_iter().flatten() {
                if names.iter().any(|n| n.eq_ignore_ascii_case(&s.protocol)) && e.doc.server_id.as_ref() != Some(&s.id) {
                    opts.push((s.id.clone(), format!("{} · {}", s.name, s.protocol), cur.as_ref() == Some(&s.id)));
                }
            }
        }
        let current = match &cur {
            None => none,
            Some(id) => opts.iter().find(|o| &o.0 == id).map_or_else(|| self.s.t("ui-ed-missing-server"), |o| o.1.clone()),
        };
        (current, opts)
    }

    fn label_row(&self, label: String, clear: Option<(String, bool)>, cx: &mut Context<Self>) -> Div {
        let t = &self.theme;
        div().flex().items_center().justify_between().gap(px(8.)).min_h(px(24.)).child(div().px(px(2.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.fg2).child(label.clone())).children(clear.map(|(k, ov)| {
            ghost_button(SharedString::from(format!("clr-{k}")), self.s.t_with("ui-ed-clear", &[("field", &label)]), t).size(px(24.)).rounded(px(6.)).child(icon(Icon::Clear, 14., t.muted)).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(s) = this.editor.as_ref().and_then(|e| e.inputs.get(&k)).cloned() {
                    s.update(cx, |s, cx| s.emplace("", cx));
                }
                let _ = ov;
            }))
        }))
    }

    fn input_box(&self, invalid: bool) -> Div {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        div().h(px(44.)).px(px(12.)).rounded(px(12.)).bg(fl).border_1().border_color(if invalid { t.err } else { bd }).flex().items_center().gap(px(2.))
    }

    fn ed_text_field(&self, key: &str, label: String, hint: Option<String>, mono: bool, locked: bool, placeholder: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let err = self.ed_error(key, &label);
        let has_value = e.inputs.get(key).is_some_and(|s| !s.read(cx).as_str().is_empty());
        let clear = (mono && has_value && !locked && !e.issues.iter().any(|(k, m)| k == &key[1..] && m == "error-required")).then(|| (key.to_string(), key.starts_with('o')));
        let input: AnyElement = match e.inputs.get(key) {
            Some(state) if !locked => text_input(SharedString::from(format!("in-{key}")))
                .state(state.downgrade())
                .aria_label(label.clone())
                .tab_index(1)
                .when_some(placeholder, |d, p| d.placeholder(p))
                .placeholder_color(t.muted)
                .caret_color(Theme::hsla(t.fg))
                .flex_1()
                .when(mono, |d| d.font_family(theme::MONO).ltr().text_left())
                .when(!mono && self.s.rtl(), |d| d.text_right())
                .text_size(px(14.))
                .whitespace_nowrap()
                .overflow_hidden()
                .into_any_element(),
            _ => div().flex_1().text_size(px(14.)).text_color(t.muted).when(mono, |d| d.font_family(theme::MONO)).truncate().child(e.inputs.get(key).map_or_else(String::new, |s| s.read(cx).as_str().to_string())).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(self.label_row(label.clone(), clear.filter(|_| false), cx))
            .child(self.input_box(err.is_some()).when(locked, |d| d.opacity(0.6)).child(input))
            .children(err)
            .children(hint.map(|h| hint_el(h, t)))
            .into_any_element()
    }

    fn ed_area(&self, key: String, label: String, hint: Option<String>, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let err = self.ed_error(&key, &label);
        let area: AnyElement = match e.inputs.get(&key) {
            Some(state) if !locked => text_area(SharedString::from(format!("ta-{key}"))).state(state.downgrade()).aria_label(label.clone()).tab_index(1).caret_color(Theme::hsla(t.fg)).size_full().font_family(theme::MONO).text_size(px(12.)).into_any_element(),
            _ => div().into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(self.label_row(label, None, cx))
            .child(div().h(px(92.)).py(px(10.)).px(px(12.)).rounded(px(12.)).bg(fl).border_1().border_color(if err.is_some() { t.err } else { bd }).overflow_hidden().child(area))
            .children(err)
            .children(hint.map(|h| hint_el(h, t)))
            .into_any_element()
    }

    /// Masked unless revealed; the accessible name is the field's label, never its value.
    fn ed_secret(&self, key: &'static str, label: String, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let k = dkey(false, key);
        let shown = e.shown.contains(key);
        let value = e.inputs.get(&k).map_or_else(String::new, |s| s.read(cx).as_str().to_string());
        let invalid = e.issue(key).is_some();
        let field: AnyElement = if shown && !locked {
            match e.inputs.get(&k) {
                Some(state) => text_input(SharedString::from(format!("in-{k}"))).state(state.downgrade()).aria_label(label.clone()).tab_index(1).caret_color(Theme::hsla(t.fg)).flex_1().font_family(theme::MONO).ltr().text_left().text_size(px(14.)).whitespace_nowrap().overflow_hidden().into_any_element(),
                None => div().flex_1().into_any_element(),
            }
        } else {
            let dots: String = if value.is_empty() { String::new() } else { "•".repeat(value.chars().count().min(34)) };
            let ph = (value.is_empty()).then(|| self.s.t("ui-ed-secret-ph"));
            control(SharedString::from(format!("mask-{key}")), Role::TextInput, label.clone(), t)
                .aria_description(self.s.t("ui-ed-masked"))
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .overflow_hidden()
                .font_family(theme::MONO)
                .text_size(px(14.))
                .text_color(if value.is_empty() { t.muted } else { t.fg })
                .child(ph.unwrap_or(dots))
                .when(!locked, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| this.ed_reveal(key, true, window, cx))).on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            this.ed_reveal(key, true, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                })
                .into_any_element()
        };
        let eye = self.s.t_with(if shown { "ui-ed-hide" } else { "ui-ed-show" }, &[("field", &label)]);
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(self.label_row(label, None, cx))
            .child(
                self.input_box(invalid).pr(px(4.)).child(field).child(
                    ghost_button(SharedString::from(format!("eye-{key}")), eye, t)
                        .aria_toggled(if shown { Toggled::True } else { Toggled::False })
                        .size(px(36.))
                        .rounded(px(9.))
                        .child(icon(if shown { Icon::EyeOff } else { Icon::Eye }, 17., t.muted))
                        .on_click(cx.listener(move |this, _, window, cx| this.ed_reveal(key, !shown, window, cx))),
                ),
            )
            .into_any_element()
    }

    /// A revealed secret masks again once focus leaves it.
    pub(super) fn ed_remask(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        let before = e.shown.len();
        let inputs = &e.inputs;
        e.shown.retain(|k| inputs.get(&dkey(false, k)).is_some_and(|s| s.focus_handle(cx).is_focused(window)));
        if e.shown.len() != before {
            cx.notify();
        }
    }

    fn ed_reveal(&mut self, key: &'static str, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.editor.as_mut() else { return };
        if show {
            e.shown.insert(key);
            if let Some(s) = e.inputs.get(&dkey(false, key)) {
                window.focus(&s.focus_handle(cx), cx);
            }
        } else {
            e.shown.remove(key);
        }
        cx.notify();
    }

    fn ed_readonly_copy(&self, key: &'static str, label: String, value: String, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let v = value.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(self.label_row(label.clone(), None, cx))
            .child(
                self.input_box(false)
                    .pr(px(4.))
                    .child(div().id(SharedString::from(format!("ro-{key}"))).role(Role::TextInput).aria_label(label.clone()).aria_value(value.clone()).flex_1().truncate().font_family(theme::MONO).text_size(px(14.)).child(value))
                    .child(
                        ghost_button(SharedString::from(format!("copy-{key}")), self.s.t_with("ui-ed-copy-field", &[("field", &label)]), t)
                            .size(px(36.))
                            .rounded(px(9.))
                            .child(icon(Icon::Copy, 16., t.muted))
                            .on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(v.clone())))),
                    ),
            )
            .into_any_element()
    }

    fn ed_error(&self, key: &str, label: &str) -> Option<Stateful<Div>> {
        let e = self.editor.as_ref()?;
        let ptr = if key.len() > 1 { &key[1..] } else { key };
        let m = e.issue(ptr)?;
        let text = if m == "error-required" { self.s.t_with("ui-ed-required", &[("field", label)]) } else { self.s.t(m) };
        Some(div().id(SharedString::from(format!("err-{key}"))).role(Role::Alert).px(px(2.)).text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(self.theme.err).child(text))
    }

    fn ed_switch(&self, id: SharedString, label: String, hint: Option<String>, on: bool, locked: bool, cx: &mut Context<Self>, toggle: impl Fn(&mut Panel, &mut Context<Panel>) + 'static) -> AnyElement {
        let t = &self.theme;
        let track = if on { t.fg } else { flat(t).0 };
        let knob = if on { t.bg } else { t.muted };
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(44.))
            .px(px(2.))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(label.clone())).children(hint.clone().map(|h| div().text_size(px(12.)).text_color(t.muted).child(h))))
            .child(
                control(id.clone(), Role::Switch, label, t)
                    .when_some(self.jump_handle(id.strip_prefix("sw-")), |d, h| d.track_focus(&h))
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .when_some(hint, |d, h| d.aria_description(h))
                    .flex_none()
                    .w(px(44.))
                    .h(px(26.))
                    .rounded_full()
                    .border_1()
                    // off: the outline carries the 3:1 non-text contrast (WCAG 1.4.11), the fill alone is too faint
                    .border_color(if on { t.fg } else { t.muted })
                    .bg(track)
                    .flex()
                    .items_center()
                    .px(px(3.))
                    .when(on, |d| d.justify_end())
                    .child(div().size(px(18.)).rounded_full().bg(knob))
                    .when(locked, |d| d.opacity(0.5).aria_disabled(true))
                    .when(!locked, |d| d.on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))),
            )
            .into_any_element()
    }

    /// ≤ 3 short options: a radio group. Arrow keys move the choice.
    fn ed_segmented(&self, key: &'static str, ov: bool, label: String, hint: Option<String>, opts: Vec<(String, String, bool)>, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let on_i = opts.iter().position(|o| o.2).unwrap_or(0);
        let values: Vec<String> = opts.iter().map(|o| o.0.clone()).collect();
        let n = opts.len();
        let sel = if t.dark_mode() { rgba(0xffffff1f) } else { rgba(0xffffffff) };
        let err = self.ed_error(&dkey(ov, key), &label);
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(div().px(px(2.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.fg2).child(label.clone()))
            .child(
                div()
                    .id(SharedString::from(format!("seg-{key}")))
                    .role(Role::RadioGroup)
                    .aria_label(label)
                    .flex()
                    .gap(px(4.))
                    .p(px(4.))
                    .rounded(px(12.))
                    .bg(fl)
                    .border_1()
                    .border_color(bd)
                    .when(locked, |d| d.opacity(0.6))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        let step: isize = match ev.keystroke.key.as_str() {
                            "right" | "down" => 1,
                            "left" | "up" => -1,
                            _ => return,
                        };
                        let step = if this.s.rtl() && matches!(ev.keystroke.key.as_str(), "left" | "right") { -step } else { step };
                        if locked {
                            return;
                        }
                        let next = (on_i as isize + step).rem_euclid(n as isize) as usize;
                        this.ed_set(ov, key, Value::String(values[next].clone()), cx);
                        if step > 0 { window.focus_next(cx) } else { window.focus_prev(cx) }
                        cx.stop_propagation();
                    }))
                    .children(opts.into_iter().enumerate().map(|(i, (v, l, on))| {
                        control(SharedString::from(format!("seg-{key}-{i}")), Role::RadioButton, l.clone(), t)
                            .when_some(self.jump_handle(Some(key)).filter(|_| on), |d, h| d.track_focus(&h))
                            .aria_toggled(if on { Toggled::True } else { Toggled::False })
                            .aria_position_in_set(i + 1)
                            .aria_size_of_set(n)
                            .flex_1()
                            .min_w_0()
                            .min_h(px(36.))
                            .px(px(6.))
                            .rounded(px(9.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .when(on, |d| d.bg(sel))
                            .child(l)
                            .when(!locked, |d| d.on_click(cx.listener(move |this, _, _, cx| this.ed_set(ov, key, Value::String(v.clone()), cx))))
                    })),
            )
            .children(err)
            .children(hint.map(|h| hint_el(h, t)))
            .into_any_element()
    }

    /// A combobox; its options float under it (see [`Self::list_opener`]).
    #[allow(clippy::too_many_arguments)]
    fn ed_combo(&self, id: String, label: String, current: String, opts: Vec<(String, String, bool)>, hint: Option<String>, locked: bool, cx: &mut Context<Self>, pick: impl Fn(&mut Panel, String, &mut Context<Panel>) + Clone + 'static) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let open = e.open_list.as_deref() == Some(id.as_str());
        let mono = id.starts_with('d');
        let mark = self.lang_flag(&id, opts.iter().find(|o| o.2).map_or("", |o| o.0.as_str()));
        let opener = control(SharedString::from(format!("cb-{id}")), Role::ComboBox, format!("{label}: {current}"), t)
            .when_some(self.jump_handle(id.strip_prefix('/').or(Some(&id))), |d, h| d.track_focus(&h))
            .aria_expanded(open)
            .h(px(44.))
            .px(px(12.))
            .rounded(px(12.))
            .bg(fl)
            .border_1()
            .border_color(bd)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .when(locked, |d| d.opacity(0.6))
            .children(mark)
            .child(div().flex_1().truncate().text_size(px(14.)).when(mono, |d| d.font_family(theme::MONO)).child(current))
            .child(icon(Icon::ChevronDown, 14., t.fg));
        // an optional picker with a value clears back to None from its label row
        let clear = id.strip_prefix('p').filter(|_| !locked && opts.first().is_some_and(|o| o.0.is_empty() && !o.2)).map(str::to_string);
        let opener = self.list_opener(id, label.clone(), opener, opts, locked, mono, cx, pick);
        let row = self.label_row(label.clone(), None, cx).when_some(clear, |d, k| {
            d.child(ghost_button(SharedString::from(format!("clr-p{k}")), self.s.t_with("ui-ed-clear", &[("field", &label)]), t).size(px(24.)).rounded(px(6.)).child(icon(Icon::Clear, 14., t.muted)).on_click(cx.listener(move |this, _, _, cx| this.ed_set(false, &k, Value::Null, cx))))
        });
        div().flex().flex_col().gap(px(5.)).child(row).child(opener).children(hint.map(|h| hint_el(h, t))).into_any_element()
    }

    /// Settings › Language shows each language's flag: United States for English, Iran for Persian;
    /// "System" shows the UI language's.
    fn lang_flag(&self, id: &str, value: &str) -> Option<Div> {
        if id != "s/language" {
            return None;
        }
        let lang = if value.is_empty() { self.s.locale.as_str() } else { value };
        flag(if lang == "fa" { "ir" } else { "us" }, 20., 15., self.theme.line)
    }

    /// A select's control and, while it's open, its floating list. The list opens under the control, or above
    /// it without room; Up/Down/Home/End move, a letter jumps, Enter/Space pick, Escape/Tab/a click outside close.
    #[allow(clippy::too_many_arguments)]
    fn list_opener(&self, id: String, label: String, el: Stateful<Div>, opts: Vec<(String, String, bool)>, locked: bool, mono: bool, cx: &mut Context<Self>, pick: impl Fn(&mut Panel, String, &mut Context<Panel>) + Clone + 'static) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let open = e.open_list.as_deref() == Some(id.as_str()) && self.popup == Some(super::panel::Popup::Editor);
        let anchors = e.anchors.clone();
        let (n, on) = (opts.len(), opts.iter().position(|o| o.2).unwrap_or(0));
        let toggle = id.clone();
        let el = el.when(!locked, |d| d.on_click(cx.listener(move |this, _, window, cx| this.ed_toggle_list(&toggle, n, on, window, cx))));
        let at = id.clone();
        let mut wrap = div().relative().child(el).child(
            canvas(
                move |b, _, _| {
                    anchors.borrow_mut().insert(at.clone(), b);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        let anchor = e.anchors.borrow().get(&id).copied();
        if let (true, Some(b)) = (open, anchor) {
            let hover = t.flat;
            // options in the control's own font (a mono field lists mono values)
            let labels: Vec<String> = opts.iter().map(|o| o.1.to_lowercase()).collect();
            let rows: Vec<AnyElement> = opts
                .into_iter()
                .enumerate()
                .map(|(i, (v, l, sel))| {
                    let pick = pick.clone();
                    let mark = self.lang_flag(&id, &v);
                    control(SharedString::from(format!("opt-{id}-{i}")), Role::ListBoxOption, l.clone(), t)
                        .when_some(self.menu_focus.get(i), |d, h| d.track_focus(h))
                        .aria_selected(sel)
                        .flex_none()
                        .min_h(px(34.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .when(sel, |d| d.bg(t.flat_hover))
                        .hover_style(move |s| s.bg(hover))
                        .children(mark)
                        .child(div().flex_1().min_w_0().truncate().when(mono, |d| d.font_family(theme::MONO)).child(l))
                        .when(sel, |d| d.child(icon(Icon::Check, 14., t.fg)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ed_close_list(window, cx);
                            pick(this, v.clone(), cx);
                        }))
                        .into_any_element()
                })
                .collect();
            // Limitation: assumes the panel's fixed 400x800 window
            const VIEW_H: f32 = 800.;
            const VIEW_W: f32 = 400.;
            let h = (n as f32 * 34. + 12.).min(MAX_LIST_H);
            let below = f32::from(b.bottom()) + 4. + h <= VIEW_H - 8. || f32::from(b.top()) - 4. - h < 8.;
            // anchored at the control's inline-start edge: its right in RTL
            let rtl = self.s.rtl();
            let x = if rtl { b.right() } else { b.left() };
            let (pos, corner) = match (below, rtl) {
                (true, false) => (gpui::point(x, b.bottom() + px(4.)), gpui::Anchor::TopLeft),
                (true, true) => (gpui::point(x, b.bottom() + px(4.)), gpui::Anchor::TopRight),
                (false, false) => (gpui::point(x, b.top() - px(4.)), gpui::Anchor::BottomLeft),
                (false, true) => (gpui::point(x, b.top() - px(4.)), gpui::Anchor::BottomRight),
            };
            let menu = glass_strong(t)
                .id(SharedString::from(format!("lb-{id}")))
                .key_context("Popup")
                .role(Role::ListBox)
                .aria_label(label)
                .occlude()
                .w(b.size.width.max(px(160.)))
                .max_h(px(MAX_LIST_H))
                .overflow_y_scroll()
                .track_scroll(&self.pop_scroll)
                .p(px(6.))
                .rounded(px(12.))
                .shadow(vec![BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))])
                .flex()
                .flex_col()
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                    // typeahead: a letter focuses the next option starting with it
                    let k = &ev.keystroke;
                    // the typed character, in any keyboard layout
                    let ch = k.key_char.clone().unwrap_or_else(|| k.key.clone());
                    if k.modifiers.control || k.modifiers.alt || ch.chars().count() != 1 || ch == " " || labels.is_empty() {
                        return;
                    }
                    let at = this.menu_focus.iter().take(labels.len()).position(|h| h.is_focused(window)).unwrap_or(0);
                    let key = ch.to_lowercase();
                    let hit = (1..=labels.len()).map(|d| (at + d) % labels.len()).find(|&i| labels[i].starts_with(&key));
                    if let Some((i, h)) = hit.and_then(|i| this.menu_focus.get(i).cloned().map(|h| (i, h))) {
                        window.focus(&h, cx);
                        this.pop_scroll.scroll_to_item(i);
                        cx.stop_propagation();
                    }
                }))
                .children(rows);
            // an outside click or wheel only dismisses the list: the backdrop keeps it from reaching what's under it
            let backdrop = div()
                .id("list-away")
                .w(px(VIEW_W))
                .h(px(VIEW_H))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.ed_close_list(window, cx)))
                .on_scroll_wheel(cx.listener(|this, _, window, cx| this.ed_close_list(window, cx)));
            wrap = wrap
                .child(gpui::deferred(gpui::anchored().position(gpui::point(px(0.), px(0.))).child(backdrop)).priority(4))
                .child(gpui::deferred(gpui::anchored().position(pos).anchor(corner).snap_to_window_with_margin(px(8.)).child(super::widgets::motion::rise("lb-rise", menu))).priority(5));
        }
        wrap.into_any_element()
    }

    fn ed_toggle_list(&mut self, id: &str, n: usize, on: usize, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.popup == Some(super::panel::Popup::Editor);
        let Some(e) = self.editor.as_mut() else { return };
        if open && e.open_list.as_deref() == Some(id) {
            self.ed_close_list(window, cx);
            return;
        }
        e.open_list = Some(id.to_string());
        e.list_n = n;
        while self.menu_focus.len() < n {
            self.menu_focus.push(cx.focus_handle());
        }
        self.menu_opener = window.focused(cx);
        self.popup = Some(super::panel::Popup::Editor);
        if let Some(h) = self.menu_focus.get(on).cloned() {
            window.focus(&h, cx);
            self.pop_scroll.scroll_to_item(on);
        }
        cx.notify();
    }

    pub(super) fn ed_close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_mut() {
            e.open_list = None;
        }
        if self.popup == Some(super::panel::Popup::Editor) {
            self.close_popup(window, cx);
        }
    }

    fn add_button(&self, id: SharedString, text: String, cx: &mut Context<Self>, run: impl Fn(&mut Panel, &mut Context<Panel>) + 'static) -> AnyElement {
        let t = &self.theme;
        control(id, Role::Button, text.clone(), t)
            .self_start()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_h(px(36.))
            .px(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_dashed()
            .border_color(flat(t).1)
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.fg2)
            .child(icon(Icon::Plus, 14., t.fg2))
            .child(text)
            .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
            .into_any_element()
    }

    fn remove_button(&self, id: SharedString, label: String, cx: &mut Context<Self>, run: impl Fn(&mut Panel, &mut Context<Panel>) + 'static) -> AnyElement {
        let t = &self.theme;
        ghost_button(id, self.s.t_with("ui-ed-remove", &[("item", &label)]), t).flex_none().w(px(32.)).h(px(42.)).rounded(px(10.)).child(icon(Icon::Minus, 16., t.muted)).on_click(cx.listener(move |this, _, _, cx| run(this, cx))).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn ed_text_list(&self, key: &'static str, ov: bool, label: String, hint: Option<String>, base: &Value, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let items = get(base, key).and_then(Value::as_array).cloned().unwrap_or_default();
        let mut col = div().id(SharedString::from(format!("tl-{key}"))).role(Role::Group).aria_label(label.clone()).flex().flex_col().gap(px(6.)).child(self.label_row(label.clone(), None, cx));
        for i in 0..items.len() {
            let k = dkey(ov, &format!("{key}/{i}"));
            let item = self.s.num(&format!("{label} {}", i + 1));
            let input: AnyElement = match e.inputs.get(&k) {
                Some(s) if !locked => text_input(SharedString::from(format!("in-{k}"))).state(s.downgrade()).aria_label(item.clone()).tab_index(1).caret_color(Theme::hsla(t.fg)).flex_1().font_family(theme::MONO).ltr().text_left().text_size(px(14.)).whitespace_nowrap().overflow_hidden().into_any_element(),
                _ => div().flex_1().font_family(theme::MONO).text_size(px(14.)).text_color(t.muted).child(text_of(items.get(i))).into_any_element(),
            };
            let mut row = div().flex().items_center().gap(px(4.)).child(self.input_box(false).h(px(42.)).flex_1().min_w_0().child(input));
            if !locked {
                row = row.child(self.remove_button(SharedString::from(format!("rm-{k}")), item, cx, move |this, cx| {
                    let Some(e) = this.editor.as_ref() else { return };
                    let mut a = get(e.doc_of(ov), key).and_then(Value::as_array).cloned().unwrap_or_default();
                    if i < a.len() {
                        a.remove(i);
                    }
                    this.ed_forget(&dkey(ov, &format!("{key}/")));
                    this.ed_set(ov, key, Value::Array(a), cx);
                }));
            }
            col = col.child(row);
        }
        if !locked {
            col = col.child(self.add_button(SharedString::from(format!("add-{key}")), self.s.t("ui-ed-add-item"), cx, move |this, cx| {
                let Some(e) = this.editor.as_ref() else { return };
                let mut a = get(e.doc_of(ov), key).and_then(Value::as_array).cloned().unwrap_or_default();
                a.push(Value::String(String::new()));
                this.ed_set(ov, key, Value::Array(a), cx);
            }));
        }
        col.children(self.ed_error(&dkey(ov, key), &label)).children(hint.map(|h| hint_el(h, t))).into_any_element()
    }

    /// A list of records (OpenVPN remotes): one row per item, the item's fields side by side.
    fn ed_records(&self, key: &'static str, item: &[Field], label: String, hint: Option<String>, base: &Value, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let items = get(base, key).and_then(Value::as_array).cloned().unwrap_or_default();
        let mut col = div().id(SharedString::from(format!("rec-{key}"))).role(Role::Group).aria_label(label.clone()).flex().flex_col().gap(px(8.)).child(self.label_row(label.clone(), None, cx));
        // records with URLs (speed-test targets) stack their fields full width in a card: URLs never fit 72 px
        let stacked = item.iter().any(|it| it.key.ends_with("_url"));
        for i in 0..items.len() {
            let name = self.s.num(&format!("{label} {}", i + 1));
            let mut row = div().id(SharedString::from(format!("rec-{key}-{i}"))).role(Role::Group).aria_label(name.clone()).flex().gap(px(6.));
            row = if stacked { row.flex_col().p(px(10.)).rounded(px(12.)).border_1().border_color(bd) } else { row.items_end() };
            for it in item {
                let k = dkey(false, &format!("{key}/{i}{}", it.key));
                let ilabel = self.s.t(it.label);
                let invalid = e.issue(&k[1..]).is_some();
                let cell: AnyElement = match &it.kind {
                    FieldKind::Choice(options) => {
                        let ptr = format!("{key}/{i}{}", it.key);
                        let cur = text_of(get(&e.doc.data, &ptr));
                        let shown = options.iter().find(|c| c.value == cur).map_or(cur.clone(), |c| self.s.t(c.label));
                        let opts = options.iter().map(|c| (c.value.to_string(), self.s.t(c.label), c.value == cur)).collect();
                        let open = e.open_list.as_deref() == Some(k.as_str());
                        // a compact select in the row
                        let el = control(SharedString::from(format!("cb-{k}")), Role::ComboBox, format!("{ilabel}, {name}: {shown}"), t)
                            .aria_expanded(open)
                            .w(px(76.))
                            .h(px(40.))
                            .px(px(8.))
                            .rounded(px(10.))
                            .bg(fl)
                            .border_1()
                            .border_color(bd)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.))
                            .child(shown)
                            .child(icon(Icon::ChevronDown, 12., t.fg));
                        self.list_opener(k.clone(), ilabel.clone(), el, opts, false, false, cx, move |this, v, cx| this.ed_set(false, &ptr, Value::String(v), cx))
                    }
                    _ => match e.inputs.get(&k) {
                        Some(s) => div()
                            .h(px(40.))
                            .px(px(10.))
                            .rounded(px(10.))
                            .bg(fl)
                            .border_1()
                            .border_color(if invalid { t.err } else { bd })
                            .flex()
                            .items_center()
                            .child(text_input(SharedString::from(format!("in-{k}"))).state(s.downgrade()).aria_label(format!("{ilabel}, {name}")).tab_index(1).caret_color(Theme::hsla(t.fg)).flex_1().font_family(theme::MONO).ltr().text_left().text_size(px(13.)).whitespace_nowrap().overflow_hidden())
                            .into_any_element(),
                        None => div().into_any_element(),
                    },
                };
                let wide = it.key == "/host";
                row = row.child(div().when(stacked, |d| d.w_full()).when(wide && !stacked, |d| d.flex_1().min_w_0()).when(!wide && !stacked && !matches!(it.kind, FieldKind::Choice(_)), |d| d.w(px(72.))).flex().flex_col().gap(px(4.)).child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(ilabel)).child(cell));
            }
            row = row.child(div().when(stacked, |d| d.flex().justify_end()).child(self.remove_button(SharedString::from(format!("rm-rec-{key}-{i}")), name, cx, move |this, cx| {
                let Some(e) = this.editor.as_ref() else { return };
                let mut a = get(&e.doc.data, key).and_then(Value::as_array).cloned().unwrap_or_default();
                if i < a.len() && a.len() > 1 {
                    a.remove(i);
                }
                this.ed_forget(&dkey(false, &format!("{key}/")));
                this.ed_set(false, key, Value::Array(a), cx);
            })));
            col = col.child(row);
        }
        let blank: Value = Value::Object(item.iter().map(|f| (f.key.trim_start_matches('/').to_string(), match &f.kind {
            FieldKind::Choice(c) => Value::String(c.first().map_or("", |c| c.value).into()),
            FieldKind::Integer { min, .. } => Value::from(*min.max(&1)),
            _ => Value::String(String::new()),
        })).collect());
        col = col.child(self.add_button(SharedString::from(format!("add-{key}")), self.s.t("ui-ed-add-item"), cx, move |this, cx| {
            let Some(e) = this.editor.as_ref() else { return };
            let mut a = get(&e.doc.data, key).and_then(Value::as_array).cloned().unwrap_or_default();
            a.push(blank.clone());
            this.ed_set(false, key, Value::Array(a), cx);
        }));
        col.children(self.ed_error(&dkey(false, key), &label)).children(hint.map(|h| hint_el(h, t))).into_any_element()
    }

    /// Routing rules: match type, value, action per rule; "Everything else" goes through the proxy.
    #[allow(clippy::too_many_arguments)]
    fn ed_rules(&self, key: &'static str, ov: bool, matchers: &[crate::application::editor::Choice], actions: &[crate::application::editor::Choice], hint: Option<String>, base: &Value, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let rules = get(base, key).and_then(Value::as_array).cloned().unwrap_or_default();
        let mut col = div().flex().flex_col().gap(px(8.)).child(div().px(px(2.)).mt(px(4.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.fg2).child(self.s.t("field-rules")));
        let shown = |list: &[crate::application::editor::Choice], cur: &str| -> (Vec<(String, String, bool)>, String) {
            let i = list.iter().position(|c| c.value == cur).unwrap_or(0);
            (list.iter().map(|c| (c.value.to_string(), self.s.t(c.label), c.value == list[i].value)).collect(), self.s.t(list[i].label))
        };
        let act_color = |a: &str| if a == "Block" { t.err } else { t.fg };
        for (i, r) in rules.iter().enumerate() {
            let kind = r.pointer("/matchers/0").and_then(Value::as_object).and_then(|o| o.keys().next().cloned()).unwrap_or_else(|| "Domain".into());
            let act = r.get("action").and_then(Value::as_str).unwrap_or("Proxy").to_string();
            let (kind_opts, kind_label) = shown(matchers, &kind);
            let (act_opts, act_label) = shown(actions, &act);
            let name = self.s.num(&self.s.t_with("ui-ed-rule", &[("n", &(i + 1).to_string())]));
            let vk = dkey(ov, &format!("{key}/{i}/~v"));
            let value: AnyElement = match e.inputs.get(&vk) {
                Some(s) if !locked => text_input(SharedString::from(format!("in-{vk}"))).state(s.downgrade()).aria_label(format!("{}, {name}", self.s.t("ui-ed-value"))).tab_index(1).caret_color(Theme::hsla(t.fg)).flex_1().font_family(theme::MONO).ltr().text_left().text_size(px(12.)).whitespace_nowrap().overflow_hidden().into_any_element(),
                _ => div().flex_1().truncate().font_family(theme::MONO).text_size(px(12.)).child(r.pointer("/matchers/0").and_then(Value::as_object).and_then(|o| o.values().next()).map(|v| text_of(Some(v))).unwrap_or_default()).into_any_element(),
            };
            let rule_ptr = format!("{key}/{i}");
            let rule_ptr2 = rule_ptr.clone();
            let small = |id: &str, text: String, aria: String, w: f32, color| {
                // a compact select with its chevron
                let open = e.open_list.as_deref() == Some(id);
                control(SharedString::from(format!("cb-{id}")), Role::ComboBox, aria, t).aria_expanded(open).w(px(w)).h(px(42.)).rounded(px(10.)).bg(fl).border_1().border_color(bd).flex().items_center().justify_between().gap(px(2.)).px(px(8.)).text_size(px(12.)).text_color(color).child(div().min_w_0().truncate().child(text)).child(icon(Icon::ChevronDown, 12., color))
            };
            let mut row = div().id(SharedString::from(format!("rule-{i}"))).role(Role::Group).aria_label(name.clone()).flex().items_center().gap(px(4.));
            let rk = format!("rk-{ov}-{i}");
            let el = small(&rk, kind_label.clone(), format!("{}: {kind_label}, {name}", self.s.t("ui-ed-match")), 92., t.fg);
            row = row.child(div().flex_none().child(self.list_opener(rk, self.s.t("ui-ed-match"), el, kind_opts, locked, false, cx, move |this, kind, cx| {
                let Some(e) = this.editor.as_ref() else { return };
                let v = get(e.doc_of(ov), &format!("{rule_ptr}/matchers/0")).and_then(Value::as_object).and_then(|o| o.values().next().cloned()).unwrap_or(Value::String(String::new()));
                this.ed_set(ov, &format!("{rule_ptr}/matchers"), json!([{ kind: v }]), cx);
            })));
            row = row.child(div().flex_1().min_w_0().h(px(42.)).px(px(10.)).rounded(px(10.)).bg(fl).border_1().border_color(bd).flex().items_center().child(value));
            let ra = format!("ra-{ov}-{i}");
            let el = small(&ra, act_label.clone(), format!("{}: {act_label}, {name}", self.s.t("ui-ed-action")), 80., act_color(&act)).font_weight(FontWeight::SEMIBOLD);
            row = row.child(div().flex_none().child(self.list_opener(ra, self.s.t("ui-ed-action"), el, act_opts, locked, false, cx, move |this, a, cx| this.ed_set(ov, &format!("{rule_ptr2}/action"), Value::String(a), cx))));
            if !locked {
                row = row.child(self.remove_button(SharedString::from(format!("rm-rule-{i}")), name, cx, move |this, cx| {
                    let Some(e) = this.editor.as_ref() else { return };
                    let mut a = get(e.doc_of(ov), key).and_then(Value::as_array).cloned().unwrap_or_default();
                    if i < a.len() {
                        a.remove(i);
                    }
                    this.ed_forget(&dkey(ov, &format!("{key}/")));
                    this.ed_set(ov, key, Value::Array(a), cx);
                }));
            }
            col = col.child(row);
        }
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().flex_1().h(px(42.)).px(px(10.)).flex().items_center().text_size(px(13.)).text_color(t.fg2).child(self.s.t("ui-ed-everything-else")))
                .child(div().w(px(80.)).h(px(42.)).px(px(8.)).rounded(px(10.)).bg(fl).border_1().border_color(bd).flex().items_center().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(self.s.t("action-proxy")))
                .child(div().w(px(32.))),
        );
        if !locked {
            col = col.child(self.add_button(SharedString::from("add-rule"), self.s.t("ui-ed-add-rule"), cx, move |this, cx| {
                let Some(e) = this.editor.as_ref() else { return };
                let mut a = get(e.doc_of(ov), key).and_then(Value::as_array).cloned().unwrap_or_default();
                a.push(json!({"matchers": [{"Domain": ""}], "action": "Proxy"}));
                this.ed_set(ov, key, Value::Array(a), cx);
            }));
        }
        col.children(hint.map(|h| note(Icon::Info, h, t))).into_any_element()
    }

    /// "Override for this server": off = inherit (the member is `null`), on = start from the inherited value.
    fn ed_override_switch(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let on = e.doc.overrides.get(id).is_some_and(|v| !v.is_null());
        let scope = e.inherited.pointer(&format!("/{id}/scope")).and_then(Value::as_str);
        let from = match scope {
            Some("Group") => e.group_name.clone(),
            Some("Provider") => self.s.t_with("ui-grp-provider", &[("name", &self.ed_name(cx))]),
            _ => self.s.t("ui-ed-global"),
        };
        let (label, desc, note_id) = match &e.group {
            None => ("ui-ed-override", "ui-ed-override-d", "ui-ed-override-note"),
            Some(g) if g.doc.sub.is_some() => ("ui-grp-override", "ui-ed-override-d", "ui-grp-override-note"),
            Some(_) => ("ui-grp-override", "ui-grp-override-d", "ui-grp-override-note"),
        };
        let sw = self.ed_switch("ov-switch".into(), self.s.t(label), Some(self.s.t_with(desc, &[("from", &from)])), on, false, cx, move |this, cx| {
            let Some(e) = this.editor.as_ref() else { return };
            let v = if on { Value::Null } else { e.inherited.pointer(&format!("/{id}/value")).cloned().unwrap_or(Value::Null) };
            this.ed_forget(&format!("o/{id}"));
            this.ed_set(true, &format!("/{id}"), v, cx);
        });
        let mut col = div().flex().flex_col().gap(px(10.)).child(sw);
        if on {
            col = col.child(note(Icon::Duplicate, self.s.t_with(note_id, &[("from", &from)]), t));
        }
        col.into_any_element()
    }

    fn ed_summary(&self, s: &Section, ov: bool) -> String {
        let e = self.editor.as_ref().expect("editor");
        if ov {
            let set = e.doc.overrides.get(s.id).is_some_and(|v| !v.is_null());
            let v = e.inherited.pointer(&format!("/{}/value", s.id)).cloned().unwrap_or(Value::Null);
            let scope = e.inherited.pointer(&format!("/{}/scope", s.id)).and_then(Value::as_str).unwrap_or("Global");
            let what = match (s.id, &v) {
                ("dns", v) => v.pointer("/servers").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" · ")).unwrap_or_default(),
                ("routing", v) => self.s.num(&self.s.t_with("ui-ed-n-rules", &[("n", &v.pointer("/rules").and_then(Value::as_array).map_or(0, Vec::len).to_string())])),
                (_, Value::String(x)) => s.fields.first().and_then(|f| if let FieldKind::Choice(c) = &f.kind { c.iter().find(|c| c.value == x).map(|c| self.s.t(c.label)) } else { None }).unwrap_or_else(|| x.clone()),
                _ => String::new(),
            };
            let from = if set {
                self.s.t("ui-ed-overridden")
            } else if scope == "Group" {
                self.s.t_with("ui-ed-from-group", &[("group", &e.group_name)])
            } else if scope == "Provider" {
                self.s.t_with("ui-ed-from-group", &[("group", &e.doc.name)])
            } else {
                self.s.t("ui-ed-from-global")
            };
            return [from, what].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        }
        let mut parts = Vec::new();
        for f in s.fields.iter().filter(|f| holds(&e.doc.data, &f.visible_when)) {
            let v = get(&e.doc.data, f.key);
            let p = match &f.kind {
                FieldKind::Choice(c) => c.iter().find(|c| Some(c.value) == v.and_then(Value::as_str)).map(|c| self.s.t(c.label)),
                FieldKind::List(_) => v.and_then(Value::as_array).filter(|a| !a.is_empty()).map(|a| {
                    let first = a[0].as_object().map(|o| o.values().map(|x| text_of(Some(x))).collect::<Vec<_>>()).unwrap_or_default();
                    let first = match first.as_slice() {
                        [h, p, rest @ ..] => format!("{h}:{p} {}", rest.join(" ")).trim().to_string(),
                        _ => first.join(" "),
                    };
                    self.s.t_with("ui-ed-n-servers", &[("n", &a.len().to_string())]) + " · " + &first
                }),
                FieldKind::Text { .. } | FieldKind::Integer { .. } => v.map(|x| text_of(Some(x))).filter(|x| !x.is_empty() && x.len() < 40),
                FieldKind::TextList => v.and_then(Value::as_array).filter(|a| !a.is_empty()).map(|a| a.iter().map(|x| text_of(Some(x))).collect::<Vec<_>>().join(", ")),
                _ => None,
            };
            parts.extend(p);
            if parts.len() == 2 {
                break;
            }
        }
        self.s.num(&parts.join(" · "))
    }

    #[allow(clippy::too_many_arguments)]
    fn ed_drill(&self, id: &'static str, ov: bool, label: &'static str, summary: String, badge: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let title = self.s.t(label);
        let aria = if summary.is_empty() { title.clone() } else { format!("{title}, {summary}") };
        control(SharedString::from(format!("drill-{}-{id}", if ov { "o" } else { "m" })), Role::Button, aria, t)
            .aria_description(self.s.t("ui-ed-ctx-hint"))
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
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().text_size(px(12.)).text_color(t.muted).truncate().child(summary)))
            .when(badge > 0, |d| d.child(div().id("badge").aria_hidden().flex_none().min_w(px(20.)).h(px(20.)).px(px(6.)).rounded_full().bg(t.err).text_color(t.bg).text_size(px(11.)).font_weight(FontWeight::BOLD).flex().items_center().justify_center().child(self.s.num(&badge.to_string()))))
            .child(icon(if self.s.rtl() { Icon::ChevronLeft } else { Icon::ChevronRight }, 16., t.muted))
            .on_click(cx.listener(move |this, _, window, cx| this.ed_go(Some(Page::Section { ov, id }), window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| {
                if let Some(e) = this.editor.as_mut() {
                    e.overlay = Some(Overlay::Ctx(id));
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                if (ev.keystroke.key == "f10" && ev.keystroke.modifiers.shift) || ev.keystroke.key == "menu" {
                    if let Some(e) = this.editor.as_mut() {
                        e.overlay = Some(Overlay::Ctx(id));
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn ed_drill_field(&self, key: &'static str, label: String, summary: String, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let (fl, bd) = flat(t);
        control(SharedString::from(format!("drill-f-{key}")), Role::Button, if summary.is_empty() { label.clone() } else { format!("{label}, {summary}") }, t)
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
            .on_click(cx.listener(move |this, _, window, cx| this.ed_go(Some(Page::Field(key)), window, cx)))
            .into_any_element()
    }

    fn ed_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let e = self.editor.as_ref().expect("editor");
        let t = &self.theme;
        let (fl, bd) = flat(t);
        // an issue on an empty field nobody touched yet is a field to fill, not a mistake
        if e.group.is_some() {
            return self.grp_footer(cx);
        }
        let untouched_required = e.issues.iter().filter(|(k, _)| !e.touched.contains(k) && text_of(get(&e.doc.data, k)).is_empty()).count();
        let n = e.issues.len();
        let can = n == 0 && !self.busy;
        let testing = e.test == Test::Running;
        let status: Option<(String, gpui::Rgba, bool)> = if let Some(err) = &e.error {
            Some((err.clone(), t.err, false))
        } else if n > 0 {
            let id = if untouched_required == n && !e.tried { "ui-ed-to-fill" } else { "ui-ed-issues" };
            Some((self.s.num(&self.s.t_with(id, &[("n", &n.to_string())])), t.err, true))
        } else {
            match &e.test {
                Test::Running => Some((self.s.t("ui-ed-testing"), t.muted, false)),
                // a TCP connect or ICMP echo only says the server answers
                Test::Done(DraftTest::Passed { ms, method }) => Some((
                    match super::sheets::partial(*method) {
                        Some(k) => self.s.t_with("ui-lat-partial-a11y", &[("ms", &self.s.num(&ms.to_string())), ("method", &self.s.t(k))]),
                        None => self.s.num(&self.s.t_with("ui-ed-test-ok", &[("ms", &ms.to_string())])),
                    },
                    t.ok,
                    false,
                )),
                Test::Done(DraftTest::Failed { .. }) => Some((self.s.t("ui-ed-test-failed"), t.err, false)),
                Test::Idle => None,
            }
        };
        let save_label = self.s.t(if e.mode == EdMode::New { "ui-ed-add" } else { "ui-ed-save" });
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
            .child(
                control("ed-test", Role::Button, self.s.t("ui-ed-test"), t)
                    .flex_none()
                    .min_h(px(48.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(bd)
                    .bg(fl)
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(if testing { Icon::Refresh } else { Icon::Bolt }, 16., t.fg))
                    .child(self.s.t("ui-ed-test"))
                    .aria_disabled(n > 0 || testing)
                    .when(n > 0 || testing, |d| d.opacity(0.45).cursor_default())
                    .when(n == 0 && !testing, |d| d.on_click(cx.listener(|this, _, _, cx| this.ed_test(cx)))),
            )
            .child(div().id("ed-status").role(Role::Status).flex_1().min_w_0().flex().justify_center().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).children(status.map(|(text, color, link)| {
                if link {
                    control("ed-issues", Role::Link, text.clone(), t).min_w_0().min_h(px(36.)).px(px(6.)).flex().items_center().text_color(color).underline().child(div().truncate().child(text)).on_click(cx.listener(|this, _, window, cx| this.ed_jump_issue(window, cx))).into_any_element()
                } else {
                    let mark = match &e.test {
                        Test::Done(DraftTest::Passed { .. }) if e.error.is_none() => Some(Icon::Check),
                        Test::Done(DraftTest::Failed { .. }) if e.error.is_none() => Some(Icon::Close),
                        _ => None,
                    };
                    // min_w_0 lets a long result (a TCP-only test, a raw error) ellipsize instead of spilling over the buttons
                    div()
                        .id("ed-status-text")
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_color(color)
                        .children(mark.map(|m| div().flex_none().child(icon(m, 14., color))))
                        .child(div().truncate().child(text.clone()))
                        .tooltip(super::widgets::tip(text, t))
                        .into_any_element()
                }
            })))
            .child(
                control("ed-save", Role::Button, save_label.clone(), t)
                    .flex_none()
                    .min_w(px(112.))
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
                    .child(save_label)
                    .aria_disabled(!can)
                    .when(!can, |d| d.opacity(0.45).cursor_default())
                    .when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.ed_save(cx)))),
            )
            .into_any_element()
    }

    fn ed_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.editor.as_ref().is_some_and(|e| e.settings.is_some()) {
            return self.set_overlay(cx);
        }
        let e = self.editor.as_ref()?;
        let t = &self.theme;
        let rtl = self.s.rtl();
        let close = |cx: &mut Context<Self>| {
            div().id("ed-dismiss").absolute().inset_0().aria_hidden().on_click(cx.listener(|this, _, _, cx| {
                if let Some(e) = this.editor.as_mut() {
                    e.overlay = None;
                }
                cx.notify();
            }))
        };
        let item = |id: &'static str, ic: Icon, text: String, color: gpui::Rgba| {
            let hover = t.flat;
            control(id, Role::MenuItem, text.clone(), t).flex().items_center().gap(px(10.)).min_h(px(40.)).px(px(10.)).rounded(px(9.)).text_size(px(14.)).text_color(color).hover_style(move |s| s.bg(hover)).child(icon(ic, 16., color)).child(text)
        };
        if let Test::Done(DraftTest::Failed { message, section }) = &e.test
            && e.overlay.is_none()
        {
            let text = self.s.t(message);
            let mut sentences = text.splitn(2, ". ");
            let title = sentences.next().unwrap_or_default().trim_end_matches('.').to_string();
            let rest = sentences.next().unwrap_or_default().to_string();
            let (body, why) = match rest.split_once(": ") {
                Some((a, b)) => (format!("{a}."), Some(b.to_string())),
                None => (rest, None),
            };
            let section = section.clone();
            let sec_label = section.as_deref().and_then(|s| find_section(&e.form.sections, s)).map(|s| self.s.t(s.label));
            let s_id: Option<&'static str> = section.as_deref().and_then(|s| find_section(&e.form.sections, s)).map(|s| s.id);
            let toast = glass_strong(t)
                .id("ed-toast")
                .role(Role::Alert)
                .aria_label(format!("{title}. {body}"))
                .absolute()
                .left(px(12.))
                .right(px(12.))
                .bottom(px(92.))
                .p(px(14.))
                .rounded(px(16.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .child(div().flex_none().size(px(26.)).rounded_full().bg(t.err_soft).flex().items_center().justify_center().child(icon(Icon::Close, 14., t.err)))
                        .child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).when(latin(&title), |d| d.ltr()).child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().text_size(px(12.)).line_height(px(18.)).text_color(t.fg2).child(body)))
                        .child(ghost_button("ed-toast-close", self.s.t("ui-ed-dismiss"), t).size(px(32.)).rounded(px(8.)).child(icon(Icon::Close, 14., t.muted)).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(e) = this.editor.as_mut() {
                                e.test = Test::Idle;
                            }
                            cx.notify();
                        }))),
                )
                .when(e.why, |d| d.children(why.clone().map(|w| div().when(!rtl, |d| d.ml(px(36.))).when(rtl, |d| d.mr(px(36.))).text_size(px(12.)).line_height(px(18.)).text_color(t.muted).child(w))))
                .child(
                    div()
                        .flex()
                        .gap(px(14.))
                        .when(!rtl, |d| d.ml(px(36.)))
                        .when(rtl, |d| d.mr(px(36.)))
                        .when(why.is_some(), |d| {
                            let l = self.s.t(if e.why { "ui-ed-hide-why" } else { "ui-ed-why" });
                            d.child(control("ed-why", Role::Button, l.clone(), t).aria_expanded(e.why).min_h(px(30.)).flex().items_center().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.fg2).underline().child(l).on_click(cx.listener(|this, _, _, cx| {
                                if let Some(e) = this.editor.as_mut() {
                                    e.why = !e.why;
                                }
                                cx.notify();
                            })))
                        })
                        .when_some(sec_label.zip(s_id), |d, (l, id)| {
                            let l = self.s.t_with("ui-ed-open-section", &[("section", &l)]);
                            d.child(control("ed-open-sec", Role::Button, l.clone(), t).min_h(px(30.)).flex().items_center().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.fg2).underline().child(l).on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(e) = this.editor.as_mut() {
                                    e.test = Test::Idle;
                                    e.stack = vec![Page::Section { ov: false, id }];
                                }
                                window.focus(&this.sheet_focus, cx);
                                cx.notify();
                            })))
                        }),
                );
            return Some(crate::presentation::widgets::motion::rise("ed-toast-rise", toast).into_any_element());
        }
        let overlay = e.overlay.clone()?;
        let menu = |label: String| glass_strong(t).id("ed-menu").role(Role::Menu).aria_label(label).occlude().absolute().p(px(6.)).rounded(px(14.)).flex().flex_col().shadow(vec![BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))]);
        Some(match overlay {
            Overlay::Menu => crate::presentation::widgets::motion::rise("ed-menu-rise", div()
                .absolute()
                .inset_0()
                .child(close(cx))
                .child(
                    menu(self.s.t("ui-ed-actions"))
                        .top(px(52.))
                        .when(!rtl, |d| d.right(px(52.)))
                        .when(rtl, |d| d.left(px(52.)))
                        .w(px(200.))
                        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            let at = this.menu_focus[..ED_MENU_N].iter().position(|h| h.is_focused(window)).map_or(-1, |x| x as isize);
                            let n = ED_MENU_N as isize;
                            let next = match ev.keystroke.key.as_str() {
                                "down" => (at + 1).rem_euclid(n),
                                "up" => (at - 1).rem_euclid(n),
                                "home" => 0,
                                "end" => n - 1,
                                "tab" => {
                                    this.ed_close_menu(window, cx);
                                    cx.stop_propagation();
                                    return;
                                }
                                _ => return,
                            };
                            window.focus(&this.menu_focus[next as usize], cx);
                            cx.stop_propagation();
                        }))
                        .child(item("ed-dup", Icon::Duplicate, self.s.t("ui-ed-duplicate"), t.fg).track_focus(&self.menu_focus[0]).on_click(cx.listener(|this, _, window, cx| {
                            let Some(e) = this.editor.take() else { return };
                            let mut doc = e.doc.clone();
                            doc.name = this.ed_name(cx);
                            doc.source = None;
                            this.editor = Some(e);
                            this.start_editor(doc, EdMode::Copy, cx);
                            if let Some(n) = this.editor.as_mut() {
                                n.back_to = Some(Sheet::Servers);
                            }
                            window.focus(&this.sheet_focus, cx);
                        })))
                        .child(item("ed-share", Icon::Share, self.s.t("ui-share"), t.fg).track_focus(&self.menu_focus[1]).on_click(cx.listener(|this, _, window, cx| {
                            let Some(e) = this.editor.as_mut() else { return };
                            e.overlay = None;
                            let Some(id) = e.doc.server_id.clone() else { return };
                            let row = this.store.servers.values().flatten().find(|s| s.id == id).cloned();
                            if let Some(row) = row {
                                this.open_share(super::share::ShareTarget::Server(row), false, window, cx);
                            }
                        })))
                        .child(div().h(px(1.)).mx(px(6.)).my(px(4.)).bg(flat(t).1))
                        .child(item("ed-del", Icon::Trash, self.s.t("ui-ed-delete"), t.err).track_focus(&self.menu_focus[2]).on_click(cx.listener(|this, _, window, cx| {
                            if let Some(e) = this.editor.as_mut() {
                                e.overlay = Some(Overlay::Delete);
                            }
                            window.focus(&this.sheet_focus, cx);
                            cx.notify();
                        }))),
                ))
                .into_any_element(),
            Overlay::Ctx(id) => {
                let sec = find_section(&e.form.sections, id).or_else(|| find_section(&e.ov_form.sections, id));
                let ov = find_section(&e.form.sections, id).is_none();
                let label = sec.map_or_else(String::new, |s| self.s.t(s.label));
                div()
                    .absolute()
                    .inset_0()
                    .child(close(cx))
                    .child(
                        menu(label.clone())
                            .top(px(300.))
                            .left(px(150.))
                            .w(px(220.))
                            .child(item("ed-ctx-open", Icon::ChevronRight, self.s.t("ui-ed-open"), t.fg).on_click(cx.listener(move |this, _, window, cx| this.ed_go(Some(Page::Section { ov, id }), window, cx))))
                            .child(
                                item("ed-ctx-reset", Icon::Refresh, self.s.t_with("ui-ed-reset", &[("section", &label)]), t.fg)
                                    .aria_description(self.s.t("ui-ed-reset-d"))
                                    .on_click(cx.listener(move |this, _, _, cx| this.ed_reset(id, cx))),
                            ),
                    )
                    .into_any_element()
            }
            Overlay::Delete if e.group.is_some() => self.grp_delete_dialog(cx),
            Overlay::Member(i) | Overlay::MoveTo(i) => self.grp_member_menu(overlay == Overlay::MoveTo(i), i, cx),
            Overlay::Discard | Overlay::Delete => {
                let discard = overlay == Overlay::Discard;
                let name = if e.doc.name.is_empty() { self.s.t("ui-ed-new") } else { e.doc.name.clone() };
                let (title, body, yes) = if discard {
                    (self.s.t("ui-ed-discard-q"), self.s.t_with("ui-ed-discard-d", &[("name", &name)]), self.s.t("ui-ed-discard"))
                } else {
                    (self.s.t_with("ui-delete-server-q", &[("name", &name)]), String::new(), self.s.t("ui-ed-delete"))
                };
                let (fl, bd) = flat(t);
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
                            .left(px(28.))
                            .right(px(28.))
                            .top(px(270.))
                            .p(px(20.))
                            .rounded(px(20.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .when(!body.is_empty(), |d| d.child(div().mb(px(8.)).text_size(px(13.)).line_height(px(19.5)).text_color(t.fg2).child(body)))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(control("ed-yes", Role::Button, yes.clone(), t).flex_1().min_h(px(46.)).rounded(px(13.)).border_1().border_color(bd).bg(fl).text_color(t.err).text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).flex().items_center().justify_center().child(yes).on_click(cx.listener(move |this, _, _, cx| {
                                        if discard {
                                            let back = this.editor.take().and_then(|e| e.back_to);
                                            this.sheet = back.filter(|s| *s != Sheet::Editor);
                                            cx.notify();
                                        } else {
                                            this.ed_delete(cx);
                                        }
                                    })))
                                    .child({
                                        let keep = self.s.t(if discard { "ui-ed-keep" } else { "ui-cancel" });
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
        })
    }

    /// Fixtures: FOXY_EDITOR=edit:<id>|copy:<id>|new:<protocol>, FOXY_EDITOR_PAGE=<section id or field key>,
    /// FOXY_EDITOR_OVERLAY=menu|discard|delete|ctx:<section>|errors|keygen|toast|test|sockopt|tap|list:<control id>, comma-separated.
    #[cfg(feature = "fixtures")]
    pub(super) fn open_fixture_editor(&mut self, cx: &mut Context<Self>) {
        let Ok(spec) = std::env::var("FOXY_EDITOR") else { return };
        let (mode, arg) = spec.split_once(':').unwrap_or((spec.as_str(), "1"));
        self.sheet = Some(Sheet::Servers);
        match mode {
            "new" => {
                let label = self.ports.catalog.text(&format!("protocol-{arg}"));
                let label = if label.starts_with("protocol-") { arg.to_uppercase() } else { label };
                self.sheet = Some(Sheet::Add);
                self.open_new_server(arg, &label, cx);
            }
            _ => self.open_editor(arg, mode == "copy", cx),
        }
        if let Ok(page) = std::env::var("FOXY_EDITOR_PAGE")
            && let Some(e) = self.editor.as_mut()
        {
            let ov = find_section(&e.ov_form.sections, &page).map(|s| s.id);
            let m = find_section(&e.form.sections, &page).map(|s| s.id);
            e.stack = match (m, ov) {
                (Some(id), _) => vec![Page::Section { ov: false, id }],
                (None, Some(id)) => vec![Page::Section { ov: true, id }],
                _ => path_to(&e.form.sections, &page, false).unwrap_or_default(),
            };
        }
        let overlays = std::env::var("FOXY_EDITOR_OVERLAY").unwrap_or_default();
        for overlay in overlays.split(',') {
        let Some(e) = self.editor.as_mut() else { return };
        match overlay {
            // the Sockopt sample: through Amsterdam (Trojan)
            "sockopt" => set(&mut e.doc.data, "/stream/dialer_proxy", json!(3)),
            "tap" => set(&mut e.doc.data, "/dev", json!("tap")),
            // a select's floating list open: list:<control id>, e.g. list:d/stream/domain_strategy
            o if o.starts_with("list:") => {
                e.open_list = Some(o[5..].to_string());
                e.list_n = 16;
                while self.menu_focus.len() < 16 {
                    self.menu_focus.push(cx.focus_handle());
                }
                self.popup = Some(super::panel::Popup::Editor);
            }
            "menu" => {
                e.overlay = Some(Overlay::Menu);
                while self.menu_focus.len() < ED_MENU_N {
                    self.menu_focus.push(cx.focus_handle());
                }
            }
            "discard" => {
                set(&mut e.doc.data, "/port", json!(8443));
                e.overlay = Some(Overlay::Discard);
            }
            "delete" => e.overlay = Some(Overlay::Delete),
            "errors" => {
                set(&mut e.doc.data, "/id", json!(""));
                e.issues = self.ports.catalog.validate(&e.doc.protocol, &e.doc.data).unwrap_or_default();
                e.tried = true;
            }
            "keygen" => {
                let v = self.ports.catalog.generate(Generate::KeyPair).unwrap_or_default();
                set(&mut e.doc.data, "/private_key", json!(v));
                e.keys_made = true;
            }
            "toast" => e.test = Test::Done(DraftTest::Failed { message: "diag-draft-reality".into(), section: Some("security".into()) }),
            o if o.starts_with("ctx:") => {
                let id = o[4..].to_string();
                e.overlay = find_section(&e.form.sections, &id).or_else(|| find_section(&e.ov_form.sections, &id)).map(|s| Overlay::Ctx(s.id));
            }
            _ => {}
        }
        }
        if overlays.split(',').any(|o| o == "test") {
            self.ed_test(cx);
        }
        if let Some(e) = self.editor.as_mut()
            && (overlays.contains("tap") || overlays.contains("errors"))
        {
            e.issues = self.ports.catalog.validate(&e.doc.protocol, &e.doc.data).unwrap_or_default();
            e.tried = true;
        }
    }
}

impl Editor {
    /// The copy's source name (for "Copy of X").
    fn saved_source_name(&self) -> String {
        self.doc.name.trim_end_matches(" (copy)").trim_end_matches(" (کپی)").to_string()
    }
}

/// The base document a section's fields read: the draft, or for an override section that inherits, the inherited
/// value placed at the member (so `/dns/servers` resolves).
/// The values the override pages inherit: a server's from its group, a group's from its provider and Global.
fn inherit(ports: &crate::application::ports::Ports, e: &Editor) -> Value {
    match &e.group {
        Some(g) => ports.catalog.group_inherited(g.doc.id.as_deref(), &e.doc.overrides),
        None => ports.catalog.inherited(&e.doc.group_id, &e.doc.overrides),
    }
    .unwrap_or(Value::Null)
}

fn ov_value<'a>(ov: bool, id: &str, doc: &'a Value, inherited: &Value) -> std::borrow::Cow<'a, Value> {
    if !ov || doc.get(id).is_some_and(|v| !v.is_null()) {
        return std::borrow::Cow::Borrowed(doc);
    }
    let v = inherited.pointer(&format!("/{id}/value")).cloned().unwrap_or(Value::Null);
    std::borrow::Cow::Owned(json!({ id: v }))
}

/// The tallest floating list; longer ones scroll.
const MAX_LIST_H: f32 = 320.;

fn heading(text: String, t: &Theme) -> Stateful<Div> {
    div().id(SharedString::from(format!("h-{text}"))).mt(px(10.)).mx(px(2.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).role(Role::Heading).child(text)
}

/// Text with no Persian/Arabic letters (core's English fallback) stays one LTR run in RTL.
fn latin(text: &str) -> bool {
    !text.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

fn hint_el(text: String, t: &Theme) -> Div {
    div().when(latin(&text), |d| d.ltr()).px(px(2.)).text_size(px(12.)).line_height(px(17.4)).text_color(t.muted).child(text)
}

fn note(ic: Icon, text: String, t: &Theme) -> Stateful<Div> {
    let (fl, bd) = flat(t);
    div().id(SharedString::from(format!("note-{}", text.len()))).role(Role::Note).flex().gap(px(10.)).py(px(11.)).px(px(12.)).rounded(px(12.)).bg(fl).border_1().border_color(bd).text_size(px(12.)).line_height(px(18.)).text_color(t.fg2).child(icon(ic, 15., t.fg2)).child(div().flex_1().min_w_0().child(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::module::FieldKind;

    #[test]
    fn issues_map_to_their_page() {
        let s = vec![Section::new("server", "x", vec![Field::new("/host", "x", FieldKind::text())]), Section::new("security", "y", vec![Field::new("/stream/security/sni", "y", FieldKind::text())]).page()];
        assert_eq!(path_to(&s, "/host", false), Some(vec![]));
        assert_eq!(path_to(&s, "/stream/security/sni", false), Some(vec![Page::Section { ov: false, id: "security" }]));
        assert_eq!(path_to(&s, "/nope", false), None);
    }
}

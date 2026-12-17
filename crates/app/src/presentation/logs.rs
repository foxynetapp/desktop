//! The live log sheet (opened by the "Details & logs" buttons) and the log
//! export. Lines come from `ports::Logs` (the service's log, a fixture in the fixtures build), polled once a second
//! while the sheet is open; the level filter, pause, auto-scroll and Ctrl+C copy are the viewer's. Clear deletes the
//! log itself (`Logs::clear`), so reopening the sheet or exporting starts from there too.

use std::{collections::VecDeque, time::Duration};

use foxy_core::logs::{LogLevel, rank};
use gpui::{AnyElement, BoxShadow, ClipboardItem, Context, FocusHandle, FontWeight, KeyDownEvent, Role, SharedString, Task, Toggled, Window, div, prelude::*, px, rgba};

use super::{
    panel::{Panel, Popup, Sheet},
    theme,
    widgets::{Icon, control, ghost_button, glass_strong, icon},
};

/// Lines the viewer keeps (older ones scroll away).
const KEEP: usize = 2000;
/// The level filter's options: (minimum rank, label).
pub const LEVELS: [(u8, &str); 4] = [(0, "ui-log-all"), (1, "ui-log-info-up"), (2, "ui-log-warn-up"), (3, "ui-log-errors")];

pub struct LogState {
    lines: VecDeque<(String, LogLevel, String)>,
    cursor: u64,
    pub paused: bool,
    pub follow: bool,
    /// Minimum rank shown (`LEVELS`).
    pub level: u8,
    cleared: bool,
    error: Option<String>,
    /// The sheet to go back to on close.
    back_to: Option<Sheet>,
    scroll: gpui::ScrollHandle,
    area: FocusHandle,
    pub select: FocusHandle,
    poll: Option<Task<()>>,
    /// "Copied N lines" for 2 s after Ctrl+C.
    copied: Option<(String, Task<()>)>,
    /// Id of `lines[0]`; a line keeps its id while older ones scroll away (selection anchors to it).
    first_id: u64,
    /// Text selection: (anchor, head) as (line id, byte in the line as displayed).
    sel: Option<(Pos, Pos)>,
    dragging: bool,
    /// The shown lines' text layouts from the last paint, top to bottom, for mouse hit tests.
    hits: std::rc::Rc<std::cell::RefCell<Vec<(u64, gpui::TextLayout)>>>,
}

/// Splits a line's own leading clock (`15:02:11`, Xray's `2025/01/01 15:02:11.123`, sing-box's
/// `+0000 2025-01-01 15:02:11`) from its text. Lines without one get `fallback`.
fn stamp(text: &str, fallback: &str) -> (String, String) {
    let head = &text.as_bytes()[..text.len().min(40)];
    let at = (0..head.len().saturating_sub(7)).find(|&i| {
        let w = &head[i..i + 8];
        (i == 0 || !head[i - 1].is_ascii_digit())
            && w[2] == b':'
            && w[5] == b':'
            && [0, 1, 3, 4, 6, 7].iter().all(|&k| w[k].is_ascii_digit())
            && head[..i].iter().all(|c| c.is_ascii_digit() || b" /-+T".contains(c))
    });
    match at {
        Some(i) => {
            let rest = text[i + 8..].trim_start_matches(|c: char| c == '.' || c == ',' || c.is_ascii_digit());
            (text[i..i + 8].to_string(), rest.trim_start().to_string())
        }
        None => (fallback.to_string(), text.to_string()),
    }
}

#[test]
fn stamps() {
    assert_eq!(stamp("15:02:11 tun0 up", "x"), ("15:02:11".into(), "tun0 up".into()));
    assert_eq!(stamp("2025/01/01 15:02:11.123456 [Info] ok", "x"), ("15:02:11".into(), "[Info] ok".into()));
    assert_eq!(stamp("+0000 2025-01-01 15:02:11 INFO ok", "x"), ("15:02:11".into(), "INFO ok".into()));
    assert_eq!(stamp("route 10:20:30:40 something", "x"), ("x".into(), "route 10:20:30:40 something".into()));
    assert_eq!(stamp("hi", "x"), ("x".into(), "hi".into()));
}

fn level_name(l: LogLevel) -> &'static str {
    match rank(l) {
        0 => "DEBUG",
        1 => "INFO",
        2 => "WARN",
        _ => "ERROR",
    }
}

/// A place in the log: (line id, byte offset in the line as displayed).
type Pos = (u64, usize);

/// One log line as shown and selected: time (8 columns, blank when none), level (5) and the message, so the mono
/// columns stay aligned in a single selectable run.
fn display(tm: &str, lv: LogLevel, text: &str) -> String {
    format!("{tm:8} {:5} {text}", level_name(lv))
}
const LEVEL_AT: usize = 9;
const TEXT_AT: usize = 15;

/// `i` moved back onto a char boundary of `s` (and into it): hit tests and fixed columns are byte offsets.
fn floor(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The selected bytes of line `id` (text `s`), if any, on char boundaries; `a` is the earlier end.
fn sel_range((a, b): (Pos, Pos), id: u64, s: &str) -> Option<std::ops::Range<usize>> {
    if id < a.0 || id > b.0 {
        return None;
    }
    let start = if id == a.0 { floor(s, a.1) } else { 0 };
    let end = if id == b.0 { floor(s, b.1) } else { s.len() };
    (start < end).then_some(start..end)
}

/// The highlighted text exactly (one line per selected line) and how many lines it touches.
fn sel_text(lines: &[(u64, String)], sel: (Pos, Pos)) -> (String, usize) {
    let (a, b) = if sel.0 <= sel.1 { sel } else { (sel.1, sel.0) };
    let parts: Vec<&str> = lines.iter().filter_map(|(id, s)| sel_range((a, b), *id, s).map(|r| &s[r])).collect();
    (parts.join("\n"), parts.len())
}

/// The word (non-space run) around byte `at`.
fn word_at(s: &str, at: usize) -> std::ops::Range<usize> {
    let at = floor(s, at);
    let start = s[..at].rfind(char::is_whitespace).map_or(0, |i| i + 1);
    let end = s[at..].find(char::is_whitespace).map_or(s.len(), |i| at + i);
    start..end
}

#[test]
fn selection_multibyte_and_past_the_end() {
    // Persian, an em dash and box drawing: every offset inside a char snaps back; past the end clamps
    let l = display("۱۵:۰۲:۱۱", LogLevel::Info, "اتصال — ok ╭─╮");
    let lines = vec![(1, l.clone()), (2, "ab".to_string())];
    for a in 0..l.len() + 5 {
        for b in [a, a + 1, a + 3, l.len() + 9] {
            let (text, _) = sel_text(&lines, ((1, a), (2, b)));
            assert!(text.len() <= l.len() + 3);
            let r = word_at(&l, a);
            assert!(r.start <= r.end && r.end <= l.len());
        }
        assert!(sel_range(((1, a), (1, a + 2)), 1, &l).is_none_or(|r| l.get(r).is_some()));
    }
    assert_eq!(sel_text(&lines, ((2, 1), (2, 99))).0, "b");
    assert!(floor(&l, LEVEL_AT) <= LEVEL_AT);
}

#[test]
fn selection_text() {
    let lines = vec![(4, "15:02:11 INFO  tun up".to_string()), (5, "         WARN  slow".to_string()), (6, "x".to_string())];
    // backwards drag from line 5 col 9 to line 4 col 15: "tun up" then "         " (line 5 up to col 9)
    assert_eq!(sel_text(&lines, ((5, 9), (4, 15))), ("tun up\n         ".to_string(), 2));
    assert_eq!(sel_text(&lines, ((4, 0), (4, 8))), ("15:02:11".to_string(), 1));
    assert_eq!(sel_text(&lines, ((4, 3), (4, 3))).1, 0);
    assert_eq!(sel_range(((4, 2), (6, 1)), 5, &"x".repeat(19)), Some(0..19));
    assert_eq!(&lines[0].1[word_at(&lines[0].1, 17)], "tun");
    assert_eq!(display("", LogLevel::Warn, "slow"), "         WARN  slow");
}

impl Panel {
    fn log_hit(&self, p: gpui::Point<gpui::Pixels>) -> Option<Pos> {
        let hits = self.logs.as_ref()?.hits.borrow();
        for (id, lay) in hits.iter() {
            let b = lay.bounds();
            if p.y < b.bottom() {
                if p.y < b.top() {
                    return Some((*id, 0));
                }
                return Some((*id, lay.index_for_position(p).unwrap_or_else(|i| i)));
            }
        }
        hits.last().map(|(id, lay)| (*id, lay.len()))
    }

    fn log_line(&self, id: u64) -> Option<String> {
        let l = self.logs.as_ref()?;
        let (t, lv, x) = l.lines.get(id.checked_sub(l.first_id)? as usize)?;
        Some(display(t, *lv, x))
    }

    fn log_mouse_down(&mut self, ev: &gpui::MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.log_hit(ev.position) else { return };
        let word = (ev.click_count == 2).then(|| self.log_line(p.0).map(|s| word_at(&s, p.1))).flatten();
        let Some(l) = self.logs.as_mut() else { return };
        window.focus(&l.area, cx);
        l.sel = match word {
            // a double-click on blank space selects nothing
            Some(ref w) if w.is_empty() => None,
            Some(ref w) => Some(((p.0, w.start), (p.0, w.end))),
            None => Some((p, p)),
        };
        l.dragging = word.is_none();
        cx.notify();
    }

    fn log_mouse_move(&mut self, ev: &gpui::MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.logs.as_ref().is_some_and(|l| l.dragging) {
            return;
        }
        if ev.pressed_button != Some(gpui::MouseButton::Left) {
            self.logs.as_mut().map(|l| l.dragging = false);
            return;
        }
        let hit = self.log_hit(ev.position);
        let Some(l) = self.logs.as_mut() else { return };
        // a real drag (or an edge scroll) turns Auto-scroll off; 1 px of click jitter doesn't
        let b = l.scroll.bounds();
        let step = if ev.position.y < b.top() + px(12.) { -16. } else if ev.position.y > b.bottom() - px(12.) { 16. } else { 0. };
        if step != 0. {
            l.follow = false;
            let y = (-f32::from(l.scroll.offset().y) + step).clamp(0., f32::from(l.scroll.max_offset().y));
            l.scroll.set_offset(gpui::point(px(0.), px(-y)));
        }
        if let (Some(h), Some((anchor, head))) = (hit, l.sel.as_mut()) {
            *head = h;
            if *anchor != h {
                l.follow = false;
            }
        }
        cx.notify();
    }

    fn log_mouse_up(&mut self, cx: &mut Context<Self>) {
        let Some(l) = self.logs.as_mut() else { return };
        if std::mem::take(&mut l.dragging) && l.sel.is_some_and(|(a, h)| a == h) {
            // a plain click clears
            l.sel = None;
        }
        cx.notify();
    }

    /// Esc clears a selection before it closes the sheet. True when it did.
    pub(super) fn log_unselect(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(l) = self.logs.as_mut().filter(|l| l.sel.is_some()) else { return false };
        l.sel = None;
        cx.notify();
        true
    }

    /// Shift+Up/Down/Home/End: whole lines, from the bottom visible line when nothing is selected.
    fn log_extend(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let shown: Vec<(u64, usize)> = self.log_shown().iter().map(|(id, t, lv, x)| (*id, display(t, *lv, x).len())).collect();
        let Some(l) = self.logs.as_mut() else { return false };
        if shown.is_empty() {
            return false;
        }
        if !matches!(key, "up" | "down" | "home" | "end") {
            return false;
        }
        let idx = |id: u64| shown.iter().position(|s| s.0 == id);
        let (anchor, head) = match l.sel.and_then(|(a, h)| Some((idx(a.0)?, idx(h.0)?))) {
            Some(x) => x,
            None => {
                let bottom = l.scroll.bounds().bottom();
                let v = l.hits.borrow().iter().rev().find(|(_, lay)| lay.bounds().top() < bottom).and_then(|(id, _)| idx(*id)).unwrap_or(shown.len() - 1);
                // the first Shift+Up/Down selects just the bottom visible line
                let line = shown[v];
                if matches!(key, "up" | "down") {
                    l.sel = Some(((line.0, 0), (line.0, line.1)));
                    l.follow = false;
                    cx.notify();
                    return true;
                }
                (v, v)
            }
        };
        let head = match key {
            "up" => head.saturating_sub(1),
            "down" => (head + 1).min(shown.len() - 1),
            "home" => 0,
            "end" => shown.len() - 1,
            _ => shown.len() - 1,
        };
        let (a, h) = (shown[anchor], shown[head]);
        l.sel = Some(if head < anchor { ((a.0, a.1), (h.0, 0)) } else { ((a.0, 0), (h.0, h.1)) });
        l.follow = false;
        // keep the head line in view (Home/End go to the ends)
        let (y, max, area) = (-f32::from(l.scroll.offset().y), f32::from(l.scroll.max_offset().y), l.scroll.bounds());
        let to = match key {
            "home" => 0.,
            "end" => max,
            _ => l.hits.borrow().iter().find(|(id, _)| *id == h.0).map_or(y, |(_, lay)| {
                let b = lay.bounds();
                if b.top() < area.top() { y - f32::from(area.top() - b.top()) } else if b.bottom() > area.bottom() { y + f32::from(b.bottom() - area.bottom()) } else { y }
            }),
        };
        l.scroll.set_offset(gpui::point(px(0.), px(-to.clamp(0., max))));
        cx.notify();
        true
    }

    /// Opens the live log over whatever is showing (it goes back there on close).
    pub(super) fn open_logs(&mut self, cx: &mut Context<Self>) {
        if self.sheet == Some(Sheet::Logs) {
            return;
        }
        self.popup = None;
        self.logs = Some(LogState {
            lines: VecDeque::new(),
            cursor: u64::MAX,
            paused: false,
            follow: true,
            level: 0,
            cleared: false,
            error: None,
            back_to: self.sheet,
            scroll: gpui::ScrollHandle::new(),
            area: cx.focus_handle().tab_stop(true).tab_index(1),
            select: cx.focus_handle().tab_stop(true).tab_index(1),
            poll: None,
            copied: None,
            first_id: 0,
            sel: None,
            dragging: false,
            hits: Default::default(),
        });
        self.sheet = Some(Sheet::Logs);
        self.log_poll(cx);
        cx.notify();
    }

    pub(super) fn close_logs(&mut self, cx: &mut Context<Self>) {
        if let Some(l) = self.logs.take() {
            self.sheet = l.back_to;
        }
        cx.notify();
    }

    /// Fetches now, then about once a second until the sheet closes. Paused: no fetches, the cursor waits.
    fn log_poll(&mut self, cx: &mut Context<Self>) {
        let Some(logs) = self.ports.logs.clone() else {
            if let Some(l) = self.logs.as_mut() {
                l.error = Some(self.s.t("ui-log-none"));
            }
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(after)) = this.update(cx, |this, _| this.logs.as_ref().map(|l| (!l.paused).then_some(l.cursor))) else { break };
                if let Some(after) = after {
                    let lg = logs.clone();
                    let r = cx.background_spawn(async move { lg.fetch(after) }).await;
                    if this.update(cx, |this, cx| this.log_take(after, r, cx)).is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        });
        if let Some(l) = self.logs.as_mut() {
            l.poll = Some(task);
        }
    }

    /// A fetch from `after`; dropped when the cursor moved meanwhile (Clear while it was on its way).
    fn log_take(&mut self, after: u64, r: anyhow::Result<(Vec<foxy_ipc::LogLine>, u64)>, cx: &mut Context<Self>) {
        let fail = self.s.t("ui-log-fail");
        let Some(l) = self.logs.as_mut().filter(|l| l.cursor == after) else { return };
        match r {
            Ok((lines, next)) => {
                // backlog from before the sheet opened has no arrival time; live lines get now
                let now = if l.cursor == u64::MAX { String::new() } else { crate::infrastructure::os::local_hms() };
                // a read error is over; a failed Clear stays on screen
                if l.error.as_ref().is_some_and(|e| e.starts_with(&fail)) {
                    l.error = None;
                }
                l.cursor = next;
                l.cleared &= lines.is_empty();
                for x in lines {
                    let (t, text) = stamp(&x.text, &now);
                    l.lines.push_back((t, x.level, text));
                }
                while l.lines.len() > KEEP {
                    l.lines.pop_front();
                    l.first_id += 1;
                }
                // fixtures: FOXY_LOG_SEL=<first line>,<last line> selects from the first line's message to mid last line
                #[cfg(feature = "fixtures")]
                if let Some((a, b)) = std::env::var("FOXY_LOG_SEL").ok().and_then(|v| v.split_once(',').and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))))
                    && l.sel.is_none()
                    && (b as usize) < l.lines.len()
                {
                    l.sel = Some(((a, TEXT_AT), (b, TEXT_AT + 6)));
                }
                // a selection whose start scrolled away keeps its part that is still here
                if let Some((a, h)) = l.sel.as_mut() {
                    for p in [a, h] {
                        if p.0 < l.first_id {
                            *p = (l.first_id, 0);
                        }
                    }
                }
                if l.follow {
                    l.scroll.scroll_to_bottom();
                }
            }
            Err(e) => l.error = Some(format!("{fail} {e:#}")),
        }
        cx.notify();
    }

    /// Clear: deletes the log (every file), then empties the viewer, which goes on from the new log's start.
    fn clear_logs(&mut self, cx: &mut Context<Self>) {
        let Some(logs) = self.ports.logs.clone() else { return };
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { logs.clear() }).await;
            let _ = this.update(cx, |this, cx| {
                let fail = r.as_ref().err().map(|e| this.s.t_with("ui-log-clear-fail", &[("error", &format!("{e:#}"))]));
                this.log_update(cx, |l| match fail {
                    Some(f) => l.error = Some(f),
                    None => {
                        l.first_id += l.lines.len() as u64;
                        l.lines.clear();
                        l.cursor = 0;
                        l.cleared = true;
                        l.sel = None;
                        l.error = None;
                    }
                })
            });
        })
        .detach();
    }

    /// The lines the filter shows, with their ids.
    fn log_shown(&self) -> Vec<(u64, String, LogLevel, String)> {
        self.logs.as_ref().map_or_else(Vec::new, |l| {
            (l.first_id..).zip(&l.lines).filter(|(_, x)| rank(x.1) >= l.level).map(|(id, (t, lv, x))| (id, t.clone(), *lv, x.clone())).collect()
        })
    }

    fn log_update(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut LogState)) {
        if let Some(l) = self.logs.as_mut() {
            f(l);
            if l.follow {
                l.scroll.scroll_to_bottom();
            }
        }
        cx.notify();
    }

    pub(super) fn pick_log_level(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let lv = key.parse().unwrap_or(0);
        self.log_update(cx, |l| {
            l.level = lv;
            l.sel = None;
        });
        self.close_popup(window, cx);
    }

    /// Ctrl+C copies the lines shown; arrows, PageUp/PageDown and Home/End scroll the log.
    fn log_keys(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = &k.modifiers;
        if m.control && !m.alt && !m.shift && k.key == "a" {
            let shown = self.log_shown();
            if let (Some(l), Some(first), Some(last)) = (self.logs.as_mut(), shown.first(), shown.last()) {
                l.sel = Some(((first.0, 0), (last.0, display(&last.1, last.2, &last.3).len())));
                l.follow = false;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if m.shift && !m.control && !m.alt && self.log_extend(k.key.as_str(), cx) {
            cx.stop_propagation();
            return;
        }
        if m.control && !m.alt && !m.shift && k.key == "c" {
            let sel = self.logs.as_ref().and_then(|l| l.sel);
            let shown = self.log_shown();
            let (text, note) = match sel.map(|s| sel_text(&shown.iter().map(|(id, t, lv, x)| (*id, display(t, *lv, x))).collect::<Vec<_>>(), s)) {
                // a selection copies exactly what is highlighted
                Some((text, n)) if n > 0 => {
                    let note = if n > 1 { self.s.t_with("ui-log-copied", &[("count", &n.to_string())]) } else { self.s.t("ui-log-copied-sel") };
                    (text, note)
                }
                _ => {
                    let lines: Vec<String> = shown.iter().map(|(_, t, lv, x)| format!("{t}\t{}\t{x}", level_name(*lv)).trim_start().to_string()).collect();
                    let note = self.s.t_with("ui-log-copied", &[("count", &lines.len().to_string())]);
                    (lines.join("\n"), note)
                }
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(l) = this.logs.as_mut() {
                        l.copied = None;
                    }
                    cx.notify();
                });
            });
            if let Some(l) = self.logs.as_mut() {
                l.copied = Some((note, task));
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let Some(l) = self.logs.as_ref() else { return };
        if m.control || m.alt {
            return;
        }
        let y = -f32::from(l.scroll.offset().y);
        let max = f32::from(l.scroll.max_offset().y);
        let to = match k.key.as_str() {
            "down" => y + 40.,
            "up" => y - 40.,
            "pagedown" => y + 400.,
            "pageup" => y - 400.,
            "home" => 0.,
            "end" => max,
            _ => return,
        };
        l.scroll.set_offset(gpui::point(px(0.), px(-to.clamp(0., max))));
        if to < max {
            self.log_update(cx, |l| l.follow = false);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Export logs: the save dialog (in the fixtures build `%TEMP%\foxy-fixture-save\foxy.log`), then the whole
    /// log with secrets and server hosts hidden, and public addresses masked when Settings says so.
    pub(super) fn export_logs(&mut self, cx: &mut Context<Self>) {
        let Some(logs) = self.ports.logs.clone() else {
            self.log_note = Some((self.s.t("ui-log-none"), true));
            cx.notify();
            return;
        };
        let mask = match self.editor.as_ref().filter(|e| e.settings.is_some()) {
            Some(e) => e.doc.data["mask_ips"] != false,
            None => self.ports.catalog.settings().map_or(true, |(v, _)| v["mask_ips"] != false),
        };
        let hosts = self.ports.catalog.server_hosts();
        let write = move |path: std::path::PathBuf| -> anyhow::Result<std::path::PathBuf> {
            logs.export(&path, &hosts)?;
            if mask {
                // never leave the unmasked file behind
                let r = std::fs::read_to_string(&path).and_then(|t| std::fs::write(&path, super::editor::mask_ips(&t)));
                if let Err(e) = r {
                    let _ = std::fs::remove_file(&path);
                    return Err(e.into());
                }
            }
            Ok(path)
        };
        let rx = if cfg!(feature = "fixtures") {
            let dir = std::env::temp_dir().join("foxy-fixture-save");
            let _ = std::fs::create_dir_all(&dir);
            let (tx, rx) = futures::channel::oneshot::channel();
            let _ = tx.send(Ok(Some(dir.join("foxy.log"))));
            rx
        } else {
            let dir = std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
            cx.prompt_for_new_path(&dir, Some("foxy.log"))
        };
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let r = cx.background_spawn(async move { write(path) }).await;
                let _ = this.update(cx, |this, cx| {
                    let note = match r {
                        Ok(p) => (this.s.t_with("ui-log-exported", &[("file", &p.file_name().unwrap_or_default().to_string_lossy())]), false),
                        Err(e) => (this.s.t_with("ui-log-export-fail", &[("error", &format!("{e:#}"))]), true),
                    };
                    match this.editor.as_mut().filter(|e| e.settings.is_some() && this.sheet == Some(Sheet::Editor)) {
                        Some(e) if note.1 => e.error = Some(note.0),
                        _ => this.log_note = Some(note),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Open logs folder: the service's folder in the install folder, else the fallback (dev builds). The fixtures
    /// build never starts Explorer (tests stay off screen).
    pub(super) fn open_logs_folder(&mut self, cx: &mut Context<Self>) {
        match crate::infrastructure::ui_log::open_dir() {
            Ok(p) if cfg!(feature = "fixtures") => eprintln!("open logs folder: {}", p.display()),
            Ok(p) => cx.open_with_system(&p),
            Err(e) => {
                let msg = self.s.t_with("ui-log-folder-fail", &[("error", &format!("{e:#}"))]);
                match self.editor.as_mut().filter(|e| e.settings.is_some() && self.sheet == Some(Sheet::Editor)) {
                    Some(e) => e.error = Some(msg),
                    None => self.log_note = Some((msg, true)),
                }
            }
        }
        cx.notify();
    }

    /// The level filter's listbox, under its combobox.
    fn log_popup(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let rtl = self.s.rtl();
        let items = self.popup_items(Popup::LogLevel);
        let menu = glass_strong(t)
            .id("log-level-list")
            .key_context("Popup")
            .role(Role::ListBox)
            .aria_label(self.s.t("ui-log-level"))
            .occlude()
            .absolute()
            .top(px(58.))
            .w(px(184.))
            .when(rtl, |d| d.left(px(132.)))
            .when(!rtl, |d| d.right(px(132.)))
            .p(px(6.))
            .rounded(px(12.))
            .shadow(vec![BoxShadow::new(px(0.), px(16.), rgba(0x00000073)).blur_radius(px(40.))])
            .flex()
            .flex_col()
            .children(items.into_iter().enumerate().map(|(i, (key, label, on))| {
                let hover = t.flat;
                control(("log-lv", i), Role::ListBoxOption, label.clone(), t)
                    .track_focus(&self.menu_focus[i])
                    .aria_selected(on)
                    .hover_style(move |s| s.bg(hover))
                    .when(on, |d| d.bg(t.flat_hover))
                    .min_h(px(34.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().child(label))
                    .when(on, |d| d.child(icon(Icon::Check, 14., t.fg)))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick_log_level(&key, window, cx)))
            }));
        div()
            .absolute()
            .inset_0()
            .child(div().id("log-popup-away").absolute().inset_0().aria_hidden().on_click(cx.listener(|this, _, window, cx| this.close_popup(window, cx))))
            .child(super::widgets::motion::rise("log-popup-rise", menu))
            .into_any_element()
    }

    pub(super) fn log_sheet(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.log_shown();
        let Some(l) = self.logs.as_ref() else { return div().into_any_element() };
        let t = &self.theme;
        let s = &self.s;
        let title = s.t("ui-log-title");
        let sans = if s.rtl() { theme::SANS_FA } else { theme::SANS };
        let (paused, follow, cleared, level) = (l.paused, l.follow, l.cleared, l.level);
        let (sel, hits) = (l.sel.map(|(a, h)| if a <= h { (a, h) } else { (h, a) }), l.hits.clone());
        hits.borrow_mut().clear();
        let lv_label = s.t(LEVELS.iter().find(|x| x.0 == level).map_or("ui-log-all", |x| x.1));
        let tool = |id: &'static str, label: String| {
            control(id, Role::Button, label, t)
                .size(px(34.))
                .rounded(px(10.))
                .border_1()
                .bg(rgba(0x7f8ca01a))
                .border_color(rgba(0x7f8ca033))
                .flex()
                .items_center()
                .justify_center()
        };
        let toggled = |on: bool| if on { Toggled::True } else { Toggled::False };
        let level_color = |lv: LogLevel| match rank(lv) {
            3 => t.err,
            2 => t.warn,
            1 => t.fg2,
            _ => t.muted,
        };
        let empty = if cleared { s.t("ui-log-cleared") } else { s.t("ui-log-nothing") };
        let lines_label = s.t("ui-log-copy-hint");
        let scrim = if t.reduced_transparency { div().bg(t.scrim) } else { div().bg(t.scrim).backdrop_blur(px(6.)) };
        let popup = (self.popup == Some(Popup::LogLevel)).then(|| self.log_popup(cx));
        let rtl = s.rtl();
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .id("log-title")
                    .role(Role::Heading)
                    .aria_label(if paused { format!("{title}, {}", s.t("ui-log-paused")) } else { title.clone() })
                    .flex_1()
                    .flex()
                    .items_center()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.clone())
                    .when(paused, |d| {
                        d.child(
                            div()
                                .when(s.rtl(), |d| d.mr(px(6.)))
                                .when(!s.rtl(), |d| d.ml(px(6.)))
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .px(px(7.))
                                .py(px(1.))
                                .rounded(px(999.))
                                .bg(t.warn_soft)
                                .text_color(t.warn)
                                .child(s.t("ui-log-paused")),
                        )
                    }),
            )
            .child(
                control("log-level", Role::ComboBox, format!("{}: {lv_label}", s.t("ui-log-level")), t)
                    .track_focus(&l.select)
                    .aria_expanded(popup.is_some())
                    .h(px(34.))
                    .px(px(8.))
                    .when(rtl, |d| d.ml(px(2.)))
                    .when(!rtl, |d| d.mr(px(2.)))
                    .rounded(px(10.))
                    .border_1()
                    .bg(rgba(0x7f8ca01a))
                    .border_color(rgba(0x7f8ca033))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .child(lv_label)
                    .child(icon(Icon::ChevronDown, 12., t.fg2))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_popup(Popup::LogLevel, window, cx))),
            )
            .child(tool("log-clear", s.t("ui-log-clear")).child(icon(Icon::Trash, 15., t.fg2)).on_click(cx.listener(|this, _, _, cx| this.clear_logs(cx))))
            .child(
                tool("log-pause", s.t("ui-log-pause"))
                    .aria_toggled(toggled(paused))
                    .when(paused, |d| d.bg(t.warn_soft).border_color(t.warn))
                    .child(icon(Icon::Pause, 15., if paused { t.warn } else { t.fg2 }))
                    .on_click(cx.listener(|this, _, _, cx| this.log_update(cx, |l| l.paused = !l.paused))),
            )
            .child(
                tool("log-follow", s.t("ui-log-follow"))
                    .aria_toggled(toggled(follow))
                    .when(follow, |d| d.bg(t.brand_soft).border_color(t.brand))
                    .child(icon(Icon::Follow, 15., if follow { t.brand_fg } else { t.fg2 }))
                    .on_click(cx.listener(|this, _, _, cx| this.log_update(cx, |l| l.follow = !l.follow))),
            )
            .child(tool("log-folder", s.t("ui-log-open-folder")).child(icon(Icon::Folder, 15., t.fg2)).on_click(cx.listener(|this, _, _, cx| this.open_logs_folder(cx))))
            .child(
                ghost_button("log-close", s.t("ui-log-close"), t)
                    .track_focus(&self.sheet_focus)
                    .size(px(36.))
                    .when(rtl, |d| d.mr(px(2.)))
                    .when(!rtl, |d| d.ml(px(2.)))
                    .rounded(px(10.))
                    .child(icon(Icon::Close, 18., t.fg))
                    .on_click(cx.listener(|this, _, _, cx| this.close_logs(cx))),
            );
        let area = div()
            .id("log-lines")
            .role(Role::Log)
            .aria_live(gpui::accesskit::Live::Off)
            .aria_label(title.clone())
            .aria_description(lines_label)
            .aria_keyshortcuts("Control+C Control+A")
            .track_focus(&l.area)
            .tab_index(1)
            .focus_visible_style({
                let f = t.focus;
                move |st| st.ring_2().ring_color(f)
            })
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.log_keys(ev, cx)))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| this.log_mouse_down(ev, window, cx)))
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| this.log_mouse_move(ev, cx)))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| this.log_mouse_up(cx)))
            .cursor_text()
            .on_scroll_wheel(cx.listener(|this, ev: &gpui::ScrollWheelEvent, _, cx| {
                if f32::from(ev.delta.pixel_delta(px(16.)).y) > 0. && this.logs.as_ref().is_some_and(|l| l.follow) {
                    this.log_update(cx, |l| l.follow = false);
                }
            }))
            .ltr()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&l.scroll)
            .py(px(10.))
            .px(px(12.))
            .rounded(px(12.))
            .bg(rgba(0x0000002e))
            .border_1()
            .border_color(rgba(0x7f8ca029))
            .flex()
            .flex_col()
            .gap(px(3.))
            .font_family(theme::MONO)
            .text_size(px(11.))
            .line_height(px(16.5))
            .children(l.error.clone().map(|e| div().id("log-error").role(Role::Alert).aria_label(e.clone()).font_family(sans).text_size(px(12.)).text_color(t.err).child(e)))
            .when(shown.is_empty() && l.error.is_none(), |d| d.child(div().w_full().when(rtl, |d| d.rtl().text_right()).font_family(sans).text_size(px(12.)).text_color(t.muted).child(empty)))
            .children(shown.into_iter().enumerate().map(|(i, (id, tm, lv, text))| {
                let line = display(&tm, lv, &text);
                let len = line.len();
                // colour runs (time, level, message), split where the selection starts and ends
                let (lv_at, tx_at) = (floor(&line, LEVEL_AT), floor(&line, TEXT_AT));
                let base = [(0..lv_at, t.muted, false), (lv_at..tx_at, level_color(lv), true), (tx_at..len, t.fg2, false)];
                let sel = sel.and_then(|s| sel_range(s, id, &line));
                let mut runs = Vec::new();
                for (r, color, bold) in base {
                    let cut = |x: usize| x.clamp(r.start, r.end);
                    let (a, b) = sel.as_ref().map_or((r.end, r.end), |s| (cut(s.start), cut(s.end)));
                    for (part, on) in [(r.start..a, false), (a..b, true), (b..r.end, false)] {
                        if part.is_empty() {
                            continue;
                        }
                        runs.push((part, gpui::HighlightStyle {
                            // selected: inverse fg2 / bg in both themes; level colours drop
                            color: Some(theme::Theme::hsla(if on { t.bg } else { color })),
                            background_color: on.then(|| theme::Theme::hsla(t.fg2)),
                            font_weight: bold.then_some(FontWeight::SEMIBOLD),
                            ..Default::default()
                        }));
                    }
                }
                let styled = gpui::StyledText::new(line).with_highlights(runs);
                let layout = styled.layout().clone();
                let hits = hits.clone();
                div()
                    .id(("log-line", i))
                    .role(Role::Paragraph)
                    .aria_label(SharedString::from(format!("{tm} {} {text}", level_name(lv)).trim_start().to_string()))
                    .relative()
                    // a flex item, so the text is measured as its own element (a block's text is inline content,
                    // whose TextLayout is never measured: hit tests then panicked)
                    .flex()
                    .flex_col()
                    .whitespace_normal()
                    .child(styled)
                    // records the laid-out text for mouse hit tests (after the text's own prepaint)
                    .child(gpui::canvas(move |_, _, _| hits.borrow_mut().push((id, layout)), |_, _, _, _| {}).absolute().size_0())
            }));
        div()
            .absolute()
            .inset_0()
            .child(scrim.id("log-scrim").absolute().inset_0().top(px(-24.)).aria_hidden().on_click(cx.listener(|this, _, _, cx| this.close_logs(cx))))
            .child(
                glass_strong(t)
                    .id("log-sheet")
                    .role(Role::Dialog)
                    .aria_label(title)
                    .aria_modal(true)
                    .occlude()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    // 720 px content box + 1 px borders
                    .h(px(722.))
                    .rounded_t(px(22.))
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().flex().flex_col().gap(px(10.)).pt(px(14.)).px(px(12.)).pb(px(16.)).child(header).child(area))
                    .children(l.copied.as_ref().map(|(n, _)| {
                        div()
                            .id("log-copied")
                            .role(Role::Status)
                            .aria_label(n.clone())
                            .absolute()
                            .bottom(px(28.))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(div().px(px(12.)).py(px(6.)).rounded(px(999.)).bg(t.raised).border_1().border_color(t.border).text_size(px(12.)).child(n.clone()))
                    }))
                    .children(popup),
            )
            .into_any_element()
    }
}

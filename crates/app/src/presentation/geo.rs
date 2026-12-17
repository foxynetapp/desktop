//! Provider geo files: a new subscription's downloads in the Add sheet's subscription card, the updates core's
//! `due` asks for (a toast while they run), and the dialog for a first download that failed.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{AnyElement, Context, Div, FontWeight, Role, div, prelude::*, px, rgba};

use super::{
    add_sheet::flat,
    panel::{Panel, Sheet},
    widgets::{control, glass_strong},
};
use crate::application::model::ImportPreview;

#[derive(Clone, Debug, PartialEq)]
pub enum GeoDl {
    Waiting,
    /// Bytes read, and the length when the server sent one.
    Running(u64, Option<u64>),
    /// Downloaded before Add; registered once the subscription exists.
    Fetched,
    Done,
    Failed(String),
}

pub type GeoState = Arc<Mutex<HashMap<String, GeoDl>>>;

/// The routing-file update toast: the download's percent (when the length is known), the rule sets being made
/// (done, total), or the failure (the previous files stay in use).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GeoToast {
    Updating(Option<u8>),
    Processing(usize, usize),
    Failed,
}
/// Prefetched responses waiting for Add, by URL.
pub type GeoPre = Arc<Mutex<HashMap<String, foxy_core::io_spec::HttpResponse>>>;
/// Bumped on cancel: downloads of an older generation drop what they get.
pub type GeoGen = Arc<AtomicU64>;

fn file_of(url: &str) -> String {
    let f = url.rsplit('/').next().unwrap_or(url);
    f.split('?').next().unwrap_or(f).to_string()
}

impl Panel {
    /// The previewed subscription's geo files start downloading as soon as the preview finds them (kept in memory:
    /// core takes a file only once a subscription names it). Another preview drops the other downloads.
    pub(super) fn prefetch_geo(&mut self, cx: &mut Context<Self>) {
        if self.geo_group.is_some() {
            return;
        }
        let urls: Vec<String> = match &self.store.preview {
            ImportPreview::Subscription(sp) => sp.geo.iter().filter(|u| !self.ports.catalog.geo_downloaded(u)).cloned().collect(),
            _ => Vec::new(),
        };
        if urls == self.geo_urls {
            return;
        }
        self.cancel_geo();
        self.geo_urls = urls.clone();
        if !urls.is_empty() {
            self.download_geo(urls, cx);
        }
    }

    /// The sheet closed without Add, or the preview changed: the prefetched files are dropped.
    pub(super) fn cancel_geo(&mut self) {
        self.geo_gen.fetch_add(1, Ordering::AcqRel);
        let (mut dl, mut pre) = (self.geo_dl.lock().unwrap(), self.geo_pre.lock().unwrap());
        for u in self.geo_urls.drain(..) {
            dl.remove(&u);
            pre.remove(&u);
        }
    }

    /// Downloads `urls` one after another on the background executor, redrawing while they run; after Add each
    /// one is registered as it arrives.
    pub(super) fn download_geo(&mut self, urls: Vec<String>, cx: &mut Context<Self>) {
        let state = self.geo_dl.clone();
        let pre = self.geo_pre.clone();
        let gen_ = self.geo_gen.clone();
        let mine = gen_.load(Ordering::Acquire);
        {
            let mut m = state.lock().unwrap();
            for u in &urls {
                m.insert(u.clone(), GeoDl::Waiting);
            }
        }
        let ports = self.ports.clone();
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        cx.background_spawn(async move {
            let live = || gen_.load(Ordering::Acquire) == mine;
            for u in urls {
                if !live() {
                    break;
                }
                state.lock().unwrap().insert(u.clone(), GeoDl::Running(0, None));
                let r = ports.catalog.download_geo(&u, None, &|read, total| {
                    if live() {
                        state.lock().unwrap().insert(u.clone(), GeoDl::Running(read, total));
                    }
                });
                if !live() {
                    break;
                }
                match r {
                    // not "Done" for an error page: core would reject it after Add
                    Ok(resp) if !(200..300).contains(&resp.status) => {
                        eprintln!("geo prefetch {u}: HTTP {}", resp.status);
                        state.lock().unwrap().insert(u, GeoDl::Failed(format!("HTTP {}", resp.status)));
                    }
                    Ok(resp) => {
                        pre.lock().unwrap().insert(u.clone(), resp);
                        state.lock().unwrap().insert(u, GeoDl::Fetched);
                    }
                    Err(e) => {
                        eprintln!("geo prefetch {u}: {e:#}");
                        state.lock().unwrap().insert(u, GeoDl::Failed(format!("{e:#}")));
                    }
                }
            }
            finished.store(true, Ordering::Release);
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let last = done.load(Ordering::Acquire);
                let alive = this
                    .update(cx, |this, cx| {
                        this.geo_commit_ready(cx);
                        cx.notify();
                    })
                    .is_ok();
                if last || !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// After Add: core checks and registers every downloaded file.
    pub(super) fn geo_commit_ready(&mut self, cx: &mut Context<Self>) {
        if self.geo_group.is_none() {
            return;
        }
        for u in self.geo_urls.clone() {
            let Some(resp) = (self.geo_dl.lock().unwrap().get(&u) == Some(&GeoDl::Fetched)).then(|| self.geo_pre.lock().unwrap().remove(&u)).flatten() else {
                continue;
            };
            let n = resp.body.len() as u64;
            self.geo_dl.lock().unwrap().insert(u.clone(), GeoDl::Running(n, Some(n)));
            let (ports, state) = (self.ports.clone(), self.geo_dl.clone());
            cx.spawn(async move |this, cx| {
                let r = cx.background_spawn(async move { ports.catalog.commit_geo(&u, &resp).map_err(|e| format!("{e:#}")).map(|_| u) }).await;
                let _ = this.update(cx, |this, cx| {
                    match r {
                        Ok(u) => {
                            state.lock().unwrap().insert(u, GeoDl::Done);
                        }
                        Err(e) => eprintln!("geo commit: {e}"),
                    }
                    this.geo_settled(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        self.geo_settled(cx);
    }

    /// Add went through: the new subscription's files are registered now or as they arrive.
    pub(super) fn geo_added(&mut self, group: String, cx: &mut Context<Self>) {
        self.geo_group = Some(group);
        self.geo_commit_ready(cx);
    }

    /// Every file of the new subscription is in: what a plain Add does (its servers), if the sheet is still open.
    fn geo_settled(&mut self, cx: &mut Context<Self>) {
        let Some(group) = &self.geo_group else { return };
        let all = {
            let m = self.geo_dl.lock().unwrap();
            self.geo_urls.iter().all(|u| m.get(u) == Some(&GeoDl::Done))
        };
        if !all || self.geo_processing.is_some() {
            return;
        }
        // the rule sets the new servers need, made now from the files (a connect would wait for them)
        let group = group.clone();
        self.geo_processing = Some((0, 0));
        let (tx, rx) = futures::channel::mpsc::unbounded::<(usize, usize)>();
        let (ports, g) = (self.ports.clone(), group.clone());
        cx.background_spawn(async move { ports.catalog.convert_srs(Some(&g), &|d, t| drop(tx.unbounded_send((d, t)))) }).detach();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            let mut rx = rx;
            while let Some(p) = rx.next().await {
                if this.update(cx, |this, cx| { this.geo_processing = Some(p); cx.notify(); }).is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.geo_processing = None;
                this.geo_group = None;
                this.geo_urls.clear();
                if this.sheet == Some(Sheet::Add) {
                    this.added(group, cx);
                } else {
                    this.reload_catalog(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn geo_failed_urls(&self) -> Vec<String> {
        let m = self.geo_dl.lock().unwrap();
        self.geo_urls.iter().filter(|u| matches!(m.get(*u), Some(GeoDl::Failed(_)))).cloned().collect()
    }

    fn geo_use_default(&mut self, cx: &mut Context<Self>) {
        for u in self.geo_failed_urls() {
            match self.ports.catalog.use_default_geo(&u) {
                Ok(()) => {
                    self.geo_dl.lock().unwrap().insert(u, GeoDl::Done);
                }
                Err(e) => eprintln!("geo default {u}: {e:#}"),
            }
        }
        self.geo_settled(cx);
        cx.notify();
    }

    /// The subscription card's "Provider routing files": one bar per file, then (after Add) the note or the failure.
    pub(super) fn geo_card(&self) -> Option<Div> {
        if self.geo_urls.is_empty() {
            return None;
        }
        let added = self.geo_group.is_some();
        let t = &self.theme;
        let (_, bd) = flat(t);
        let m = self.geo_dl.lock().unwrap();
        let mb = |b: u64| self.s.num(&format!("{:.1}", b as f64 / 1_048_576.));
        let mut failure = None;
        let rows: Vec<_> = self
            .geo_urls
            .iter()
            .enumerate()
            .map(|(i, u)| {
                let file = file_of(u);
                let st = m.get(u).cloned().unwrap_or(GeoDl::Waiting);
                let (fraction, label) = match &st {
                    GeoDl::Waiting => (0., self.s.t("ui-geo-waiting")),
                    GeoDl::Done | GeoDl::Fetched => (1., self.s.t("ui-geo-done")),
                    GeoDl::Failed(why) => {
                        failure.get_or_insert((file.clone(), why.clone()));
                        (0., String::new())
                    }
                    GeoDl::Running(read, Some(total)) if *total > 0 => {
                        let f = (*read as f32 / *total as f32).clamp(0., 1.);
                        let pct = self.s.num(&format!("{}", (f * 100.) as u32));
                        (f, format!("{} · {pct}%", self.s.t_with("ui-geo-mb", &[("done", &mb(*read)), ("total", &mb(*total))])))
                    }
                    GeoDl::Running(read, _) => (0., self.s.t_with("ui-geo-mb", &[("done", &mb(*read)), ("total", "?")])),
                };
                let bar = if matches!(st, GeoDl::Failed(_)) { t.err } else { t.ok };
                div()
                    .id(("geo-file", i))
                    .role(Role::ProgressIndicator)
                    .aria_label(format!("{file} {label}"))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).font_family("Geist Mono").child(file))
                            .child(div().text_size(px(11.)).text_color(t.muted).child(label)),
                    )
                    .child(div().h(px(4.)).rounded(px(2.)).bg(bd).child(div().h_full().rounded(px(2.)).bg(bar).w(gpui::relative(fraction))))
            })
            .collect();
        // the rule sets made from the files once they are in after Add: listed from the start, "Waiting" till then
        let processing = {
            let (fraction, label) = match self.geo_processing {
                Some((d, t)) if t > 0 => (d as f32 / t as f32, self.s.num(&format!("{d}/{t}"))),
                _ => (0., self.s.t("ui-geo-waiting")),
            };
            let name = self.s.t("ui-geo-processing");
            div()
                .id("geo-processing")
                .role(Role::ProgressIndicator)
                .aria_label(format!("{name} {label}"))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(div().flex().items_center().child(div().flex_1().min_w_0().truncate().text_size(px(12.)).child(name)).child(div().text_size(px(11.)).text_color(t.muted).child(label)))
                .child(div().h(px(4.)).rounded(px(2.)).bg(bd).child(div().h_full().rounded(px(2.)).bg(t.ok).w(gpui::relative(fraction))))
        };
        let foot = match failure {
            Some((file, why)) => Some(
                div()
                    .id("geo-failed")
                    .role(Role::Alert)
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(12.)).line_height(px(17.)).text_color(t.err).child(self.s.t_with("ui-geo-failed", &[("file", &file), ("why", &why)])))
                    .when(added, |d| d.child(div().text_size(px(12.)).line_height(px(17.)).text_color(t.muted).child(self.s.t("ui-geo-default-note")))),
            ),
            None if added => Some(div().id("geo-note").text_size(px(12.)).line_height(px(17.)).text_color(t.muted).child(self.s.t("ui-geo-close-note"))),
            None => None,
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .pt(px(10.))
                .border_t_1()
                .border_color(bd)
                .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.muted).child(self.s.t("ui-geo-title")))
                .children(rows)
                .child(processing)
                .children(foot),
        )
    }

    /// Before Add: "Retry download" beside Add when a prefetch failed.
    pub(super) fn geo_retry_button(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        if self.geo_group.is_some() || self.busy || self.geo_failed_urls().is_empty() {
            return None;
        }
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let label = self.s.t("ui-geo-retry");
        Some(
            control("geo-preretry", Role::Button, label.clone(), t)
                .flex_none()
                .min_h(px(48.))
                .px(px(14.))
                .rounded(px(14.))
                .bg(fl)
                .border_1()
                .border_color(bd)
                .flex()
                .items_center()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label)
                .on_click(cx.listener(|this, _, _, cx| {
                    let urls = this.geo_failed_urls();
                    this.download_geo(urls, cx);
                })),
        )
    }

    /// The Add sheet's footer after Add while the files download: a disabled "Getting routing files…", or on a
    /// failure Use default files and Retry download.
    pub(super) fn geo_footer(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.geo_group.as_ref()?;
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let failed = !self.geo_failed_urls().is_empty();
        let button = |id: &'static str, label: String, primary: bool| {
            control(id, Role::Button, label.clone(), t)
                .flex_1()
                .min_h(px(48.))
                .rounded(px(14.))
                .when(primary, |d| d.bg(t.fg).text_color(t.bg))
                .when(!primary, |d| d.bg(fl).border_1().border_color(bd))
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .justify_center()
                .child(label)
        };
        let bar = div().flex_none().flex().gap(px(8.)).pt(px(12.)).px(px(14.)).pb(px(18.)).border_t_1().border_color(bd);
        Some(if failed {
            bar.child(button("geo-default", self.s.t("ui-geo-use-default"), false).on_click(cx.listener(|this, _, _, cx| this.geo_use_default(cx))))
                .child(button("geo-retry", self.s.t("ui-geo-retry"), true).on_click(cx.listener(|this, _, _, cx| {
                    let urls = this.geo_failed_urls();
                    this.download_geo(urls, cx);
                })))
        } else {
            bar.child(button("geo-getting", self.s.t("ui-geo-getting"), true).aria_disabled(true).opacity(0.4).cursor_default())
        })
    }

    /// Core's `due`, at start and whenever the window comes forward (no background timer): the subscription
    /// refreshes that are due, then the provider geo files it asks for, one after another.
    pub(super) fn run_due(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.due_running, true) {
            return;
        }
        let ports = self.ports.clone();
        cx.spawn(async move |this, cx| {
            let geo = cx.background_spawn(async move { ports.catalog.run_due() }).await;
            if this.update(cx, |this, cx| this.reload_catalog(cx)).is_err() {
                return;
            }
            for (url, etag) in geo {
                let Ok(task) = this.update(cx, |this, cx| this.update_geo(url, etag, cx)) else { return };
                task.await;
            }
            this.update(cx, |this, _| this.due_running = false).ok();
        })
        .detach();
    }

    /// Fetches a provider geo file. Replacing a held copy shows the update toast (then makes the rule sets it
    /// changes); a failed first download opens the dialog, unless the file is on the default files already.
    fn update_geo(&mut self, url: String, etag: Option<String>, cx: &mut Context<Self>) -> gpui::Task<()> {
        let ports = self.ports.clone();
        let update = ports.catalog.geo_downloaded(&url);
        if update {
            self.geo_toast = Some(GeoToast::Updating(None));
            cx.notify();
        }
        let (tx, rx) = futures::channel::mpsc::unbounded::<GeoToast>();
        let u = url.clone();
        let work = cx.background_spawn(async move {
            let shown = AtomicU64::new(u64::MAX);
            let r = ports.catalog.fetch_asset_with(&u, etag.as_deref(), &|read, total| {
                let pct = total.filter(|t| *t > 0).map(|t| (read * 100 / t).min(100));
                if update && shown.swap(pct.unwrap_or(u64::MAX - 1), Ordering::Relaxed) != pct.unwrap_or(u64::MAX - 1) {
                    let _ = tx.unbounded_send(GeoToast::Updating(pct.map(|p| p as u8)));
                }
            });
            if r.is_ok() {
                ports.catalog.convert_srs(None, &|d, t| {
                    if update {
                        let _ = tx.unbounded_send(GeoToast::Processing(d, t));
                    }
                });
            }
            r.map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let fwd = this.clone();
            let mut rx = rx;
            cx.spawn(async move |cx| {
                use futures::StreamExt;
                while let Some(t) = rx.next().await {
                    if fwd.update(cx, |this, cx| { this.geo_toast = Some(t); cx.notify(); }).is_err() {
                        return;
                    }
                }
            })
            .detach();
            let r = work.await;
            let failed = this
                .update(cx, |this, cx| {
                    match r {
                        Ok(()) if update => this.geo_toast = None,
                        Ok(()) => {}
                        Err(why) if update => {
                            eprintln!("assets: geo update {url} failed; the previous file stays in use: {why}");
                            this.geo_toast = Some(GeoToast::Failed);
                            cx.notify();
                            return true;
                        }
                        Err(why) => {
                            eprintln!("assets: {url}: {why}");
                            if this.geo_failed.is_none() && !this.ports.catalog.geo_fallback().contains(&url) {
                                this.geo_failed = this.ports.catalog.geo_info(&url).map(|g| (g, why));
                            }
                        }
                    }
                    cx.notify();
                    false
                })
                .unwrap_or(false);
            if failed {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                this.update(cx, |this, cx| {
                    if this.geo_toast == Some(GeoToast::Failed) {
                        this.geo_toast = None;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
    }

    fn geo_choice(&mut self, choice: &'static str, cx: &mut Context<Self>) {
        let Some((g, _)) = self.geo_failed.take() else { return };
        if choice == "default" {
            let ports = self.ports.clone();
            cx.background_spawn(async move {
                match ports.catalog.use_default_geo(&g.url) {
                    Ok(()) => ports.catalog.convert_srs(None, &|_, _| {}),
                    Err(e) => eprintln!("geo default: {e:#}"),
                }
            })
            .detach();
        } else {
            self.update_geo(g.url, None, cx).detach();
        }
        cx.notify();
    }

    /// The update toast, at the bottom over the main screen: "Updating routing files…" with its percent and bar,
    /// then "Processing… 2/3", or the failure line. A status, not a dialog.
    pub(super) fn geo_toast_view(&self) -> Option<AnyElement> {
        let toast = self.geo_toast?;
        let t = &self.theme;
        let (_, bd) = flat(t);
        let failed = toast == GeoToast::Failed;
        let (text, pct, fraction) = match toast {
            GeoToast::Updating(p) => (self.s.t("ui-geo-updating"), p.map(|p| format!("{}%", self.s.num(&p.to_string()))), p.map_or(0., |p| f32::from(p) / 100.)),
            GeoToast::Processing(d, n) => (self.s.t("ui-geo-processing"), (n > 0).then(|| self.s.num(&format!("{d}/{n}"))), if n > 0 { d as f32 / n as f32 } else { 0. }),
            GeoToast::Failed => (self.s.t("ui-geo-update-failed"), None, 0.),
        };
        let label = pct.as_ref().map_or_else(|| text.clone(), |p| format!("{text} {p}"));
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .left(px(12.))
                .right(px(12.))
                .child(
                    glass_strong(t)
                        .id("geo-toast")
                        .role(if failed { Role::Alert } else { Role::Status })
                        .aria_label(label)
                        .py(px(12.))
                        .px(px(16.))
                        .rounded(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .when(failed, |d| d.child(super::widgets::icon(super::widgets::Icon::Info, 16., t.warn)))
                                .child(div().flex_1().min_w_0().text_size(px(13.)).line_height(px(19.)).child(text))
                                .children(pct.map(|p| div().text_size(px(12.)).text_color(t.fg2).child(p))),
                        )
                        .when(!failed, |d| d.child(div().h(px(4.)).rounded(px(2.)).bg(bd).child(div().h_full().rounded(px(2.)).bg(t.fg).w(gpui::relative(fraction))))),
                )
                .into_any_element(),
        )
    }

    /// A provider geo file's first download failed: Retry, or the default files. Esc and the scrim close it; core's
    /// `due` tries again later.
    pub(super) fn geo_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (g, why) = self.geo_failed.as_ref()?;
        let t = &self.theme;
        let (fl, bd) = flat(t);
        let choice = |id: &'static str, label: String, sub: String, key: &'static str| {
            control(id, Role::Button, label.clone(), t)
                .w_full()
                .min_h(px(64.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(14.))
                .bg(fl)
                .border_1()
                .border_color(bd)
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(label))
                .child(div().text_size(px(12.)).line_height(px(17.)).text_color(t.muted).child(sub))
                .on_click(cx.listener(move |this, _, _, cx| this.geo_choice(key, cx)))
        };
        let file = file_of(&g.url);
        let title = self.s.t("ui-geo-first-title");
        let body = self.s.t_with("ui-geo-first-body", &[("provider", &g.provider), ("file", &file), ("why", why)]);
        let dialog = glass_strong(t)
            .id("geoq")
            .role(Role::AlertDialog)
            .aria_label(title.clone())
            .aria_modal(true)
            .w(px(360.))
            .p(px(20.))
            .rounded(px(22.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    this.geo_failed = None;
                    cx.notify();
                }
            }))
            .child(div().text_size(px(18.)).line_height(px(23.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().mb(px(4.)).text_size(px(13.)).line_height(px(19.)).text_color(t.fg2).child(body))
            .child(
                control("geoq-retry", Role::Button, self.s.t("ui-geo-retry"), t)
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
                    .child(self.s.t("ui-geo-retry"))
                    .on_click(cx.listener(|this, _, _, cx| this.geo_choice("retry", cx))),
            )
            .child(choice("geoq-default", self.s.t("ui-geo-default"), self.s.t("ui-geo-default-hint"), "default"));
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(0x0000008c))
                .flex()
                .items_center()
                .justify_center()
                .child(div().id("geoq-dismiss").absolute().inset_0().occlude().on_click(cx.listener(|this, _, _, cx| {
                    this.geo_failed = None;
                    cx.notify();
                })))
                .child(crate::presentation::widgets::motion::rise("geoq-rise", dialog))
                .into_any_element(),
        )
    }
}

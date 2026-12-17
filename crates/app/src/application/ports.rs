//! Ports the application needs; infrastructure implements them. All are blocking: the
//! presentation runs them on the background executor, so no UI thread ever waits.

use std::sync::Arc;

use anyhow::Result;

use super::editor::{DraftTest, EditorDoc, FormSchema, Generate, GroupDoc};
use super::model::{GroupView, ImportOptions, ImportPreview, LoginPrompt, NetInfo, ServerView, Stats};
use serde_json::Value;

/// A provider geo file and the provider that names it.
#[derive(Debug, Clone)]
pub struct GeoFile {
    pub url: String,
    pub provider: String,
}

/// Data and decisions: foxy-core in this process.
pub trait Catalog: Send + Sync {
    fn groups(&self) -> Result<Vec<GroupView>>;
    fn servers(&self, group_id: &str) -> Result<Vec<ServerView>>;
    /// Detects what `text` is; fetches a subscription URL to preview it.
    fn preview(&self, text: &str) -> Result<ImportPreview>;
    /// Saves what `preview(text)` found. Returns the group the servers went into.
    fn import(&self, text: &str, opts: &ImportOptions) -> Result<String>;
    /// Text of a message id from core's catalog (diagnoses, notices); the id itself when unknown.
    fn text(&self, id: &str) -> String;
    /// The Share sheet's model for one server.
    fn share_options(&self, _server_id: &str) -> Result<foxy_core::share::ShareOptions> {
        anyhow::bail!("not available")
    }
    /// A user group's servers as share lines (link, else Foxy link).
    fn share_lines(&self, _group_id: &str) -> Result<Vec<foxy_core::share::ShareLine>> {
        anyhow::bail!("not available")
    }
    /// Ids of the protocols this build can add ("vless", "wireguard", …).
    fn protocols(&self) -> Result<Vec<String>>;
    /// Downloads and registers the file `connect_plan`'s `CoreError::AssetPending(url)` waits for.
    fn fetch_asset(&self, url: &str) -> Result<()> {
        self.fetch_asset_with(url, None, &|_, _| {})
    }
    /// [`Self::fetch_asset`] with the stored ETag (an update) and the bytes read so far / the length, if sent.
    fn fetch_asset_with(&self, _url: &str, _etag: Option<&str>, _progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<()> {
        anyhow::bail!("no core")
    }
    /// Downloads a provider geo file without registering it (the Add sheet's prefetch, before the subscription
    /// that names it exists); [`Self::commit_geo`] has core check and register it.
    fn download_geo(&self, _url: &str, _etag: Option<&str>, _progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<foxy_core::io_spec::HttpResponse> {
        anyhow::bail!("no core")
    }
    fn commit_geo(&self, _url: &str, _resp: &foxy_core::io_spec::HttpResponse) -> Result<()> {
        anyhow::bail!("no core")
    }
    /// The provider geo file `url` is downloaded already (another subscription names it).
    fn geo_downloaded(&self, _url: &str) -> bool {
        false
    }
    /// "Use default files" for a provider geo file that won't download, until a download works.
    fn use_default_geo(&self, _url: &str) -> Result<()> {
        anyhow::bail!("no core")
    }
    /// What the failed-download dialog says about `url`.
    fn geo_info(&self, _url: &str) -> Option<GeoFile> {
        None
    }
    /// Provider geo files on the default files until a download works (retried without asking).
    fn geo_fallback(&self) -> Vec<String> {
        Vec::new()
    }
    /// Core's `due`: runs the subscription refreshes that are due now and returns the provider geo files to fetch
    /// (url, etag): first downloads, and updates the provider asked for.
    fn run_due(&self) -> Vec<(String, Option<String>)> {
        Vec::new()
    }
    /// Makes the `.srs` rule sets the servers of `group` (all groups: `None`) need from the `.dat` files in use,
    /// so a connect doesn't wait for them; `progress(done, total)`.
    fn convert_srs(&self, _group: Option<&str>, _progress: &(dyn Fn(usize, usize) + Sync)) {}
    /// Every server's host name or address (log exports hide them).
    fn server_hosts(&self) -> Vec<String> {
        Vec::new()
    }
    /// The typed connect plan for the service.
    fn connect_plan(&self, server_id: &str) -> Result<foxy_ipc::ConnectPlan>;
    /// The chosen latency method: "tcp", "icmp" or "http" (real delay). Core falls back per server.
    fn latency_method(&self) -> Result<&'static str> {
        Ok("http")
    }
    fn set_latency_method(&self, _method: &str) -> Result<()> {
        anyhow::bail!("not available")
    }
    fn delete_server(&self, _server_id: &str) -> Result<()> {
        anyhow::bail!("not available")
    }
    /// Subscription "Update now": fetches and re-imports it.
    fn refresh(&self, _group_id: &str) -> Result<()> {
        anyhow::bail!("not available")
    }
    /// `keep`: a user group's servers move to My servers (a subscription's always go).
    fn delete_group(&self, _group_id: &str, _keep: bool) -> Result<()> {
        anyhow::bail!("not available")
    }

    /// The server the user connected to last.
    fn last_target(&self) -> Option<String> {
        None
    }

    /// Tells core the session's state (it tracks the connected server and the recent list).
    fn report_session(&self, _event: &foxy_ipc::SessionEvent) {}

    /// The servers last connected to, newest first.
    fn recent(&self) -> Vec<String> {
        Vec::new()
    }

    /// The QR scanner's last camera (by name), kept between launches.
    fn last_camera(&self) -> Option<String> {
        None
    }
    fn set_last_camera(&self, _name: &str) {}

    /// Servers a subscription refresh removed since the last call: (name, it was connected).
    fn take_removed(&self) -> Vec<(String, bool)> {
        vec![]
    }

    // ---- USUB login (§10) and subscription notices ----

    /// Login step 1: fetches the provider's login metadata for `input` (a provider address, an https login URL or
    /// a `usub://login` link; empty with `again` = that subscription's stored login) and checks it.
    fn login_start(&self, _input: &str, _again: Option<&str>) -> Result<LoginPrompt> {
        anyhow::bail!("not available")
    }
    /// Step 2: starts the loopback listener and returns the page the browser opens. `label`: "Name this login".
    fn login_authorize(&self, _label: &str) -> Result<String> {
        anyhow::bail!("not available")
    }
    /// Step 3, blocking: waits for the browser's callback (until `cancel` or 10 minutes; the browser gets `page`,
    /// a complete HTML document), then gets the token and the first body. Returns the subscription's group id.
    /// `name`: a new subscription's name.
    fn login_wait(&self, _name: &str, _page: &str, _cancel: &std::sync::atomic::AtomicBool) -> Result<String> {
        anyhow::bail!("not available")
    }
    /// Ends the subscription's login (the provider is told once, best effort); its servers stay.
    fn logout(&self, _group_id: &str) -> Result<()> {
        anyhow::bail!("not available")
    }
    fn accept_new_key(&self, _group_id: &str) -> Result<()> {
        anyhow::bail!("not available")
    }
    fn undo_move(&self, _group_id: &str) -> Result<()> {
        anyhow::bail!("not available")
    }
    fn dismiss_announcement(&self, _group_id: &str, _id: &str) -> Result<()> {
        anyhow::bail!("not available")
    }

    // ---- group editor ----

    fn group_doc(&self, _group_id: &str) -> Result<GroupDoc> {
        anyhow::bail!("not available")
    }
    /// Creates (`id: None`) or updates a group, then applies `order` (its servers, user groups) and `moves`
    /// (server id, target group id; "" = My servers). Returns the group id.
    fn save_group(&self, _doc: &GroupDoc, _order: &[String], _moves: &[(String, String)]) -> Result<String> {
        anyhow::bail!("not available")
    }
    /// The group editor's inherited override values (`Resolved` JSON; scope `Provider` for a subscription's own).
    fn group_inherited(&self, _group_id: Option<&str>, _overrides: &Value) -> Result<Value> {
        anyhow::bail!("not available")
    }
    /// Server sheet "Move to group" ("" = My servers).
    fn move_server(&self, _server_id: &str, _group_id: &str) -> Result<()> {
        anyhow::bail!("not available")
    }

    // ---- server editor (core's forms; validation and saving are core's) ----

    /// The protocol's editor form.
    fn form(&self, _protocol: &str) -> Result<FormSchema> {
        anyhow::bail!("not available")
    }
    /// The override pages (DNS, routing, traffic mode, IPv6); keys point into `EditorDoc.overrides`.
    fn overrides_form(&self) -> Result<FormSchema> {
        anyhow::bail!("not available")
    }
    /// A new server's starting document.
    fn template(&self, _protocol: &str) -> Result<Value> {
        anyhow::bail!("not available")
    }
    fn editor_doc(&self, _server_id: &str) -> Result<EditorDoc> {
        anyhow::bail!("not available")
    }
    /// Every issue as (form key, catalog id).
    fn validate(&self, _protocol: &str, _data: &Value) -> Result<Vec<(String, String)>> {
        anyhow::bail!("not available")
    }
    /// Creates (`server_id: None`) or updates a user server. Returns its id.
    fn save(&self, _doc: &EditorDoc) -> Result<String> {
        anyhow::bail!("not available")
    }
    /// Saves the editor's copy of a server as a new user server, which core makes the selection. Returns its id.
    fn save_copy(&self, doc: &EditorDoc) -> Result<String> {
        self.save(doc)
    }
    /// What the draft's overrides resolve to in `group_id`: `Resolved` as JSON (value + scope per member).
    fn inherited(&self, _group_id: &str, _overrides: &Value) -> Result<Value> {
        anyhow::bail!("not available")
    }
    /// A fresh value for a Generate action: a UUID, or a private key (core derives its public key).
    fn generate(&self, _what: Generate) -> Result<String> {
        anyhow::bail!("not available")
    }
    /// Tests the draft without saving it (real delay through the engine, then core's diagnosis).
    fn test_draft(&self, _protocol: &str, _data: &Value, _group: &str) -> Result<DraftTest> {
        anyhow::bail!("not available")
    }

    // ---- settings (core's `GlobalSettings` as JSON, its form and validation) ----

    fn settings(&self) -> Result<(Value, FormSchema)> {
        anyhow::bail!("not available")
    }
    /// Every issue as (form key, catalog id).
    fn validate_settings(&self, _v: &Value) -> Result<Vec<(String, String)>> {
        anyhow::bail!("not available")
    }
    fn save_settings(&self, _v: &Value) -> Result<()> {
        anyhow::bail!("not available")
    }
    /// Settings › Rule sets: when `url` was last downloaded and how many rules it has.
    fn rule_set_info(&self, _url: &str) -> Option<foxy_core::RuleSetInfo> {
        None
    }
    /// The rule set's "Update now": downloads it now and records it (sing-box downloads its own copy at connect).
    fn update_rule_set(&self, _url: &str) -> Result<foxy_core::RuleSetInfo> {
        anyhow::bail!("not available")
    }
    fn reset_settings(&self) -> Result<Value> {
        anyhow::bail!("not available")
    }
    /// Every server, group, subscription and setting. Can't be undone.
    fn delete_all_data(&self) -> Result<()> {
        anyhow::bail!("not available")
    }
}

/// The settings ports for anything holding a `Core` (the real client and the fixtures).
pub mod core_settings {
    use super::*;
    use foxy_core::{Core, error::CoreError, settings::GlobalSettings};

    fn block<T>(f: impl std::future::Future<Output = T>) -> T {
        futures::executor::block_on(f)
    }
    pub fn get(core: &Core) -> Result<(Value, FormSchema)> {
        Ok((serde_json::to_value(block(core.settings())?)?, block(core.settings_form())))
    }
    pub fn validate(v: &Value) -> Result<Vec<(String, String)>> {
        let s: GlobalSettings = serde_json::from_value(v.clone())?;
        Ok(s.validate().into_iter().map(|i| (i.field, i.message.to_string())).collect())
    }
    pub fn save(core: &Core, v: &Value) -> Result<()> {
        let s: GlobalSettings = serde_json::from_value(v.clone())?;
        match block(core.save_settings(&s)) {
            Err(CoreError::Invalid(i)) => anyhow::bail!("{}", i.first().map_or("invalid", |i| i.message)),
            r => Ok(r?),
        }
    }
    pub fn reset(core: &Core) -> Result<Value> {
        block(core.reset_settings())?;
        Ok(serde_json::to_value(block(core.settings())?)?)
    }
    pub fn delete_all(core: &Core) -> Result<()> {
        Ok(block(core.delete_all_data())?)
    }
}

/// The privileged runner (foxy-service over the pipe).
pub trait Tunnel: Send + Sync {
    fn connect(&self, plan: foxy_ipc::ConnectPlan) -> Result<foxy_ipc::ServiceEvent>;
    fn disconnect(&self) -> Result<foxy_ipc::ServiceEvent>;
    fn status(&self) -> Result<foxy_ipc::ServiceEvent>;
    /// Before quitting for an update: the service keeps a kill-switch block over the swap.
    fn hold_for_update(&self) -> Result<foxy_ipc::ServiceEvent>;
}

/// What a latency run reports, per server id: its probe started, or its result.
pub enum LatEvent {
    Testing(String),
    Result(String, super::model::Latency),
}

/// Latency runs (see `infrastructure::probe_runner`): only when asked, never periodic.
pub trait Prober: Send + Sync {
    /// Tests these servers in this order; `on` gets each event as it lands, nothing once `cancel` is set. Results
    /// are reported to core.
    fn run(&self, ids: &[String], real_delay: bool, cancel: &std::sync::atomic::AtomicBool, on: &(dyn Fn(LatEvent) + Sync)) -> Result<()>;
    /// The editor's Test: an unsaved draft of `group`, measured as a test-all measures a server (id "0").
    fn run_draft(&self, protocol: &str, data: &Value, group: &str, cancel: &std::sync::atomic::AtomicBool, on: &(dyn Fn(LatEvent) + Sync)) -> Result<()>;
    /// The connected server, through the tunnel (any protocol); reported to core.
    fn through_tunnel(&self, id: &str) -> super::model::Latency;
}

/// The named lookups (public IP + country, system DNS).
pub trait NetLookup: Send + Sync {
    /// `tunnel_if`: the adapter carrying the session, when connected.
    fn current(&self, tunnel_if: Option<&str>) -> Result<NetInfo>;
}

pub struct Ports {
    pub catalog: Arc<dyn Catalog>,
    pub tunnel: Arc<dyn Tunnel>,
    pub prober: Arc<dyn Prober>,
    pub net: Arc<dyn NetLookup>,
    /// The service's log (none in the fixtures build).
    pub logs: Option<Arc<dyn Logs>>,
    /// The speed test (none without core).
    pub speed: Option<Arc<dyn SpeedTest>>,
    /// Screens and cameras for the QR step (fixture pictures in the fixtures build).
    pub scanner: Arc<dyn Scanner>,
}

/// Throughput from two cumulative byte samples taken `ms` apart.
pub fn rate(prev: (u64, u64), now: (u64, u64), ms: u64) -> Stats {
    let per_s = |a: u64, b: u64| b.saturating_sub(a) * 8 * 1000 / ms.max(1);
    Stats { up_bps: per_s(prev.0, now.0), down_bps: per_s(prev.1, now.1), ping_ms: None }
}

/// Live speed test values: `Ping` in milliseconds, `Download` / `Upload` in bits per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedPhase {
    Ping,
    Download,
    Upload,
}

/// The speed test: core's plan, run from this process (through the tunnel when connected, else direct).
pub trait SpeedTest: Send + Sync {
    /// Blocks for up to about 20 s. `progress` gets live values; setting `cancel` stops it with the error
    /// "cancelled". Other errors are catalog ids (`speed-off`, `speed-unreachable`). Ok: the target's name and
    /// the result (a `None` value = that phase timed out).
    fn run(
        &self,
        cancel: &std::sync::atomic::AtomicBool,
        progress: &(dyn Fn(SpeedPhase, u64) + Sync),
    ) -> Result<(String, foxy_core::speedtest::SpeedResult)>;
}

/// The live log and its export (foxy-service's log: our lines and the engines').
pub trait Logs: Send + Sync {
    /// Lines after `after` (`u64::MAX` for the latest ~64 KB) and the cursor for the next call. Poll about once a
    /// second while the viewer is open; level filter, pause and follow are the viewer's. Already redacted.
    fn fetch(&self, after: u64) -> Result<(Vec<foxy_ipc::LogLine>, u64)>;
    /// Clear in the viewer: deletes the log itself (every file), so the viewer and export start over from here.
    fn clear(&self) -> Result<()>;
    /// Writes the whole log to `path` (a file the user picked), with a short header. Secrets are always redacted;
    /// each of `hide_hosts` (server host names and addresses, from the catalog; on by default in the UI) becomes
    /// `<host>`. Addresses a name resolved to at runtime aren't known here and stay visible.
    fn export(&self, path: &std::path::Path, hide_hosts: &[String]) -> Result<()>;
}

/// An RGBA image: a screen capture or a camera frame.
#[derive(Clone)]
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Screens and cameras for Add › Scan a QR code. Pictures never leave this device.
pub trait Scanner: Send + Sync {
    /// The monitors' names, primary first.
    fn monitors(&self) -> Result<Vec<String>>;
    /// A capture of monitor `i` (index into `monitors`).
    fn capture(&self, i: usize) -> Result<Frame>;
    /// The cameras' names.
    fn cameras(&self) -> Result<Vec<String>>;
    /// Streams camera `i` into `frame` until `stop` is set; blocks. Errors: `scan-camera-denied` when Windows
    /// blocks camera access, `scan-no-camera`, else the backend's message.
    fn stream(&self, i: usize, stop: &std::sync::atomic::AtomicBool, frame: &mut dyn FnMut(Frame)) -> Result<()>;
}

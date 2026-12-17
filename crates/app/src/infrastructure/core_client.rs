//! foxy-core in this process: the Catalog and Prober ports. Core decides; this adapter does the I/O
//! core asks for (subscription fetches, latency) and maps core's model to view models.

use std::{
    collections::{BTreeSet, HashMap},
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail};
use foxy_core::{
    ConnectTarget, Core, CoreConfig, CoreError,
    assets::{AssetFormat, AssetRecord, AssetRef, AssetRole, GeoKind},
    caps::PlatformCaps,
    events::{Event, EventSink},
    import::ImportOutcome,
    io_spec::{HttpRequest, HttpResponse, IoResult, IoSpec},
    model::{AutoGroup, FetchVia, Group, GroupId, GroupKind, GroupServers, Server, ServerId, UnixSecs},
    module::{Engine, LatencyMethod, TrafficMode},
};
use foxy_ipc::{ConnectPlan, ProbeTarget, read_frame, write_frame};
use futures::executor::block_on;

use crate::application::{
    editor::{DraftTest, EditorDoc, FormSchema, Generate, GroupDoc, SubDoc},
    model::{GroupView, Usage, ImportOptions, ImportPreview, LoginPrompt, ServerView, SubscriptionPreview, UsubView},
    model::Latency,
    ports::{Catalog, LatEvent, Prober},
};
use serde_json::Value;


/// Keeps the events the UI must show; the rest are invalidations the UI covers by reloading after its own commands.
#[derive(Default)]
struct Events(Mutex<Vec<(String, bool)>>);
impl EventSink for Events {
    fn emit(&self, e: Event) {
        if let Event::ServerRemoved { name, connected, .. } = e {
            self.0.lock().unwrap().push((name, connected));
        }
    }
}

pub struct CoreClient {
    core: Core,
    events: Arc<Events>,
    install_dir: PathBuf,
    labels: HashMap<String, String>,
    /// The response the Add preview showed, so confirming doesn't fetch twice.
    last_fetch: Mutex<Option<(String, HttpResponse)>>,
    /// The login's loopback listener and its redirect URI, between `login_authorize` and `login_wait`.
    login: Mutex<Option<(std::net::TcpListener, String)>>,
}

const CLIENT_ID: &str = "net.foxynet.foxy";

/// A provider URL the UI may open: https only (`cx.open_url` is a shell open).
fn https(u: &Option<String>) -> Option<String> {
    u.clone().filter(|u| foxy_core::usub::login::origin(u).is_some())
}

/// `sub.example.com` of a URL.
fn host_of(url: &str) -> String {
    url.split("://").nth(1).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("").rsplit('@').next().unwrap_or("").to_string()
}

/// The Unicode form of a host with `xn--` labels; `None` when it has none or doesn't decode.
#[cfg(windows)]
fn idn_unicode(host: &str) -> Option<String> {
    if !host.to_ascii_lowercase().contains("xn--") {
        return None;
    }
    let wide: Vec<u16> = host.encode_utf16().collect();
    let mut out = [0u16; 512];
    // SAFETY: both buffers are ours and sized by their slices.
    let n = unsafe { windows::Win32::Globalization::IdnToUnicode(0, &wide, Some(&mut out)) };
    (n > 0).then(|| String::from_utf16_lossy(&out[..n as usize])).filter(|u| u != host)
}

#[cfg(not(windows))]
fn idn_unicode(_: &str) -> Option<String> {
    None
}

/// A subscription to fetch: a plain URL, or an import deep link (`usub://import` with its key, `foxy://import?url=`,
/// `clash://…`): (url, key, name). Login links belong to the login step.
fn sub_link(text: &str) -> Option<(String, Option<String>, Option<String>)> {
    if let Some(l) = foxy_core::import::deep_link(text) {
        return (!l.login).then_some((l.url, l.key, l.name));
    }
    is_url(text).then(|| (text.to_string(), None, None))
}

fn now() -> UnixSecs {
    UnixSecs(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64))
}

/// Executes core's request spec: HTTPS only, TLS errors fatal, size-capped; through `proxy` (a SOCKS5 URL) if given.
fn fetch(req: &HttpRequest, proxy: Option<&str>) -> Result<HttpResponse> {
    fetch_with(req, proxy, &|_, _| {})
}

/// [`fetch`] that reports the bytes read so far and the length, when the server sent one.
fn fetch_with(req: &HttpRequest, proxy: Option<&str>, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<HttpResponse> {
    if !req.url.starts_with("https://") {
        bail!("only https:// subscription links are fetched");
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(req.timeout_ms.into())))
        .http_status_as_error(false)
        .user_agent(&req.user_agent)
        .proxy(proxy.map(ureq::Proxy::new).transpose()?)
        .build()
        .into();
    let agent: ureq::Agent = if req.no_redirects {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(req.timeout_ms.into())))
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent(&req.user_agent)
            .proxy(proxy.map(ureq::Proxy::new).transpose()?)
            .build()
            .into()
    } else {
        agent
    };
    let call = |headers: &[(String, String)]| -> Result<ureq::http::Response<ureq::Body>> {
        let out = match (req.method.as_str(), &req.body) {
            ("POST", Some(b)) => {
                let mut r = agent.post(&req.url);
                for (k, v) in headers {
                    r = r.header(k, v);
                }
                r.send(b.as_bytes())
            }
            ("DELETE", _) => {
                let mut r = agent.delete(&req.url);
                for (k, v) in headers {
                    r = r.header(k, v);
                }
                r.call()
            }
            _ => {
                let mut r = agent.get(&req.url);
                for (k, v) in headers {
                    r = r.header(k, v);
                }
                r.call()
            }
        };
        out.map_err(|e| anyhow!("couldn't fetch the subscription: {e}"))
    };
    let mut resp = call(&req.headers)?;
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok());
    let mut body = Vec::new();
    {
        use std::io::Read as _;
        let mut r = resp.body_mut().with_config().limit(req.max_bytes).reader();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
            progress(body.len() as u64, total);
        }
    }
    let mut headers: Vec<(String, String)> = headers;
    // USUB §8.2: a signed body without the header has its signature in a `.sig` file next to it
    if let Some(sig) = req.signature_file.as_deref().filter(|_| status == 200 && !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("usub-signature"))) {
        if let Some(text) = fetch_sig(req, sig, proxy) {
            headers.push((foxy_core::usub::sign::SIG_FILE_HEADER.to_string(), text));
        }
    }
    Ok(HttpResponse { status, headers, body })
}

/// The `.sig` file: same headers minus `If-None-Match`, no cache, no redirects, at most 512 bytes; any failure means
/// "unsigned" (core decides what that means).
fn fetch_sig(req: &HttpRequest, url: &str, proxy: Option<&str>) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(req.timeout_ms.into())))
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(&req.user_agent)
        .proxy(proxy.map(ureq::Proxy::new).transpose().ok()?)
        .build()
        .into();
    let mut r = agent.get(url).header("Cache-Control", "no-cache");
    for (k, v) in req.headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("if-none-match")) {
        r = r.header(k, v);
    }
    let mut resp = r.call().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.body_mut().with_config().limit(512).read_to_vec().ok()?;
    String::from_utf8(bytes).ok()
}

/// Simple `id = value` lines of the Fluent catalog (labels only; full Fluent comes with i18n).
fn labels() -> HashMap<String, String> {
    Core::catalog("en")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(" = "))
        .filter(|(k, _)| !k.starts_with(' '))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

impl CoreClient {
    pub fn open() -> Result<Arc<Self>> {
        let data_dir = super::paths::data_dir();
        std::fs::create_dir_all(&data_dir)?;
        let platform = PlatformCaps {
            engines: vec![Engine::Xray, Engine::SingBox, Engine::WireGuardNt, Engine::AmneziaWg, Engine::SystemVpn],
            traffic_modes: vec![TrafficMode::Tun, TrafficMode::SystemProxy, TrafficMode::LocalProxy],
            latency: vec![LatencyMethod::TcpConnect, LatencyMethod::Icmp, LatencyMethod::RealDelay],
            per_app_routing: false,
            kill_switch: true,
        };
        let events = Arc::new(Events::default());
        let core = Core::open(CoreConfig { data_dir, platform }, events.clone())?;
        let install_dir = std::env::current_exe()?.parent().context("exe folder")?.to_path_buf();
        let c = CoreClient { core, events, install_dir, labels: labels(), last_fetch: Mutex::new(None), login: Mutex::new(None) };
        if let Err(e) = c.register_bundled_geo() {
            eprintln!("bundled geo files: {e:#}");
        }
        Ok(Arc::new(c))
    }

    fn bundled(&self, kind: GeoKind) -> Result<Vec<u8>> {
        let p = self.install_dir.join("geo").join(format!("{}.dat", kind.prefix()));
        std::fs::read(&p).with_context(|| format!("read {}", p.display()))
    }

    /// The bundled geoip/geosite `.dat` (shipped next to the exe) become core's default geo set.
    fn register_bundled_geo(&self) -> Result<()> {
        let known = block_on(self.core.assets())?;
        for kind in [GeoKind::GeoIp, GeoKind::GeoSite] {
            let bytes = self.bundled(kind)?;
            let asset = AssetRef::of(&bytes, AssetFormat::Dat);
            if known.iter().any(|r| r.asset == asset) {
                continue;
            }
            block_on(self.core.register_asset(AssetRecord {
                asset,
                role: AssetRole::GeoDat(kind),
                url: None,
                etag: None,
                size: bytes.len() as u64,
                fetched_at: None,
                updated_at: None,
                tags: foxy_core::geo::dat_tags(&bytes).unwrap_or_default(),
                cidrs: Vec::new(),
            }))?;
        }
        Ok(())
    }

    /// Converts the `.srs` rule sets a plan needs from the bundled `.dat` and registers them.
    fn register_srs(&self, missing: &[foxy_core::assets::MissingAsset]) -> Result<()> {
        for m in missing {
            if m.format != AssetFormat::Srs {
                bail!("a geo file for {}:{} is missing", m.kind.prefix(), m.tag);
            }
            // the provider's file the plan uses when it has one (its sha256), else the bundled one
            let dat = match m.source.as_deref().map(|sha| super::paths::data_dir().join("assets").join(format!("{sha}.dat"))) {
                Some(p) if p.exists() => std::fs::read(&p).with_context(|| format!("read {}", p.display()))?,
                _ => self.bundled(m.kind)?,
            };
            block_on(self.core.register_asset(foxy_core::geo::srs_record(&dat, m.kind, &m.tag)?.0))?;
        }
        Ok(())
    }

    fn protocol_label(&self, id: &str) -> String {
        self.labels.get(&format!("protocol-{id}")).cloned().unwrap_or_else(|| id.to_uppercase())
    }

    fn view(&self, s: &Server) -> ServerView {
        use foxy_core::model::ServerStatus;
        let d = &s.display;
        let country = s.country.clone().unwrap_or_default().to_lowercase();
        ServerView {
            id: s.id.0.to_string(),
            group_id: s.group.0.to_string(),
            name: display_name(&s.name),
            protocol: self.protocol_label(&s.protocol),
            detail: String::new(),
            city: d.city.clone(),
            position: None,
            warning: None,
            tags: d.tags.clone(),
            status: match d.status {
                ServerStatus::Normal => "",
                ServerStatus::Recommended => "recommended",
                ServerStatus::Deprecated => "deprecated",
                ServerStatus::Maintenance => "maintenance",
                ServerStatus::New => "new",
            },
            status_message: d.status_message.clone(),
            entry_country: d.entry_country.as_ref().map(|c| c.to_lowercase()).filter(|c| *c != country),
            multiplier: d.traffic_multiplier.filter(|m| *m != 1.0),
            members: (s.protocol == foxy_core::usub::BALANCER).then(|| s.data.value["member_ids"].as_array().map_or(0, Vec::len)),
            load: d.load_percent,
            unusable: s.inert.then(|| d.unusable.clone().unwrap_or_else(|| "Not supported in this build".to_string())),
            country,
        }
    }

    /// A USUB subscription's notices and account; `None` for other groups and legacy formats.
    fn usub_view(&self, g: &Group) -> Option<UsubView> {
        use foxy_core::model::AccountState;
        let GroupKind::Subscription(s) = &g.kind else { return None };
        let u = s.usub.as_ref();
        use foxy_core::usub::status::Answer;
        let status = s.http.answer.and_then(|a| {
            let answer = match a {
                Answer::Expired => "expired",
                Answer::Disabled => "disabled",
                Answer::NotFound => "not-found",
                Answer::Gone => "gone",
                Answer::Maintenance => "maintenance",
                // not the user's problem, or already shown as the refresh error
                Answer::RateLimited | Answer::Unreachable => return None,
            };
            let p = s.http.problem.clone().unwrap_or_default();
            let text = |t: String| Some(t).filter(|t| !t.is_empty());
            Some(crate::application::model::StatusView { answer, title: text(p.title), detail: text(p.detail), url: p.url, stopped: s.http.stopped })
        });
        if u.is_none() && s.login.is_none() {
            return status.map(|status| UsubView { status: Some(status), ..Default::default() });
        }
        let m = &s.meta;
        let fps = |v: &[String]| v.iter().map(|k| foxy_core::usub::sign::fingerprint(k)).collect::<Vec<_>>();
        Some(UsubView {
            login: s.login.is_some(),
            logged_out: s.login.as_ref().is_some_and(|l| l.logged_out),
            key_change: u.filter(|u| !u.pending_keys.is_empty()).map(|u| (fps(&u.pinned_keys), fps(&u.pending_keys))),
            moved_to: u.and_then(|u| u.moved_from.as_ref()).filter(|(_, at)| now().0 - at.0 <= 30 * 86_400).map(|_| host_of(&s.url)),
            plan: m.plan.clone(),
            state: match m.state {
                AccountState::Active => "",
                AccountState::Expired => "expired",
                AccountState::Limited => "limited",
                AccountState::Disabled => "disabled",
            },
            state_message: m.state_message.clone(),
            devices: m.connected_devices.map(|c| (c, m.allowed_devices.unwrap_or(0))),
            renew_url: https(&m.renew_url),
            panel_url: https(&m.web_page_url).or_else(|| https(&m.website_url)),
            support_url: https(&m.support_url),
            announcement: block_on(self.core.announcement(g.id, now())).ok().flatten().map(|mut a| {
                a.buttons.retain(|(_, url)| foxy_core::usub::login::origin(url).is_some());
                a
            }),
            status,
        })
    }

    fn preview_view(&self, o: &ImportOutcome) -> Vec<ServerView> {
        o.servers
            .iter()
            .enumerate()
            .map(|(i, e)| ServerView {
                id: format!("preview-{i}"),
                group_id: String::new(),
                name: display_name(&e.name),
                protocol: self.protocol_label(e.protocol),
                detail: String::new(),
                country: e.country.clone().unwrap_or_default().to_lowercase(),
                city: e.display.city.clone(),
                position: None,
                warning: None,
                tags: e.display.tags.clone(),
                unusable: e.display.unusable.clone(),
                ..Default::default()
            })
            .collect()
    }

    /// Field issues as one readable error (catalog text).
    fn invalid(&self, e: CoreError) -> anyhow::Error {
        match e {
            CoreError::Invalid(issues) => anyhow!("{}", issues.iter().map(|i| self.text(i.message)).collect::<Vec<_>>().join(" ")),
            e => e.into(),
        }
    }

    /// The editor's Save: an update or a new server, or (`copy`) a copy that core makes the selection.
    fn save_draft(&self, d: &EditorDoc, copy: bool) -> Result<String> {
        let group = if d.group_id.is_empty() { self.my_servers()? } else { GroupId(d.group_id.parse()?) };
        let draft = foxy_core::model::ServerDraft {
            id: d.server_id.as_deref().map(str::parse).transpose()?.map(ServerId),
            group,
            name: d.name.clone(),
            protocol: d.protocol.clone(),
            data: d.data.clone(),
            country: d.country.clone(),
            overrides: serde_json::from_value(d.overrides.clone()).unwrap_or_default(),
        };
        let saved = if copy { block_on(self.core.save_copy(draft)) } else { block_on(self.core.save_server(draft)) };
        match saved {
            Ok(id) => Ok(id.0.to_string()),
            Err(CoreError::Invalid(issues)) => bail!("{}", issues.iter().map(|i| self.text(i.message)).collect::<Vec<_>>().join(" ")),
            Err(e) => Err(e.into()),
        }
    }

    /// Core's built-in group (it always exists and keeps its id when renamed).
    fn my_servers(&self) -> Result<GroupId> {
        Ok(foxy_core::model::MY_SERVERS)
    }

    fn fetch_subscription(&self, url: &str) -> Result<HttpResponse> {
        if let Some((u, r)) = self.last_fetch.lock().unwrap().as_ref()
            && u == url
        {
            return Ok(r.clone());
        }
        let req = block_on(self.core.subscription_request(url))?;
        let resp = fetch(&req, None)?;
        if !(200..300).contains(&resp.status) {
            bail!("the subscription server answered HTTP {}", resp.status);
        }
        *self.last_fetch.lock().unwrap() = Some((url.to_string(), resp.clone()));
        Ok(resp)
    }
}

/// Names often start with a flag emoji; the country badge already shows it, and Windows fonts draw
/// regional indicators as plain letters ("TR Turkey").
fn display_name(name: &str) -> String {
    let flagless = name.trim_start_matches(|c: char| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)).trim_start();
    if flagless.is_empty() { name.to_string() } else { flagless.to_string() }
}

fn is_url(text: &str) -> bool {
    text.starts_with("https://") || text.starts_with("http://") && !text.contains(char::is_whitespace)
}

fn used(g: &Group) -> Option<f32> {
    let GroupKind::Subscription(s) = &g.kind else { return None };
    let m = &s.meta;
    m.total.filter(|t| *t > 0).map(|t| ((m.upload.unwrap_or(0) + m.download.unwrap_or(0)) as f32 / t as f32).min(1.))
}

fn usage(g: &Group) -> Option<Usage> {
    let GroupKind::Subscription(s) = &g.kind else { return None };
    let m = &s.meta;
    Some(Usage {
        used_bytes: (m.upload.is_some() || m.download.is_some()).then(|| m.upload.unwrap_or(0) + m.download.unwrap_or(0)),
        total_bytes: m.total.filter(|t| *t > 0),
        expire_days: m.expire.filter(|e| e.0 > 0).map(|e| (e.0 - now().0).div_euclid(86_400)),
        expire_date: m.expire.filter(|e| e.0 > 0).map(|e| e.0),
        updated_mins: s.last_fetch.map(|t| (now().0 - t.0).max(0) / 60),
        failed: s.last_error.is_some(),
    })
}

impl Catalog for CoreClient {
    fn protocols(&self) -> Result<Vec<String>> {
        Ok(block_on(self.core.protocols()).into_iter().map(|p| p.id.to_string()).collect())
    }
    fn fetch_asset_with(&self, url: &str, etag: Option<&str>, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<()> {
        let resp = self.download_geo(url, etag, progress)?;
        self.commit_geo(url, &resp)
    }
    fn download_geo(&self, url: &str, etag: Option<&str>, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<HttpResponse> {
        let req = HttpRequest {
            url: url.into(),
            headers: etag.map(|e| vec![("If-None-Match".to_string(), e.to_string())]).unwrap_or_default(),
            user_agent: foxy_core::io_spec::user_agent(),
            timeout_ms: 120_000,
            max_bytes: foxy_core::api::ASSET_MAX_BYTES,
            via: FetchVia::Current,
            signature_file: None,
            method: String::new(),
            body: None,
            no_redirects: false,
        };
        fetch_with(&req, None, progress)
    }
    fn commit_geo(&self, url: &str, resp: &HttpResponse) -> Result<()> {
        let Some(record) = block_on(self.core.verify_asset(url, resp, now()))? else { return Ok(()) };
        // kept in the user's data folder; Connect hands it to foxy-service as bytes (PutAsset, service_client.rs)
        let dir = super::paths::data_dir().join("assets");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(record.asset.file_name()), &resp.body)?;
        block_on(self.core.register_asset(record))?;
        self.prune_assets();
        Ok(())
    }
    fn geo_downloaded(&self, url: &str) -> bool {
        block_on(self.core.assets()).unwrap_or_default().iter().any(|r| r.url.as_deref() == Some(url))
    }
    fn use_default_geo(&self, url: &str) -> Result<()> {
        Ok(block_on(self.core.use_default_geo(url))?)
    }
    fn geo_fallback(&self) -> Vec<String> {
        block_on(self.core.geo_fallback()).unwrap_or_default()
    }
    fn run_due(&self) -> Vec<(String, Option<String>)> {
        let (specs, _) = match block_on(self.core.due(now())) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("subscriptions: due: {e:#}");
                return Vec::new();
            }
        };
        let mut geo = Vec::new();
        for spec in specs {
            let fail = |e: anyhow::Error| foxy_core::io_spec::IoFailure { message: format!("{e:#}") };
            match spec {
                IoSpec::FetchAsset { url, etag, .. } => geo.push((url, etag)),
                IoSpec::FetchSubscription { group, request } => {
                    let result = self.fetch_via(&request).map_err(fail);
                    if let Err(e) = block_on(self.core.report_io(IoResult::Subscription { group, result }, now())) {
                        eprintln!("subscriptions: group {}: {e:#}", group.0);
                    }
                    self.fetch_logos(group);
                }
                // its answer schedules the fetch (the next `due`)
                IoSpec::RefreshToken { group, request } => {
                    let result = self.fetch_via(&request).map_err(fail);
                    if let Err(e) = block_on(self.core.report_io(IoResult::Token { group, result }, now())) {
                        eprintln!("subscriptions: group {} token: {e:#}", group.0);
                    }
                }
                _ => {}
            }
        }
        // a refresh may have dropped or changed a provider's geo URL
        self.prune_assets();
        geo
    }
    fn convert_srs(&self, group: Option<&str>, progress: &(dyn Fn(usize, usize) + Sync)) {
        let groups: Vec<GroupId> = match group {
            Some(g) => g.parse().map(GroupId).into_iter().collect(),
            None => block_on(self.core.groups()).unwrap_or_default().into_iter().map(|g| g.id).collect(),
        };
        // what a connect to each protocol would ask for (one server per protocol is enough)
        let mut missing: Vec<foxy_core::assets::MissingAsset> = Vec::new();
        for g in groups {
            let mut seen: Vec<String> = Vec::new();
            for s in block_on(self.core.servers(g)).unwrap_or_default().into_iter().filter(|s| !s.inert) {
                if seen.contains(&s.protocol) {
                    continue;
                }
                seen.push(s.protocol.clone());
                if let Err(CoreError::MissingAssets(m)) = block_on(self.core.connect_plan(ConnectTarget::Server(s.id))) {
                    missing.extend(m.into_iter().filter(|m| m.format == AssetFormat::Srs));
                }
            }
        }
        missing.sort_by(|a, b| (a.kind.prefix(), &a.tag).cmp(&(b.kind.prefix(), &b.tag)));
        missing.dedup();
        for (i, m) in missing.iter().enumerate() {
            progress(i, missing.len());
            match self.register_srs(std::slice::from_ref(m)) {
                Ok(()) => eprintln!("geo: rule set {}:{} converted", m.kind.prefix(), m.tag),
                Err(e) => eprintln!("geo: rule set {}:{}: {e:#}", m.kind.prefix(), m.tag),
            }
        }
        progress(missing.len(), missing.len());
    }
    fn geo_info(&self, url: &str) -> Option<crate::application::ports::GeoFile> {
        let provider = block_on(self.core.groups()).ok()?.into_iter().find(|g| {
            matches!(&g.kind, foxy_core::model::GroupKind::Subscription(s)
                if s.provider.routing.as_ref().is_some_and(|rt| [rt.geo_files.geoip.as_deref(), rt.geo_files.geosite.as_deref()].contains(&Some(url))))
        })?;
        Some(crate::application::ports::GeoFile { url: url.to_string(), provider: provider.name })
    }
    fn server_hosts(&self) -> Vec<String> {
        let mut v: Vec<String> = block_on(self.core.groups())
            .unwrap_or_default()
            .iter()
            .flat_map(|g| block_on(self.core.servers(g.id)).unwrap_or_default())
            .map(|s| s.host)
            .filter(|h| !h.is_empty())
            .collect();
        v.sort();
        v.dedup();
        v
    }
    fn text(&self, id: &str) -> String {
        self.labels.get(id).cloned().unwrap_or_else(|| id.to_string())
    }
    fn share_options(&self, server_id: &str) -> Result<foxy_core::share::ShareOptions> {
        Ok(block_on(self.core.share_options(ServerId(server_id.parse()?)))?)
    }
    fn share_lines(&self, group_id: &str) -> Result<Vec<foxy_core::share::ShareLine>> {
        let id = if group_id.is_empty() { self.my_servers()? } else { GroupId(group_id.parse()?) };
        Ok(block_on(self.core.share_lines(id))?)
    }

    fn groups(&self) -> Result<Vec<GroupView>> {
        Ok(block_on(self.core.groups())?
            .iter()
            .map(|g| GroupView {
                id: g.id.0.to_string(),
                name: g.name.clone(),
                subscription: matches!(g.kind, GroupKind::Subscription(_)),
                builtin: g.id == foxy_core::model::MY_SERVERS,
                usage: usage(g),
                used: used(g),
                usub: self.usub_view(g),
            })
            .collect())
    }

    fn servers(&self, group_id: &str) -> Result<Vec<ServerView>> {
        let id = GroupId(group_id.parse()?);
        Ok(block_on(self.core.servers(id))?.iter().map(|s| self.view(s)).collect())
    }

    fn preview(&self, text: &str) -> Result<ImportPreview> {
        let text = text.trim();
        if let Some((url, key, name)) = sub_link(text) {
            let resp = self.fetch_subscription(&url)?;
            let o = block_on(self.core.preview_subscription_keyed(&resp, key.as_deref()))?;
            let host = host_of(&url);
            let m = &o.meta;
            let protocols: BTreeSet<String> = o.servers.iter().map(|e| self.protocol_label(e.protocol)).collect();
            return Ok(ImportPreview::Subscription(SubscriptionPreview {
                key_fingerprint: key.as_deref().map(foxy_core::usub::sign::fingerprint),
                title: name.or_else(|| m.title.clone()).unwrap_or_else(|| host.clone()),
                host,
                servers: self.preview_view(&o),
                protocols: protocols.into_iter().collect(),
                data_left: m.total.filter(|t| *t > 0).map(|t| t.saturating_sub(m.upload.unwrap_or(0) + m.download.unwrap_or(0))),
                expires_days: m.expire.filter(|e| e.0 > 0).map(|e| (e.0 - now().0).div_euclid(86_400).max(0)),
                update_hours: m.update_interval_hours,
                geo: o.routing.as_ref().map_or_else(Vec::new, |r| {
                    let mut v: Vec<String> = [&r.geo_files.geoip, &r.geo_files.geosite].into_iter().flatten().cloned().collect();
                    v.dedup();
                    v
                }),
            }));
        }
        match block_on(self.core.preview_import(text)) {
            Ok(o) if !o.servers.is_empty() => Ok(ImportPreview::Servers(self.preview_view(&o))),
            Ok(_) | Err(CoreError::Import(_)) => Ok(ImportPreview::NotRecognised),
            Err(e) => Err(e.into()),
        }
    }

    fn import(&self, text: &str, opts: &ImportOptions) -> Result<String> {
        let text = text.trim();
        if let Some((url, key, link_name)) = sub_link(text) {
            let resp = self.fetch_subscription(&url)?;
            let o = block_on(self.core.preview_subscription_keyed(&resp, key.as_deref()))?;
            let title = link_name.or_else(|| o.meta.title.clone()).unwrap_or_else(|| host_of(&url));
            let name = opts.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or(title);
            let id = block_on(self.core.add_subscription_keyed(&url, name.trim(), &resp, now(), key.as_deref()))?;
            self.fetch_logos(id);
            if let Some(hours) = opts.interval {
                // the sheet's "Manually" (Some(None)) is core's 0
                block_on(self.core.set_subscription_interval(id, Some(hours.unwrap_or(0))))?;
            }
            *self.last_fetch.lock().unwrap() = None;
            return Ok(id.0.to_string());
        }
        let group = match opts.group.as_deref() {
            Some(g) => GroupId(g.parse()?),
            None => self.my_servers()?,
        };
        block_on(self.core.import(text, group))?;
        Ok(group.0.to_string())
    }

    fn login_start(&self, input: &str, again: Option<&str>) -> Result<LoginPrompt> {
        let again = again.map(|g| g.parse().map(GroupId)).transpose()?;
        let req = block_on(self.core.login_request(input.trim(), again))?;
        let resp = fetch(&req, None)?;
        let p = block_on(self.core.login_metadata(&resp))?;
        Ok(LoginPrompt { unicode: idn_unicode(&p.host), host: p.host, key_fingerprint: p.key_fingerprint })
    }

    fn login_authorize(&self, label: &str) -> Result<String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let redirect = format!("http://127.0.0.1:{}/callback", listener.local_addr()?.port());
        let mut random = [0u8; 64];
        getrandom::fill(&mut random).map_err(|e| anyhow!("no OS randomness: {e}"))?;
        let url = block_on(self.core.login_authorize(CLIENT_ID, &redirect, &random, label.trim()))?;
        *self.login.lock().unwrap() = Some((listener, redirect));
        Ok(url)
    }

    fn login_wait(&self, name: &str, page: &str, cancel: &std::sync::atomic::AtomicBool) -> Result<String> {
        let (listener, redirect) = self.login.lock().unwrap().take().context("no login in progress")?;
        let deadline = std::time::Instant::now() + Duration::from_secs(600);
        let r = (|| {
            let target = super::loopback::wait(&listener, page, cancel, deadline)?;
            drop(listener);
            let base = redirect.trim_end_matches("/callback");
            let token = fetch(&block_on(self.core.login_callback(&format!("{base}{target}")))?, None)?;
            let first = block_on(self.core.login_token(&token, now()))?;
            // every HTTP answer goes to login_finish (it refuses what it must and arms the revocation); a transport
            // failure becomes a refused answer so the new token is revoked too
            let resp = fetch(&first, None).unwrap_or(HttpResponse { status: 503, headers: Vec::new(), body: Vec::new() });
            let id = block_on(self.core.login_finish(name.trim(), &resp, now()))?;
            self.fetch_logos(id);
            Ok(id.0.to_string())
        })();
        if r.is_err()
            && let Some(req) = block_on(self.core.login_abort_request())
        {
            let _ = fetch(&req, None);
        }
        r
    }

    fn logout(&self, group_id: &str) -> Result<()> {
        if let Some(req) = block_on(self.core.logout_request(GroupId(group_id.parse()?)))? {
            // best effort, once: the tokens are already forgotten
            let _ = self.fetch_via(&req);
        }
        Ok(())
    }

    fn accept_new_key(&self, group_id: &str) -> Result<()> {
        Ok(block_on(self.core.accept_new_key(GroupId(group_id.parse()?), now()))?)
    }

    fn undo_move(&self, group_id: &str) -> Result<()> {
        if !block_on(self.core.undo_move(GroupId(group_id.parse()?), now()))? {
            bail!("the move is older than 30 days");
        }
        Ok(())
    }

    fn dismiss_announcement(&self, group_id: &str, id: &str) -> Result<()> {
        Ok(block_on(self.core.dismiss_announcement(GroupId(group_id.parse()?), id))?)
    }

    fn rule_set_info(&self, url: &str) -> Option<foxy_core::RuleSetInfo> {
        block_on(self.core.rule_set_info(url)).ok().flatten()
    }

    fn update_rule_set(&self, url: &str) -> Result<foxy_core::RuleSetInfo> {
        let req = HttpRequest {
            url: url.to_string(),
            headers: Vec::new(),
            user_agent: "Foxy".into(),
            timeout_ms: 30_000,
            max_bytes: foxy_core::api::ASSET_MAX_BYTES,
            via: Default::default(),
            signature_file: None,
            method: String::new(),
            body: None,
            no_redirects: false,
        };
        let resp = fetch(&req, None)?;
        match block_on(self.core.record_rule_set(url, &resp, now())) {
            Err(CoreError::Invalid(i)) => bail!("{}", self.text(i.first().map_or("error-asset-format", |i| i.message))),
            r => Ok(r?),
        }
    }

    fn last_target(&self) -> Option<String> {
        match block_on(self.core.last_target()).ok()?? {
            ConnectTarget::Server(s) => Some(s.0.to_string()),
            ConnectTarget::Auto(_) | ConnectTarget::AutoAll => None,
        }
    }

    fn report_session(&self, event: &foxy_ipc::SessionEvent) {
        block_on(self.core.report_session(event.clone()));
    }

    fn recent(&self) -> Vec<String> {
        block_on(self.core.recent()).unwrap_or_default().into_iter().map(|s| s.0.to_string()).collect()
    }

    fn last_camera(&self) -> Option<String> {
        block_on(self.core.last_camera()).ok()?
    }

    fn set_last_camera(&self, name: &str) {
        let _ = block_on(self.core.set_last_camera(name));
    }

    fn connect_plan(&self, server_id: &str) -> Result<ConnectPlan> {
        let target = ConnectTarget::Server(ServerId(server_id.parse()?));
        let _ = block_on(self.core.set_last_target(target));
        self.plan_for(target)
    }

    fn latency_method(&self) -> Result<&'static str> {
        Ok(match block_on(self.core.settings())?.latency_method {
            LatencyMethod::TcpConnect => "tcp",
            LatencyMethod::Icmp => "icmp",
            _ => "http",
        })
    }

    fn set_latency_method(&self, method: &str) -> Result<()> {
        let mut s = block_on(self.core.settings())?;
        s.latency_method = match method {
            "tcp" => LatencyMethod::TcpConnect,
            "icmp" => LatencyMethod::Icmp,
            _ => LatencyMethod::RealDelay,
        };
        Ok(block_on(self.core.save_settings(&s))?)
    }

    fn delete_server(&self, server_id: &str) -> Result<()> {
        Ok(block_on(self.core.delete_server(ServerId(server_id.parse()?)))?)
    }

    fn refresh(&self, group_id: &str) -> Result<()> {
        let group = GroupId(group_id.parse()?);
        // a login subscription may need a new access token first (USUB §10.6): at most one round
        for _ in 0..2 {
            match block_on(self.core.refresh_subscription(group, now()))? {
                IoSpec::RefreshToken { request, .. } => {
                    // the same way as the subscription itself ("Fetch through")
                    let result = self.fetch_via(&request).map_err(|e| foxy_core::io_spec::IoFailure { message: format!("{e:#}") });
                    block_on(self.core.report_io(IoResult::Token { group, result }, now()))?;
                }
                IoSpec::FetchSubscription { request, .. } => {
                    let result = self.fetch_via(&request).map_err(|e| foxy_core::io_spec::IoFailure { message: format!("{e:#}") });
                    block_on(self.core.report_io(IoResult::Subscription { group, result }, now()))?;
                    self.fetch_logos(group);
                    // a failed fetch keeps the old servers and only records why: the Update button and foxyctl say it
                    let groups = block_on(self.core.groups())?;
                    if let Some(GroupKind::Subscription(s)) = groups.iter().find(|g| g.id == group).map(|g| &g.kind)
                        && let Some(why) = &s.last_error
                    {
                        bail!("{why}");
                    }
                    return Ok(());
                }
                _ => bail!("not a subscription"),
            }
        }
        bail!("the provider didn't give a new access token")
    }

    fn delete_group(&self, group_id: &str, keep: bool) -> Result<()> {
        let how = if keep { GroupServers::MoveToMine } else { GroupServers::Delete };
        block_on(self.core.delete_group(GroupId(group_id.parse()?), how))?;
        self.prune_assets();
        Ok(())
    }

    fn take_removed(&self) -> Vec<(String, bool)> {
        std::mem::take(&mut *self.events.0.lock().unwrap())
    }

    fn group_doc(&self, group_id: &str) -> Result<GroupDoc> {
        let id = if group_id.is_empty() { self.my_servers()? } else { GroupId(group_id.parse()?) };
        let groups = block_on(self.core.groups())?;
        let g = groups.iter().find(|g| g.id == id).ok_or_else(|| anyhow!("that group no longer exists"))?;
        let sub = match &g.kind {
            GroupKind::User => None,
            GroupKind::Subscription(s) => {
                let m = &s.meta;
                let n = block_on(self.core.servers(id))?.len();
                let logo = |dark| block_on(self.core.logo(id, dark)).ok().flatten().map(|f| (f.mime, f.bytes));
                Some(SubDoc {
                    logo: logo(false),
                    logo_dark: logo(true),
                    url: s.url.clone(),
                    interval_hours: s.interval_hours,
                    provider_hours: m.update_interval_hours,
                    fetch_via: match s.fetch_via {
                        FetchVia::Direct => "direct".into(),
                        FetchVia::Current => "current".into(),
                        FetchVia::Server(x) => x.0.to_string(),
                    },
                    title: m.title.clone(),
                    host: s.url.split("://").nth(1).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("").rsplit('@').next().unwrap_or("").to_string(),
                    used_bytes: (m.upload.is_some() || m.download.is_some()).then(|| m.upload.unwrap_or(0) + m.download.unwrap_or(0)),
                    total_bytes: m.total.filter(|t| *t > 0),
                    expire_days: m.expire.filter(|e| e.0 > 0).map(|e| (e.0 - now().0).div_euclid(86_400)),
                    expire_date: m.expire.filter(|e| e.0 > 0).map(|e| e.0),
                    updated_mins: s.last_fetch.map(|t| (now().0 - t.0).max(0) / 60),
                    servers: n,
                    announce: m.announce.clone(),
                    web_page: m.web_page_url.clone(),
                    support: m.support_url.clone(),
                    last_error: s.last_error.clone(),
                })
            }
        };
        Ok(GroupDoc {
            id: Some(g.id.0.to_string()),
            builtin: g.id == foxy_core::model::MY_SERVERS,
            name: g.name.clone(),
            overrides: serde_json::to_value(&g.overrides)?,
            auto_show: g.auto.show,
            retest_minutes: g.auto.retest_minutes,
            switch_ms: g.auto.switch_ms,
            sub,
        })
    }

    fn save_group(&self, d: &GroupDoc, order: &[String], moves: &[(String, String)]) -> Result<String> {
        if let (Some(x), Some(s)) = (&d.id, &d.sub) {
            block_on(self.core.set_subscription_url(GroupId(x.parse()?), s.url.trim())).map_err(|e| self.invalid(e))?;
        }
        let id = match &d.id {
            Some(x) => {
                let id = GroupId(x.parse()?);
                block_on(self.core.rename_group(id, &d.name))?;
                id
            }
            None => block_on(self.core.create_group(&d.name))?,
        };
        block_on(self.core.set_group_overrides(id, serde_json::from_value(d.overrides.clone()).unwrap_or_default()))?;
        block_on(self.core.set_group_auto(id, AutoGroup { show: d.auto_show, retest_minutes: d.retest_minutes, switch_ms: d.switch_ms }))?;
        if let Some(s) = &d.sub {
            block_on(self.core.set_subscription_interval(id, s.interval_hours))?;
            let via = match s.fetch_via.as_str() {
                "direct" => FetchVia::Direct,
                "current" => FetchVia::Current,
                x => FetchVia::Server(ServerId(x.parse()?)),
            };
            block_on(self.core.set_subscription_fetch(id, via)).map_err(|e| self.invalid(e))?;
        } else if !order.is_empty() {
            let ids = order.iter().map(|s| s.parse().map(ServerId)).collect::<Result<Vec<_>, _>>()?;
            block_on(self.core.reorder_servers(id, &ids))?;
        }
        for (server, to) in moves {
            self.move_server(server, to)?;
        }
        Ok(id.0.to_string())
    }

    fn group_inherited(&self, group_id: Option<&str>, overrides: &Value) -> Result<Value> {
        let o = serde_json::from_value(overrides.clone()).unwrap_or_default();
        let r = match group_id {
            Some(g) => block_on(self.core.resolved_for_group(GroupId(g.parse()?), &o))?,
            None => foxy_core::settings::resolve(&block_on(self.core.settings())?, &o, None),
        };
        Ok(serde_json::to_value(r)?)
    }

    fn move_server(&self, server_id: &str, group_id: &str) -> Result<()> {
        let to = if group_id.is_empty() { self.my_servers()? } else { GroupId(group_id.parse()?) };
        Ok(block_on(self.core.move_server(ServerId(server_id.parse()?), to))?)
    }

    fn form(&self, protocol: &str) -> Result<FormSchema> {
        Ok(block_on(self.core.form(protocol))?)
    }
    fn settings(&self) -> Result<(Value, FormSchema)> {
        crate::application::ports::core_settings::get(&self.core)
    }
    fn validate_settings(&self, v: &Value) -> Result<Vec<(String, String)>> {
        crate::application::ports::core_settings::validate(v)
    }
    fn save_settings(&self, v: &Value) -> Result<()> {
        crate::application::ports::core_settings::save(&self.core, v)
    }
    fn reset_settings(&self) -> Result<Value> {
        crate::application::ports::core_settings::reset(&self.core)
    }
    fn delete_all_data(&self) -> Result<()> {
        crate::application::ports::core_settings::delete_all(&self.core)
    }

    fn overrides_form(&self) -> Result<FormSchema> {
        Ok(block_on(self.core.overrides_form()))
    }
    fn template(&self, protocol: &str) -> Result<Value> {
        Ok(block_on(self.core.template(protocol))?)
    }
    fn editor_doc(&self, server_id: &str) -> Result<EditorDoc> {
        let s = block_on(self.core.server(ServerId(server_id.parse()?)))?;
        let groups = block_on(self.core.groups())?;
        let sub = groups.iter().find(|g| g.id == s.group && matches!(g.kind, GroupKind::Subscription(_)));
        Ok(EditorDoc {
            server_id: Some(server_id.into()),
            protocol_label: self.protocol_label(&s.protocol),
            protocol: s.protocol,
            name: s.name,
            group_id: s.group.0.to_string(),
            data: s.data.value,
            overrides: serde_json::to_value(&s.overrides)?,
            read_only: sub.is_some(),
            source: sub.map(|g| g.name.clone()),
            country: s.country,
        })
    }
    fn validate(&self, protocol: &str, data: &Value) -> Result<Vec<(String, String)>> {
        Ok(block_on(self.core.validate(protocol, data))?.into_iter().map(|i| (i.field, i.message.to_string())).collect())
    }
    fn save(&self, d: &EditorDoc) -> Result<String> {
        self.save_draft(d, false)
    }
    fn save_copy(&self, d: &EditorDoc) -> Result<String> {
        self.save_draft(d, true)
    }
    fn inherited(&self, group_id: &str, overrides: &Value) -> Result<Value> {
        let group = if group_id.is_empty() { self.my_servers()? } else { GroupId(group_id.parse()?) };
        let o = serde_json::from_value(overrides.clone()).unwrap_or_default();
        Ok(serde_json::to_value(block_on(self.core.resolved_for(group, &o))?)?)
    }
    fn generate(&self, what: Generate) -> Result<String> {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| anyhow!("no OS randomness: {e}"))?;
        Ok(match what {
            Generate::Uuid => foxy_core::keygen::uuid_v4(b[..16].try_into()?),
            Generate::KeyPair => foxy_core::keygen::key_pair(b).0,
        })
    }
    fn test_draft(&self, protocol: &str, data: &Value, group: &str) -> Result<DraftTest> {
        let out = std::sync::Mutex::new(None);
        self.run_draft(protocol, data, group, &std::sync::atomic::AtomicBool::new(false), &|e| {
            if let LatEvent::Result(_, l) = e {
                *out.lock().unwrap() = Some(l);
            }
        })?;
        Ok(match out.into_inner().unwrap() {
            Some(Latency::Ms { ms, method }) => DraftTest::Passed { ms, method },
            _ => {
                let (host, port) = block_on(self.core.draft_endpoint(protocol, data))?;
                let reachable = tcp_ms(&host, port).is_some();
                let f = block_on(self.core.draft_failure(protocol, data, Some(reachable)))?;
                DraftTest::Failed { message: f.message.into(), section: f.section.map(Into::into) }
            }
        })
    }
}

/// foxy-probe is a console program; started from the windowless UI it would open a console window of its own.
fn probe_command(install_dir: &std::path::Path) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new(install_dir.join("foxy-probe.exe"));
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
        c
    }
    #[cfg(not(windows))]
    Command::new(install_dir.join("foxy-probe"))
}

/// A foxy-probe holding one engine instance open; dropping it closes stdin and the instance stops.
struct Held(std::process::Child);

impl Drop for Held {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        if self.0.wait_timeout_ms(2000).is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

trait WaitTimeout {
    fn wait_timeout_ms(&mut self, ms: u64) -> Option<std::process::ExitStatus>;
}

impl WaitTimeout for std::process::Child {
    fn wait_timeout_ms(&mut self, ms: u64) -> Option<std::process::ExitStatus> {
        let end = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            if let Ok(Some(s)) = self.try_wait() {
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

impl CoreClient {
    /// Deletes the downloaded geo files core no longer uses (foxy-service evicts its own copies by size).
    fn prune_assets(&self) {
        let dir = super::paths::data_dir().join("assets");
        for f in block_on(self.core.prune_assets()).unwrap_or_default() {
            let _ = std::fs::remove_file(dir.join(f));
        }
    }

    fn plan_for(&self, target: ConnectTarget) -> Result<ConnectPlan> {
        match block_on(self.core.connect_plan(target)) {
            Err(CoreError::MissingAssets(missing)) => {
                self.register_srs(&missing)?;
                Ok(block_on(self.core.connect_plan(target))?)
            }
            r => Ok(r?),
        }
    }

    /// A subscription fetch as its "Fetch through" says: `Current` (and `Direct` while disconnected) is a plain
    /// GET; `Direct` while connected and `Server` run a short-lived engine (foxy-probe `--hold`) with a
    /// password-protected loopback SOCKS5 inbound, pinned to the physical adapter while connected.
    /// Right after a refresh: the provider's logo or favicon (USUB §4.9), the subscription's way, best effort. A
    /// failed logo makes core ask for the favicon in the same refresh, hence a few rounds.
    fn fetch_logos(&self, group: GroupId) {
        for _ in 0..3 {
            let Ok(reqs) = block_on(self.core.logo_requests(group, now())) else { return };
            if reqs.is_empty() {
                return;
            }
            for r in reqs {
                let result = self.fetch_via(&r.request).map_err(|e| foxy_core::io_spec::IoFailure { message: format!("{e:#}") });
                let _ = block_on(self.core.report_logo(group, r.kind, result, now()));
            }
        }
    }

    fn fetch_via(&self, req: &HttpRequest) -> Result<HttpResponse> {
        let physical = super::os::tunneled_physical_if()?;
        if matches!(req.via, FetchVia::Current) || (matches!(req.via, FetchVia::Direct) && physical.is_none()) {
            return fetch(req, None);
        }
        // Limitation: the port is freed and re-bound by the engine; a local process could take it in between (the fetch
        // then fails; TLS keeps the content safe).
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let secret = |n: usize| -> Result<String> {
            let mut b = vec![0u8; n];
            getrandom::fill(&mut b).map_err(|e| anyhow!("randomness: {e}"))?;
            Ok(b.iter().map(|x| format!("{x:02x}")).collect())
        };
        let (user, pass) = (secret(8)?, secret(16)?);
        let cfg = block_on(self.core.fetch_proxy_config(&req.via, physical.as_deref(), port, &user, &pass))?;
        let mut child = probe_command(&self.install_dir)
            .arg("--hold")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("start foxy-probe")?;
        let mut stdin = child.stdin.take().context("probe stdin")?;
        let mut stdout = child.stdout.take().context("probe stdout")?;
        if let Some(e) = child.stderr.take() {
            super::ui_log::follow(foxy_ipc::LogSource::Probe, e);
        }
        let kind = if cfg.engine == Engine::SingBox { 2 } else { 1 };
        // The config carries secrets: stdin, never the command line.
        write_frame(&mut stdin, &ProbeTarget { kind, config: cfg.config.into_bytes() })?;
        stdin.flush()?;
        child.stdin = Some(stdin);
        let held = Held(child);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(read_frame::<Option<String>>(&mut stdout)));
        let started = rx
            .recv_timeout(Duration::from_millis(req.timeout_ms.into()))
            .map_err(|_| anyhow!("the fetch-through engine didn't start in time"))??;
        if let Some(e) = started {
            bail!("couldn't start the fetch-through engine: {e}");
        }
        // socks5h: the engine resolves the host too, so no name leaks to the local resolver
        let r = fetch(req, Some(&format!("socks5h://{user}:{pass}@127.0.0.1:{port}")));
        drop(held);
        r
    }

}

fn tcp_ms(host: &str, port: u16) -> Option<u32> {
    use std::net::{TcpStream, ToSocketAddrs};
    let addr = (host, port).to_socket_addrs().ok()?.next()?;
    let t = std::time::Instant::now();
    TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    Some(t.elapsed().as_millis() as u32)
}

/// One ICMP echo to the server's IPv4 address (UDP-only protocols can't be measured with TCP).
#[cfg(windows)]
fn icmp_ms(host: &str) -> Option<u32> {
    use std::net::{IpAddr, ToSocketAddrs};
    use windows::Win32::NetworkManagement::IpHelper::{ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho};
    let ip = (host, 0).to_socket_addrs().ok()?.find_map(|a| match a.ip() {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    })?;
    // SAFETY: handle closed below; the reply buffer holds one reply plus the 32-byte payload.
    unsafe {
        let h = IcmpCreateFile().ok()?;
        let data = [0u8; 32];
        let mut reply = vec![0u8; size_of::<ICMP_ECHO_REPLY>() + data.len() + 8];
        let n = IcmpSendEcho(h, u32::from_ne_bytes(ip.octets()), data.as_ptr().cast(), data.len() as u16, None, reply.as_mut_ptr().cast(), reply.len() as u32, 2000);
        let _ = IcmpCloseHandle(h);
        let r = std::ptr::read_unaligned(reply.as_ptr() as *const ICMP_ECHO_REPLY);
        (n > 0 && r.Status == 0).then_some(r.RoundTripTime.max(1))
    }
}

/// Linux: the system's `ping` (setuid or with the raw-socket capability), so foxy-probe needs no privilege.
#[cfg(not(windows))]
fn icmp_ms(host: &str) -> Option<u32> {
    use std::net::{IpAddr, ToSocketAddrs};
    let ip = (host, 0).to_socket_addrs().ok()?.find_map(|a| matches!(a.ip(), IpAddr::V4(_)).then(|| a.ip()))?;
    let out = Command::new("ping").args(["-n", "-c", "1", "-W", "2", &ip.to_string()]).output().ok()?;
    ping_ms(&String::from_utf8_lossy(&out.stdout))
}

/// "64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=12.3 ms" → 12.
#[cfg(not(windows))]
fn ping_ms(out: &str) -> Option<u32> {
    let t = out.split("time=").nth(1)?.split_whitespace().next()?;
    Some((t.parse::<f32>().ok()?.round() as u32).max(1))
}

#[cfg(all(test, not(windows)))]
#[test]
fn reads_ping_time() {
    assert_eq!(ping_ms("PING 1.1.1.1 (1.1.1.1) 56(84) bytes of data.\n64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=12.6 ms\n"), Some(13));
    assert_eq!(ping_ms("1 packets transmitted, 0 received"), None);
}


/// The probe runner's I/O for one run: a list of saved servers, or the editor's unsaved draft.
struct RunIo<'a> {
    c: &'a CoreClient,
    draft: Option<(&'a str, &'a Value, GroupId)>,
    /// While connected, probes leave by the physical adapter (around the tunnel).
    physical: Option<String>,
    settings: foxy_core::settings::GlobalSettings,
}

impl super::probe_runner::ProbeIo for RunIo<'_> {
    fn plan(&self, ids: &[String], real_delay: bool, ips: &foxy_core::generate::ServerIps) -> Result<Vec<foxy_core::generate::ProbeGroup>> {
        let core = &self.c.core;
        Ok(match self.draft {
            Some((protocol, data, group)) => block_on(core.probe_plan_draft(protocol, data, group, self.physical.as_deref(), real_delay, ips))?,
            None => {
                let ids: Vec<ServerId> = ids.iter().filter_map(|i| i.parse().ok().map(ServerId)).collect();
                block_on(core.probe_plan(&ids, self.physical.as_deref(), real_delay, ips))?
            }
        })
    }
    fn resolver(&self) -> foxy_core::settings::ServerResolver {
        self.settings.server_resolver.clone()
    }
    fn url(&self) -> String {
        self.settings.latency_url.clone()
    }
    fn batch(&self, req: foxy_ipc::ProbeBatch, cancel: &dyn Fn() -> bool, on: &mut dyn FnMut(Value)) -> Result<()> {
        super::probe_runner::spawn_batch(probe_command(&self.c.install_dir), &req, cancel, on)
    }
    fn direct(&self, method: LatencyMethod, ip: Option<&str>, host: &str, port: u16) -> Option<u32> {
        let host = ip.unwrap_or(host);
        match method {
            LatencyMethod::Icmp => icmp_ms(host),
            _ => tcp_ms(host, port),
        }
    }
}

impl CoreClient {
    fn run_io<'a>(&'a self, draft: Option<(&'a str, &'a Value, GroupId)>) -> Result<RunIo<'a>> {
        Ok(RunIo { c: self, draft, physical: super::os::tunneled_physical_if().ok().flatten(), settings: block_on(self.core.settings())? })
    }

    fn report(&self, id: &str, l: &Latency) {
        let (Ok(id), Latency::Ms { .. } | Latency::Failed { engine: false }) = (id.parse(), l) else { return };
        let method = match l {
            Latency::Ms { method, .. } => *method,
            _ => LatencyMethod::RealDelay,
        };
        let rtt_ms = if let Latency::Ms { ms, .. } = l { Some(*ms) } else { None };
        let _ = block_on(self.core.report_io(IoResult::Latency { server: ServerId(id), method, rtt_ms }, now()));
    }
}

impl Prober for CoreClient {
    fn run(&self, ids: &[String], real_delay: bool, cancel: &std::sync::atomic::AtomicBool, on: &(dyn Fn(LatEvent) + Sync)) -> Result<()> {
        let io = self.run_io(None)?;
        super::probe_runner::run(&io, ids, real_delay, cancel, &|e| {
            if let LatEvent::Result(id, l) = &e {
                self.report(id, l);
            }
            on(e);
        })
    }
    fn run_draft(&self, protocol: &str, data: &Value, group: &str, cancel: &std::sync::atomic::AtomicBool, on: &(dyn Fn(LatEvent) + Sync)) -> Result<()> {
        let io = self.run_io(Some((protocol, data, GroupId(group.parse()?))))?;
        super::probe_runner::run(&io, &["0".to_string()], true, cancel, on)
    }
    fn through_tunnel(&self, id: &str) -> Latency {
        let url = block_on(self.core.settings()).map(|s| s.latency_url).unwrap_or_default();
        let l = super::probe_runner::through_tunnel(&url).map_or(Latency::Failed { engine: false }, |ms| Latency::Ms { ms, method: LatencyMethod::RealDelay });
        eprintln!("latency: server {id}: through the tunnel {}", if let Latency::Ms { ms, .. } = l { format!("{ms} ms") } else { "timeout".into() });
        self.report(id, &l);
        l
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn flag_is_stripped() {
        assert_eq!(super::display_name("\u{1F1F9}\u{1F1F7} Turkey Gaming"), "Turkey Gaming");
        assert_eq!(super::display_name("Plain"), "Plain");
    }
}

impl crate::application::ports::SpeedTest for CoreClient {
    fn run(
        &self,
        cancel: &std::sync::atomic::AtomicBool,
        progress: &(dyn Fn(crate::application::ports::SpeedPhase, u64) + Sync),
    ) -> Result<(String, foxy_core::speedtest::SpeedResult)> {
        let plan = block_on(self.core.speed_test_plan()).map_err(|e| match e {
            CoreError::Invalid(i) if !i.is_empty() => anyhow!(i[0].message),
            e => e.into(),
        })?;
        let (target, samples) = super::speed_test::run(&plan, cancel, progress)?;
        Ok((target, foxy_core::speedtest::summarise(&samples)))
    }
}


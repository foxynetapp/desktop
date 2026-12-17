//! Sample data behind the real ports, for screenshots of every state without a VPN
//! (feature `fixtures`, never shipped). `FOXY_FIXTURE` picks the session state.

use std::{collections::HashMap, sync::Arc, time::Instant};

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

use anyhow::{Result, bail};
use foxy_core::{
    model::ServerId,
    session::{Diagnosis, SessionEvent, SessionState},
};
use foxy_ipc::{ConnectPlan, ServiceEvent};

use crate::application::{
    editor::{DraftTest, EditorDoc, FormSchema, Generate, GroupDoc, SubDoc, set},
    model::{GroupView, ImportPreview, Latency, NetInfo, ServerView, SubscriptionPreview, Usage},
    ports::{Catalog, LatEvent, Logs, NetLookup, Ports, Prober, SpeedPhase, SpeedTest, Tunnel},
};
use foxy_core::{Core, caps::PlatformCaps, events::{Event, EventSink}, model::GroupId};
use serde_json::{Value, json};

/// (id, group, name, protocol, detail, country, city, lat, lon, ping)
type Row = (u64, &'static str, &'static str, &'static str, &'static str, &'static str, &'static str, f32, f32, u32);
const SERVERS: &[Row] = &[
    (1, "nimbus", "Frankfurt 1", "VLESS", "Reality", "de", "Frankfurt", 50.1, 8.7, 61),
    (2, "nimbus", "Frankfurt 2", "Hysteria2", "", "de", "Frankfurt", 50.1, 8.7, 58),
    (3, "nimbus", "Amsterdam", "Trojan", "WS", "nl", "Amsterdam", 52.4, 4.9, 66),
    (4, "nimbus", "Helsinki", "TUIC", "v5", "fi", "Helsinki", 60.2, 24.9, 79),
    (5, "nimbus", "Tokyo", "VMess", "gRPC", "jp", "Tokyo", 35.7, 139.7, 212),
    (6, "nimbus", "Singapore", "Shadowsocks", "2022", "sg", "Singapore", 1.35, 103.8, 174),
    (7, "lab", "Home router", "WireGuard", "", "lan", "Local network", f32::NAN, f32::NAN, 12),
    (8, "lab", "VPS Istanbul", "AmneziaWG", "", "tr", "Istanbul", 41.0, 29.0, 44),
    (9, "lab", "Old office", "PPTP", "", "de", "Berlin", 52.5, 13.4, 31),
    (10, "work", "Office", "OpenVPN", "", "nl", "Amsterdam", 52.4, 4.9, 23),
    (11, "work", "Branch office", "IKEv2 / IPsec", "", "nl", "Rotterdam", 51.9, 4.5, 38),
];
/// The connected server (FOXY_CURRENT=<row id> picks another, e.g. 8 for the Turkish flag).
fn current() -> u64 {
    std::env::var("FOXY_CURRENT").ok().and_then(|v| v.parse().ok()).unwrap_or(2)
}

pub struct Fixture {
    state: String,
    started: Instant,
    lat: std::sync::Mutex<&'static str>,
    /// Real core (in memory) for the editor: real forms, templates, validation and saving.
    core: Core,
    group: GroupId,
    /// The groups as the group editor saves them (sample data to start).
    groups: std::sync::Mutex<Vec<GroupDoc>>,
    /// Server id -> group id, in display order (moves, reorders, deletes change it).
    members: std::sync::Mutex<Vec<(u64, String)>>,
    /// Rule-set checks by URL ("2 h ago · 1,284 rules" and "Yesterday · 18 rules").
    rule_sets: std::sync::Mutex<HashMap<String, foxy_core::RuleSetInfo>>,
    /// Clear was pressed in the log viewer: no sample backlog any more.
    log_cleared: std::sync::atomic::AtomicBool,
    /// The server FOXY_AUTOCONNECT's launch connect picked.
    dialing: std::sync::Mutex<Option<ServerId>>,
    /// FOXY_CONNECT=ok|fail (foxyctl tests): connect and disconnect change the session (ok: Connected; fail: Error).
    session: std::sync::Mutex<Option<SessionState>>,
    /// Servers the editor created: (view id = ADDED + core id, group id, name, protocol label).
    added: std::sync::Mutex<Vec<(u64, String, String, String)>>,
    /// The selection as core keeps it (`last_target`), under view ids: a saved copy.
    last: std::sync::Mutex<Option<String>>,
    /// Servers reported Connected, newest first (core's recent list), under view ids.
    recent: std::sync::Mutex<Vec<String>>,
}

/// Editor-created servers' view ids start here, past the sample rows; the rest is the in-memory core's id.
const ADDED: u64 = 1000;

fn fixture_groups() -> Vec<GroupDoc> {
    let user = |id: &str, name: &str| GroupDoc { id: Some(id.into()), name: name.into(), overrides: json!({}), auto_show: true, retest_minutes: Some(5), switch_ms: 30, ..Default::default() };
    vec![
        GroupDoc {
            sub: Some(SubDoc {
                logo: std::env::var("FOXY_USUB").is_ok_and(|v| v.split(',').any(|x| x == "logo"))
                    .then(|| ("image/svg+xml".to_string(), include_bytes!("../../assets/logo.svg").to_vec())),
                url: "https://sub.nimbus.example/s/8f2a0c71d4e94b6aa1c3".into(),
                provider_hours: Some(12),
                fetch_via: "direct".into(),
                title: Some("Nimbus".into()),
                host: "sub.nimbus.example".into(),
                used_bytes: Some(32_400_000_000),
                total_bytes: Some(100_000_000_000),
                expire_days: Some(21),
                expire_date: Some(1_797_552_000), // 2026-12-18
                updated_mins: Some(120),
                servers: 6,
                announce: Some("Nimbus: maintenance on Tokyo, Sunday 02:00–04:00 UTC.".into()),
                web_page: Some("https://nimbus.example".into()),
                support: Some("https://t.me/nimbus_support".into()),
                ..Default::default()
            }),
            ..user("nimbus", "Nimbus")
        },
        GroupDoc { builtin: true, ..user("mine", "My servers") },
        user("lab", "Home lab"),
        user("work", "Work"),
    ]
}

/// Nimbus as a USUB subscription. `FOXY_USUB` adds notices: any of `loggedout`, `key`, `moved`, `critical`,
/// `expired` (a provider status with its own words and link), `gone` (stopped: Update now), `logo` (the provider's
/// logo on the group editor's card); comma-separated. The plan, devices, links and an info announcement are always
/// there.
fn fixture_usub() -> crate::application::model::UsubView {
    use foxy_core::model::{Announcement, AnnouncementLevel};
    let on = |k: &str| std::env::var("FOXY_USUB").is_ok_and(|v| v.split(',').any(|x| x == k));
    let critical = on("critical");
    crate::application::model::UsubView {
        login: true,
        logged_out: on("loggedout"),
        key_change: on("key").then(|| (vec!["9F2C:41AB:0D3E:77C1:5B20:E8F4:1A6D:C093".into()], vec!["3E81:C2D0:9A47:1F6B:84E2:07DC:B5A9:6E13".into()])),
        moved_to: on("moved").then(|| "sub2.nimbus.example".into()),
        plan: Some("Pro · 100 GB".into()),
        state: if critical { "limited" } else { "" },
        state_message: critical.then(|| "Top up to keep using Nimbus this month.".into()),
        devices: Some((2, 5)),
        renew_url: Some("https://nimbus.example/renew".into()),
        panel_url: Some("https://nimbus.example/account".into()),
        support_url: Some("https://t.me/nimbus_support".into()),
        announcement: Some(Announcement {
            id: if critical { "outage-1".into() } else { "maint-7".into() },
            level: if critical { AnnouncementLevel::Critical } else { AnnouncementLevel::Info },
            title: if critical { "Frankfurt outage".into() } else { "Tokyo maintenance".into() },
            text: if critical { "Frankfurt servers are down. Use Amsterdam until we're back.".into() } else { "Sunday 02:00–04:00 UTC.".into() },
            buttons: vec![("Status page".into(), "https://status.nimbus.example".into())],
            ..Default::default()
        }),
        status: if on("expired") {
            Some(crate::application::model::StatusView {
                answer: "expired",
                title: Some("Your plan ended on Nov 30".into()),
                detail: Some("Renew within 7 days to keep your servers.".into()),
                url: Some("https://sub.nimbus.example/renew".into()),
                stopped: false,
            })
        } else if on("gone") {
            Some(crate::application::model::StatusView { answer: "gone", stopped: true, ..Default::default() })
        } else {
            None
        },
    }
}

/// Nimbus's provider routing (three rules).
/// The sample settings.
fn sample_settings() -> foxy_core::settings::GlobalSettings {
    use foxy_core::routing::{Action, Matcher, Rule};
    use foxy_core::settings::{AutoConnect, Failover, GlobalSettings, LogLevel, RuleSet};
    let mut s = GlobalSettings { auto_connect: AutoConnect::Last, start_on_login: true, failover: Failover::SameGroup, log_level: LogLevel::Info, ..Default::default() };
    s.dns.servers = vec!["https://1.1.1.1/dns-query".into(), "8.8.8.8".into()];
    s.kill_switch = std::env::var("FOXY_KILLSWITCH").is_ok();
    s.allow_lan = std::env::var_os("FOXY_LAN").is_some();
    s.routing.rules = vec![
        Rule { matchers: vec![Matcher::Cidr("192.168.0.0/16".into())], action: Action::Direct },
        Rule { matchers: vec![Matcher::RuleSet("category-ads-all".into())], action: Action::Block },
    ];
    s.rule_sets = vec![
        RuleSet { name: "category-ads-all".into(), url: "https://rules.example.org/category-ads-all.srs".into(), interval_hours: Some(24) },
        RuleSet { name: "private-ip".into(), url: "https://rules.example.org/private-ip.srs".into(), interval_hours: Some(168) },
    ];
    s
}

fn nimbus_routing() -> foxy_core::routing::Routing {
    use foxy_core::routing::{Action, Matcher, Routing, Rule};
    let rule = |m: Matcher, action: Action| Rule { matchers: vec![m], action };
    Routing {
        rules: vec![
            rule(Matcher::Domain("ads.nimbus.example".into()), Action::Block),
            rule(Matcher::Cidr("10.0.0.0/8".into()), Action::Direct),
            rule(Matcher::GeoSite("category-ads-all".into()), Action::Block),
        ],
        ..Default::default()
    }
}

struct NoEvents;
impl EventSink for NoEvents {
    fn emit(&self, _: Event) {}
}

pub fn ports() -> Ports {
    let core = Core::in_memory(caps(), Arc::new(NoEvents)).expect("in-memory core");
    let group = block_on(core.create_group("Home lab")).expect("fixture group");
    block_on(core.save_settings(&sample_settings())).expect("fixture settings");
    let f = Arc::new(Fixture {
        state: std::env::var("FOXY_FIXTURE").unwrap_or_else(|_| "connected".into()),
        started: Instant::now(),
        log_cleared: Default::default(),
        lat: std::sync::Mutex::new("tcp"),
        core,
        group,
        groups: std::sync::Mutex::new(fixture_groups()),
        members: std::sync::Mutex::new(SERVERS.iter().map(|r| (r.0, r.1.to_string())).collect()),
        dialing: std::sync::Mutex::new(None),
        session: std::sync::Mutex::new(None),
        added: std::sync::Mutex::new(Vec::new()),
        last: std::sync::Mutex::new(None),
        recent: std::sync::Mutex::new(Vec::new()),
        rule_sets: std::sync::Mutex::new({
            let now = now_secs();
            HashMap::from([
                ("https://rules.example.org/category-ads-all.srs".to_string(), foxy_core::RuleSetInfo { fetched_at: now - 2 * 3600, rules: 1284, size: 52_000 }),
                ("https://rules.example.org/private-ip.srs".to_string(), foxy_core::RuleSetInfo { fetched_at: now - 26 * 3600, rules: 18, size: 900 }),
            ])
        }),
    });
    Ports { catalog: f.clone(), tunnel: f.clone(), prober: f.clone(), net: f.clone(), logs: Some(f.clone()), speed: Some(f.clone()), scanner: f }
}

use futures::executor::block_on;

fn caps() -> PlatformCaps {
    use foxy_core::module::{Engine, LatencyMethod, TrafficMode};
    PlatformCaps {
        engines: vec![Engine::Xray, Engine::SingBox, Engine::WireGuardNt, Engine::SystemVpn],
        traffic_modes: vec![TrafficMode::Tun, TrafficMode::SystemProxy, TrafficMode::LocalProxy],
        latency: vec![LatencyMethod::TcpConnect, LatencyMethod::Icmp, LatencyMethod::RealDelay],
        per_app_routing: false,
        kill_switch: true,
    }
}

/// The editor samples: (fixture row id, protocol id, JSON pointer patches over the template).
fn sample(id: u64) -> Option<(&'static str, Vec<(&'static str, Value)>)> {
    let wg_peer = vec![
        ("/private_key", json!("eP3vZ2bq6c5H0m9A8x1yYk4wQ7sT2uV5nB8dF1gJ3kM=")),
        ("/addresses", json!(["10.8.0.2/32"])),
        ("/peers/0/host", json!("home.example")),
        ("/peers/0/port", json!(51820)),
        ("/peers/0/public_key", json!("b9Q0KFxl4P8mJm7hT2c5wYzN1sVxR3kU6aE0pQ2rS4c=")),
    ];
    Some(match id {
        1 => ("vless", vec![
            ("/host", json!("fra1.nimbus.example")),
            ("/port", json!(443)),
            ("/id", json!("c1f05a3e-8a4d-4f7b-9d2e-6b1a0c3e5f71")),
            ("/stream/security/type", json!("reality")),
            ("/stream/security/sni", json!("www.microsoft.com")),
            ("/stream/security/fingerprint", json!("chrome")),
            ("/stream/security/public_key", json!("Z84J2IelR9ch3k8VtlVhhs5ycBUlXA7wHBWcBrjqrE0")),
            ("/stream/security/short_id", json!("6ba85179e30d4fc2")),
            ("/stream/security/spider_x", json!("/")),
        ]),
        2 => ("hysteria2", vec![("/host", json!("fra2.nimbus.example")), ("/port", json!(443)), ("/password", json!("hy2-fixture-secret"))]),
        3 => ("trojan", vec![("/host", json!("ams.nimbus.example")), ("/port", json!(443)), ("/password", json!("trojan-fixture"))]),
        4 => ("tuic", vec![("/host", json!("hel.nimbus.example")), ("/port", json!(443)), ("/uuid", json!("2b1e7c44-0d6f-4a8e-b3c1-5e9f7a2d4c60")), ("/password", json!("tuic-fixture"))]),
        5 => ("vmess", vec![("/host", json!("tyo.nimbus.example")), ("/port", json!(443)), ("/id", json!("7d3e1f20-5c4b-4a9e-8f61-2b0c9d8e7a53"))]),
        6 => ("shadowsocks", vec![("/host", json!("sgp.nimbus.example")), ("/port", json!(8388)), ("/password", json!("ss-fixture"))]),
        7 => ("wireguard", wg_peer.clone()),
        8 => ("amneziawg", {
            let mut v: Vec<(&'static str, Value)> = wg_peer.into_iter().filter(|p| p.0 != "/peers/0/host").collect();
            v.push(("/peers/0/host", json!("ist.example")));
            v.extend([("/obfuscation/jc", json!(4)), ("/obfuscation/jmin", json!(40)), ("/obfuscation/jmax", json!(70)), ("/obfuscation/s1", json!(52)), ("/obfuscation/s2", json!(37)), ("/obfuscation/h1", json!("1493207421")), ("/obfuscation/h2", json!("2001478123")), ("/obfuscation/h3", json!("829364711")), ("/obfuscation/h4", json!("1716253904"))]);
            v
        }),
        9 => ("pptp", vec![("/host", json!("pptp.office.example")), ("/username", json!("office-laptop")), ("/password", json!("pptp-fixture"))]),
        10 => ("openvpn", vec![
            ("/remotes", json!([{"host": "vpn.office.example", "port": 1194, "proto": "udp"}, {"host": "vpn2.office.example", "port": 443, "proto": "tcp"}])),
            ("/username", json!("office")),
            // a real CA's size (the sample profile is 7.4 KB): too big for one QR code
            ("/ca", json!(format!("-----BEGIN CERTIFICATE-----\n{}-----END CERTIFICATE-----", "MIIDSzCCAjOgAwIBAgIUY3Rm0Zk1yQ8nW2hJx4pT0aB7cDEwDQYJKoZIhvcNAQEL\n".repeat(24)))),
        ]),
        11 => ("ikev2", vec![("/host", json!("branch.office.example")), ("/username", json!("branch")), ("/password", json!("ikev2-fixture"))]),
        _ => return None,
    })
}

fn view(r: &Row) -> ServerView {
    ServerView {
        id: r.0.to_string(),
        group_id: r.1.into(),
        name: r.2.into(),
        protocol: r.3.into(),
        detail: r.4.into(),
        // FOXY_CC=us shows another flag on the connected server (the sample rows have no US/CA/ES)
        country: std::env::var("FOXY_CC").ok().filter(|_| r.0 == current()).unwrap_or_else(|| r.5.into()),
        city: Some(r.6.into()),
        position: (!r.7.is_nan()).then_some((r.7, r.8)),
        warning: (r.0 == 9).then(|| "No custom DNS".into()),
        // USUB display fields on Nimbus's rows
        tags: match r.0 {
            1 | 2 => vec!["Streaming".into(), "Fast".into()],
            5 => vec!["Gaming".into()],
            _ => vec![],
        },
        status: match r.0 {
            1 => "recommended",
            5 => "maintenance",
            6 => "deprecated",
            _ => "",
        },
        status_message: (r.0 == 5).then(|| "Back Sunday 04:00 UTC".into()),
        entry_country: (r.0 == 3).then(|| "de".into()),
        multiplier: (r.0 == 4).then_some(2.0),
        // with FOXY_USUB, Helsinki stands in for a balancer row
        members: (r.0 == 4 && std::env::var_os("FOXY_USUB").is_some()).then_some(3),
        load: std::env::var_os("FOXY_USUB").is_some().then_some((r.0 * 23 % 100) as u8),

        unusable: (r.0 == 6 && std::env::var_os("FOXY_USUB").is_some()).then(|| "Needs a newer Foxy".into()),
        ..Default::default()
    }
}

impl Catalog for Fixture {
    fn groups(&self) -> Result<Vec<GroupView>> {
        if self.state == "empty" {
            return Ok(vec![]);
        }
        // "My servers" is listed only once it holds servers
        let members = self.members.lock().unwrap();
        Ok(self
            .groups
            .lock()
            .unwrap()
            .iter()
            .filter(|g| !g.builtin || members.iter().any(|m| Some(&m.1) == g.id.as_ref()))
            .map(|g| GroupView {
                id: g.id.clone().unwrap_or_default(),
                name: g.name.clone(),
                subscription: g.sub.is_some(),
                builtin: g.builtin,
                usage: g.sub.as_ref().map(|_| Usage { used_bytes: Some(32_400_000_000), total_bytes: Some(100_000_000_000), expire_days: Some(21), expire_date: Some(1_797_552_000), updated_mins: Some(8), failed: false }),
                used: g.sub.as_ref().map(|_| 0.324),
                usub: g.sub.as_ref().map(|_| fixture_usub()),
            })
            .collect())
    }
    fn servers(&self, group_id: &str) -> Result<Vec<ServerView>> {
        let members = self.members.lock().unwrap();
        let mut v: Vec<ServerView> = members
            .iter()
            .filter(|m| m.1 == group_id)
            .filter_map(|m| SERVERS.iter().find(|r| r.0 == m.0))
            .map(|r| ServerView { group_id: group_id.into(), ..view(r) })
            .collect();
        v.extend(self.added.lock().unwrap().iter().filter(|a| a.1 == group_id).map(|a| ServerView {
            id: a.0.to_string(),
            group_id: a.1.clone(),
            name: a.2.clone(),
            protocol: a.3.clone(),
            detail: String::new(),
            country: String::new(),
            city: None,
            position: None,
            warning: None,
            ..Default::default()
        }));
        // The current server first, so the main screen's row starts on it.
        v.sort_by_key(|s| s.id != current().to_string());
        Ok(v)
    }
    fn delete_group(&self, group_id: &str, keep: bool) -> Result<()> {
        let mut groups = self.groups.lock().unwrap();
        let g = groups.iter().find(|g| g.id.as_deref() == Some(group_id)).cloned().ok_or_else(|| anyhow::anyhow!("no such group"))?;
        if g.builtin {
            bail!("the built-in group can't be deleted");
        }
        groups.retain(|x| x.id != g.id);
        let mut m = self.members.lock().unwrap();
        if keep && g.sub.is_none() {
            m.iter_mut().filter(|x| x.1 == group_id).for_each(|x| x.1 = "mine".into());
        } else {
            m.retain(|x| x.1 != group_id);
        }
        Ok(())
    }
    fn group_doc(&self, group_id: &str) -> Result<GroupDoc> {
        let id = if group_id.is_empty() { "mine" } else { group_id };
        self.groups.lock().unwrap().iter().find(|g| g.id.as_deref() == Some(id)).cloned().ok_or_else(|| anyhow::anyhow!("that group no longer exists"))
    }
    fn save_group(&self, d: &GroupDoc, order: &[String], moves: &[(String, String)]) -> Result<String> {
        if let Some(s) = &d.sub
            && !s.url.trim().starts_with("https://")
        {
            bail!("{}", self.text("error-https-only"));
        }
        let mut groups = self.groups.lock().unwrap();
        let id = d.id.clone().unwrap_or_else(|| format!("g{}", groups.len() + 1));
        let doc = GroupDoc { id: Some(id.clone()), ..d.clone() };
        match groups.iter_mut().find(|g| g.id == doc.id) {
            Some(g) => *g = doc,
            None => groups.push(doc),
        }
        drop(groups);
        let mut m = self.members.lock().unwrap();
        // reorder: the listed servers take the group's slots in the given order
        let slots: Vec<usize> = m.iter().enumerate().filter(|(_, x)| x.1 == id).map(|(i, _)| i).collect();
        let ordered: Vec<(u64, String)> = order.iter().filter_map(|o| o.parse().ok()).filter(|o| m.iter().any(|x| x.0 == *o && x.1 == id)).map(|o| (o, id.clone())).collect();
        if !ordered.is_empty() && ordered.len() == slots.len() {
            for (slot, row) in slots.into_iter().zip(ordered) {
                m[slot] = row;
            }
        }
        for (server, to) in moves {
            let to = if to.is_empty() { "mine".to_string() } else { to.clone() };
            if let Some(x) = m.iter_mut().find(|x| x.0.to_string() == *server) {
                x.1 = to;
            }
        }
        Ok(id)
    }
    fn group_inherited(&self, group_id: Option<&str>, overrides: &Value) -> Result<Value> {
        let o = serde_json::from_value(overrides.clone()).unwrap_or_default();
        let mut v = serde_json::to_value(block_on(self.core.resolved_for_group(self.group, &o))?)?;
        // Nimbus ships its own routing (the provider layer)
        if group_id == Some("nimbus") && v.pointer("/routing/scope") == Some(&json!("Global")) {
            v["routing"] = json!({ "scope": "Provider", "value": nimbus_routing() });
        }
        Ok(v)
    }
    fn move_server(&self, server_id: &str, group_id: &str) -> Result<()> {
        let mut m = self.members.lock().unwrap();
        let to = if group_id.is_empty() { "mine" } else { group_id };
        let x = m.iter_mut().find(|x| x.0.to_string() == server_id).ok_or_else(|| anyhow::anyhow!("no such server"))?;
        x.1 = to.into();
        Ok(())
    }
    fn preview(&self, text: &str) -> Result<ImportPreview> {
        let text = text.trim();
        let nimbus = || SERVERS.iter().filter(|r| r.1 == "nimbus").map(view).collect::<Vec<_>>();
        Ok(if text.starts_with("https://") || text.starts_with("usub://") {
            ImportPreview::Subscription(SubscriptionPreview {
                title: "Nimbus".into(),
                host: "sub.nimbus.example".into(),
                servers: nimbus(),
                protocols: ["VLESS", "Hysteria2", "Trojan", "TUIC", "VMess", "Shadowsocks"].map(String::from).to_vec(),
                data_left: Some(67_600_000_000),
                expires_days: Some(21),
                update_hours: Some(12),
                key_fingerprint: foxy_core::import::deep_link(text).and_then(|l| l.key).map(|k| foxy_core::usub::sign::fingerprint(&k)),
                // FOXY_GEO=prefetch|prefetch-404: the subscription names a provider geo file not held yet (the Add sheet prefetches it)
                geo: std::env::var("FOXY_GEO").is_ok_and(|v| v.starts_with("prefetch")).then(|| "https://geo.nimbus.example/geosite.dat".to_string()).into_iter().collect(),

            })
        } else if text.starts_with("client") {
            ImportPreview::Servers(vec![ServerView {
                id: "office".into(),
                group_id: String::new(),
                name: "office".into(),
                protocol: "OpenVPN".into(),
                detail: "vpn.office.example:1194 · UDP".into(),
                country: "nl".into(),
                city: None,
                position: None,
                warning: None,
                ..Default::default()
            }])
        } else if text.contains("://") {
            ImportPreview::Servers(nimbus().into_iter().filter(|s| ["1", "5", "3"].contains(&s.id.as_str())).collect())
        } else {
            ImportPreview::NotRecognised
        })
    }
    fn login_start(&self, _: &str, _: Option<&str>) -> Result<crate::application::model::LoginPrompt> {
        Ok(crate::application::model::LoginPrompt {
            host: "xn--nimbs-kva.example".into(),
            unicode: Some("nimbüs.example".into()),
            key_fingerprint: Some("9F2C:41AB:0D3E:77C1:5B20:E8F4:1A6D:C093".into()),
        })
    }
    fn login_authorize(&self, _: &str) -> Result<String> {
        Ok("https://xn--nimbs-kva.example/authorize".into())
    }
    /// Waits like the real one (until Cancel); the fixtures never finish a login.
    fn login_wait(&self, _: &str, _: &str, cancel: &std::sync::atomic::AtomicBool) -> Result<String> {
        while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        bail!("usub-login-cancelled")
    }
    fn logout(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn accept_new_key(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn undo_move(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn dismiss_announcement(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    /// FOXY_GEO=update|fail: one provider geo file is due and already held, so its update toast runs: download
    /// progress over 3 s, then the rule-set processing (or the failure).
    fn run_due(&self) -> Vec<(String, Option<String>)> {
        std::env::var("FOXY_GEO").ok().filter(|v| !v.starts_with("prefetch")).map(|_| vec![("https://geo.nimbus.example/geosite.dat".to_string(), None)]).unwrap_or_default()
    }
    fn geo_downloaded(&self, _: &str) -> bool {
        std::env::var("FOXY_GEO").is_ok_and(|v| !v.starts_with("prefetch"))
    }
    fn fetch_asset_with(&self, _: &str, _: Option<&str>, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<()> {
        for i in 0..=30u64 {
            progress(i * 100, Some(3000));
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if std::env::var("FOXY_GEO").is_ok_and(|v| v == "fail") {
            bail!("fixture: HTTP 503")
        }
        Ok(())
    }
    /// The Add sheet's prefetch: the same 3 s of progress as an update (FOXY_GEO=prefetch-404: the server's 404 page).
    fn download_geo(&self, url: &str, etag: Option<&str>, progress: &(dyn Fn(u64, Option<u64>) + Sync)) -> Result<foxy_core::io_spec::HttpResponse> {
        self.fetch_asset_with(url, etag, progress)?;
        let status = if std::env::var("FOXY_GEO").is_ok_and(|v| v == "prefetch-404") { 404 } else { 200 };
        Ok(foxy_core::io_spec::HttpResponse { status, headers: Vec::new(), body: Vec::new() })
    }
    fn convert_srs(&self,_: Option<&str>, progress: &(dyn Fn(usize, usize) + Sync)) {
        if std::env::var_os("FOXY_GEO").is_some() {
            for d in 0..=12 {
                progress(d, 12);
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
    }
    fn import(&self, _: &str, _: &crate::application::model::ImportOptions) -> Result<String> {
        bail!("fixture: importing is off")
    }
    fn protocols(&self) -> Result<Vec<String>> {
        Ok(["vless", "vmess", "trojan", "shadowsocks", "hysteria2", "tuic", "wireguard", "amneziawg", "openvpn", "ikev2", "l2tp", "sstp", "pptp", "socks", "http", "snell", "naive", "ssh", "anytls", "hysteria", "openconnect", "tailscale", "masque", "tailcat"].map(String::from).to_vec())
    }
    fn text(&self, id: &str) -> String {
        id.into()
    }
    /// The sample's document, shared by the in-memory core.
    fn share_options(&self, server_id: &str) -> Result<foxy_core::share::ShareOptions> {
        let d = self.editor_doc(server_id)?;
        Ok(block_on(self.core.share_options_for(&d.protocol, &d.name, &d.data))?)
    }
    fn share_lines(&self, group_id: &str) -> Result<Vec<foxy_core::share::ShareLine>> {
        let ids: Vec<u64> = self.members.lock().unwrap().iter().filter(|m| m.1 == group_id).map(|m| m.0).collect();
        ids.into_iter()
            .map(|id| {
                let o = self.share_options(&id.to_string())?;
                let d = self.editor_doc(&id.to_string())?;
                let link = o.exports.iter().find(|e| e.kind == foxy_core::module::ExportKind::Link).map(|e| e.text.clone());
                Ok(foxy_core::share::ShareLine { server: foxy_core::model::ServerId(id as i64), name: d.name, protocol: d.protocol, foxy: link.is_none(), line: link.unwrap_or(o.foxy) })
            })
            .collect()
    }
    /// FOXY_CONNECT: the sample saved into the in-memory core and planned there, under the row's id.
    fn connect_plan(&self, id: &str) -> Result<ConnectPlan> {
        if std::env::var_os("FOXY_CONNECT").is_none() {
            bail!("fixture: connecting is off")
        }
        let d = self.editor_doc(id)?;
        let draft = foxy_core::model::ServerDraft { id: None, group: self.group, name: d.name, protocol: d.protocol, data: d.data, country: d.country, overrides: Default::default() };
        let sid = block_on(self.core.save_server(draft)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut plan = block_on(self.core.connect_plan(foxy_core::api::ConnectTarget::Server(sid)))?;
        plan.servers.truncate(1);
        plan.servers[0].id = ServerId(id.parse()?);
        Ok(plan)
    }
    fn latency_method(&self) -> Result<&'static str> {
        Ok(*self.lat.lock().unwrap())
    }
    fn set_latency_method(&self, m: &str) -> Result<()> {
        *self.lat.lock().unwrap() = match m {
            "icmp" => "icmp",
            "http" => "http",
            _ => "tcp",
        };
        Ok(())
    }
    fn form(&self, protocol: &str) -> Result<FormSchema> {
        Ok(block_on(self.core.form(protocol))?)
    }
    fn overrides_form(&self) -> Result<FormSchema> {
        Ok(block_on(self.core.overrides_form()))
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
    fn rule_set_info(&self, url: &str) -> Option<foxy_core::RuleSetInfo> {
        self.rule_sets.lock().unwrap().get(url).copied()
    }
    fn update_rule_set(&self, url: &str) -> Result<foxy_core::RuleSetInfo> {
        std::thread::sleep(std::time::Duration::from_millis(900));
        let mut m = self.rule_sets.lock().unwrap();
        let rules = m.get(url).map_or(0, |i| i.rules);
        let info = foxy_core::RuleSetInfo { fetched_at: now_secs(), rules, size: 0 };
        m.insert(url.to_string(), info);
        Ok(info)
    }
    fn reset_settings(&self) -> Result<Value> {
        crate::application::ports::core_settings::reset(&self.core)
    }
    fn delete_all_data(&self) -> Result<()> {
        crate::application::ports::core_settings::delete_all(&self.core)
    }
    fn template(&self, protocol: &str) -> Result<Value> {
        Ok(block_on(self.core.template(protocol))?)
    }
    /// Subscription rows are read-only, except with `FOXY_EDITOR=edit:<id>`.
    fn editor_doc(&self, server_id: &str) -> Result<EditorDoc> {
        let id: u64 = server_id.parse()?;
        if let Some(a) = self.added.lock().unwrap().iter().find(|a| a.0 == id).cloned() {
            let s = block_on(self.core.server(ServerId((id - ADDED) as i64)))?;
            return Ok(EditorDoc {
                server_id: Some(server_id.into()),
                protocol: s.protocol,
                protocol_label: a.3,
                name: s.name,
                group_id: if a.1 == "mine" { String::new() } else { a.1 },
                data: s.data.value,
                overrides: serde_json::to_value(&s.overrides)?,
                read_only: false,
                source: None,
                country: s.country,
            });
        }
        let row = SERVERS.iter().find(|r| r.0 == id).ok_or_else(|| anyhow::anyhow!("no such server"))?;
        let (protocol, patches) = sample(id).ok_or_else(|| anyhow::anyhow!("no sample"))?;
        let mut data = block_on(self.core.template(protocol))?;
        for (k, v) in patches {
            set(&mut data, k, v);
        }
        let forced = std::env::var("FOXY_EDITOR").is_ok_and(|v| v.starts_with("edit"));
        let sub = row.1 == "nimbus" && !forced;
        Ok(EditorDoc {
            server_id: Some(server_id.into()),
            protocol: protocol.into(),
            protocol_label: row.3.into(),
            name: row.2.into(),
            group_id: if row.1 == "nimbus" { String::new() } else { row.1.into() },
            data,
            overrides: if id == 1 { json!({"routing": {"domain_strategy": "AsIs", "rules": [{"matchers": [{"Domain": "ads.nimbus.example"}], "action": "Block"}, {"matchers": [{"Cidr": "10.0.0.0/8"}], "action": "Direct"}, {"matchers": [{"GeoSite": "category-ads-all"}], "action": "Block"}]}}) } else { json!({}) },
            read_only: sub,
            source: sub.then(|| "Nimbus".into()),
            country: Some(row.5.into()),
        })
    }
    fn validate(&self, protocol: &str, data: &Value) -> Result<Vec<(String, String)>> {
        Ok(block_on(self.core.validate(protocol, data))?.into_iter().map(|i| (i.field, i.message.to_string())).collect())
    }
    /// Saves into the in-memory core (real validation); the fixture's lists don't change.
    fn save(&self, d: &EditorDoc) -> Result<String> {
        let draft = foxy_core::model::ServerDraft {
            // sample rows aren't in the in-memory core; editor-created ones are
            id: d.server_id.as_deref().and_then(|i| i.parse::<u64>().ok()).filter(|i| *i > ADDED).map(|i| ServerId((i - ADDED) as i64)),
            group: self.group,
            name: d.name.clone(),
            protocol: d.protocol.clone(),
            data: d.data.clone(),
            country: d.country.clone(),
            overrides: serde_json::from_value(d.overrides.clone()).unwrap_or_default(),
        };
        let id = block_on(self.core.save_server(draft)).map_err(|e| anyhow::anyhow!("{e}"))?;
        if let Some(sid) = &d.server_id {
            if let Some(a) = self.added.lock().unwrap().iter_mut().find(|a| a.0.to_string() == *sid) {
                a.2 = d.name.clone();
            }
            return Ok(sid.clone());
        }
        // a new server joins its group's list, so pickers and the server sheet show it
        let group = if d.group_id.is_empty() { "mine".to_string() } else { d.group_id.clone() };
        let view = ADDED + id.0 as u64;
        self.added.lock().unwrap().push((view, group, d.name.clone(), d.protocol_label.clone()));
        Ok(view.to_string())
    }
    fn save_copy(&self, d: &EditorDoc) -> Result<String> {
        let id = self.save(&EditorDoc { server_id: None, ..d.clone() })?;
        *self.last.lock().unwrap() = Some(id.clone());
        Ok(id)
    }
    fn last_target(&self) -> Option<String> {
        self.last.lock().unwrap().clone()
    }
    fn report_session(&self, event: &foxy_ipc::SessionEvent) {
        if let SessionState::Connected { server } = event.state {
            let mut r = self.recent.lock().unwrap();
            let id = server.0.to_string();
            r.retain(|x| *x != id);
            r.insert(0, id);
            r.truncate(foxy_core::api::RECENT_MAX);
        }
    }
    fn recent(&self) -> Vec<String> {
        self.recent.lock().unwrap().clone()
    }
    fn inherited(&self, _: &str, overrides: &Value) -> Result<Value> {
        let o = serde_json::from_value(overrides.clone()).unwrap_or_default();
        Ok(serde_json::to_value(block_on(self.core.resolved_for(self.group, &o))?)?)
    }
    /// Fixed values, so screenshots are stable.
    fn generate(&self, what: Generate) -> Result<String> {
        Ok(match what {
            Generate::Uuid => foxy_core::keygen::uuid_v4([0x5a; 16]),
            Generate::KeyPair => foxy_core::keygen::key_pair([0x42; 32]).0,
        })
    }
    /// A second, then a REALITY failure (FOXY_EDITOR_TEST=ok passes in 58 ms).
    fn test_draft(&self, protocol: &str, data: &Value, _group: &str) -> Result<DraftTest> {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        if std::env::var("FOXY_EDITOR_TEST").is_ok_and(|v| v == "ok") {
            return Ok(DraftTest::Passed { ms: 58, method: foxy_core::module::LatencyMethod::RealDelay });
        }
        // a system VPN (SSTP, IKEv2…) only gets a TCP connect: the long "TCP only" status line
        if std::env::var("FOXY_EDITOR_TEST").is_ok_and(|v| v == "tcp") {
            return Ok(DraftTest::Passed { ms: 58, method: foxy_core::module::LatencyMethod::TcpConnect });
        }
        let f = block_on(self.core.draft_failure(protocol, data, Some(true)))?;
        Ok(DraftTest::Failed { message: f.message.into(), section: f.section.map(Into::into) })
    }
    /// Slow, then fails: shows the sheet's busy line and then its error line.
    fn refresh(&self, _: &str) -> Result<()> {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        bail!("fixture: the provider didn't answer")
    }
}

impl Tunnel for Fixture {
    fn connect(&self, plan: ConnectPlan) -> Result<ServiceEvent> {
        // FOXY_AUTOCONNECT: the launch's auto-connect shows as Connecting to the server it picked
        if let Ok(how) = std::env::var("FOXY_CONNECT") {
            let server = plan.servers[0].id;
            *self.session.lock().unwrap() = Some(if how == "fail" {
                SessionState::Error { diagnosis: Diagnosis { message: "diag-udp-blocked".into(), kind: None, server: Some(server) } }
            } else {
                SessionState::Connected { server }
            });
            return self.status();
        }
        if std::env::var_os("FOXY_AUTOCONNECT").is_none() {
            bail!("fixture: connecting is off")
        }
        *self.dialing.lock().unwrap() = plan.servers.first().map(|s| s.id);
        self.status()
    }
    fn hold_for_update(&self) -> Result<ServiceEvent> {
        self.status()
    }
    fn disconnect(&self) -> Result<ServiceEvent> {
        if std::env::var_os("FOXY_CONNECT").is_some() {
            *self.session.lock().unwrap() = Some(SessionState::Disconnected);
        }
        self.status()
    }
    fn status(&self) -> Result<ServiceEvent> {
        let server = ServerId(current() as i64);
        let ms = self.started.elapsed().as_millis() as u64;
        let dialing = *self.dialing.lock().unwrap();
        let live = self.session.lock().unwrap().clone();
        let state = match self.state.as_str() {
            _ if live.is_some() => live.clone().unwrap_or(SessionState::Disconnected),
            _ if dialing.is_some() => SessionState::Connecting { server: dialing.unwrap_or(server), attempt: 1 },
            "connected" => SessionState::Connected { server },
            "connecting" => SessionState::Connecting { server, attempt: 1 },
            "error" => SessionState::Error {
                diagnosis: Diagnosis {
                    message: "Your network seems to block UDP, which Hysteria2 needs. TCP protocols like VLESS or Trojan usually get through.".into(),
                    kind: None,
                    server: Some(server),
                },
            },
            _ => SessionState::Disconnected,
        };
        let on = live.map_or(self.state == "connected", |s| matches!(s, SessionState::Connected { .. }));
        // 6.2 Mb/s up, 24.8 Mb/s down, 01:12:09 connected.
        let (up, down) = if on { (ms * 6_200_000 / 8000, ms * 24_800_000 / 8000) } else { (0, 0) };
        Ok(ServiceEvent::Status {
            event: SessionEvent { state, up_bytes: up + 184_000_000, down_bytes: down + 1_200_000_000, connected_ms: on.then_some(4_329_000 + ms), notices: std::env::var("FOXY_NOTICE").ok().into_iter().collect(), traffic_mode: on.then_some(foxy_core::module::TrafficMode::Tun) },
            tunnel_if: on.then(|| "tun0".into()),
            engine: on.then(|| std::env::var("FOXY_ENGINE").unwrap_or_else(|_| "Xray 26.11.9".into())),
            // FOXY_LAN: Allow LAN connections on the mixed port
            ports: foxy_ipc::LocalPorts { system_proxy: None, lan: if on && std::env::var_os("FOXY_LAN").is_some() { vec![2080] } else { Vec::new() } },
            hint: None,
            // FOXY_KILLSWITCH: the block is up (live, or left by a failure)
            blocking: std::env::var_os("FOXY_KILLSWITCH").is_some() && self.state != "disconnected",
        })
    }
}

/// Sample log lines (a connected and an error session).
const LOG_ON: &[(LogLevel, &str)] = &[
    (LogLevel::Info, "15:02:11 Starting Hysteria2 to Frankfurt 2"),
    (LogLevel::Info, "15:02:11 tun0 up, MTU 1400"),
    (LogLevel::Info, "15:02:11 DNS: DoH via tunnel"),
    (LogLevel::Info, "15:02:12 Handshake ok, 58 ms"),
    (LogLevel::Info, "15:02:12 3 routing rule sets loaded"),
    (LogLevel::Debug, "15:02:13 DNS query api.github.com via tunnel"),
    (LogLevel::Debug, "15:02:14 route: digikala.com direct (rule set)"),
    (LogLevel::Debug, "15:02:16 stream 12 opened"),
    (LogLevel::Warn, "15:02:19 Packet loss 2% over last 30 s"),
    (LogLevel::Debug, "15:02:22 keepalive ok, 61 ms"),
];
const LOG_ERR: &[(LogLevel, &str)] = &[
    (LogLevel::Info, "15:02:11 Starting Hysteria2 to Frankfurt 2:443"),
    (LogLevel::Warn, "15:02:16 No QUIC response after 5 s"),
    (LogLevel::Warn, "15:02:21 Retry 2 of 3 on 443/udp"),
    (LogLevel::Error, "15:02:26 Handshake timed out"),
    (LogLevel::Info, "15:02:26 Hint: UDP looks blocked on this network"),
];
const LOG_LIVE: &[&str] = &["keepalive ok, 58 ms", "DNS query github.com via tunnel", "route: example.ir direct (rule set)", "stream 14 opened", "stream 13 closed, 2.1 MB"];
use foxy_core::logs::{LogLevel, LogLine};

impl Logs for Fixture {
    /// The sample lines, then (connected) one live Debug line every 2.5 s.
    fn fetch(&self, after: u64) -> Result<(Vec<LogLine>, u64)> {
        let n = self.started.elapsed().as_millis() as u64 / 2500;
        if after == u64::MAX && !self.log_cleared.load(std::sync::atomic::Ordering::Relaxed) {
            let first = if self.state == "error" { LOG_ERR } else { LOG_ON };
            return Ok((first.iter().map(|(level, text)| LogLine { level: *level, text: (*text).into() }).collect(), n));
        }
        if self.state != "connected" {
            return Ok((Vec::new(), after));
        }
        let lines = (after..n).map(|i| LogLine { level: LogLevel::Debug, text: LOG_LIVE[i as usize % LOG_LIVE.len()].into() }).collect();
        Ok((lines, n.max(after)))
    }
    fn clear(&self) -> Result<()> {
        self.log_cleared.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn export(&self, path: &std::path::Path, hide_hosts: &[String]) -> Result<()> {
        let hosts: Vec<&str> = hide_hosts.iter().map(String::as_str).collect();
        let text: String = LOG_ON.iter().map(|(l, t)| format!("{l:?}	{}
", foxy_core::logs::redact(t, &hosts))).collect();
        Ok(std::fs::write(path, format!("Foxy fixture log export

{text}"))?)
    }
}

impl SpeedTest for Fixture {
    /// A sample run: ping 0.9 s, download ramps for 2.7 s, upload for 2 s (FOXY_SPEED=fail: unreachable).
    fn run(&self, cancel: &std::sync::atomic::AtomicBool, progress: &(dyn Fn(SpeedPhase, u64) + Sync)) -> Result<(String, foxy_core::speedtest::SpeedResult)> {
        let on = self.state == "connected";
        let (dv, uv, pg, jt) = if on { (38.2, 9.4, 61, 4) } else { (54.1, 12.3, 18, 2) };
        let t0 = Instant::now();
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                bail!("cancelled")
            }
            let t = t0.elapsed().as_millis() as f64;
            if std::env::var("FOXY_SPEED").is_ok_and(|v| v == "fail") && t > 1500. {
                bail!(foxy_core::speedtest::SPEED_UNREACHABLE)
            }
            let wob = (t / 140.).sin() * 2.2 + (t / 57.).sin() * 1.1;
            let mb = |v: f64| (v.max(0.) * 1e6) as u64;
            match t {
                t if t < 900. => progress(SpeedPhase::Ping, pg),
                t if t < 3600. => progress(SpeedPhase::Download, mb(((t - 900.) / 900.).min(1.) * dv + wob)),
                t if t < 5600. => progress(SpeedPhase::Upload, mb(((t - 3600.) / 700.).min(1.) * uv + wob * 0.3)),
                _ => break,
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        Ok(("Cloudflare".into(), foxy_core::speedtest::SpeedResult { ping_ms: Some(pg as u32), jitter_ms: Some(jt), down_bps: Some(mb_u(dv)), up_bps: Some(mb_u(uv)) }))
    }
}

fn mb_u(v: f64) -> u64 {
    (v * 1e6) as u64
}

impl Fixture {
    /// The fixture's latency for `id` with the chosen method (a server without one timed out).
    fn latency(&self, id: &str) -> Latency {
        use foxy_core::module::LatencyMethod as M;
        let method = match *self.lat.lock().unwrap() {
            "icmp" => M::Icmp,
            "tcp" => M::TcpConnect,
            _ => M::RealDelay,
        };
        match SERVERS.iter().find(|r| r.0.to_string() == id).map(|r| r.9) {
            Some(ms) => Latency::Ms { ms, method },
            None => Latency::Failed { engine: false },
        }
    }
}

impl Prober for Fixture {
    /// One server at a time, 150 ms each, so the busy states show.
    fn run(&self, ids: &[String], _: bool, cancel: &std::sync::atomic::AtomicBool, on: &(dyn Fn(LatEvent) + Sync)) -> Result<()> {
        for id in ids {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            on(LatEvent::Testing(id.clone()));
            std::thread::sleep(std::time::Duration::from_millis(150));
            on(LatEvent::Result(id.clone(), self.latency(id)));
        }
        Ok(())
    }
    fn run_draft(&self, _: &str, _: &Value, _: &str, _: &std::sync::atomic::AtomicBool, on: &(dyn Fn(LatEvent) + Sync)) -> Result<()> {
        on(LatEvent::Result("0".into(), Latency::Ms { ms: 58, method: foxy_core::module::LatencyMethod::RealDelay }));
        Ok(())
    }
    fn through_tunnel(&self, id: &str) -> Latency {
        self.latency(id)
    }
}

impl NetLookup for Fixture {
    fn current(&self, _: Option<&str>) -> Result<NetInfo> {
        Ok(if self.state == "connected" {
            NetInfo { ip: Some("91.198.174.7".into()), ip_country: Some("de".into()), dns: Some("1.1.1.1".into()), dns_lan: false }
        } else {
            NetInfo { ip: Some("203.0.113.21".into()), ip_country: Some("nl".into()), dns: Some("192.168.1.1".into()), dns_lan: true }
        })
    }
}

// ---- Add › Scan a QR code: fixture screens and camera (`FOXY_QR=one|two|parts|none|denied|nocam`) ----

fn qr_mode() -> String {
    std::env::var("FOXY_QR").unwrap_or_else(|_| "none".into())
}

impl Fixture {
    /// The codes on the fixture screen and the camera's: (screen, camera).
    fn qr_payloads(&self) -> (Vec<String>, Vec<String>) {
        let link = |id: &str| self.share_options(id).map(|o| o.qr).unwrap_or_default();
        match qr_mode().as_str() {
            "one" => (vec![link("1")], vec![link("3")]),
            "two" => (vec![link("1"), link("3")], vec![link("3")]),
            // the OpenVPN Foxy link (with its CA) as parts, as Share makes them: the first and last on screen, the rest on camera
            "parts" => {
                let p = foxy_core::share::qr_parts(&self.share_options("10").map(|o| o.foxy).unwrap_or_default());
                (vec![p[0].clone(), p[p.len() - 1].clone()], p[1..p.len() - 1].to_vec())
            }
            _ => (Vec::new(), Vec::new()),
        }
    }
}

impl crate::application::ports::Scanner for Fixture {
    fn monitors(&self) -> Result<Vec<String>> {
        Ok(vec!["DELL U2720Q".into(), "Built-in display".into()])
    }
    fn capture(&self, i: usize) -> Result<crate::application::ports::Frame> {
        use crate::presentation::qr::Qr;
        let (w, h) = if i == 0 { (1920, 1080) } else { (1440, 900) };
        // a desktop: a blue-grey gradient with a light "window" where the codes sit
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let in_win = (980..1820).contains(&x) && (140..900).contains(&y);
                let v = if in_win { [0xF2, 0xF4, 0xF7, 0xFF] } else { [(30 + y * 40 / h) as u8, (44 + x * 30 / w) as u8, 0x5A, 0xFF] };
                rgba.extend_from_slice(&v);
            }
        }
        let mut f = crate::application::ports::Frame { w: w as u32, h: h as u32, rgba };
        if i == 0 {
            for (k, p) in self.qr_payloads().0.iter().enumerate() {
                if let Some(q) = Qr::encode(p) {
                    q.paint(&mut f, 1020 + k as u32 * 400, 220, 3);
                }
            }
        }
        Ok(f)
    }
    fn cameras(&self) -> Result<Vec<String>> {
        Ok(match qr_mode().as_str() {
            "nocam" => Vec::new(),
            _ => vec!["Integrated Webcam".into(), "Logitech BRIO".into()],
        })
    }
    fn stream(&self, i: usize, stop: &std::sync::atomic::AtomicBool, frame: &mut dyn FnMut(crate::application::ports::Frame)) -> Result<()> {
        use crate::presentation::qr::Qr;
        match qr_mode().as_str() {
            "denied" => bail!("scan-camera-denied"),
            "nocam" => bail!("scan-no-camera"),
            _ => {}
        }
        let codes: Vec<Qr> = self.qr_payloads().1.iter().filter_map(|p| Qr::encode(p)).collect();
        let started = Instant::now();
        let mut n = 0u32;
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            let (w, h) = (640u32, 480u32);
            // a dim room; the code drifts a little, as a hand-held one would (shown after 1.5 s, a new part each second)
            let mut f = crate::application::ports::Frame { w, h, rgba: (0..w * h).flat_map(|p| { let v = (40 + (p % w) / 32 + i as u32 * 10) as u8; [v, v + 4, v + 8, 255] }).collect() };
            if started.elapsed().as_millis() > 1500
                && let Some(q) = codes.get((n / 15) as usize % codes.len().max(1))
            {
                let s = (h - 40) / (q.n + 8);
                q.paint(&mut f, 120 + (n % 20), 20 + (n % 12), s);
            }
            frame(f);
            n += 1;
            std::thread::sleep(std::time::Duration::from_millis(66));
        }
        Ok(())
    }
}

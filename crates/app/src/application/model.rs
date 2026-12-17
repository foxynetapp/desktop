//! View models: what the screens show. Filled from core (catalog) and the service (session).

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ServerView {
    pub id: String,
    pub group_id: String,
    pub name: String,
    pub protocol: String,
    /// Transport detail, e.g. "XHTTP · REALITY".
    pub detail: String,
    /// ISO 3166-1 alpha-2, lowercase; empty when unknown.
    pub country: String,
    pub city: Option<String>,
    pub position: Option<(f32, f32)>,
    /// A capability we can't deliver, e.g. "No custom DNS".
    pub warning: Option<String>,
    /// Provider display fields (USUB `Display`; empty for user servers).
    pub tags: Vec<String>,
    /// "recommended", "deprecated", "maintenance" or "" (normal), and the provider's message for it.
    pub status: &'static str,
    pub status_message: Option<String>,
    /// A relay's entry country (lowercase ISO) when it differs from `country` (the exit).
    pub entry_country: Option<String>,
    /// "×2": display only.
    pub multiplier: Option<f64>,
    /// A balancer row: how many servers it connects through.
    pub members: Option<usize>,
    /// Server load, 0 to 100, as the provider last reported it.
    pub load: Option<u8>,
    /// Why the row can't be connected (greyed); `None` = usable.
    pub unusable: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub used_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub expire_days: Option<i64>,
    /// Unix seconds.
    pub expire_date: Option<i64>,
    pub updated_mins: Option<i64>,
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    pub subscription: bool,
    /// "My servers" (by id: it can be renamed).
    pub builtin: bool,
    /// Usage / expiry line under the tabs (subscription groups only); the sheet formats it in the UI locale.
    pub usage: Option<Usage>,
    /// Share of the data quota used (0..=1), when the subscription reports one.
    pub used: Option<f32>,
    /// What a USUB subscription carries beyond usage (login, key, move, account, announcement).
    pub usub: Option<UsubView>,
}

/// A USUB subscription's state for the server sheet and the group editor. URLs are https (checked).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct UsubView {
    /// It came from a login (Log out is offered).
    pub login: bool,
    /// The login ended: "Logged out" with "Log in again".
    pub logged_out: bool,
    /// "Provider key changed": (old fingerprints, new fingerprints).
    pub key_change: Option<(Vec<String>, Vec<String>)>,
    /// "Subscription moved to <host>" with Undo (within 30 days of the move).
    pub moved_to: Option<String>,
    pub plan: Option<String>,
    /// "" = active (not shown), else "expired", "limited", "disabled"; and the provider's message.
    pub state: &'static str,
    pub state_message: Option<String>,
    /// Devices (connected, allowed); allowed 0 = unlimited.
    pub devices: Option<(u32, u32)>,
    pub renew_url: Option<String>,
    pub panel_url: Option<String>,
    pub support_url: Option<String>,
    /// The announcement to show now (inside its window, not dismissed).
    pub announcement: Option<foxy_core::model::Announcement>,
    /// What the provider's last answer meant (USUB §6.9), when the user should see it.
    pub status: Option<StatusView>,
}

/// A provider status notice: `answer` picks the strings (`usub-answer-<answer>`); the provider's own words follow.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct StatusView {
    /// "expired", "disabled", "not-found", "gone" or "maintenance".
    pub answer: &'static str,
    pub title: Option<String>,
    pub detail: Option<String>,
    /// One https link on the subscription's host (renew, status page).
    pub url: Option<String>,
    /// No automatic refresh until the user acts: "Update now" is offered.
    pub stopped: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Latency {
    /// How long it took, and how it was measured (a TCP connect or ICMP echo only says the server answers).
    Ms { ms: u32, method: foxy_core::module::LatencyMethod },
    /// No answer; `engine`: the probe's engine never came up.
    Failed { engine: bool },
    /// Nothing can measure this server (a TCP connect to a UDP-only protocol).
    NotMeasurable,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Conn {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    /// `heading`: the card's Fluent id ([`foxy_core::session::error_heading`]); `reason`: the text or id under it.
    Error { heading: &'static str, reason: String },
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct NetInfo {
    pub ip: Option<String>,
    pub ip_country: Option<String>,
    pub dns: Option<String>,
    pub dns_lan: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Stats {
    pub up_bps: u64,
    pub down_bps: u64,
    pub ping_ms: Option<u32>,
}

/// What the Add sheet found in pasted text.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum ImportPreview {
    #[default]
    Empty,
    Detecting,
    Subscription(SubscriptionPreview),
    Servers(Vec<ServerView>),
    NotRecognised,
    Failed(String),
}

/// What the login confirm card shows before the browser opens.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LoginPrompt {
    /// As the provider is reached (ASCII, `xn--` labels kept).
    pub host: String,
    /// The host's Unicode form when it differs (an IDN).
    pub unicode: Option<String>,
    pub key_fingerprint: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubscriptionPreview {
    pub title: String,
    pub host: String,
    pub servers: Vec<ServerView>,
    pub protocols: Vec<String>,
    /// Bytes left (total − used), when the provider says.
    pub data_left: Option<u64>,
    /// Days until the subscription expires.
    pub expires_days: Option<i64>,
    pub update_hours: Option<u32>,
    /// A `usub://import` link's key: only a body signed by it is accepted.
    pub key_fingerprint: Option<String>,
    /// The provider geo file URLs its routing names (prefetched from the preview on).
    pub geo: Vec<String>,
}

/// Choices made in the Add sheet before saving.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ImportOptions {
    /// Group for links and config text; None = "My servers".
    pub group: Option<String>,
    /// Subscription name; None = the provider's title.
    pub name: Option<String>,
    /// Subscription update interval: None = the provider's, Some(None) = manually, Some(Some(h)) = every h hours.
    pub interval: Option<Option<u32>>,
}
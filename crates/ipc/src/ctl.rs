//! Messages between `foxyctl` and the running foxy app over `\\.\pipe\foxy-ctl-<hash>` (Windows) or
//! `$XDG_RUNTIME_DIR/foxy-ctl-<hash>.sock` (Linux).
//!
//! Same framing as the service pipe (u32 LE length + postcard), capped at [`MAX_FRAME`]. The first frame each way
//! is `Hello` with [`VERSION`]; a mismatch ends the connection. Strict request/response: one [`Reply`] per
//! [`Request`]; streams (logs, speed, connect --wait) are client polling. These types are also foxyctl's `--json`
//! output, so their field names are a public contract: change them additively only.

use serde::{Deserialize, Serialize};

pub use foxy_core::logs::{LogLevel, LogLine};

/// 2: `LogsPath`.
pub const VERSION: u8 = 2;
pub const MAX_FRAME: usize = 4 << 20;

/// FNV-1a: stable across builds, unlike std's hasher (also the single-instance names).
pub fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

/// The pipe for the foxy.exe at `exe`, run by `user` in Windows session `session`: pipe names are machine-wide, so
/// a dev build and the installed app, two users and two sessions never meet.
pub fn pipe_name(exe: &str, user: &str, session: u32) -> String {
    let hash = fnv1a(&format!("{}|{}|{session}", exe.to_lowercase(), user.to_lowercase()));
    if cfg!(windows) {
        format!(r"\\.\pipe\foxy-ctl-{hash:016x}")
    } else {
        // the user's own runtime folder (0700): no other account can reach the socket
        let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
        format!("{dir}/foxy-ctl-{hash:016x}.sock")
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Request {
    Hello { version: u8 },
    Status,
    /// Every group and server, in the app's order (foxyctl filters and resolves names).
    List,
    Connect(Target),
    Disconnect,
    /// The live log after cursor `after` (`u64::MAX`: the latest lines), as the log viewer reads it.
    Logs { after: u64 },
    /// Share links, subscription bodies or config text (Add › Paste / File).
    Import { text: String },
    SubAdd { url: String, name: Option<String> },
    SubUpdate { group: String },
    /// `keep`: a user group's servers move to My servers (a subscription's always go).
    SubRemove { group: String, keep: bool },
    /// Latency with the app's method; empty = the selected server.
    Test { ids: Vec<String> },
    SpeedStart,
    SpeedStatus,
    Share { server: String, qr: bool },
    /// Where the log files are (`foxyctl logs --path`).
    LogsPath,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// What the power button would do: the last server.
    Last,
    Server(String),
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // one reply per request: boxing buys nothing
pub enum Reply {
    Hello { version: u8, locale: String, app_version: String },
    Status(Status),
    Catalog(Catalog),
    Done,
    Imported { group: String, servers: u32 },
    Latency(Vec<Latency>),
    Logs { lines: Vec<LogLine>, next: u64 },
    Speed(Speed),
    Share(Share),
    /// `path`: the service's logs folder (in the install folder); `fallback_path`: the app's own, used while the
    /// service can't be reached and for crash reports.
    LogsPath { path: String, fallback_path: String },
    Error { kind: ErrorKind, message: String },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    NotFound,
    /// The app won't do it (wrong state, invalid input).
    Refused,
    Busy,
    /// Tried and failed (a fetch, a test).
    Failed,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Error,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Status {
    pub state: State,
    /// The session's server (else the selected one).
    pub server: Option<Server>,
    /// The failure, in the app's language.
    pub error: Option<String>,
    /// Set when the Foxy service can't be reached.
    pub service_error: Option<String>,
    pub exit_ip: Option<String>,
    pub exit_country: Option<String>,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub up_bps: u64,
    pub down_bps: u64,
    /// Time connected.
    pub uptime_ms: Option<u64>,
    pub latency_ms: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Catalog {
    pub groups: Vec<Group>,
    pub servers: Vec<Server>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub subscription: bool,
    pub servers: u32,
    pub used_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// Unix milliseconds.
    pub expires_at_ms: Option<i64>,
    /// When it was last updated, unix milliseconds.
    pub updated_at_ms: Option<i64>,
    /// The last update failed.
    pub update_failed: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Server {
    pub id: String,
    pub group_id: String,
    pub group: String,
    pub name: String,
    pub protocol: String,
    /// Transport detail, e.g. "XHTTP · REALITY".
    pub detail: String,
    /// ISO 3166-1 alpha-2, lowercase; empty when unknown.
    pub country: String,
    /// The last measured latency (None: not measured or failed).
    pub latency_ms: Option<u32>,
    pub latency_failed: bool,
    pub selected: bool,
    pub connected: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Latency {
    pub id: String,
    pub latency_ms: Option<u32>,
    /// "real delay", "TCP", "ICMP" (after the app's capability fallback).
    pub method: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeedState {
    #[default]
    Idle,
    Running,
    Done,
    Failed,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpeedPhase {
    Ping,
    Download,
    Upload,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Speed {
    pub state: SpeedState,
    pub phase: Option<SpeedPhase>,
    /// 0..=1, as the card's progress bar.
    pub progress: f32,
    pub secs_left: Option<u64>,
    pub ping_ms: Option<u32>,
    pub jitter_ms: Option<u32>,
    pub down_bps: Option<u64>,
    pub up_bps: Option<u64>,
    /// The server it ran through (None: direct).
    pub via: Option<String>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Share {
    /// The share link (else the Foxy link). It carries the server's credentials.
    pub link: String,
    /// The QR code's modules, row by row (true = dark), from the app's encoder; None when not asked or too big.
    pub qr: Option<Vec<Vec<bool>>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_frame_max, write_frame_max};

    #[test]
    fn round_trip_and_names() {
        let msgs = [
            Reply::Status(Status { state: State::Connected, bytes_down: 5, ..Default::default() }),
            Reply::Error { kind: ErrorKind::NotFound, message: "x".into() },
            Reply::Share(Share { link: "vless://a".into(), qr: Some(vec![vec![true, false]]) }),
        ];
        for m in msgs {
            let mut buf = Vec::new();
            write_frame_max(&mut buf, &m, MAX_FRAME).unwrap();
            assert_eq!(read_frame_max::<Reply>(&mut buf.as_slice(), MAX_FRAME).unwrap(), m);
        }
        let a = pipe_name(r"C:\Program Files\Foxy\foxy.exe", "Sam", 1);
        assert_eq!(a, pipe_name(r"c:\program files\foxy\FOXY.exe", "sam", 1));
        assert_ne!(a, pipe_name(r"C:\Program Files\Foxy\foxy.exe", "Sam", 2));
        #[cfg(windows)]
        assert!(a.starts_with(r"\\.\pipe\foxy-ctl-") && a.len() == r"\\.\pipe\foxy-ctl-".len() + 16);
        #[cfg(not(windows))]
        assert!(a.ends_with(".sock") && a.contains("/foxy-ctl-"));
    }
}

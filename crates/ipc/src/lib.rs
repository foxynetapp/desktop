//! Messages between the UI (`foxy`) and `foxy-service`: over the named pipe `\\.\pipe\foxy-service` on Windows,
//! the Unix socket `/run/foxy-service.sock` on Linux.
//!
//! Framing: a u32 little-endian length, then a postcard body. The first frame each way is `Hello`
//! carrying [`PROTOCOL_VERSION`]; a mismatch closes the pipe. Only typed data crosses: never native
//! config text, file paths or commands.
//!
//! Strict request/response: every request gets exactly one [`ServiceEvent`]. The UI mirrors the
//! session by sending `Status` about once a second.
// Limitation: polling instead of pushed events, because a synchronous pipe handle serialises a blocked ReadFile
// against WriteFile; overlapped I/O would allow pushes.

use std::io::{Read, Write};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[cfg(windows)]
pub const PIPE_NAME: &str = r"\\.\pipe\foxy-service";
#[cfg(not(windows))]
pub const PIPE_NAME: &str = "/run/foxy-service.sock";

/// The portable service's endpoint for one run (`suffix`: 32 random lowercase hex digits the app chose).
pub fn portable_pipe_name(suffix: &str) -> String {
    if cfg!(windows) { format!(r"\\.\pipe\foxy-service-portable-{suffix}") } else { format!("/run/foxy-service-portable-{suffix}.sock") }
}

/// Running from an MSIX package (the Microsoft Store build): the Store updates it, and the package's folder is
/// read-only.
#[cfg(windows)]
pub fn packaged() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentPackageFullName(len: *mut u32, name: *mut u16) -> i32;
    }
    const APPMODEL_ERROR_NO_PACKAGE: i32 = 15700;
    let mut len = 0u32;
    // SAFETY: a zero length with no buffer only asks for the size.
    unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) != APPMODEL_ERROR_NO_PACKAGE }
}

#[cfg(not(windows))]
pub fn packaged() -> bool {
    false
}

/// A connection to a service or app endpoint ([`PIPE_NAME`], [`portable_pipe_name`], the ctl pipe).
#[cfg(windows)]
pub type Stream = std::fs::File;
#[cfg(not(windows))]
pub type Stream = std::os::unix::net::UnixStream;

/// Opens the endpoint `name`.
pub fn connect(name: &str) -> std::io::Result<Stream> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options().access_mode(CLIENT_ACCESS).open(name)
    }
    #[cfg(not(windows))]
    std::os::unix::net::UnixStream::connect(name)
}
/// 4: `HasAsset` / `PutAsset` (downloaded provider geo files go to the service as bytes). 5: `Log` (the UI's and
/// foxy-probe's lines go to the service's logs folder) and `PlanSettings.keep_logs`. 6: `Status.ports`. 8: `ClearLogs`.
/// 9: `SessionEvent.traffic_mode`, `PlanServer.notices`.
pub const PROTOCOL_VERSION: u8 = 9;
/// Upper bound on one frame. A plan is a few KB; an asset chunk is [`ASSET_CHUNK`].
pub const MAX_FRAME: usize = 256 << 10;
/// Bytes per `PutAsset` frame.
pub const ASSET_CHUNK: usize = 192 << 10;
/// The largest asset the service takes (provider geosite files are a few MB).
pub const MAX_ASSET: u64 = 64 << 20;
/// Access the UI asks for: read/write without FILE_CREATE_PIPE_INSTANCE (the pipe's ACL grants no more).
pub const CLIENT_ACCESS: u32 = 0x0012_019b;

/// The typed plan from foxy-core. It carries secrets: never log it with `{:?}`.
pub use foxy_core::plan::ConnectPlan;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ServiceRequest {
    Hello { version: u8 },
    Connect(Box<ConnectPlan>),
    Disconnect,
    /// The app is about to quit for an update: when the service stops next, a kill-switch block stays up until the
    /// new version connects or disconnects. Answer: `Status`.
    HoldForUpdate,
    Status,
    /// Service and engine log lines after byte `after` of the service log (`u64::MAX`: the latest ones).
    Logs { after: u64 },
    /// Whether the service already holds the asset with this SHA-256 (lowercase hex). Answer: `Asset`.
    HasAsset { sha256: String },
    /// One chunk of an asset, in order from offset 0; the last chunk (`offset + chunk.len() == total`) makes the
    /// service check the SHA-256 and store it as `<asset_dir>\<sha256>.dat`. Answer: `Asset` (`have` once stored)
    /// or `Rejected`. Bytes only: the service never reads a path the UI names.
    PutAsset { sha256: String, offset: u64, total: u64, chunk: Vec<u8> },
    /// Lines for the logs folder from the unprivileged side: at most [`MAX_LOG_LINES`], each at most
    /// [`MAX_LOG_LINE`] bytes. The service redacts them and writes them as `source`. Answer: `Logged`.
    Log { source: LogSource, lines: Vec<String> },
    /// Clear in the log viewer: empties every file in the logs folder, then writes that it did. Answer: `Logged`
    /// or `Rejected`.
    ClearLogs,
}

/// Who on the unprivileged side wrote a `Log` line (the UI can't write as an engine or the service).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    Ui,
    Probe,
}

impl From<LogSource> for foxy_core::logs::Component {
    fn from(s: LogSource) -> Self {
        match s {
            LogSource::Ui => Self::Ui,
            LogSource::Probe => Self::Probe,
        }
    }
}

pub const MAX_LOG_LINES: usize = 256;
pub const MAX_LOG_LINE: usize = 4096;

/// Core's session state, as the service's state machine reports it.
pub use foxy_core::session::{Diagnosis, SessionEvent, SessionState};

/// A connected session's local proxy ports (core's `NetworkPlan`): the HTTP port the OS proxy points at in system
/// proxy mode, and the ports other devices can use (Allow LAN connections), each answering SOCKS5 and HTTP.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalPorts {
    pub system_proxy: Option<u16>,
    pub lan: Vec<u16>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ServiceEvent {
    Hello { version: u8 },
    /// The answer to Connect, Disconnect and Status. `tunnel_if`: the adapter carrying the session; `engine`: what
    /// carries it, for live info ("sing-box 1.14.6 + OpenVPN 3").
    Status {
        event: SessionEvent,
        tunnel_if: Option<String>,
        engine: Option<String>,
        /// While connected: the session's local proxy ports.
        #[serde(default)]
        ports: LocalPorts,
        /// After a failure: what the user can do, in the service's own words (never engine text, which can echo
        /// config), e.g. the system package a protocol needs.
        #[serde(default)]
        hint: Option<String>,
        /// The kill-switch block is up (it stays after a failure until Disconnect).
        #[serde(default)]
        blocking: bool,
    },
    /// A request was refused (validation, wrong state). The session is unchanged.
    Rejected(String),
    /// The answer to Logs: whole lines, secrets already redacted, and the cursor for the next request.
    Logs { lines: Vec<LogLine>, next: u64 },
    /// The answer to HasAsset and PutAsset.
    Asset { have: bool },
    /// The answer to Log and ClearLogs: written (or dropped, when the service has no logs folder).
    Logged,
}

/// One log line (level from core's parser, text redacted by core's rules).
pub use foxy_core::logs::LogLine;

pub mod ctl;
pub mod logfile;
pub mod lookup;

pub fn write_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> Result<()> {
    write_frame_max(w, msg, MAX_FRAME)
}

/// `write_frame` with another size cap (the foxyctl pipe's is [`ctl::MAX_FRAME`]).
pub fn write_frame_max<T: Serialize>(w: &mut impl Write, msg: &T, max: usize) -> Result<()> {
    let body = postcard::to_stdvec(msg)?;
    if body.len() > max {
        bail!("frame too large");
    }
    w.write_all(&(body.len() as u32).to_le_bytes())?;
    w.write_all(&body)?;
    w.flush()?;
    Ok(())
}

pub fn read_frame<T: DeserializeOwned>(r: &mut impl Read) -> Result<T> {
    read_frame_max(r, MAX_FRAME)
}

pub fn read_frame_max<T: DeserializeOwned>(r: &mut impl Read, max: usize) -> Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > max {
        bail!("frame too large ({len} bytes)");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(postcard::from_bytes(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_packaged() {
        assert!(!packaged()); // cargo test runs outside any package
    }

    #[test]
    fn round_trip_and_size_limit() {
        let mut buf = Vec::new();
        let msg = ServiceRequest::Status;
        write_frame(&mut buf, &msg).unwrap();
        assert_eq!(read_frame::<ServiceRequest>(&mut buf.as_slice()).unwrap(), msg);

        let mut huge = ((MAX_FRAME + 1) as u32).to_le_bytes().to_vec();
        huge.extend([0; 8]);
        assert!(read_frame::<ServiceRequest>(&mut huge.as_slice()).is_err());
    }
}

/// stdin of `foxy-probe` (one frame): one engine group of core's probe plan. Configs carry secrets, so they never
/// go on the command line. stdout: one `String` frame per event, the engine's JSON (`{"started":bool,"error"?}`,
/// `{"tag","begin"}`, `{"tag","ms"|"error"}`), ending with `{"done":true}`. Closing stdin cancels the batch.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ProbeBatch {
    pub engine: ProbeEngine,
    pub url: String,
    pub concurrency: u32,
    pub warm_ms: u32,
    pub follow_ms: u32,
    /// What the engine's log lines say they belong to.
    pub label: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ProbeEngine {
    /// One outbound-only instance (1 = Xray, 2 = sing-box) probing each tag.
    Instance { kind: u8, config: Vec<u8>, tags: Vec<String> },
    /// AmneziaWG (or WireGuard) servers, each on its own userspace netstack: (tag, wg-quick text with pinned endpoints).
    AmneziaWg(Vec<(String, String)>),
}

/// stdin of `foxy-probe --hold` (one frame): an engine to start and keep running until stdin closes.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ProbeTarget {
    pub kind: u8,
    pub config: Vec<u8>,
}

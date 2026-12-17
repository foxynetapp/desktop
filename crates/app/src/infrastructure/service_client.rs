//! The Tunnel port over the service's named pipe (Windows) or Unix socket (Linux). One connection, reopened after
//! any error.

use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use foxy_ipc::{ConnectPlan, PIPE_NAME, PROTOCOL_VERSION, ServiceEvent, ServiceRequest, Stream, read_frame, write_frame};

use os::{Proc, alive, check_portable_server, check_server, run_elevated, wait_for};

use crate::application::ports::Tunnel;

#[derive(Default)]
pub struct ServiceClient {
    pipe: Mutex<Option<Stream>>,
    /// The portable build: its own bundled service, started elevated (UAC, pkexec) on the first Connect.
    portable: Option<Portable>,
}

/// Why the portable app couldn't reach its service (shown in the user's language: [`PortableError::id`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortableError {
    /// The elevation prompt (UAC, polkit) was declined.
    Declined,
    /// Linux: no polkit agent runs (common on i3, sway and other bare window managers), so no prompt could open.
    NoAgent,
    /// The bundled service didn't start or answer.
    Failed,
    /// An installed Foxy is connected.
    InstalledBusy,
}

impl PortableError {
    pub fn id(self) -> &'static str {
        match self {
            PortableError::Declined => "ui-portable-declined",
            PortableError::NoAgent => "ui-portable-no-agent",
            PortableError::Failed => "ui-portable-failed",
            PortableError::InstalledBusy => "ui-portable-installed-busy",
        }
    }
}

impl std::fmt::Display for PortableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PortableError::Declined => "Foxy needs administrator permission to connect. The permission prompt was declined.",
            PortableError::NoAgent => "Foxy needs administrator permission to connect, but no permission prompt can open: no polkit agent is running. Start one (for example lxqt-policykit or polkit-gnome) and connect again, or install the Foxy package instead.",
            PortableError::Failed => "Foxy's service did not start. Check that the portable folder is complete and on a local drive, then try again.",
            PortableError::InstalledBusy => "The installed Foxy is connected. Disconnect it first.",
        })
    }
}

impl std::error::Error for PortableError {}

/// Not started yet (or stopped): nothing to ask.
#[derive(Debug)]
struct NotRunning;
impl std::fmt::Display for NotRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the portable Foxy service isn't running")
    }
}
impl std::error::Error for NotRunning {}

/// Starts `<exe> <args>` and hands back its process (production: elevated, through UAC or pkexec).
type Launch = Box<dyn Fn(&std::path::Path, &str) -> Result<Proc> + Send + Sync>;

struct Portable {
    launch: Launch,
    /// The running service: its process (held, so its pid stays ours) and pipe name; set once its pipe exists.
    child: Mutex<Option<(Proc, String)>>,
    /// Held from the "is it running" check to the end of a start: two Connects never prompt twice.
    starting: Mutex<()>,
}

impl ServiceClient {
    /// The installed service's client, or the portable build's.
    pub fn new() -> Self {
        let portable = super::paths::is_portable().then(|| Portable { launch: Box::new(run_elevated), child: Mutex::default(), starting: Mutex::default() });
        ServiceClient { pipe: Mutex::default(), portable }
    }

    fn call(&self, req: ServiceRequest) -> Result<ServiceEvent> {
        let mut guard = self.pipe.lock().unwrap();
        if guard.is_none() {
            let mut f = match &self.portable {
                None => {
                    let f = foxy_ipc::connect(PIPE_NAME).context("open the Foxy service pipe")?;
                    check_server(&f)?;
                    f
                }
                Some(p) => p.open()?,
            };
            write_frame(&mut f, &ServiceRequest::Hello { version: PROTOCOL_VERSION })?;
            match read_frame::<ServiceEvent>(&mut f)? {
                ServiceEvent::Hello { version } if version == PROTOCOL_VERSION => {}
                // an older or newer service refuses our Hello with the version it speaks
                ServiceEvent::Rejected(m) => {
                    bail!("the Foxy service is another version ({m}; this app speaks v{PROTOCOL_VERSION}): restart Foxy or reinstall it")
                }
                other => bail!("service handshake failed: {other:?}"),
            }
            *guard = Some(f);
        }
        let f = guard.as_mut().unwrap();
        let r = write_frame(f, &req).and_then(|_| read_frame::<ServiceEvent>(f));
        if r.is_err() {
            *guard = None;
        }
        r
    }

    /// Portable: starts the bundled service (one UAC prompt) unless it runs. Refused while an installed Foxy is
    /// connected: both would use the same adapters.
    fn ensure_started(&self) -> Result<()> {
        let Some(p) = &self.portable else { return Ok(()) };
        let _one = p.starting.lock().unwrap();
        if p.live()? {
            return Ok(());
        }
        if installed_busy() {
            return Err(PortableError::InstalledBusy.into());
        }
        p.start()
    }

    /// Not started: Disconnected, without starting anything (so launching the app never prompts).
    fn idle_if_not_running(r: Result<ServiceEvent>) -> Result<ServiceEvent> {
        match r {
            Err(e) if e.is::<NotRunning>() => Ok(ServiceEvent::Status {
                event: foxy_core::session::SessionEvent {
                    state: foxy_core::session::SessionState::Disconnected,
                    up_bytes: 0,
                    down_bytes: 0,
                    connected_ms: None,
                    notices: Vec::new(),
                    traffic_mode: None,
                },
                tunnel_if: None,
                engine: None,
                ports: Default::default(),
                hint: None,
                blocking: false,
            }),
            r => r,
        }
    }
}

impl Portable {
    /// Whether the service we started still runs; a stopped one is forgotten once, as an error ("lost contact").
    fn live(&self) -> Result<bool> {
        let mut c = self.child.lock().unwrap();
        let Some((h, _)) = c.as_mut() else { return Ok(false) };
        if alive(h) {
            return Ok(true);
        }
        *c = None;
        bail!("the Foxy service stopped")
    }

    fn start(&self) -> Result<()> {
        let mut suffix = [0u8; 16];
        getrandom::fill(&mut suffix).map_err(|e| anyhow::anyhow!("randomness: {e}"))?;
        let suffix: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
        let exe = super::paths::exe_dir().join(if cfg!(windows) { "foxy-service.exe" } else { "foxy-service" });
        let mut h = (self.launch)(&exe, &format!("portable {suffix} {}", std::process::id()))?;
        let name = foxy_ipc::portable_pipe_name(&suffix);
        // up once its pipe exists (WaitNamedPipe connects nothing); an early exit fails at once. Status polls meanwhile
        // still see "not running" (the child is recorded only then). Generous: before serving it hashes and copies the
        // engine DLL, which took 15 s on a slow PC.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if !alive(&mut h) {
                return Err(PortableError::Failed.into());
            }
            if wait_for(&name) {
                *self.child.lock().unwrap() = Some((h, name));
                return Ok(());
            }
            if std::time::Instant::now() > until {
                return Err(PortableError::Failed.into());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// The pipe of the service we started, checked to be served by that very process.
    fn open(&self) -> Result<Stream> {
        if !self.live()? {
            return Err(NotRunning.into());
        }
        let c = self.child.lock().unwrap();
        let (h, name) = c.as_ref().ok_or(NotRunning)?;
        let f = foxy_ipc::connect(name).context("open the portable Foxy service pipe")?;
        check_portable_server(&f, h)?;
        Ok(f)
    }
}

/// Whether an installed FoxyService runs a session (its pipe answers from session 0 and the state isn't
/// Disconnected).
fn installed_busy() -> bool {
    match ServiceClient::default().call(ServiceRequest::Status) {
        Ok(ServiceEvent::Status { event, .. }) => !matches!(event.state, foxy_core::session::SessionState::Disconnected),
        // Limitation: no installed service, or one we can't talk to (another version): treated as idle
        _ => false,
    }
}

impl ServiceClient {
    /// Hands the service the plan's downloaded geo files (a provider's, kept in `<data folder>\assets`) as
    /// bytes, in `ASSET_CHUNK` frames, unless it already holds them. Bundled files need nothing: the service has
    /// them. The service hash-checks what it stores.
    fn put_assets(&self, plan: &ConnectPlan) -> Result<()> {
        use foxy_core::assets::{AssetFormat, sha256_hex};
        let dir = super::paths::data_dir().join("assets");
        for r in plan.settings.geo.all().into_iter().filter(|r| r.format == AssetFormat::Dat) {
            let Ok(bytes) = std::fs::read(dir.join(r.file_name())) else { continue };
            if sha256_hex(&bytes) != r.sha256 {
                continue;
            }
            match self.call(ServiceRequest::HasAsset { sha256: r.sha256.clone() })? {
                ServiceEvent::Asset { have: true } => continue,
                ServiceEvent::Asset { have: false } => {}
                other => bail!("the service refused a geo file: {other:?}"),
            }
            let total = bytes.len() as u64;
            for (i, chunk) in bytes.chunks(foxy_ipc::ASSET_CHUNK).enumerate() {
                let req = ServiceRequest::PutAsset { sha256: r.sha256.clone(), offset: (i * foxy_ipc::ASSET_CHUNK) as u64, total, chunk: chunk.to_vec() };
                match self.call(req)? {
                    ServiceEvent::Asset { .. } => {}
                    ServiceEvent::Rejected(e) => bail!("the service refused geo file {}: {e}", r.file_name()),
                    other => bail!("unexpected answer to PutAsset: {other:?}"),
                }
            }
        }
        Ok(())
    }
}

impl ServiceClient {
    /// Lines for the service's logs folder (at most `MAX_LOG_LINES`); an error means it didn't take them.
    pub fn log(&self, source: foxy_ipc::LogSource, lines: Vec<String>) -> Result<()> {
        match self.call(ServiceRequest::Log { source, lines })? {
            ServiceEvent::Logged => Ok(()),
            other => bail!("unexpected answer to Log: {other:?}"),
        }
    }
}

impl Tunnel for ServiceClient {
    fn connect(&self, plan: ConnectPlan) -> Result<ServiceEvent> {
        self.ensure_started()?;
        self.put_assets(&plan)?;
        self.call(ServiceRequest::Connect(Box::new(plan)))
    }
    fn disconnect(&self) -> Result<ServiceEvent> {
        Self::idle_if_not_running(self.call(ServiceRequest::Disconnect))
    }
    fn status(&self) -> Result<ServiceEvent> {
        Self::idle_if_not_running(self.call(ServiceRequest::Status))
    }
    fn hold_for_update(&self) -> Result<ServiceEvent> {
        Self::idle_if_not_running(self.call(ServiceRequest::HoldForUpdate))
    }
}

impl crate::application::ports::Logs for ServiceClient {
    fn fetch(&self, after: u64) -> Result<(Vec<foxy_ipc::LogLine>, u64)> {
        match self.call(ServiceRequest::Logs { after })? {
            ServiceEvent::Logs { lines, next } => Ok((lines, next)),
            other => bail!("unexpected answer to Logs: {other:?}"),
        }
    }

    fn clear(&self) -> Result<()> {
        super::ui_log::clear_fallback().context("clear the app's own logs")?;
        match self.call(ServiceRequest::ClearLogs)? {
            ServiceEvent::Logged => Ok(()),
            ServiceEvent::Rejected(e) => bail!("{e}"),
            other => bail!("unexpected answer to ClearLogs: {other:?}"),
        }
    }

    fn export(&self, path: &std::path::Path, hide_hosts: &[String]) -> Result<()> {
        use std::io::Write;
        let hosts: Vec<&str> = hide_hosts.iter().map(String::as_str).collect();
        let state = match self.status() {
            Ok(ServiceEvent::Status { event, .. }) => format!("{:?}", event.state),
            _ => "service not reachable".into(),
        };
        let mut out = std::io::BufWriter::new(std::fs::File::create(path).context("create the export file")?);
        // Limitation: no OS build or traffic mode in the header.
        writeln!(out, "Foxy {} log export ({} {}); session: {}", foxy_updater::VERSION, std::env::consts::OS, std::env::consts::ARCH, foxy_core::logs::redact(&state, &hosts))?;
        writeln!(out, "Secrets are redacted{}.\n", if hosts.is_empty() { "" } else { "; the listed server hosts are hidden" })?;
        let mut after = 0;
        loop {
            let (lines, next) = match self.fetch(after) {
                Ok(r) => r,
                // no service: the app wrote its own lines to the fallback folder meanwhile
                Err(e) if after == 0 => {
                    writeln!(out, "The service couldn't be reached ({e:#}); these are the app's own logs.\n")?;
                    for stem in ["ui", "probe"] {
                        let file = foxy_ipc::logfile::LogFile::new(&super::ui_log::fallback_dir(), stem).path(0);
                        if let Ok(text) = std::fs::read_to_string(&file) {
                            writeln!(out, "== {stem}.log ==\n{}", foxy_core::logs::redact(&text, &hosts))?;
                        }
                    }
                    break;
                }
                Err(e) => return Err(e),
            };
            for l in &lines {
                writeln!(out, "{:?}\t{}", l.level, foxy_core::logs::redact(&l.text, &hosts))?;
            }
            if next <= after {
                break;
            }
            after = next;
        }
        out.flush()?;
        Ok(())
    }
}

#[cfg(windows)]
mod os {
    use std::{
        fs::File,
        os::windows::io::{AsRawHandle, OwnedHandle},
    };

    use anyhow::{Result, bail};

    use super::PortableError;

    pub type Proc = OwnedHandle;

    /// Whether the pipe `name` exists (WaitNamedPipe connects nothing), waiting up to 100 ms.
    pub fn wait_for(name: &str) -> bool {
        // SAFETY: a NUL-terminated name.
        unsafe { windows::Win32::System::Pipes::WaitNamedPipeW(&windows::core::HSTRING::from(name), 100) }.as_bool()
    }

    /// Whether a process we started still runs.
    pub fn alive(h: &mut OwnedHandle) -> bool {
        use windows::Win32::{
            Foundation::{HANDLE, WAIT_TIMEOUT},
            System::Threading::WaitForSingleObject,
        };
        // SAFETY: a process handle we hold.
        (unsafe { WaitForSingleObject(HANDLE(h.as_raw_handle()), 0) }) == WAIT_TIMEOUT
    }

    /// `exe args` started elevated through the UAC prompt (ShellExecuteEx "runas"), hidden, in System32 (never the
    /// portable folder as its working directory). Declining the prompt is [`PortableError::Declined`].
    pub fn run_elevated(exe: &std::path::Path, args: &str) -> Result<OwnedHandle> {
        use std::os::windows::io::FromRawHandle;
        use windows::{
            Win32::{
                Foundation::ERROR_CANCELLED,
                System::SystemInformation::GetSystemDirectoryW,
                UI::{
                    Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
                    WindowsAndMessaging::SW_HIDE,
                },
            },
            core::{HSTRING, PCWSTR, w},
        };
        let mut sys = [0u16; 260];
        // SAFETY: sys is writable for its length.
        let n = unsafe { GetSystemDirectoryW(Some(&mut sys)) } as usize;
        let dir = HSTRING::from_wide(&sys[..n.min(sys.len())]);
        let (file, params) = (HSTRING::from(exe.as_os_str()), HSTRING::from(args));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            lpDirectory: PCWSTR(dir.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: every string outlives the call.
        if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Err(PortableError::Declined.into());
            }
            eprintln!("start the portable service: {e}");
            return Err(PortableError::Failed.into());
        }
        if info.hProcess.is_invalid() {
            return Err(PortableError::Failed.into());
        }
        // SAFETY: SEE_MASK_NOCLOSEPROCESS hands us the process handle to close.
        Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) })
    }

    /// Plans carry secrets: the portable pipe must be served by the very process we started (its handle is held, so the
    /// pid can't have been reused).
    pub fn check_portable_server(f: &File, child: &OwnedHandle) -> Result<()> {
        use windows::Win32::{
            Foundation::HANDLE,
            System::{Pipes::GetNamedPipeServerProcessId, Threading::GetProcessId},
        };
        let mut server = 0u32;
        // SAFETY: f is a connected pipe client handle; child a process handle we hold.
        let ours = unsafe {
            GetNamedPipeServerProcessId(HANDLE(f.as_raw_handle()), &mut server)?;
            GetProcessId(HANDLE(child.as_raw_handle()))
        };
        if server == 0 || server != ours {
            bail!("the portable pipe isn't served by the Foxy service this app started");
        }
        Ok(())
    }

    /// Plans carry secrets: before sending one, make sure the pipe's server runs in session 0, where only
    /// services (admin-installed) live, so a user process that grabbed the name gets nothing. (An
    /// unprivileged UI can't read a SYSTEM process's image path, so the path itself can't be checked.)
    pub fn check_server(f: &File) -> Result<()> {
        use windows::Win32::{Foundation::HANDLE, System::Pipes::GetNamedPipeServerSessionId};
        let mut session = 0u32;
        // SAFETY: f is a connected pipe client handle.
        unsafe { GetNamedPipeServerSessionId(HANDLE(f.as_raw_handle()), &mut session)? };
        // `foxy-service console` (development) runs in the user's session.
        if session != 0 && !cfg!(debug_assertions) && std::env::var_os("FOXY_DEV_SERVICE").is_none() {
            bail!("the pipe isn't served by the Foxy service");
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod os {
    use std::os::unix::net::UnixStream;

    use anyhow::{Result, bail};

    use super::PortableError;

    pub type Proc = std::process::Child;

    /// Whether the socket `name` exists yet.
    pub fn wait_for(name: &str) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::path::Path::new(name).exists()
    }

    pub fn alive(h: &mut Proc) -> bool {
        matches!(h.try_wait(), Ok(None))
    }

    /// `exe args` as root through pkexec (polkit asks). An AppImage's own files are visible only to the account
    /// that mounted it, so root runs the AppImage itself, whose AppRun starts the service. Declining (or closing)
    /// the polkit prompt is [`PortableError::Declined`].
    pub fn run_elevated(exe: &std::path::Path, args: &str) -> Result<Proc> {
        let mut cmd = std::process::Command::new("pkexec");
        match std::env::var_os("APPIMAGE") {
            Some(image) => cmd.arg(image).arg("foxy-service"),
            None => cmd.arg(exe),
        };
        let mut child = cmd.args(args.split(' ')).spawn().map_err(|e| {
            eprintln!("start the portable service: {e}");
            PortableError::Failed
        })?;
        // pkexec exits 126 when the prompt was dismissed, 127 when it couldn't ask (no polkit agent)
        std::thread::sleep(std::time::Duration::from_millis(300));
        if let Ok(Some(st)) = child.try_wait() {
            eprintln!("pkexec exited at once: {st}");
            return Err(match st.code() {
                Some(126) => PortableError::Declined,
                Some(127) => PortableError::NoAgent,
                _ => PortableError::Failed,
            }
            .into());
        }
        Ok(child)
    }

    fn server_cred(f: &UnixStream) -> Result<libc::ucred> {
        use std::os::fd::AsRawFd;
        let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: a valid socket fd and an out-buffer of the size given.
        let r = unsafe { libc::getsockopt(f.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
        anyhow::ensure!(r == 0, "no peer credentials: {}", std::io::Error::last_os_error());
        Ok(cred)
    }

    /// Plans carry secrets: the portable socket must be served by the very process we started.
    pub fn check_portable_server(f: &UnixStream, child: &Proc) -> Result<()> {
        if server_cred(f)?.pid as u32 != child.id() {
            bail!("the portable socket isn't served by the Foxy service this app started");
        }
        Ok(())
    }

    /// Plans carry secrets: the socket must be served by root (the installed service), so a user process that
    /// took the path gets nothing.
    pub fn check_server(f: &UnixStream) -> Result<()> {
        if server_cred(f)?.uid != 0 && !cfg!(debug_assertions) && std::env::var_os("FOXY_DEV_SERVICE").is_none() {
            bail!("the socket isn't served by the Foxy service");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portable(launch: Launch) -> ServiceClient {
        ServiceClient { pipe: Mutex::default(), portable: Some(Portable { launch, child: Mutex::default(), starting: Mutex::default() }) }
    }

    #[test]
    fn portable_idle_until_connect() {
        // never started: Status and Disconnect answer Disconnected without launching anything
        let c = portable(Box::new(|_, _| panic!("must not launch")));
        for ev in [c.status().unwrap(), c.disconnect().unwrap()] {
            assert!(matches!(ev, ServiceEvent::Status { event, .. } if event.state == foxy_core::session::SessionState::Disconnected));
        }
        assert!(c.log(foxy_ipc::LogSource::Ui, vec!["x".into()]).is_err()); // ui_log falls back to data\logs
    }

    #[test]
    fn portable_declined_and_failed_starts() {
        let c = portable(Box::new(|_, _| Err(PortableError::Declined.into())));
        assert_eq!(c.portable.as_ref().unwrap().start().unwrap_err().downcast_ref::<PortableError>(), Some(&PortableError::Declined));
        // a service that exits before its pipe appears fails at once (not after the 10 s wait)
        let c = portable(Box::new(|exe, args| {
            assert!(exe.ends_with(if cfg!(windows) { "foxy-service.exe" } else { "foxy-service" }));
            let a: Vec<&str> = args.split(' ').collect();
            assert!(a[0] == "portable" && a[1].len() == 32 && a[2] == std::process::id().to_string());
            #[cfg(windows)]
            return Ok(std::os::windows::io::OwnedHandle::from(std::process::Command::new("cmd.exe").args(["/c", "exit", "3"]).spawn()?));
            #[cfg(not(windows))]
            Ok(std::process::Command::new("sh").args(["-c", "exit 3"]).spawn()?)
        }));
        let t = std::time::Instant::now();
        let e = c.portable.as_ref().unwrap().start().unwrap_err();
        assert_eq!(e.downcast_ref::<PortableError>(), Some(&PortableError::Failed));
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        // the stopped child is forgotten: back to idle
        assert!(matches!(c.status(), Ok(ServiceEvent::Status { .. })));
    }

    #[test]
    fn portable_strings_exist() {
        let s = crate::application::strings::Strings::load("fa");
        for e in [PortableError::Declined, PortableError::NoAgent, PortableError::Failed, PortableError::InstalledBusy] {
            assert_ne!(s.t(e.id()), e.id());
        }
    }
}
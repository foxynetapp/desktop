//! The connection to the running app: finds its pipe or socket (next to this exe's foxy), starts the app in the
//! tray when it isn't running, checks the endpoint is served by that foxy and says Hello.

use std::{path::PathBuf, time::Duration, time::Instant};

use foxy_ipc::Stream;

use foxy_ipc::{
    ctl::{self, ErrorKind, Reply, Request},
    read_frame_max, write_frame_max,
};

use crate::{Fail, t, t_with};

pub struct App {
    pipe: Stream,
    pub locale: String,
    pub version: String,
}

const APP: &str = if cfg!(windows) { "foxy.exe" } else { "foxy" };

/// The app in this exe's folder.
fn foxy_exe() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(APP))).unwrap_or_else(|| APP.into())
}

#[cfg(not(windows))]
fn session() -> u32 {
    0
}

/// The executable of the socket's server process.
#[cfg(not(windows))]
fn server_image(f: &Stream) -> Option<String> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a valid socket fd and an out-buffer of the size given.
    let r = unsafe { libc::getsockopt(f.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
    (r == 0).then(|| std::fs::read_link(format!("/proc/{}/exe", cred.pid)).ok()).flatten().map(|p| p.to_string_lossy().into_owned())
}

#[cfg(not(windows))]
fn wait_busy(_: &str) {
    std::thread::sleep(Duration::from_millis(100));
}

/// Starts the app in the tray: no window, no auto-connect, its own session (not tied to this terminal).
#[cfg(not(windows))]
fn start_app(exe: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(exe)
        .args(["--background", "--no-auto-connect"])
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(windows)]
fn session() -> u32 {
    let mut s = 0u32;
    // SAFETY: plain out-parameter.
    let _ = unsafe { windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(windows::Win32::System::Threading::GetCurrentProcessId(), &mut s) };
    s
}

/// The image path of the pipe's server process.
#[cfg(windows)]
fn server_image(f: &Stream) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            Pipes::GetNamedPipeServerProcessId,
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        },
    };
    let mut pid = 0u32;
    // SAFETY: f is a connected pipe client handle; the process handle is closed below.
    unsafe {
        GetNamedPipeServerProcessId(HANDLE(f.as_raw_handle()), &mut pid).ok()?;
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

#[cfg(windows)]
fn wait_busy(name: &str) {
    // SAFETY: valid name.
    let _ = unsafe { windows::Win32::System::Pipes::WaitNamedPipeW(&windows::core::HSTRING::from(name), 1000) };
}

/// Starts foxy.exe in the tray: no window, no focus, no auto-connect, not tied to this console.
#[cfg(windows)]
fn start_app(exe: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x8;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    std::process::Command::new(exe)
        .args(["--background", "--no-auto-connect"])
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

impl App {
    /// `start`: start the app when it isn't running (else exit 3).
    pub fn open(start: bool) -> Result<App, Fail> {
        let exe = foxy_exe();
        let exe_s = exe.to_string_lossy().into_owned();
        let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
        let name = ctl::pipe_name(&exe_s, &user, session());
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut started = false;
        let pipe = loop {
            match foxy_ipc::connect(&name) {
                Ok(f) => break f,
                // ERROR_PIPE_BUSY: every instance has a client
                Err(e) if cfg!(windows) && e.raw_os_error() == Some(231) => wait_busy(&name),
                // no socket yet, or one a crashed app left (nobody listening)
                Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) && !started => {
                    if !start {
                        return Err(Fail::Unreachable(t("cli-not-running")));
                    }
                    if !exe.is_file() {
                        return Err(Fail::Unreachable(t_with("cli-no-app", &[("path", &exe_s)])));
                    }
                    start_app(&exe).map_err(|e| Fail::Unreachable(format!("{} {e}", t("cli-unreachable"))))?;
                    started = true;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(150)),
            }
            if Instant::now() > deadline {
                return Err(Fail::Unreachable(t("cli-unreachable")));
            }
        };
        // the name could be squatted by another process of this user: only talk to our own foxy.exe
        if server_image(&pipe).is_none_or(|img| if cfg!(windows) { !img.eq_ignore_ascii_case(&exe_s) } else { img != exe_s }) {
            return Err(Fail::Unreachable(t("cli-not-foxy")));
        }
        let mut app = App { pipe, locale: String::new(), version: String::new() };
        match app.raw(Request::Hello { version: ctl::VERSION })? {
            Reply::Hello { version, locale, app_version } if version == ctl::VERSION => {
                app.locale = locale;
                app.version = app_version;
                Ok(app)
            }
            _ => Err(Fail::Unreachable(t("cli-version-mismatch"))),
        }
    }

    fn raw(&mut self, req: Request) -> Result<Reply, Fail> {
        let lost = |e: anyhow::Error| Fail::Unreachable(format!("{} ({e:#})", t("cli-lost")));
        write_frame_max(&mut self.pipe, &req, ctl::MAX_FRAME).map_err(lost)?;
        read_frame_max(&mut self.pipe, ctl::MAX_FRAME).map_err(lost)
    }

    /// One request; the app's errors become exit codes (not found 4, the rest 1).
    pub fn call(&mut self, req: Request) -> Result<Reply, Fail> {
        match self.raw(req)? {
            // the app words its own errors, in its language
            Reply::Error { kind: ErrorKind::NotFound, message } => Err(Fail::NotFound(message, vec![])),
            Reply::Error { message, .. } => Err(Fail::Other(message)),
            r => Ok(r),
        }
    }
}

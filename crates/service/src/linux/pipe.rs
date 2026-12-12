//! The service end of `/run/foxy-service.sock`: caller check, handshake, request loop. The socket is open to every
//! local account (as the Windows pipe is to interactive users); a caller must be the `foxy` next to this service
//! (its kernel-reported pid's executable), checked per connection.

use std::{
    io::ErrorKind,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use foxy_ipc::{PIPE_NAME, PROTOCOL_VERSION, ServiceEvent, ServiceRequest, read_frame, write_frame};

pub trait Handler: Sync {
    fn handle(&self, req: ServiceRequest) -> ServiceEvent;
    /// The client of this connection went: drop what it left half done.
    fn client_gone(&self) {}
    /// Tear everything down before the process exits (portable: the app's session ended).
    fn shutdown(&self) {}
}

/// Who may connect, and where.
pub struct Config {
    pub name: String,
    /// Portable: the only accepted client pid (the app that started us); when its connection ends, so do we.
    pub parent: Option<u32>,
}

impl Config {
    /// The installed service: `/run/foxy-service.sock`.
    pub fn installed() -> Self {
        Config { name: PIPE_NAME.into(), parent: None }
    }

    /// The portable service (started through pkexec): a per-run socket, only the app that started it.
    pub fn portable(suffix: &str, parent_pid: u32) -> Result<Self> {
        anyhow::ensure!(crate::portable::valid_suffix(suffix), "bad socket suffix");
        Ok(Config { name: foxy_ipc::portable_pipe_name(suffix), parent: Some(parent_pid) })
    }
}

/// One connection at a time on its own thread; the session outlives clients.
pub fn serve(handler: &impl Handler, cfg: &Config) -> Result<()> {
    let path = Path::new(&cfg.name);
    // a socket file left by a killed run: nothing listens on it any more
    if UnixStream::connect(path).is_ok() {
        bail!("another foxy-service is listening on {}", path.display());
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).with_context(|| format!("listen on {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    let allowed = allowed_client()?;
    std::thread::scope(|s| {
        for conn in listener.incoming() {
            let mut conn = match conn {
                Ok(c) => c,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    eprintln!("socket accept: {e}");
                    continue;
                }
            };
            let allowed = &allowed;
            s.spawn(move || {
                // portable: the AppImage's own mount differs per account, so the pid alone identifies the app
                let caller = match cfg.parent {
                    Some(p) => peer_pid(&conn).and_then(|pid| if pid == p { Ok(pid) } else { bail!("pid {pid} is not the app that started this service ({p})") }),
                    None => check_caller(&conn, allowed),
                };
                // The session keeps running when the client goes (the UI may be closed on purpose; the portable
                // service stops when the app's process ends, see portable.rs).
                match caller {
                    Ok(pid) => {
                        if cfg.parent.is_none() {
                            crate::logs::grant_client(pid);
                        }
                        if let Err(e) = session(&mut conn, handler) {
                            eprintln!("socket client ended: {e:#}");
                        }
                    }
                    Err(e) => eprintln!("rejected socket client: {e:#}"),
                }
                handler.client_gone();
            });
        }
    });
    Ok(())
}

fn session(conn: &mut UnixStream, handler: &impl Handler) -> Result<()> {
    match read_frame::<ServiceRequest>(conn)? {
        ServiceRequest::Hello { version } if version == PROTOCOL_VERSION => {}
        other => {
            let _ = write_frame(conn, &ServiceEvent::Rejected(format!("expected Hello v{PROTOCOL_VERSION}")));
            // Never print `other`: a Connect sent before Hello carries secrets.
            drop(other);
            bail!("bad handshake: the first frame wasn't Hello v{PROTOCOL_VERSION}");
        }
    }
    write_frame(conn, &ServiceEvent::Hello { version: PROTOCOL_VERSION })?;
    loop {
        let req = read_frame::<ServiceRequest>(conn)?;
        let ev = handler.handle(req);
        write_frame(conn, &ev)?;
    }
}

/// The app next to this service.
pub(crate) fn allowed_client() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(exe.parent().context("service exe has no folder")?.join("foxy"))
}

/// The caller's pid (from the kernel, `SO_PEERCRED`) once its executable is `allowed`.
fn check_caller(conn: &UnixStream, allowed: &Path) -> Result<u32> {
    let pid = peer_pid(conn)?;
    let exe = process_path(pid)?;
    if exe != allowed {
        bail!("caller {} (pid {pid}) is not {}", exe.display(), allowed.display());
    }
    Ok(pid)
}

pub(crate) fn peer_pid(conn: &UnixStream) -> Result<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a valid socket fd and an out-buffer of the size given.
    let r = unsafe { libc::getsockopt(conn.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
    anyhow::ensure!(r == 0 && cred.pid > 0, "no peer credentials: {}", std::io::Error::last_os_error());
    Ok(cred.pid as u32)
}

pub(crate) fn process_path(pid: u32) -> Result<PathBuf> {
    // the link names the deleted original after an upgrade replaced the file: refuse that too
    let p = std::fs::read_link(format!("/proc/{pid}/exe")).with_context(|| format!("pid {pid}'s executable"))?;
    Ok(p)
}

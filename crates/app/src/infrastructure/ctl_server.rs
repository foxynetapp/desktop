//! The app end of foxyctl's pipe or socket (`foxy_ipc::ctl`): only the current user (Windows: a DACL with their
//! SID, no remote clients; Linux: a 0600 socket in the user's runtime folder), several clients at once. Each
//! request goes to the UI thread as a [`Job`]; the Panel answers it with the same commands the window uses.

use std::{
    io::{Read, Write},
    sync::mpsc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use foxy_ipc::{
    ctl::{self, ErrorKind, Reply, Request},
    read_frame_max, write_frame_max,
};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
#[cfg(windows)]
use std::{fs::File, os::windows::io::FromRawHandle};
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{
            Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_DUPLEX},
        System::{
            Pipes::{ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT},
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken},
        },
    },
    core::{HSTRING, PWSTR},
};

/// A request and where its one reply goes.
pub type Job = (Request, mpsc::Sender<Reply>);

/// Several `logs` terminals and a `connect` (each waiting instance is one blocked thread).
#[cfg(windows)]
const INSTANCES: u32 = 16;
/// Imports and subscription updates fetch over the network; a reply never takes longer than this.
const REPLY_TIMEOUT: Duration = Duration::from_secs(300);

/// This app's socket (`foxy_ipc::ctl::pipe_name` for this exe and user).
#[cfg(not(windows))]
pub fn own_name() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    ctl::pipe_name(&exe, &std::env::var("USER").unwrap_or_default(), 0)
}

/// Serves `name` on background threads; `hello` is the answer to each client's Hello. A socket a live app answers
/// on is refused; one a crashed app left is replaced.
#[cfg(not(windows))]
pub fn start(name: &str, hello: Reply) -> Result<UnboundedReceiver<Job>> {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    if std::os::unix::net::UnixStream::connect(name).is_ok() {
        bail!("{name} is served by another app");
    }
    let _ = std::fs::remove_file(name);
    // the socket is created under a 0177 umask, so it is never open to others, not even briefly
    // SAFETY: umask only swaps the process mask; restored right after.
    let old = unsafe { libc::umask(0o177) };
    let listener = UnixListener::bind(name);
    // SAFETY: as above.
    unsafe { libc::umask(old) };
    let listener = listener.with_context(|| format!("bind {name}"))?;
    std::fs::set_permissions(name, std::fs::Permissions::from_mode(0o600))?;
    let (tx, rx) = unbounded();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let (tx, hello) = (tx.clone(), hello.clone());
            std::thread::spawn(move || {
                let mut conn = conn;
                if let Err(e) = session(&mut conn, &hello, &tx) {
                    eprintln!("foxyctl client ended: {e:#}");
                }
            });
        }
    });
    Ok(rx)
}

/// This app's pipe name (`foxy_ipc::ctl::pipe_name` for this exe, user and session).
#[cfg(windows)]
pub fn own_name() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let mut session = 0u32;
    // SAFETY: plain out-parameter.
    let _ = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    ctl::pipe_name(&exe, &std::env::var("USERNAME").unwrap_or_default(), session)
}

/// Serves `name` on background threads; `hello` is the answer to each client's Hello.
#[cfg(windows)]
pub fn start(name: &str, hello: Reply) -> Result<UnboundedReceiver<Job>> {
    let sddl = format!("D:P(A;;GA;;;{})", user_sid()?);
    let pipes = (0..INSTANCES).map(|i| create_pipe(name, &sddl, i == 0)).collect::<Result<Vec<_>>>()?;
    let (tx, rx) = unbounded();
    for pipe in pipes {
        let (tx, hello, raw) = (tx.clone(), hello.clone(), pipe.0 as usize); // HANDLE isn't Send
        std::thread::spawn(move || serve_instance(HANDLE(raw as *mut _), &hello, &tx));
    }
    Ok(rx)
}

#[cfg(windows)]
fn serve_instance(pipe: HANDLE, hello: &Reply, tx: &UnboundedSender<Job>) {
    // SAFETY: pipe is a valid handle we own and never close; File only borrows it for Read/Write.
    let mut file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_handle(pipe.0) });
    loop {
        // SAFETY: valid server handle; ERROR_PIPE_CONNECTED (client came first) is fine.
        let _ = unsafe { ConnectNamedPipe(pipe, None) };
        if let Err(e) = session(&mut *file, hello, tx) {
            eprintln!("foxyctl client ended: {e:#}");
        }
        // SAFETY: valid server handle.
        let _ = unsafe { DisconnectNamedPipe(pipe) };
    }
}

fn session(file: &mut (impl Read + Write + Flush), hello: &Reply, tx: &UnboundedSender<Job>) -> Result<()> {
    match read_frame_max::<Request>(file, ctl::MAX_FRAME)? {
        Request::Hello { version } if version == ctl::VERSION => {}
        _ => {
            let _ = write_frame_max(file, hello, ctl::MAX_FRAME);
            // DisconnectNamedPipe drops unread bytes: wait until the client has the Hello (or has gone)
            file.drain();
            bail!("bad handshake: expected Hello v{}", ctl::VERSION);
        }
    }
    write_frame_max(file, hello, ctl::MAX_FRAME)?;
    loop {
        let req = read_frame_max::<Request>(file, ctl::MAX_FRAME)?;
        let (rtx, rrx) = mpsc::channel();
        tx.unbounded_send((req, rtx)).context("the app is closing")?;
        let reply = rrx
            .recv_timeout(REPLY_TIMEOUT)
            .unwrap_or_else(|_| Reply::Error { kind: ErrorKind::Busy, message: "the app didn't answer in time".into() });
        write_frame_max(file, &reply, ctl::MAX_FRAME)?;
    }
}

/// Waits until the client has read what was written (a named pipe drops unread bytes on disconnect; a socket
/// keeps them).
trait Flush {
    fn drain(&mut self);
}

#[cfg(windows)]
impl Flush for File {
    fn drain(&mut self) {
        let _ = self.sync_all();
    }
}

#[cfg(not(windows))]
impl Flush for std::os::unix::net::UnixStream {
    fn drain(&mut self) {}
}

#[cfg(windows)]
fn user_sid() -> Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: the current process's token, closed below; the buffer is sized by the first call.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len);
        let _ = CloseHandle(token);
        r?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s)?;
        let out = s.to_string()?;
        LocalFree(Some(HLOCAL(s.0.cast())));
        Ok(out)
    }
}

#[cfg(windows)]
fn create_pipe(name: &str, sddl: &str, first: bool) -> Result<HANDLE> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid SDDL string; sd is freed below.
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None)? };
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    // SAFETY: valid name and attributes. The first instance fails if someone already owns the name.
    let h = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { FILE_FLAGS_AND_ATTRIBUTES(0) },
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            Some(&sa),
        )
    };
    // SAFETY: allocated by ConvertString… with LocalAlloc.
    unsafe { LocalFree(Some(HLOCAL(sd.0))) };
    if h.is_invalid() {
        return Err(windows::core::Error::from_thread()).context("CreateNamedPipeW");
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_round_trip() {
        #[cfg(windows)]
        let name = format!(r"\\.\pipe\foxy-ctl-test-{}", std::process::id());
        #[cfg(not(windows))]
        let name = std::env::temp_dir().join(format!("foxy-ctl-test-{}.sock", std::process::id())).to_string_lossy().into_owned();
        let hello = Reply::Hello { version: ctl::VERSION, locale: "en".into(), app_version: "t".into() };
        let mut rx = start(&name, hello.clone()).unwrap();
        // a second app on the same name is refused
        assert!(start(&name, hello.clone()).is_err());
        std::thread::spawn(move || {
            while let Some((req, reply)) = futures::executor::block_on(futures::StreamExt::next(&mut rx)) {
                let _ = reply.send(match req {
                    Request::Test { ids } => Reply::Latency(ids.into_iter().map(|id| ctl::Latency { id, latency_ms: Some(7), method: "TCP".into() }).collect()),
                    _ => Reply::Done,
                });
            }
        });
        let mut f = foxy_ipc::connect(&name).unwrap();
        write_frame_max(&mut f, &Request::Hello { version: ctl::VERSION }, ctl::MAX_FRAME).unwrap();
        assert_eq!(read_frame_max::<Reply>(&mut f, ctl::MAX_FRAME).unwrap(), hello);
        write_frame_max(&mut f, &Request::Test { ids: vec!["3".into()] }, ctl::MAX_FRAME).unwrap();
        let Reply::Latency(l) = read_frame_max::<Reply>(&mut f, ctl::MAX_FRAME).unwrap() else { panic!() };
        assert_eq!((l[0].id.as_str(), l[0].latency_ms), ("3", Some(7)));
        // a wrong version gets the Hello (so the client can say "restart Foxy") and the pipe closes
        let mut g = foxy_ipc::connect(&name).unwrap();
        write_frame_max(&mut g, &Request::Hello { version: 99 }, ctl::MAX_FRAME).unwrap();
        assert_eq!(read_frame_max::<Reply>(&mut g, ctl::MAX_FRAME).unwrap(), hello);
        assert!(write_frame_max(&mut g, &Request::Status, ctl::MAX_FRAME).and_then(|_| read_frame_max::<Reply>(&mut g, ctl::MAX_FRAME)).is_err());
    }
}

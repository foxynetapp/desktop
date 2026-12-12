//! The service end of `\\.\pipe\foxy-service`: ACL, caller check, handshake, request loop.

use std::{
    fs::File,
    os::windows::io::FromRawHandle,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use foxy_ipc::{PIPE_NAME, PROTOCOL_VERSION, ServiceEvent, ServiceRequest, read_frame, write_frame};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_DUPLEX},
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
                PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        },
    },
    core::{HSTRING, PWSTR},
};

/// SYSTEM and Administrators: full access. Interactive users: 0x12019b = FILE_GENERIC_READ|WRITE
/// minus FILE_CREATE_PIPE_INSTANCE, so a user process can't add instances to our pipe.
/// Remote clients are rejected by flag.
const SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;IU)";
/// A few instances, so one hung or hostile client can't hold the only one.
const INSTANCES: u32 = 4;

pub trait Handler: Sync {
    fn handle(&self, req: ServiceRequest) -> ServiceEvent;
    /// The client on this thread's pipe instance went: drop what it left half done.
    fn client_gone(&self) {}
    /// Tear everything down before the process exits (portable: the app's session ended).
    fn shutdown(&self) {}
}

/// Who may connect, and where.
pub struct Config {
    pub name: String,
    pub sddl: String,
    pub instances: u32,
    /// Portable: the only accepted client pid (the app that started us); when its session ends, so do we.
    pub parent: Option<u32>,
}

impl Config {
    /// The installed service: `\\.\pipe\foxy-service`.
    pub fn installed() -> Self {
        Config { name: PIPE_NAME.into(), sddl: SDDL.into(), instances: INSTANCES, parent: None }
    }

    /// The portable service: a per-run name, only the app's account (and admins), a medium label so the unelevated app
    /// can open it whatever the default labelling, one instance, one client.
    pub fn portable(suffix: &str, parent_pid: u32, parent_sid: &str) -> Result<Self> {
        anyhow::ensure!(crate::portable::valid_suffix(suffix) && crate::acl::is_user_sid(parent_sid), "bad pipe suffix or account");
        Ok(Config {
            name: foxy_ipc::portable_pipe_name(suffix),
            sddl: format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;{parent_sid})S:(ML;;NW;;;ME)"),
            instances: 1,
            parent: Some(parent_pid),
        })
    }
}

/// Creates every instance up front (the first with FILE_FLAG_FIRST_PIPE_INSTANCE, so startup fails if
/// someone already owns the name) and serves each on its own thread, reusing the handle between
/// clients so the name is never free. Runs until the process exits.
pub fn serve(handler: &impl Handler, cfg: &Config) -> Result<()> {
    let allowed = allowed_client()?;
    let pipes = (0..cfg.instances).map(|i| create_pipe(cfg, i == 0)).collect::<Result<Vec<_>>>()?;
    std::thread::scope(|s| {
        for pipe in pipes {
            let (allowed, raw) = (&allowed, pipe.0 as usize); // HANDLE isn't Send
            s.spawn(move || serve_instance(HANDLE(raw as *mut _), allowed, cfg.parent, handler));
        }
    });
    Ok(())
}

fn serve_instance(pipe: HANDLE, allowed: &Path, parent: Option<u32>, handler: &impl Handler) {
    // The handle lives for the whole process; File only borrows it for Read/Write.
    // SAFETY: pipe is a valid handle we own and never close.
    let mut file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_handle(pipe.0) });
    loop {
        // SAFETY: valid server handle; a client that connected first yields ERROR_PIPE_CONNECTED, which is fine.
        let _ = unsafe { ConnectNamedPipe(pipe, None) };
        match check_caller(pipe, allowed).and_then(|pid| match parent {
            Some(p) if p != pid => bail!("pid {pid} is not the app that started this service ({p})"),
            _ => Ok(pid),
        }) {
            // The session keeps running when the client goes (the UI may be closed on purpose).
            Ok(pid) => {
                // portable: data\logs is the user's own folder (no ACL grants)
                if parent.is_none() {
                    crate::logs::grant_client(pid);
                }
                if let Err(e) = session(&mut file, handler) {
                    eprintln!("pipe client ended: {e:#}");
                }
                // portable: the app's only connection went (it quit, crashed or dropped the pipe)
                if parent.is_some() {
                    eprintln!("the app's connection ended: stopping");
                    handler.shutdown();
                    std::process::exit(0);
                }
            }
            Err(e) => eprintln!("rejected pipe client: {e:#}"),
        }
        handler.client_gone();
        // SAFETY: valid server handle.
        let _ = unsafe { DisconnectNamedPipe(pipe) };
    }
}

fn session(file: &mut File, handler: &impl Handler) -> Result<()> {
    match read_frame::<ServiceRequest>(file)? {
        ServiceRequest::Hello { version } if version == PROTOCOL_VERSION => {}
        other => {
            let _ = write_frame(file, &ServiceEvent::Rejected(format!("expected Hello v{PROTOCOL_VERSION}")));
            // Never print `other`: a Connect sent before Hello carries secrets.
            drop(other);
            bail!("bad handshake: the first frame wasn't Hello v{PROTOCOL_VERSION}");
        }
    }
    write_frame(file, &ServiceEvent::Hello { version: PROTOCOL_VERSION })?;
    loop {
        let req = read_frame::<ServiceRequest>(file)?;
        let ev = handler.handle(req);
        write_frame(file, &ev)?;
    }
}

fn create_pipe(cfg: &Config, first: bool) -> Result<HANDLE> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: SDDL is a valid NUL-terminated wide string; sd is freed below.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(cfg.sddl.as_str()), SDDL_REVISION_1, &mut sd, None)?
    };
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: valid name and attributes.
    let h = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(cfg.name.as_str()),
            PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { FILE_FLAGS_AND_ATTRIBUTES(0) },
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            cfg.instances,
            64 * 1024,
            64 * 1024,
            0,
            Some(&sa),
        )
    };
    // SAFETY: sd was allocated by ConvertString... with LocalAlloc.
    unsafe { LocalFree(Some(HLOCAL(sd.0))) };
    if h.is_invalid() {
        return Err(windows::core::Error::from_thread()).context("CreateNamedPipeW");
    }
    Ok(h)
}

/// The only accepted client: `foxy.exe` in the service's own folder (Program Files in production,
/// writable only by admins).
// Limitation: path check only, no Authenticode same-signer check.
pub(crate) fn allowed_client() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("service exe has no folder")?;
    Ok(normalize(&dir.join("foxy.exe")))
}

pub(crate) fn normalize(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}

/// The client's pid once its image is `allowed`.
fn check_caller(pipe: HANDLE, allowed: &Path) -> Result<u32> {
    let mut pid = 0u32;
    // SAFETY: valid connected pipe.
    unsafe { GetNamedPipeClientProcessId(pipe, &mut pid)? };
    let path = process_path(pid)?;
    if normalize(&path) != allowed {
        bail!("caller {} (pid {pid}) is not {}", path.display(), allowed.display());
    }
    Ok(pid)
}

pub(crate) fn process_path(pid: u32) -> Result<PathBuf> {
    // SAFETY: plain query; handle closed below.
    let proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)? };
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buf and len describe a valid buffer.
    let r = unsafe { QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) };
    // SAFETY: opened above.
    unsafe { CloseHandle(proc)? };
    r?;
    Ok(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

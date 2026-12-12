//! One Foxy per user and install: a second launch asks the running one to show itself and exits;
//! with `--background` (Start on login) it just exits. Names carry a hash of the exe path, so a dev build and the
//! installed app never meet.

#[cfg(windows)]
mod imp {
    use std::sync::OnceLock;

    use windows::{
        Win32::{
            Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
            System::Threading::{CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject},
            UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
        },
        core::HSTRING,
    };

    /// The "show yourself" event, as a raw handle (HANDLE isn't Send).
    static SHOW: OnceLock<isize> = OnceLock::new();

    fn name(what: &str) -> HSTRING {
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
        let h = foxy_ipc::ctl::fnv1a(&exe);
        HSTRING::from(format!("Local\\Foxy-{h:016x}-{what}"))
    }

    /// Where a second launch leaves the link it was opened with (per user and install; read once by the first).
    fn link_file() -> Option<std::path::PathBuf> {
        let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Foxy");
        let name = name("link").to_string().replace("Local\\", "");
        Some(dir.join(format!("{name}.txt")))
    }

    /// The link a second launch passed on, if any (taken: the file is removed).
    pub fn take_link() -> Option<String> {
        let p = link_file()?;
        let text = std::fs::read_to_string(&p).ok()?;
        let _ = std::fs::remove_file(&p);
        Some(text)
    }

    /// `link`: a deep link this launch was opened with; a second launch hands it to the running Foxy.
    pub fn first(background: bool, link: Option<&str>) -> bool {
        // the mutex is never closed: it lives as long as this process
        let Ok(_mutex) = (unsafe { CreateMutexW(None, false, &name("instance")) }) else { return true };
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            if let Ok(ev) = unsafe { CreateEventW(None, false, false, &name("show")) } {
                let _ = SHOW.set(ev.0 as isize);
            }
            return true;
        }
        if let (Some(l), Some(p)) = (link, link_file()) {
            let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
            let _ = std::fs::write(&p, l);
        }
        if !background && let Ok(ev) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &name("show")) } {
            // the running instance may take the foreground we were given
            let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
            let _ = unsafe { SetEvent(ev) };
        }
        false
    }

    /// Calls `show` each time a second launch asks.
    pub fn on_show(show: impl Fn() + Send + 'static) {
        let Some(&raw) = SHOW.get() else { return };
        std::thread::spawn(move || {
            loop {
                if unsafe { WaitForSingleObject(HANDLE(raw as *mut _), INFINITE) }.0 != 0 {
                    break;
                }
                show();
            }
        });
    }
}

/// Linux: a 0600 socket in the user's runtime folder. A second launch connects and writes "show" (or "quiet" for
/// `--background`) and the link it was opened with on a second line.
#[cfg(not(windows))]
mod imp {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::{UnixListener, UnixStream},
        sync::{Mutex, OnceLock},
    };

    static LISTENER: OnceLock<UnixListener> = OnceLock::new();
    static LINK: Mutex<Option<String>> = Mutex::new(None);

    fn path() -> std::path::PathBuf {
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        dir.join(format!("foxy-{:016x}.sock", foxy_ipc::ctl::fnv1a(&exe)))
    }

    pub fn take_link() -> Option<String> {
        LINK.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub fn first(background: bool, link: Option<&str>) -> bool {
        let p = path();
        if let Ok(mut s) = UnixStream::connect(&p) {
            let _ = writeln!(s, "{}\n{}", if background { "quiet" } else { "show" }, link.unwrap_or_default());
            return false;
        }
        // nobody answers: a socket a crashed run left
        let _ = std::fs::remove_file(&p);
        // SAFETY: umask only swaps the process mask; restored right after.
        let old = unsafe { libc::umask(0o177) };
        let l = UnixListener::bind(&p);
        // SAFETY: as above.
        unsafe { libc::umask(old) };
        match l {
            Ok(l) => {
                let _ = LISTENER.set(l);
            }
            Err(e) => eprintln!("single instance: {e}"),
        }
        true
    }

    /// Calls `show` each time a second launch asks (after storing the link it brought).
    pub fn on_show(show: impl Fn() + Send + 'static) {
        let Some(l) = LISTENER.get() else { return };
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut lines = BufReader::new(s).lines().map_while(Result::ok);
                let verb = lines.next().unwrap_or_default();
                if let Some(link) = lines.next().filter(|l| !l.is_empty()) {
                    *LINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
                }
                if verb == "show" {
                    show();
                }
            }
        });
    }
}

pub use imp::{first, on_show, take_link};

//! `foxy-service portable <suffix> <parent pid>`: the portable build's service, started elevated by the portable
//! foxy.exe (one UAC prompt) and serving only that process for this run.
//!
//! It runs from a folder other non-admin users may be able to write (a zip unpacked to `C:\Tools`, a USB stick), so
//! before anything else it hardens DLL loading: every engine DLL must match the SHA-256 manifest built into this exe
//! (`build.rs`) and is loaded from a copy in the private state folder `<Windows>\Temp\foxy-portable-<suffix>`
//! (admin-only; it also holds the asset copies and the RAS phonebook; removed on exit, or by the next start while the
//! loaded DLLs are still mapped). foxy.exe, foxy-probe.exe and this exe stay open without write or delete sharing
//! until the process ends. Its logs go to `<exe dir>\data\logs`, written with the parent's own (unelevated) token.

use std::{
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
        Security::{DuplicateTokenEx, SecurityImpersonation, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY, TokenImpersonation},
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ},
        System::{
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories},
            SystemInformation::GetSystemWindowsDirectoryW,
            Threading::{CreateMutexW, INFINITE, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        },
    },
    core::w,
};

/// (file name, lowercase SHA-256) of each engine DLL at build time.
const MANIFEST: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/engine_manifest.rs"));
/// Every engine DLL. All must be there and match.
pub const DLLS: [&str; 3] = ["foxy-engine.dll", "libcronet.dll", "wintun.dll"];
/// Kept open (deny write/delete) too: the kill switch permits these by path.
const EXES: [&str; 3] = ["foxy.exe", "foxy-probe.exe", "foxy-service.exe"];

/// Bare-name DLL loads search System32 only from now on (never this folder; our own loads use absolute paths).
pub fn harden_dll_search() -> Result<()> {
    // SAFETY: plain process setting.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)? };
    Ok(())
}

/// One portable service per machine: two would fight over the adapters and the kill switch.
pub fn single_instance() -> Result<()> {
    // SAFETY: named mutex; the handle is never closed (held for the process lifetime).
    unsafe {
        CreateMutexW(None, false, w!("Global\\foxy-portable"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            bail!("another portable Foxy service is running");
        }
    }
    Ok(())
}

/// `name`'s expected hash from `manifest`, or why it has none.
fn expected<'a>(manifest: &'a [(&str, &str)], name: &str) -> Result<&'a str> {
    manifest.iter().find(|(n, _)| *n == name).map(|(_, h)| *h).with_context(|| format!("refused {name}: this build has no hash for it"))
}

/// Opens `path` without write/delete sharing (refusing a junction or symlink, whose handle would pin the link target)
/// and returns it with its bytes.
fn open_pinned(path: &Path) -> Result<(std::fs::File, Vec<u8>)> {
    use std::io::Read;
    let mut f = std::fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    use std::os::windows::fs::MetadataExt;
    if f.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        bail!("refused {}: it is a link", path.display());
    }
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    Ok((f, bytes))
}

/// Checks every engine DLL in `src` against the manifest and copies them into `<state>in` (admin-only, owner-checked),
/// where they load from: the hashed bytes are the loaded bytes, and their own imports (MSVCP140, WININET...) never
/// resolve from a folder others may write. Any mismatch or missing DLL stops the service.
pub fn stage_engines(src: &Path, state: &Path) -> Result<()> {
    let mut copies = Vec::new();
    for name in DLLS {
        let want = expected(MANIFEST, name)?;
        let (_, bytes) = open_pinned(&src.join(name))?;
        if foxy_core::assets::sha256_hex(&bytes) != want {
            bail!("refused {name}: it does not match this build");
        }
        copies.push((name, bytes));
    }
    crate::plan::secure_dir(state).context("state folder")?;
    let bin = engine_dir(state);
    crate::plan::secure_dir(&bin).context("engine folder")?;
    for (name, bytes) in copies {
        std::fs::write(bin.join(name), bytes).with_context(|| format!("copy {name}"))?;
    }
    Ok(())
}

/// Where [`stage_engines`] puts the DLLs.
pub fn engine_dir(state: &Path) -> PathBuf {
    state.join("bin")
}

/// Keeps foxy.exe, foxy-probe.exe and this exe open without write/delete sharing until the process ends: the kill
/// switch permits them by path, so they must not be swapped while we run.
pub fn pin_exes(dir: &Path) -> Result<()> {
    let held = EXES.iter().map(|n| open_pinned(&dir.join(n)).map(|(f, _)| f)).collect::<Result<Vec<_>>>()?;
    std::mem::forget(held); // closed by the process exit
    Ok(())
}

/// `<Windows>\Temp` from the system, not from the environment (inherited from the unelevated caller).
fn windows_temp() -> PathBuf {
    let mut buf = [0u16; 260];
    // SAFETY: buf is writable for its length.
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    let win = if n > 0 && n < buf.len() { String::from_utf16_lossy(&buf[..n]) } else { r"C:\Windows".into() };
    PathBuf::from(win).join("Temp")
}

/// This run's private state folder.
pub fn state_dir(suffix: &str) -> PathBuf {
    windows_temp().join(format!("foxy-portable-{suffix}"))
}

static STATE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// This run's state folder, removed by [`cleanup`].
pub fn set_state(dir: PathBuf) {
    let _ = STATE.set(dir);
}

/// Removes this run's state folder (after the session is torn down). No-op outside portable mode.
pub fn cleanup() {
    if let Some(d) = STATE.get() {
        let _ = std::fs::remove_dir_all(d);
        crate::net::remove_firewall_rule();
    }
}

/// Removes state folders an earlier run left (a crash, a pulled stick). Only call while holding [`single_instance`].
pub fn sweep_stale() {
    let Ok(entries) = std::fs::read_dir(windows_temp()) else { return };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with("foxy-portable-") {
            // std doesn't follow junctions or symlinks here
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

pub fn valid_suffix(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The foxy.exe that started us: held open (its pid can't be reused while we run), checked to be the foxy.exe in our
/// folder, with its account and an impersonation copy of its token (for writing `data\logs`).
pub struct Parent {
    pub pid: u32,
    handle: usize,
    pub sid: String,
    pub token: usize,
}

impl Parent {
    pub fn open(pid: u32) -> Result<Self> {
        // SAFETY: handles are leaked on purpose (held for the process lifetime) or closed below.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid).context("open the app's process")?;
            let parent = Parent { pid, handle: h.0 as usize, sid: crate::acl::process_user(pid)?, token: 0 };
            let image = crate::pipe::process_path(pid)?;
            let allowed = crate::pipe::allowed_client()?;
            if crate::pipe::normalize(&image) != allowed {
                bail!("the starting process {} is not {}", image.display(), allowed.display());
            }
            let mut token = HANDLE::default();
            OpenProcessToken(h, TOKEN_DUPLICATE | TOKEN_QUERY, &mut token).context("open the app's token")?;
            let mut dup = HANDLE::default();
            let r = DuplicateTokenEx(token, TOKEN_IMPERSONATE | TOKEN_QUERY, None, SecurityImpersonation, TokenImpersonation, &mut dup);
            let _ = windows::Win32::Foundation::CloseHandle(token);
            r.context("copy the app's token")?;
            Ok(Parent { token: dup.0 as usize, ..parent })
        }
    }

    /// Runs `on_exit` (on a thread of its own) when the app's process ends.
    pub fn on_exit(&self, on_exit: impl FnOnce() + Send + 'static) {
        let h = self.handle;
        std::thread::spawn(move || {
            // SAFETY: the handle is held for the process lifetime.
            unsafe { WaitForSingleObject(HANDLE(h as *mut _), INFINITE) };
            on_exit();
        });
    }
}

/// `data` next to this exe (the portable app's data folder).
pub fn data_dir() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.parent().context("exe folder")?.join("data"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_lookup_and_suffix() {
        let m = [("libcronet.dll", "ab")];
        assert_eq!(expected(&m, "libcronet.dll").unwrap(), "ab");
        assert!(expected(&m, "foxy-engine.dll").unwrap_err().to_string().contains("refused foxy-engine.dll"));
        assert!(valid_suffix(&"0123456789abcdef".repeat(2)));
        assert!(!valid_suffix("0123456789ABCDEF0123456789abcdef"));
        assert!(!valid_suffix(r"..\x"));
        assert!(state_dir("ab").ends_with(r"Temp\foxy-portable-ab"));
    }

    #[test]
    fn pinned_file_refuses_writers() {
        let p = std::env::temp_dir().join(format!("foxy-pin-test-{}.bin", std::process::id()));
        std::fs::write(&p, b"x").unwrap();
        let (f, bytes) = open_pinned(&p).unwrap();
        assert_eq!(bytes, b"x");
        assert!(std::fs::OpenOptions::new().write(true).open(&p).is_err());
        assert!(std::fs::rename(&p, p.with_extension("moved")).is_err());
        drop(f);
        let _ = std::fs::remove_file(&p);
    }
}

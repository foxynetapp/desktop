//! The logs folder (`<install folder>\logs`, written only by the service; readable by admins and the accounts that
//! ran Foxy): our stderr and the
//! in-process engines' (see main.rs), split by component, and the UI's and foxy-probe's lines sent over the pipe,
//! each redacted and stamped by `foxy_ipc::logfile`.
//!
//! The live log: `foxy.log` is the buffer and a byte offset is the cursor, so nothing is kept in memory. Each
//! answer is at most [`WINDOW`] bytes of whole lines, redacted again before it crosses the pipe.

use std::{
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::Mutex,
};

use foxy_core::logs::{Component, LogLine, file_line_level, redact};
use foxy_ipc::logfile::LogDir;

/// Most bytes one answer reads (keeps a frame far under the IPC limit).
pub const WINDOW: u64 = 64 << 10;

/// Set once the folder is secured (the service under the SCM); `foxy-service console` keeps its console.
static SINK: Mutex<Option<LogDir>> = Mutex::new(None);

/// `<the service's folder>\logs` (Linux: `/var/log/foxy`), `%ProgramData%\Foxy\logs` from a package (its folder is
/// read-only), or the portable app's `data\logs` ([`set_portable`]).
pub fn folder() -> PathBuf {
    if let Some(d) = PORTABLE.get() {
        return d.0.clone();
    }
    if cfg!(not(windows)) {
        return PathBuf::from("/var/log/foxy");
    }
    if foxy_ipc::packaged() {
        return std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join(r"Foxy\logs");
    }
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().map(|d| d.join("logs")).unwrap_or_default()
}

/// Portable: the folder and the app's (unelevated) impersonation token that every touch of it runs under.
static PORTABLE: std::sync::OnceLock<(PathBuf, usize)> = std::sync::OnceLock::new();

/// Portable mode: logs go to `dir` (the user's own `data\logs`), always written with `token` (the app's, so a link
/// planted in a folder others can write can't redirect an elevated write). Call before [`open`].
pub fn set_portable(dir: PathBuf, token: usize) {
    let _ = PORTABLE.set((dir, token));
}

/// Runs `f` as the portable app's account; `None` (the line is dropped) when impersonation fails. Installed: as is.
fn as_user<T>(f: impl FnOnce() -> T) -> Option<T> {
    #[cfg(windows)]
    if let Some(&(_, token)) = PORTABLE.get() {
        use windows::Win32::{Foundation::HANDLE, System::Threading::SetThreadToken};
        struct Revert;
        impl Drop for Revert {
            fn drop(&mut self) {
                // SAFETY: reverts this thread to the process token (also when `f` panics).
                let _ = unsafe { SetThreadToken(None, None) };
            }
        }
        // SAFETY: the token is an impersonation token held for the process lifetime; reverted by `Revert`.
        unsafe { SetThreadToken(None, Some(HANDLE(token as *mut _))) }.ok()?;
        let _revert = Revert;
        return Some(f());
    }
    Some(f())
}

pub fn path() -> PathBuf {
    folder().join("foxy.log")
}

/// When the service started (Keep logs: Session).
static START: std::sync::OnceLock<std::time::SystemTime> = std::sync::OnceLock::new();

/// From now on [`write`] goes to `dir` (already secured); false when the folder can't be made (read-only media).
pub fn open(dir: &std::path::Path) -> bool {
    START.get_or_init(std::time::SystemTime::now);
    let Some(d) = as_user(|| std::fs::create_dir_all(dir).map(|()| LogDir::new(dir))).and_then(Result::ok) else { return false };
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
    true
}

/// Writes `text` (redacted) as `c`; without a folder (console mode) it goes to stderr.
pub fn write(c: Component, text: &str) {
    match SINK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        Some(d) => {
            as_user(|| d.write(c, text));
        }
        None => eprintln!("[{}] {}", c.name(), foxy_ipc::logfile::clean(text)),
    }
}

/// A panic of ours, written straight to the folder: its trace would otherwise die in the stderr pipe. `try_lock`, so
/// a panic inside a write can't deadlock.
// Limitation: a Go `fatal error` in the engine DLL still races the pipe reader.
pub fn panic(text: &str) {
    if let Ok(mut g) = SINK.try_lock()
        && let Some(d) = g.as_mut()
    {
        as_user(|| {
            for l in text.lines() {
                d.write(Component::Service, l);
            }
        });
    }
}

/// Lets the account of a socket client (`pid`, already checked to be our foxy) read the folder: a POSIX ACL entry,
/// inherited by new files. Limitation: needs `setfacl` (the acl package); without it only root reads the logs and
/// the app shows them over the socket.
#[cfg(not(windows))]
pub fn grant_client(pid: u32) {
    use std::os::unix::fs::MetadataExt;
    let Ok(uid) = std::fs::metadata(format!("/proc/{pid}")).map(|m| m.uid()) else { return };
    let dir = folder();
    for args in [vec!["-R".to_string(), "-m".into(), format!("u:{uid}:rX")], vec!["-d".into(), "-m".into(), format!("u:{uid}:rX")]] {
        if let Err(e) = std::process::Command::new("setfacl").args(&args).arg(&dir).output() {
            eprintln!("logs folder: granting the app's account read access failed: {e}");
            return;
        }
    }
}

/// Lets the account of a pipe client (`pid`, already checked to be our foxy.exe) read the folder.
#[cfg(windows)]
pub fn grant_client(pid: u32) {
    let Some(dir) = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|d| d.path().to_path_buf()) else { return };
    if let Err(e) = crate::acl::process_user(pid).and_then(|sid| crate::acl::grant_read(&dir, &sid)) {
        eprintln!("logs folder: granting the app's account read access failed: {e:#}");
    }
}

/// Settings › Keep logs, applied on each Connect.
pub fn prune(keep: foxy_core::settings::KeepLogs) {
    let start = *START.get_or_init(std::time::SystemTime::now);
    if let Some(d) = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        as_user(|| d.prune(keep, start));
    }
}

/// Clear in the log viewer: every file in the folder emptied, then a line saying so (an export shows the gap was
/// on purpose). Console mode has no files: only the line, on stderr.
pub fn clear() -> std::io::Result<()> {
    if let Some(d) = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        as_user(|| d.clear()).unwrap_or_else(|| Err(std::io::Error::other("impersonating the app's account failed")))?;
    }
    write(Component::Service, "log cleared by the user");
    Ok(())
}

/// A `Log` frame from the UI: at most `MAX_LOG_LINES` lines of at most `MAX_LOG_LINE` bytes are kept.
pub fn from_client(source: foxy_ipc::LogSource, lines: &[String]) {
    for l in lines.iter().take(foxy_ipc::MAX_LOG_LINES) {
        let mut end = l.len().min(foxy_ipc::MAX_LOG_LINE);
        while !l.is_char_boundary(end) {
            end -= 1;
        }
        write(source.into(), &l[..end]);
    }
}

/// Lines after byte `after` and the next cursor. A cursor past the end (`u64::MAX` for "the latest", or a
/// rotated file) restarts at the last window, from its first whole line.
pub fn read(after: u64) -> (Vec<LogLine>, u64) {
    as_user(|| read_file(&path(), after)).and_then(Result::ok).unwrap_or((Vec::new(), after))
}

fn read_file(p: &std::path::Path, after: u64) -> std::io::Result<(Vec<LogLine>, u64)> {
    let mut f = std::fs::File::open(p)?;
    let len = f.metadata()?.len();
    let (mut start, resync) = if after > len { (len.saturating_sub(WINDOW), len > WINDOW) } else { (after, false) };
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(WINDOW).read_to_end(&mut buf)?;
    let mut body = &buf[..];
    if resync && let Some(i) = body.iter().position(|&b| b == b'\n') {
        body = &body[i + 1..];
        start += i as u64 + 1;
    }
    // whole lines only, unless one line fills the window
    let end = match body.iter().rposition(|&b| b == b'\n') {
        Some(i) => i + 1,
        None if body.len() as u64 >= WINDOW - 1 => body.len(),
        None => 0,
    };
    // a key cut at the window edge would escape redaction
    if end > 0 && end == body.len() && !body.ends_with(b"\n") {
        let line = LogLine { level: foxy_core::logs::LogLevel::Info, text: "<long line omitted>".into() };
        return Ok((vec![line], start + end as u64));
    }
    let lines = String::from_utf8_lossy(&body[..end])
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| LogLine { level: file_line_level(l), text: redact(l, &[]) })
        .collect();
    Ok((lines, start + end as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_reads_whole_redacted_lines() {
        let p = std::env::temp_dir().join(format!("foxy-log-test-{}.log", std::process::id()));
        std::fs::write(&p, "2026-11-29T08:15:02.123Z [xray] [Warning] a\nuser aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee in\npartial").unwrap();
        let (lines, next) = read_file(&p, 0).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].level, foxy_core::logs::LogLevel::Warn);
        assert_eq!(lines[1].text, "user <redacted> in");
        assert_eq!(read_file(&p, next).unwrap().0.len(), 0); // the unfinished line waits
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b" done\n").unwrap();
        assert_eq!(read_file(&p, next).unwrap().0[0].text, "partial done");
        assert_eq!(read_file(&p, u64::MAX).unwrap().0.len(), 3); // small file: from the start
        // after Clear the viewer's old cursor is past the end: only the new lines, from the start
        let old = read_file(&p, 0).unwrap().1;
        std::fs::write(&p, "2026-11-29T08:15:03.000Z [service] log cleared by the user\n").unwrap();
        for after in [old, u64::MAX, 0] {
            let (lines, _) = read_file(&p, after).unwrap();
            assert_eq!(lines.len(), 1, "{after}");
            assert!(lines[0].text.ends_with("log cleared by the user"));
        }
        let _ = std::fs::remove_file(&p);
    }
}

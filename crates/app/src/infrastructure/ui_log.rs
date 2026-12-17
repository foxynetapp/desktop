//! The app's own log lines (its stderr: every `eprintln!` and the default panic message) and foxy-probe's go to
//! the service's logs folder (`<install folder>\logs`, Linux `/var/log/foxy`) as `ServiceRequest::Log`, once a second. While the service
//! can't be reached they go to the fallback folder `%LOCALAPPDATA%\Foxy\logs` (`ui.log`, `probe.log`), redacted
//! and stamped the same way; the panic hook writes `panic.log` there directly.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use foxy_ipc::{LogSource, MAX_LOG_LINE, MAX_LOG_LINES, logfile::LogFile};

use super::service_client::ServiceClient;

/// Lines waiting for the next flush; the oldest go first when it's full.
const CAP: usize = 2000;
/// Bytes of lines per `Log` frame (a line is at most `MAX_LOG_LINE`, so a batch is never empty).
const BATCH_BYTES: usize = 128 << 10;

struct Queue {
    lines: VecDeque<(LogSource, String)>,
    dropped: usize,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { lines: VecDeque::new(), dropped: 0 });

/// `<the app's folder>\logs`: the service's folder (read-only for us). Portable: `data\logs`, shared with us.
pub fn service_dir() -> PathBuf {
    if cfg!(not(windows)) {
        return PathBuf::from("/var/log/foxy");
    }
    if super::paths::is_portable() {
        return fallback_dir();
    }
    super::paths::exe_dir().join("logs")
}

/// `%LOCALAPPDATA%\Foxy\logs` (portable: `data\logs`).
pub fn fallback_dir() -> PathBuf {
    super::paths::data_dir().join("logs")
}

/// The folder "Open logs folder" shows: the service's when it exists (an installed app), else the fallback (made).
pub fn open_dir() -> std::io::Result<PathBuf> {
    let s = service_dir();
    if s.is_dir() {
        return Ok(s);
    }
    let f = fallback_dir();
    std::fs::create_dir_all(&f)?;
    Ok(f)
}

/// Queues one line (cut to `MAX_LOG_LINE` bytes on a char boundary).
pub fn push(source: LogSource, line: &str) {
    let line = line.trim_end();
    if line.trim().is_empty() {
        return;
    }
    let mut end = line.len().min(MAX_LOG_LINE);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.lines.len() >= CAP {
        q.lines.pop_front();
        q.dropped += 1;
    }
    q.lines.push_back((source, line[..end].to_string()));
}

/// Queues every line `r` (a child's stderr) gives, on a thread of its own, until it closes.
pub fn follow(source: LogSource, r: impl std::io::Read + Send + 'static) {
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(r).split(b'\n').map_while(Result::ok) {
            push(source, &String::from_utf8_lossy(&line));
        }
    });
}

/// Sends our stderr through a pipe into the queue (still copied to a console, when a debug build has one) and
/// flushes the queue to the service once a second.
// Limitation: no flush on Quit, so up to a second of lines can be lost.
#[cfg(not(windows))]
pub fn start(client: Arc<ServiceClient>) {
    use std::os::fd::{AsRawFd, FromRawFd};
    if let Ok((reader, writer)) = std::io::pipe() {
        // SAFETY: dup and dup2 on our own fds; the write end stays open (as fd 2) for the process.
        let console = unsafe {
            let old = libc::dup(2);
            (libc::dup2(writer.as_raw_fd(), 2) >= 0).then(|| (old >= 0).then(|| std::fs::File::from_raw_fd(old)))
        };
        if let Some(mut console) = console {
            drop(writer);
            std::thread::spawn(move || {
                use std::io::{BufRead, Write};
                for line in std::io::BufReader::new(reader).split(b'\n').map_while(Result::ok) {
                    if let Some(c) = console.as_mut() {
                        let _ = c.write_all(&[&line[..], b"\n"].concat());
                    }
                    push(LogSource::Ui, &String::from_utf8_lossy(&line));
                }
            });
        }
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            flush(&client);
        }
    });
}

#[cfg(windows)]
pub fn start(client: Arc<ServiceClient>) {
    use std::os::windows::io::{AsRawHandle, IntoRawHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::WriteFile,
        System::Console::{GetStdHandle, STD_ERROR_HANDLE, SetStdHandle},
    };
    if let Ok((reader, writer)) = std::io::pipe() {
        // SAFETY: reads and replaces our own std handle; the write end is leaked to stay open for the process.
        let console = unsafe {
            let old = GetStdHandle(STD_ERROR_HANDLE).ok().filter(|h| !h.is_invalid() && !h.0.is_null());
            SetStdHandle(STD_ERROR_HANDLE, HANDLE(writer.as_raw_handle())).ok().map(|()| old)
        };
        if let Some(console) = console {
            let _ = writer.into_raw_handle();
            let console = console.map(|h| h.0 as usize); // HANDLE isn't Send
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(reader).split(b'\n').map_while(Result::ok) {
                    if let Some(h) = console {
                        // SAFETY: the console handle we had before; a failed write is ignored.
                        let _ = unsafe { WriteFile(HANDLE(h as *mut _), Some(&[&line[..], b"\n"].concat()), None, None) };
                    }
                    push(LogSource::Ui, &String::from_utf8_lossy(&line));
                }
            });
        }
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            flush(&client);
        }
    });
}

fn flush(client: &ServiceClient) {
    let batch: Vec<(LogSource, String)> = {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        // under foxy_ipc::MAX_FRAME (256 KiB): a frame too big would drop the shared pipe connection
        let (mut n, mut bytes) = (0, 0);
        while n < q.lines.len().min(MAX_LOG_LINES - 1) && bytes + q.lines[n].1.len() <= BATCH_BYTES {
            bytes += q.lines[n].1.len();
            n += 1;
        }
        let mut b: Vec<_> = q.lines.drain(..n).collect();
        if q.dropped > 0 {
            b.insert(0, (LogSource::Ui, format!("ui: {} lines dropped", q.dropped)));
            q.dropped = 0;
        }
        b
    };
    for source in [LogSource::Ui, LogSource::Probe] {
        let lines: Vec<String> = batch.iter().filter(|(s, _)| *s == source).map(|(_, l)| l.clone()).collect();
        if !lines.is_empty() && client.log(source, lines.clone()).is_err() {
            fallback(source, &lines);
        }
    }
}

/// The fallback folder's `ui.log` / `probe.log`, opened on first use.
static FILES: Mutex<Option<(LogFile, LogFile)>> = Mutex::new(None);

/// The fallback folder's `ui.log` / `probe.log`.
fn fallback(source: LogSource, lines: &[String]) {
    let dir = fallback_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let (ui, probe) = files.get_or_insert_with(|| (LogFile::new(&dir, "ui"), LogFile::new(&dir, "probe")));
    let f = if source == LogSource::Ui { ui } else { probe };
    for l in lines {
        f.append(&format!("{} {}", foxy_core::logs::stamp(foxy_ipc::logfile::now_ms()), foxy_ipc::logfile::clean(l)));
    }
}

/// Clear in the log viewer: the fallback folder's files go too (an export without the service shows them).
pub fn clear_fallback() -> std::io::Result<()> {
    let dir = fallback_dir();
    if !dir.is_dir() {
        return Ok(());
    }
    let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let (ui, probe) = files.get_or_insert_with(|| (LogFile::new(&dir, "ui"), LogFile::new(&dir, "probe")));
    let r = ui.clear();
    probe.clear().and(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_caps_and_cuts() {
        let long = "é".repeat(MAX_LOG_LINE);
        push(LogSource::Probe, &long);
        for i in 0..CAP + 5 {
            push(LogSource::Ui, &format!("line {i}"));
        }
        push(LogSource::Ui, "   ");
        let q = QUEUE.lock().unwrap();
        assert_eq!(q.lines.len(), CAP);
        assert_eq!(q.dropped, 6);
        assert_eq!(q.lines.back().unwrap().1, format!("line {}", CAP + 4));
        assert!(q.lines.iter().all(|(_, l)| l.len() <= MAX_LOG_LINE));
    }
}

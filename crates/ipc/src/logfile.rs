//! The log files: one per component (`xray.log`, `ui.log`, ...) plus the combined `foxy.log`, every line stamped in
//! UTC and redacted before it's written, rotated by size (`xray.log` -> `xray.1.log` .. `xray.4.log`). The service
//! writes the install folder's `logs`; the app writes its own fallback folder with the same code.

use std::{
    collections::HashMap,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use foxy_core::{
    logs::{Component, file_line, redact, stamp},
    settings::KeepLogs,
};

/// Bytes per file before it rotates.
pub const FILE_BYTES: u64 = 5 << 20;
/// Files per component: the current one and 4 rotated.
pub const FILES: u32 = 5;

/// The redacted, single-line form of `text` (control characters become spaces).
pub fn clean(text: &str) -> String {
    let one: String = text.trim_end().chars().map(|c| if c.is_control() && c != '\t' { ' ' } else { c }).collect();
    redact(&one, &[])
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// One component's file and its rotated copies.
pub struct LogFile {
    dir: PathBuf,
    stem: &'static str,
    file: Option<File>,
    len: u64,
}

impl LogFile {
    pub fn new(dir: &Path, stem: &'static str) -> Self {
        LogFile { dir: dir.to_path_buf(), stem, file: None, len: 0 }
    }

    pub fn path(&self, n: u32) -> PathBuf {
        if n == 0 { self.dir.join(format!("{}.log", self.stem)) } else { self.dir.join(format!("{}.{n}.log", self.stem)) }
    }

    /// Appends `line` and a newline. Errors are dropped: a log write must never take anything down.
    pub fn append(&mut self, line: &str) {
        if self.len + line.len() as u64 + 1 > FILE_BYTES && self.len > 0 {
            self.rotate();
        }
        if self.file.is_none() {
            let p = self.path(0);
            self.file = std::fs::OpenOptions::new().create(true).append(true).open(&p).ok();
            self.len = std::fs::metadata(&p).map_or(0, |m| m.len());
        }
        if let Some(f) = &mut self.file
            && f.write_all(format!("{line}\n").as_bytes()).is_ok()
        {
            self.len += line.len() as u64 + 1;
        }
    }

    fn rotate(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(self.path(FILES - 1));
        for n in (1..FILES - 1).rev() {
            let _ = std::fs::rename(self.path(n), self.path(n + 1));
        }
        // a reader that opened it without FILE_SHARE_DELETE blocks the rename: start over rather than grow forever
        if std::fs::rename(self.path(0), self.path(1)).is_err() {
            let _ = File::create(self.path(0));
        }
        self.len = 0;
    }

    /// Empties the current file and deletes the rotated ones (Clear in the log viewer).
    pub fn clear(&mut self) -> std::io::Result<()> {
        self.file = None;
        self.len = 0;
        let mut r = File::create(self.path(0)).map(drop);
        for n in 1..FILES {
            match std::fs::remove_file(self.path(n)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound && r.is_ok() => r = Err(e),
                _ => {}
            }
        }
        r
    }
}

/// The logs folder: `foxy.log` with every line tagged, and one file per component.
pub struct LogDir {
    dir: PathBuf,
    all: LogFile,
    parts: HashMap<Component, LogFile>,
}

impl LogDir {
    pub fn new(dir: &Path) -> Self {
        let parts = Component::ALL.iter().map(|c| (*c, LogFile::new(dir, c.name()))).collect();
        LogDir { dir: dir.to_path_buf(), all: LogFile::new(dir, "foxy"), parts }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Redacts `text` and appends it to `foxy.log` and the component's file.
    pub fn write(&mut self, c: Component, text: &str) {
        let (ms, text) = (now_ms(), clean(text));
        self.all.append(&file_line(ms, c, &text));
        if let Some(f) = self.parts.get_mut(&c) {
            f.append(&format!("{} {text}", stamp(ms)));
        }
    }

    /// Clears every file (`foxy.log` and each component's); the first failure is returned, the rest still run.
    pub fn clear(&mut self) -> std::io::Result<()> {
        let mut r = Ok(());
        for f in std::iter::once(&mut self.all).chain(self.parts.values_mut()) {
            if let Err(e) = f.clear()
                && r.is_ok()
            {
                r = Err(e);
            }
        }
        r
    }

    /// Settings › Keep logs: deletes rotated files older than a day or a week, or (Session) from before
    /// `session_start`.
    // Limitation: the current files are capped by size only, not age.
    pub fn prune(&self, keep: KeepLogs, session_start: SystemTime) {
        let cutoff = match keep {
            KeepLogs::Session => session_start,
            KeepLogs::Day => SystemTime::now() - Duration::from_secs(86_400),
            KeepLogs::Week => SystemTime::now() - Duration::from_secs(7 * 86_400),
        };
        let files = std::iter::once(&self.all).chain(self.parts.values());
        for f in files {
            for n in 1..FILES {
                let p = f.path(n);
                if std::fs::metadata(&p).and_then(|m| m.modified()).is_ok_and(|t| t < cutoff) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_redacted_stamped_lines_and_rotates() {
        let dir = std::env::temp_dir().join(format!("foxy-logfile-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut logs = LogDir::new(&dir);
        logs.write(Component::AmneziaWg, "amneziawg: user alice\r");
        let all = std::fs::read_to_string(dir.join("foxy.log")).unwrap();
        assert!(all.ends_with("Z [amneziawg] amneziawg: user <redacted>\n"), "{all}");
        let one = std::fs::read_to_string(dir.join("amneziawg.log")).unwrap();
        assert!(one.ends_with("Z amneziawg: user <redacted>\n") && !one.contains('['), "{one}");

        let mut f = LogFile::new(&dir, "big");
        let line = "x".repeat(1 << 20);
        for _ in 0..(FILES * 5 + 3) {
            f.append(&line);
        }
        for n in 0..FILES {
            let len = std::fs::metadata(f.path(n)).unwrap().len();
            assert!(len <= FILE_BYTES, "{n}: {len}");
        }
        assert!(!f.path(FILES).exists());
        // Session drops rotated files from before the session, never the current one
        logs.prune(KeepLogs::Session, SystemTime::now() + Duration::from_secs(60));
        let mut b = LogDir::new(&dir);
        b.all = LogFile::new(&dir, "big");
        b.prune(KeepLogs::Session, SystemTime::now() + Duration::from_secs(60));
        assert!(f.path(0).exists() && !f.path(1).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_empties_every_file_and_writing_goes_on() {
        let dir = std::env::temp_dir().join(format!("foxy-logclear-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut logs = LogDir::new(&dir);
        logs.write(Component::Xray, "before");
        let rotated = logs.all.path(2);
        std::fs::write(&rotated, "old\n").unwrap();
        logs.clear().unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("foxy.log")).unwrap(), "");
        assert_eq!(std::fs::read_to_string(dir.join("xray.log")).unwrap(), "");
        assert!(!rotated.exists());
        logs.write(Component::Xray, "after");
        let all = std::fs::read_to_string(dir.join("foxy.log")).unwrap();
        assert!(all.ends_with("[xray] after\n") && !all.contains("before") && all.lines().count() == 1, "{all}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

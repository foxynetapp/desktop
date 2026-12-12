//! `foxy-service portable <suffix> <parent pid>`: the AppImage's service, started as root through pkexec by the
//! AppImage's `foxy` (one polkit prompt) and serving only that process for this run. Its state (asset copies) lives
//! in `/run/foxy-portable-<suffix>` (root-only, tmpfs: gone at reboot) and is removed on exit. The engine library is
//! loaded from root's own mount of the same AppImage (a FUSE mount is private to the account that made it).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// This run's private state folder.
pub fn state_dir(suffix: &str) -> PathBuf {
    PathBuf::from(format!("/run/foxy-portable-{suffix}"))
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
    }
}

/// Removes state folders an earlier run left (a crash): ones whose app is gone.
pub fn sweep_stale() {
    let Ok(entries) = std::fs::read_dir("/run") else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(suffix) = name.strip_prefix("foxy-portable-")
            && valid_suffix(suffix)
            && !Path::new(&foxy_ipc::portable_pipe_name(suffix)).exists()
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

pub fn valid_suffix(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The engine library: next to this exe (inside root's mount of the AppImage).
pub fn engine_dir(_state: &Path) -> PathBuf {
    std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// The app that started us (by pid).
pub struct Parent {
    pub pid: u32,
}

impl Parent {
    pub fn open(pid: u32) -> Result<Self> {
        std::fs::metadata(format!("/proc/{pid}")).with_context(|| format!("the app (pid {pid}) isn't running"))?;
        Ok(Parent { pid })
    }

    /// Runs `on_exit` (on a thread of its own) when the app's process ends.
    pub fn on_exit(&self, on_exit: impl FnOnce() + Send + 'static) {
        let proc = PathBuf::from(format!("/proc/{}", self.pid));
        std::thread::spawn(move || {
            while proc.exists() {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            on_exit();
        });
    }
}

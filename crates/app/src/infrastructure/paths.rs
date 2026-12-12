//! Where the app keeps its data: `%LOCALAPPDATA%\Foxy` (Linux: `$XDG_DATA_HOME/foxy`), or for the Windows portable
//! build (a `portable` file next to foxy.exe) the `data` folder beside it, so nothing is left in the user profile.
//! On Linux "portable" is the AppImage: its service starts through pkexec, its data stays in the profile.

use std::path::PathBuf;

/// The folder foxy.exe runs from.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default()
}

/// The portable build: `portable` next to foxy.exe; on Linux, running from an AppImage.
pub fn is_portable() -> bool {
    static P: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *P.get_or_init(|| if cfg!(windows) { exe_dir().join("portable").is_file() } else { std::env::var_os("APPIMAGE").is_some() })
}

/// The data folder (core's store and settings, downloaded geo files in `assets`, logs in `logs`).
pub fn data_dir() -> PathBuf {
    if cfg!(windows) && is_portable() {
        return exe_dir().join("data");
    }
    #[cfg(windows)]
    return std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Foxy");
    #[cfg(not(windows))]
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("foxy")
}

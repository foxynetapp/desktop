//! Release foxy.exe has no console, so a panic would vanish with the process: the hook appends its message,
//! location and backtrace to `%LOCALAPPDATA%\Foxy\logs\panic.log`, the fallback folder (a panicking app can't count
//! on the pipe), then the default hook runs (its message also reaches the service through `ui_log`).

use std::io::Write;

pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = super::ui_log::fallback_dir();
        if std::fs::create_dir_all(&dir).is_ok()
            && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("panic.log"))
        {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let thread = std::thread::current().name().unwrap_or("?").to_string();
            // a slicing panic quotes the string: redact like the logs (credentials, keys, URL userinfo)
            let msg = foxy_core::logs::redact(&info.to_string(), &[]);
            let trace = std::backtrace::Backtrace::force_capture().to_string();
            let trace: Vec<String> = trace.lines().map(|l| foxy_core::logs::redact(l, &[])).collect();
            let _ = writeln!(f, "--- unix {secs}, foxy {}, thread {thread}\n{msg}\n{}", foxy_updater::VERSION, trace.join("\n"));
        }
        default(info);
    }));
}

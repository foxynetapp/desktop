//! foxy-service: the privileged runner (a Windows service as SYSTEM; a systemd service as root on Linux). Receives a
//! typed plan over the pipe or socket, builds native configs with core's generators, runs the engines in-process
//! and applies the network plan.
//!
//! Usage: `foxy-service` (started by the SCM or systemd), `foxy-service console` (foreground, for dev/admin jobs),
//! `foxy-service install` / `uninstall` / `remove-user-data` (Windows, admin, from the setup program), `foxy-service portable <suffix> <app pid>` (started
//! elevated by the portable app, UAC or pkexec; serves only that process for this run, see portable.rs).

use std::sync::OnceLock;

use foxy_service::session::{self, Session};

static SESSION: OnceLock<Session> = OnceLock::new();

#[cfg(windows)]
mod svc {
    use std::{ffi::OsString, sync::OnceLock, time::Duration};

    use anyhow::Result;
    use windows_service::{
        define_windows_service,
        service::{
            ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceInfo,
            ServiceStartType, ServiceState, ServiceStatus, ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
        service_dispatcher,
        service_manager::{ServiceManager, ServiceManagerAccess},
    };

    pub const NAME: &str = "FoxyService";

    define_windows_service!(ffi_main, service_main);

    /// `sc control FoxyService 129`, sent by the setup program before it stops the service for an upgrade: that stop
    /// keeps the kill-switch block, so nothing leaks while the files are swapped.
    const HOLD_FOR_UPDATE: u32 = 129;

    /// For the stop: Stopped is reported before the process exits.
    static STATUS: OnceLock<ServiceStatusHandle> = OnceLock::new();

    fn status(state: ServiceState) -> ServiceStatus {
        let controls_accepted = if state == ServiceState::Running { ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN } else { ServiceControlAccept::empty() };
        ServiceStatus { service_type: ServiceType::OWN_PROCESS, current_state: state, controls_accepted, exit_code: ServiceExitCode::Win32(0), checkpoint: 0, wait_hint: Duration::default(), process_id: None }
    }

    pub fn dispatch() -> Result<()> {
        service_dispatcher::start(NAME, ffi_main)?;
        Ok(())
    }

    fn service_main(_args: Vec<OsString>) {
        let handler = service_control_handler::register(NAME, |c| match c {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(h) = STATUS.get() {
                    let _ = h.set_service_status(status(ServiceState::StopPending));
                }
                // Off the handler: it must return before the process exits, or the stop call fails with a broken
                // pipe. Engines and routes are torn down by Session's Drop; exiting the process is the stop.
                std::thread::spawn(|| {
                    if let Some(s) = crate::SESSION.get() {
                        foxy_service::session::shutdown(s);
                    }
                    // a package's uninstall runs nothing of ours: leave no firewall rule at any stop
                    if foxy_ipc::packaged() {
                        foxy_service::net::remove_firewall_rule();
                    }
                    if let Some(h) = STATUS.get() {
                        let _ = h.set_service_status(status(ServiceState::Stopped));
                    }
                    std::process::exit(0);
                });
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::UserEvent(code) if code.to_raw() == HOLD_FOR_UPDATE => {
                if let Some(s) = crate::SESSION.get() {
                    s.hold();
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        });
        let Ok(handle) = handler else { return };
        let _ = STATUS.set(handle);
        let _ = handle.set_service_status(status(ServiceState::Running));
        // a package's uninstall can't remove persistent WFP filters: the block goes with the process, as portable's
        if foxy_ipc::packaged() {
            foxy_service::killswitch::set_portable();
        }
        let r = foxy_service::plan::Env::from_exe().and_then(|env| {
            crate::log_to_folder(Some(&env));
            crate::run(env, foxy_service::pipe::Config::installed())
        });
        if let Err(e) = r {
            eprintln!("service failed: {e:#}");
        }
    }

    /// Registers and starts the service; if it is already registered (an upgrade), only starts it.
    pub fn install() -> Result<()> {
        let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
        if let Ok(s) = m.open_service(NAME, ServiceAccess::START | ServiceAccess::QUERY_STATUS) {
            if s.query_status()?.current_state != ServiceState::Running {
                s.start::<&str>(&[])?;
            }
            return Ok(());
        }
        let s = m.create_service(
            &ServiceInfo {
                name: NAME.into(),
                display_name: "Foxy VPN service".into(),
                service_type: ServiceType::OWN_PROCESS,
                start_type: ServiceStartType::AutoStart,
                error_control: ServiceErrorControl::Normal,
                executable_path: std::env::current_exe()?,
                launch_arguments: vec![],
                dependencies: vec![],
                account_name: None, // LocalSystem
                account_password: None,
            },
            ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
        )?;
        s.set_description("Runs Foxy VPN tunnels for the Foxy app.")?;
        // An engine crash takes the service down (accepted in the design); come back for the next connect.
        s.update_failure_actions(windows_service::service::ServiceFailureActions {
            reset_period: windows_service::service::ServiceFailureResetPeriod::After(Duration::from_secs(3600)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![
                windows_service::service::ServiceAction { action_type: windows_service::service::ServiceActionType::Restart, delay: Duration::from_secs(2) };
                3
            ]),
        })?;
        s.start::<&str>(&[])?;
        Ok(())
    }

    /// Removes the service, the kill switch's persistent WFP objects and sing-tun's firewall rule. The cleanup runs
    /// even when the service is already gone, so running it again finishes an interrupted uninstall.
    pub fn uninstall() -> Result<()> {
        let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
        if let Ok(s) = m.open_service(NAME, ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::QUERY_STATUS) {
            let _ = s.stop();
            // until the process is gone: its files are deleted next, and a running service could add the block again
            for _ in 0..150 {
                if s.query_status().map_or(true, |st| st.current_state == ServiceState::Stopped) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            s.delete()?;
        }
        foxy_service::killswitch::disable()?;
        foxy_service::net::remove_firewall_rule();
        Ok(())
    }
}

/// Under the SCM stderr goes nowhere: send it (ours and the in-process engines') through a pipe to the logs folder
/// (`<install folder>\logs`, SYSTEM/Administrators full control, read for the accounts that ran Foxy), split by
/// component and redacted
/// (`logs.rs`). Plans and generated configs are never logged.
/// Portable (`env` None): `data\logs`, the user's own folder, written as the app's account (`logs::set_portable`).
#[cfg(windows)]
fn log_to_folder(env: Option<&foxy_service::plan::Env>) {
    use std::{
        io::BufRead,
        os::windows::io::{AsRawHandle, IntoRawHandle},
    };
    use windows::Win32::{Foundation::HANDLE, System::Console::{STD_ERROR_HANDLE, SetStdHandle}};
    let dir = foxy_service::logs::folder();
    if let Some(env) = env {
        // the single file of service versions before the logs folder (unredacted)
        if let Some(old) = env.asset_dir.parent() {
            let _ = std::fs::remove_file(old.join("service.log"));
            let _ = std::fs::remove_file(old.join("service.old.log"));
        }
        // admins only, plus the accounts already granted (kept in the ACL itself)
        let users = foxy_service::acl::dacl_sddl(&dir).map(|s| foxy_service::acl::granted_users(&s)).unwrap_or_default();
        if foxy_service::acl::secure_dir_with(&dir, &foxy_service::acl::logs_sddl(&users)).is_err() {
            return;
        }
    }
    // without a folder, stderr must stay as it is (the pump would feed its own eprintln back into the pipe)
    if !foxy_service::logs::open(&dir) {
        return;
    }
    let Ok((reader, writer)) = std::io::pipe() else { return };
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        foxy_service::logs::panic(&format!("panic: {info}\n{}", std::backtrace::Backtrace::force_capture()));
        default(info);
    }));
    // SAFETY: the write end stays open for the process lifetime (leaked on purpose); engines loaded later inherit it.
    unsafe {
        if SetStdHandle(STD_ERROR_HANDLE, HANDLE(writer.as_raw_handle())).is_err() {
            return;
        }
    }
    let _ = writer.into_raw_handle();
    std::thread::spawn(move || {
        use foxy_core::logs::{Component, classify};
        let mut prev = Component::Service;
        for line in std::io::BufReader::new(reader).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line);
            if line.trim().is_empty() {
                continue;
            }
            prev = classify(&line, prev);
            foxy_service::logs::write(prev, &line);
        }
    });
}

fn run(env: foxy_service::plan::Env, pipe: foxy_service::pipe::Config) -> anyhow::Result<()> {
    eprintln!("foxy-service {} starting", env!("CARGO_PKG_VERSION"));
    env.export_xray_asset_location();
    // sing-box keeps its cache file there even when a plan needs no asset
    if let Err(e) = foxy_service::plan::secure_dir(&env.asset_dir) {
        eprintln!("asset folder {}: {e:#}", env.asset_dir.display());
    }
    // Limitation: system VPN cleanup by tag only; bypass routes and DNS a crash left aren't journaled.
    foxy_service::sysvpn::cleanup();
    // "Receive from another device" in the app: LAN devices may reach it on any network profile
    #[cfg(windows)]
    foxy_service::net::add_receive_rule();
    let session = SESSION.get_or_init(|| Session::new(env));
    if let Err(e) = foxy_service::net::on_interface_change(|| {
        if let Some(s) = SESSION.get() {
            s.network_changed();
        }
    }) {
        eprintln!("network change watch: {e:#}");
    }
    foxy_service::pipe::serve(session, &pipe)?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("console") => {
            // Ctrl+C in the console must still tear the tunnel down.
            let _ = ctrlc_teardown();
            run(foxy_service::plan::Env::from_exe()?, foxy_service::pipe::Config::installed())
        }
        Some("portable") => portable(),
        #[cfg(windows)]
        Some("install") => svc::install(),
        #[cfg(windows)]
        Some("uninstall") => svc::uninstall(),
        #[cfg(windows)]
        Some("remove-user-data") => foxy_service::userdata::remove(),
        #[cfg(windows)]
        None => svc::dispatch(),
        Some(other) => anyhow::bail!("unknown command {other}"),
        #[cfg(not(windows))]
        None => {
            let _ = ctrlc_teardown();
            let env = foxy_service::plan::Env::from_exe()?;
            log_to_folder(Some(&env));
            run(env, foxy_service::pipe::Config::installed())
        }
    }
}

/// `foxy-service portable <suffix> <app pid>`: hardens DLL loading, checks and pins its files, then
/// serves only the app that started it and exits (tearing everything down) when that app or its connection goes.
#[cfg(windows)]
fn portable() -> anyhow::Result<()> {
    use foxy_service::{killswitch, pipe, plan, portable as p, sysvpn};
    p::harden_dll_search()?;
    let mut args = std::env::args().skip(2);
    let (Some(suffix), Some(pid)) = (args.next(), args.next().and_then(|a| a.parse::<u32>().ok())) else {
        anyhow::bail!("usage: foxy-service portable <suffix> <app pid>")
    };
    anyhow::ensure!(p::valid_suffix(&suffix), "bad pipe suffix");
    let parent = p::Parent::open(pid)?;
    // logs first, so a refusal below reaches data\logs
    foxy_service::logs::set_portable(p::data_dir()?.join("logs"), parent.token);
    log_to_folder(None);
    let fail = |e: anyhow::Error| {
        foxy_service::logs::write(foxy_core::logs::Component::Service, &format!("portable service: {e:#}"));
        e
    };
    let dir = std::env::current_exe()?.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    p::pin_exes(&dir).map_err(fail)?;
    p::single_instance().map_err(fail)?;
    p::sweep_stale();
    let state = p::state_dir(&suffix);
    p::set_state(state.clone());
    let fail = |e: anyhow::Error| {
        p::cleanup();
        fail(e)
    };
    p::stage_engines(&dir, &state).map_err(fail)?;
    let _ = sysvpn::PORTABLE_PHONEBOOK.set(state.join("ras").join("foxy.pbk"));
    killswitch::set_portable();
    let cfg = pipe::Config::portable(&suffix, pid, &parent.sid).map_err(fail)?;
    parent.on_exit(|| {
        eprintln!("the app exited: stopping");
        if let Some(s) = SESSION.get() {
            session::shutdown(s);
        }
        p::cleanup();
        std::process::exit(0);
    });
    let env = plan::Env::portable(&state).map_err(fail)?;
    run(env, cfg).map_err(fail)
}

#[cfg(windows)]
fn ctrlc_teardown() -> windows::core::Result<()> {
    use windows::{Win32::System::Console::SetConsoleCtrlHandler, core::BOOL};
    unsafe extern "system" fn handler(_: u32) -> BOOL {
        if let Some(s) = SESSION.get() {
            session::shutdown(s);
        }
        std::process::exit(0)
    }
    // SAFETY: registers a plain function pointer.
    unsafe { SetConsoleCtrlHandler(Some(handler), true) }
}

/// SIGINT and SIGTERM (systemd's stop) tear the tunnel down before the process exits.
#[cfg(not(windows))]
fn ctrlc_teardown() -> anyhow::Result<()> {
    extern "C" fn handler(_: libc::c_int) {
        // a thread of its own: the handler itself must stay async-signal-safe
        std::thread::spawn(|| {
            if let Some(s) = SESSION.get() {
                session::shutdown(s);
            }
            std::process::exit(0)
        });
    }
    // SAFETY: registers a plain function pointer for two signals.
    unsafe {
        libc::signal(libc::SIGINT, handler as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handler as *const () as libc::sighandler_t);
    }
    Ok(())
}

/// Linux: stderr (ours and the in-process engines') goes through a pipe to `/var/log/foxy`, root-only, split by
/// component and redacted (`logs.rs`); the app reads it over the socket. Portable (`env` None): stderr stays.
#[cfg(not(windows))]
fn log_to_folder(env: Option<&foxy_service::plan::Env>) {
    use std::{io::BufRead, os::fd::AsRawFd};
    if env.is_none() {
        return;
    }
    let dir = foxy_service::logs::folder();
    if foxy_service::plan::secure_dir(&dir).is_err() || !foxy_service::logs::open(&dir) {
        return;
    }
    let Ok((reader, writer)) = std::io::pipe() else { return };
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        foxy_service::logs::panic(&format!("panic: {info}\n{}", std::backtrace::Backtrace::force_capture()));
        default(info);
    }));
    // SAFETY: fd 2 becomes a copy of the write end, which stays open for the process lifetime.
    if unsafe { libc::dup2(writer.as_raw_fd(), 2) } < 0 {
        return;
    }
    std::mem::forget(writer);
    std::thread::spawn(move || {
        use foxy_core::logs::{Component, classify};
        let mut prev = Component::Service;
        for line in std::io::BufReader::new(reader).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line);
            if line.trim().is_empty() {
                continue;
            }
            prev = classify(&line, prev);
            foxy_service::logs::write(prev, &line);
        }
    });
}

/// `foxy-service portable <suffix> <app pid>` on Linux (pkexec): serves only that app, then exits with it.
#[cfg(not(windows))]
fn portable() -> anyhow::Result<()> {
    use foxy_service::{pipe, plan, portable as p};
    let mut args = std::env::args().skip(2);
    let (Some(suffix), Some(pid)) = (args.next(), args.next().and_then(|a| a.parse::<u32>().ok())) else {
        anyhow::bail!("usage: foxy-service portable <suffix> <app pid>")
    };
    let parent = p::Parent::open(pid)?;
    p::sweep_stale();
    let state = p::state_dir(&suffix);
    let cfg = pipe::Config::portable(&suffix, pid)?;
    plan::secure_dir(&state)?;
    p::set_state(state.clone());
    let _ = ctrlc_teardown();
    parent.on_exit(|| {
        // stderr is the app's (a terminal, a pipe) and may have no reader now: a print there panics, which would end
        // this thread before the teardown below
        if let Ok(null) = std::fs::OpenOptions::new().write(true).open("/dev/null") {
            use std::os::fd::AsRawFd;
            // SAFETY: fd 2 becomes a copy of an open descriptor; `null` closes only its own.
            unsafe { libc::dup2(null.as_raw_fd(), 2) };
        }
        eprintln!("the app exited: stopping");
        if let Some(s) = SESSION.get() {
            session::shutdown(s);
        }
        p::cleanup();
        std::process::exit(0);
    });
    run(plan::Env::portable(&state)?, cfg)
}

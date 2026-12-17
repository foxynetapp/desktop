//! foxyctl: the Foxy VPN Client from a terminal. It only talks to the running foxy app (starting it
//! in the tray when needed), which runs the same commands as its window, so the UI always shows what foxyctl did.

mod client;
mod resolve;
#[path = "../../app/src/application/strings.rs"]
#[allow(dead_code)]
mod strings;

use std::{
    cell::RefCell,
    io::{IsTerminal, Read, Write},
    time::{Duration, Instant},
};

use clap::{CommandFactory, Parser, Subcommand};
use foxy_ipc::ctl::{self, LogLevel, Reply, Request, SpeedState, State, Target};
use serde_json::{Value, json};

use client::App;
use resolve::{Found, resolve};

thread_local! {
    static STRINGS: RefCell<strings::Strings> = RefCell::new(strings::Strings::load(&system_locale()));
}

fn system_locale() -> String {
    if let Ok(l) = std::env::var("FOXY_LANG") {
        return l;
    }
    #[cfg(windows)]
    // SAFETY: no arguments, returns a LANGID. Primary language 0x29 = Persian.
    let fa = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3ff == 0x29;
    #[cfg(not(windows))]
    let fa = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).is_some_and(|v| v.starts_with("fa"));
    if fa { "fa".into() } else { "en".into() }
}

pub fn t(id: &str) -> String {
    STRINGS.with(|s| s.borrow().t(id))
}
pub fn t_with(id: &str, args: &[(&str, &str)]) -> String {
    STRINGS.with(|s| s.borrow().t_with(id, args))
}

/// Exit codes: 0 ok, 1 other, 2 usage, 3 app unreachable, 4 not found / ambiguous, 5 connect
/// failed, 6 timeout.
#[derive(Debug)]
pub enum Fail {
    Other(String),
    Usage(String),
    Unreachable(String),
    /// The message and the candidates of an ambiguous reference.
    NotFound(String, Vec<String>),
    ConnectFailed(String),
    Timeout(String),
}

impl Fail {
    fn code(&self) -> (i32, &'static str) {
        match self {
            Fail::Other(_) => (1, "failed"),
            Fail::Usage(_) => (2, "usage"),
            Fail::Unreachable(_) => (3, "unreachable"),
            Fail::NotFound(_, c) if c.is_empty() => (4, "not_found"),
            Fail::NotFound(..) => (4, "ambiguous"),
            Fail::ConnectFailed(_) => (5, "connect_failed"),
            Fail::Timeout(_) => (6, "timeout"),
        }
    }
    fn message(&self) -> &str {
        match self {
            Fail::Other(m) | Fail::Usage(m) | Fail::Unreachable(m) | Fail::NotFound(m, _) | Fail::ConnectFailed(m) | Fail::Timeout(m) => m,
        }
    }
}

const AFTER_HELP: &str = "\
Servers:
  A SERVER is, in this order: id:<id>, an exact name (any case),
  the # from `list`, a unique name prefix, a unique substring.
  Several matches exit 4 and list the candidates. -g GROUP narrows
  the lookup; groups resolve the same way. Scripts should use id:
  (a subscription update may renumber the servers it re-imports).

Exit codes:
  0  Done (also: already connected or disconnected)
  1  Foxy refused or the action failed
  2  Usage error
  3  Foxy unreachable (--no-start, didn't start, or version mismatch)
  4  Not found or ambiguous
  5  Connect failed (--wait, sub connect)
  6  Timed out (Foxy goes on)";

#[derive(Parser)]
#[command(name = "foxyctl", version, about = "Control the Foxy VPN Client from a terminal.", after_long_help = AFTER_HELP)]
struct Cli {
    /// Machine-readable output: one JSON object (one per line for streams); errors as JSON on stderr.
    #[arg(long, global = true)]
    json: bool,
    /// Don't start Foxy when it isn't running (exit 3 instead).
    #[arg(long, global = true)]
    no_start: bool,
    /// Seconds to wait for --wait, disconnect and the speed test.
    #[arg(long, global = true, default_value_t = 60, value_name = "SECS")]
    timeout: u64,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Connection state, server, exit IP, traffic and uptime.
    Status,
    /// The servers, in the app's order (`#` is what other commands take).
    List {
        /// Only this group (name, id:<id> or index from `subscription list` order).
        #[arg(short, long)]
        group: Option<String>,
        /// Only this subscription.
        #[arg(long)]
        sub: Option<String>,
        /// Only this protocol (e.g. vless, wireguard).
        #[arg(long)]
        protocol: Option<String>,
    },
    /// Connect to the last target, or to SERVER (name, id:<id> or # from `list`).
    Connect {
        server: Option<String>,
        /// Look SERVER up in this group only.
        #[arg(short, long)]
        group: Option<String>,
        /// Wait until connected or failed (exit 5 on failure, 6 on timeout).
        #[arg(long)]
        wait: bool,
    },
    /// Disconnect (waits until disconnected).
    Disconnect,
    /// Stream the live log (as the log viewer shows it) until Ctrl+C.
    Logs {
        /// Lines of history to print first.
        #[arg(short = 'n', long = "since", default_value_t = 50, value_name = "LINES")]
        lines: usize,
        /// Minimum level: debug, info, warn or error.
        #[arg(long, value_parser = ["trace", "debug", "info", "warn", "error"])]
        level: Option<String>,
        /// Print the history and exit.
        #[arg(long)]
        no_follow: bool,
        /// Print the logs folder and exit (`--json` adds the app's fallback folder).
        #[arg(long)]
        path: bool,
    },
    /// Subscriptions.
    #[command(subcommand, visible_alias = "sub")]
    Subscription(SubCmd),
    /// Latency test (the app's method from Settings) of SERVER, --all, a --group, or the selected server.
    Test {
        server: Option<String>,
        #[arg(long, conflicts_with = "server")]
        all: bool,
        #[arg(short, long)]
        group: Option<String>,
    },
    /// Run the speed test with a progress line.
    Speed,
    /// Import share links, a subscription body or a config: LINK, a FILE, or - for stdin.
    Import { source: Option<String> },
    /// Print SERVER's share link (it contains its credentials); --qr also draws its QR code.
    Share {
        server: String,
        #[arg(short, long)]
        group: Option<String>,
        #[arg(long)]
        qr: bool,
    },
    /// Print a shell completion script.
    Completions { shell: clap_complete::Shell },
    /// Write the man pages (foxyctl.1 and one per subcommand) into DIR.
    Man { dir: std::path::PathBuf },
}

#[derive(Subcommand)]
enum SubCmd {
    /// Add a subscription by its https:// URL.
    Add {
        url: String,
        #[arg(long)]
        name: Option<String>,
    },
    /// The subscriptions (`#` is what other commands take).
    List,
    /// Test SUB's servers and connect to the fastest.
    Connect {
        sub: String,
        #[arg(long)]
        wait: bool,
    },
    /// Update SUB now (no SUB, or --all: every subscription).
    Update {
        sub: Option<String>,
        #[arg(long, conflicts_with = "sub")]
        all: bool,
    },
    /// Remove SUB and its servers.
    Remove {
        sub: String,
        /// Skip the confirmation (needed when stdin isn't a terminal).
        #[arg(short, long)]
        yes: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    enable_vt();
    let json = cli.json;
    if let Err(f) = run(cli) {
        let (code, name) = f.code();
        if json {
            let c = if let Fail::NotFound(_, c) = &f { c.clone() } else { vec![] };
            eprintln!("{}", json!({ "error": { "code": name, "message": f.message(), "candidates": c } }));
        } else {
            eprintln!("foxyctl: {}", f.message());
            if let Fail::NotFound(_, c) = &f {
                for c in c {
                    eprintln!("  {c}");
                }
            }
        }
        std::process::exit(code);
    }
}

fn out(v: Value) {
    println!("{v}");
}

fn to_json<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn run(cli: Cli) -> Result<(), Fail> {
    if let Cmd::Completions { shell } = cli.cmd {
        clap_complete::generate(shell, &mut Cli::command(), "foxyctl", &mut std::io::stdout());
        return Ok(());
    }
    if let Cmd::Man { dir } = cli.cmd {
        return clap_mangen::generate_to(Cli::command(), &dir).map_err(|e| Fail::Other(format!("{}: {e}", dir.display())));
    }
    let mut app = App::open(!cli.no_start)?;
    STRINGS.with(|s| *s.borrow_mut() = strings::Strings::load(&app.locale));
    let (json, timeout) = (cli.json, Duration::from_secs(cli.timeout));
    match cli.cmd {
        Cmd::Completions { .. } | Cmd::Man { .. } => unreachable!(),
        Cmd::Status => {
            let st = status(&mut app)?;
            if json {
                let mut v = to_json(&st);
                v["app_version"] = json!(app.version);
                out(v);
            } else {
                print_status(&st, &app.version);
            }
        }
        Cmd::List { group, sub, protocol } => {
            let cat = catalog(&mut app)?;
            let pool = scope(&cat, group.as_deref(), sub.as_deref())?;
            let rows: Vec<usize> = pool
                .into_iter()
                .filter(|&i| protocol.as_deref().is_none_or(|p| cat.servers[i].protocol.to_lowercase().replace([' ', '-'], "").contains(&p.to_lowercase().replace([' ', '-'], ""))))
                .collect();
            if json {
                out(json!({ "servers": rows.iter().map(|&i| indexed(&cat.servers[i], i)).collect::<Vec<_>>() }));
            } else {
                print_list(&cat, &rows);
            }
        }
        Cmd::Connect { server, group, wait } => {
            let target = match server {
                Some(q) => {
                    let cat = catalog(&mut app)?;
                    Target::Server(cat.servers[server_ref(&cat, &q, group.as_deref())?].id.clone())
                }
                None if group.is_some() => return Err(Fail::Usage(t("cli-group-needs-server"))),
                None => Target::Last,
            };
            connect(&mut app, target, wait, json, timeout)?;
        }
        Cmd::Disconnect => {
            app.call(Request::Disconnect)?;
            let st = wait_state(&mut app, Duration::from_secs(15).min(timeout), |s| s.state != State::Connected && s.state != State::Connecting)?;
            if json {
                out(to_json(&st));
            } else {
                println!("{}", t("cli-disconnected"));
            }
        }
        Cmd::Logs { path: true, .. } => logs_path(&mut app, json)?,
        Cmd::Logs { lines, level, no_follow, .. } => logs(&mut app, lines, level.as_deref(), !no_follow, json)?,
        Cmd::Subscription(sc) => subscription(&mut app, sc, json, timeout)?,
        Cmd::Test { server, all, group } => {
            let cat = catalog(&mut app)?;
            let ids: Vec<String> = match (&server, all, &group) {
                (Some(q), _, g) => vec![cat.servers[server_ref(&cat, q, g.as_deref())?].id.clone()],
                (None, true, None) => cat.servers.iter().map(|s| s.id.clone()).collect(),
                (None, _, Some(g)) => scope(&cat, Some(g), None)?.into_iter().map(|i| cat.servers[i].id.clone()).collect(),
                (None, false, None) => vec![],
            };
            let Reply::Latency(res) = app.call(Request::Test { ids })? else { return Err(unexpected()) };
            let name = |id: &str| cat.servers.iter().find(|s| s.id == id).map_or("", |s| s.name.as_str()).to_string();
            if json {
                out(json!({ "results": res.iter().map(|r| json!({ "id": r.id, "name": name(&r.id), "latency_ms": r.latency_ms, "method": r.method })).collect::<Vec<_>>() }));
            } else {
                for r in &res {
                    let ms = r.latency_ms.map_or_else(|| t("cli-failed-short"), |ms| format!("{ms} ms"));
                    println!("{ms:>8}  {:<10}  {}", r.method, name(&r.id));
                }
            }
        }
        Cmd::Speed => speed(&mut app, json, timeout.max(Duration::from_secs(60)))?,
        Cmd::Import { source } => {
            let text = read_source(source.as_deref())?;
            let Reply::Imported { group, servers } = app.call(Request::Import { text })? else { return Err(unexpected()) };
            let gname = catalog(&mut app)?.groups.into_iter().find(|g| g.id == group).map_or(group.clone(), |g| g.name);
            if json {
                out(json!({ "group_id": group, "group": gname, "servers": servers }));
            } else {
                println!("{}", t_with("cli-imported", &[("n", &servers.to_string()), ("group", &gname)]));
            }
        }
        Cmd::Share { server, group, qr } => {
            let cat = catalog(&mut app)?;
            let s = &cat.servers[server_ref(&cat, &server, group.as_deref())?];
            let Reply::Share(sh) = app.call(Request::Share { server: s.id.clone(), qr })? else { return Err(unexpected()) };
            if json {
                let rows = sh.qr.as_ref().map(|q| q.iter().map(|r| r.iter().map(|&d| if d { '1' } else { '0' }).collect::<String>()).collect::<Vec<_>>());
                let mut v = json!({ "id": s.id, "name": s.name, "link": sh.link });
                if qr {
                    v["qr"] = json!(rows);
                }
                out(v);
            } else {
                println!("{}", sh.link);
                if qr {
                    match &sh.qr {
                        None => eprintln!("{}", t("cli-qr-too-big")),
                        Some(m) => print_qr(m),
                    }
                }
            }
        }
    }
    Ok(())
}

fn unexpected() -> Fail {
    Fail::Other(t("cli-unexpected"))
}

fn status(app: &mut App) -> Result<ctl::Status, Fail> {
    match app.call(Request::Status)? {
        Reply::Status(s) => Ok(s),
        _ => Err(unexpected()),
    }
}

fn catalog(app: &mut App) -> Result<ctl::Catalog, Fail> {
    match app.call(Request::List)? {
        Reply::Catalog(c) => Ok(c),
        _ => Err(unexpected()),
    }
}

fn indexed<T: serde::Serialize>(v: &T, i: usize) -> Value {
    let mut v = to_json(v);
    v["index"] = json!(i + 1);
    v
}

/// The groups a `--group` / `--sub` reference may name (all groups / subscriptions) and the resolved one.
fn group_ref(cat: &ctl::Catalog, q: &str, subs_only: bool) -> Result<usize, Fail> {
    let pool: Vec<usize> = (0..cat.groups.len()).filter(|&i| !subs_only || cat.groups[i].subscription).collect();
    // a subscription's index is its position in `subscription list`
    let items: Vec<(&str, &str)> = cat.groups.iter().map(|g| (g.id.as_str(), g.name.as_str())).collect();
    let q2 = match q.parse::<usize>() {
        Ok(n) if subs_only && !items.iter().any(|g| g.1.eq_ignore_ascii_case(q)) => pool.get(n.wrapping_sub(1)).map_or("0".into(), |i| (i + 1).to_string()),
        _ => q.to_string(),
    };
    found(resolve(&items, &pool, &q2), q, "cli-group-not-found", |i| format!("{}  id:{}", cat.groups[i].name, cat.groups[i].id))
}

fn found(f: Found, q: &str, missing: &str, describe: impl Fn(usize) -> String) -> Result<usize, Fail> {
    match f {
        Found::One(i) => Ok(i),
        Found::None => Err(Fail::NotFound(t_with(missing, &[("query", q)]), vec![])),
        Found::Many(v) => Err(Fail::NotFound(t_with("cli-ambiguous", &[("query", q)]), v.into_iter().map(describe).collect())),
    }
}

/// Server positions in `--group` / `--sub` (all when neither).
fn scope(cat: &ctl::Catalog, group: Option<&str>, sub: Option<&str>) -> Result<Vec<usize>, Fail> {
    let mut pool: Vec<usize> = (0..cat.servers.len()).collect();
    for (q, subs) in [(group, false), (sub, true)] {
        if let Some(q) = q {
            let g = &cat.groups[group_ref(cat, q, subs)?].id;
            pool.retain(|&i| &cat.servers[i].group_id == g);
        }
    }
    Ok(pool)
}

fn server_ref(cat: &ctl::Catalog, q: &str, group: Option<&str>) -> Result<usize, Fail> {
    let pool = scope(cat, group, None)?;
    let items: Vec<(&str, &str)> = cat.servers.iter().map(|s| (s.id.as_str(), s.name.as_str())).collect();
    found(resolve(&items, &pool, q), q, "cli-not-found", |i| {
        let s = &cat.servers[i];
        format!("#{}  {}  ({}, {})  id:{}", i + 1, s.name, s.group, s.protocol, s.id)
    })
}

/// Polls the status every 0.5 s until `done(state)`.
fn wait_state(app: &mut App, timeout: Duration, done: impl Fn(&ctl::Status) -> bool) -> Result<ctl::Status, Fail> {
    let end = Instant::now() + timeout;
    loop {
        let st = status(app)?;
        if done(&st) {
            return Ok(st);
        }
        if Instant::now() > end {
            return Err(Fail::Timeout(t_with("cli-timeout", &[("secs", &timeout.as_secs().to_string())])));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn connect(app: &mut App, target: Target, wait: bool, json: bool, timeout: Duration) -> Result<(), Fail> {
    // a switch starts after the reply: until the status names the new server, it's still the old connection
    let want = match &target {
        Target::Server(id) => Some(id.clone()),
        Target::Last => None,
    };
    app.call(Request::Connect(target))?;
    let settled = |s: &ctl::Status| s.state != State::Connecting && want.as_ref().is_none_or(|id| s.server.as_ref().is_some_and(|x| &x.id == id));
    let st = if wait { wait_state(app, timeout, settled)? } else { status(app)? };
    let name = st.server.as_ref().map_or(String::new(), |s| s.name.clone());
    let failed = match st.state {
        State::Error => Some(st.error.clone().unwrap_or_default()),
        State::Disconnected if wait => Some(st.service_error.clone().unwrap_or_default()),
        _ => None,
    };
    if json {
        out(to_json(&st));
    } else if failed.is_none() {
        println!("{}", t_with(if st.state == State::Connected { "cli-connected" } else { "cli-connecting" }, &[("name", &name)]));
    }
    match failed {
        Some(e) if wait => Err(Fail::ConnectFailed(t_with("cli-connect-failed", &[("reason", &e)]))),
        _ => Ok(()),
    }
}

fn level_rank(l: LogLevel) -> u8 {
    l as u8
}

fn parse_level(s: &str) -> LogLevel {
    match s {
        "trace" => LogLevel::Trace,
        "debug" => LogLevel::Debug,
        "warn" => LogLevel::Warn,
        "error" => LogLevel::Error,
        _ => LogLevel::Info,
    }
}

fn level_name(l: LogLevel) -> &'static str {
    match l {
        LogLevel::Trace => "trace",
        LogLevel::Debug => "debug",
        LogLevel::Info => "info",
        LogLevel::Warn => "warn",
        LogLevel::Error => "error",
    }
}

/// One line, the service's logs folder, so `explorer (foxyctl logs --path)` works.
fn logs_path(app: &mut App, json: bool) -> Result<(), Fail> {
    let Reply::LogsPath { path, fallback_path } = app.call(Request::LogsPath)? else { return Err(unexpected()) };
    if json {
        println!("{}", json!({ "path": path, "fallback_path": fallback_path }));
    } else {
        println!("{path}");
    }
    Ok(())
}

fn logs(app: &mut App, n: usize, level: Option<&str>, follow: bool, json: bool) -> Result<(), Fail> {
    let min = level.map_or(0, |l| level_rank(parse_level(l)));
    // false once stdout is gone (`foxyctl logs | head`): stop, or the poller would hold a pipe instance forever
    let print = |lines: &[ctl::LogLine], skip: usize| -> bool {
        let mut o = std::io::stdout().lock();
        for l in lines.iter().filter(|l| level_rank(l.level) >= min).skip(skip) {
            let r = if json { writeln!(o, "{}", json!({ "level": level_name(l.level), "text": l.text })) } else { writeln!(o, "{:5} {}", level_name(l.level).to_uppercase(), l.text) };
            if r.is_err() {
                return false;
            }
        }
        o.flush().is_ok()
    };
    let Reply::Logs { lines, mut next } = app.call(Request::Logs { after: u64::MAX })? else { return Err(unexpected()) };
    let shown = lines.iter().filter(|l| level_rank(l.level) >= min).count();
    if !print(&lines, shown.saturating_sub(n)) || !follow {
        return Ok(());
    }
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let Reply::Logs { lines, next: nx } = app.call(Request::Logs { after: next })? else { return Err(unexpected()) };
        next = nx;
        if !print(&lines, 0) || stdout_gone() {
            return Ok(());
        }
    }
}

/// stdout is a pipe whose reader left (`foxyctl logs | head` with no new lines to fail a write on).
#[cfg(not(windows))]
fn stdout_gone() -> bool {
    use std::io::Write;
    // Rust ignores SIGPIPE: a write to a closed pipe fails with EPIPE instead
    std::io::stdout().flush().is_err_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
}

#[cfg(windows)]
fn stdout_gone() -> bool {
    use windows::Win32::{Storage::FileSystem::WriteFile, System::Console::{GetStdHandle, STD_OUTPUT_HANDLE}};
    // SAFETY: a zero-byte write to our own stdout: fails only once a pipe's reader has closed it.
    unsafe {
        let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) else { return false };
        // ERROR_NO_DATA (232) / ERROR_BROKEN_PIPE (109)
        matches!(WriteFile(h, Some(&[]), None, None), Err(e) if [232, 109].contains(&(e.code().0 as u32 & 0xffff)))
    }
}

fn subscription(app: &mut App, sc: SubCmd, json: bool, timeout: Duration) -> Result<(), Fail> {
    match sc {
        SubCmd::Add { url, name } => {
            if !url.trim().starts_with("https://") {
                return Err(Fail::Usage(t("cli-https-only")));
            }
            let Reply::Imported { group, servers } = app.call(Request::SubAdd { url, name })? else { return Err(unexpected()) };
            let gname = catalog(app)?.groups.into_iter().find(|g| g.id == group).map_or(group.clone(), |g| g.name);
            if json {
                out(json!({ "group_id": group, "name": gname, "servers": servers }));
            } else {
                println!("{}", t_with("cli-sub-added", &[("name", &gname), ("n", &servers.to_string())]));
            }
        }
        SubCmd::List => {
            let cat = catalog(app)?;
            let subs: Vec<&ctl::Group> = cat.groups.iter().filter(|g| g.subscription).collect();
            if json {
                out(json!({ "subscriptions": subs.iter().enumerate().map(|(i, g)| indexed(g, i)).collect::<Vec<_>>() }));
            } else if subs.is_empty() {
                println!("{}", t("cli-no-subs"));
            } else {
                println!("{:>3}  {:>7}  {:>17}  {}", "#", t("cli-col-servers"), t("cli-col-data"), t("cli-col-name"));
                for (i, g) in subs.iter().enumerate() {
                    let data = match (g.used_bytes, g.total_bytes) {
                        (Some(u), Some(tot)) => format!("{} / {}", bytes(u), bytes(tot)),
                        (Some(u), None) => bytes(u),
                        _ => "-".into(),
                    };
                    println!("{:>3}  {:>7}  {:>17}  {}", i + 1, g.servers, data, g.name);
                }
            }
        }
        SubCmd::Connect { sub, wait } => {
            let cat = catalog(app)?;
            let g = cat.groups[group_ref(&cat, &sub, true)?].id.clone();
            let ids: Vec<String> = cat.servers.iter().filter(|s| s.group_id == g).map(|s| s.id.clone()).collect();
            let Reply::Latency(res) = app.call(Request::Test { ids })? else { return Err(unexpected()) };
            let pick = res.into_iter().filter_map(|r| r.latency_ms.map(|ms| (ms, r.id))).min();
            let target = Target::Server(pick.ok_or_else(|| Fail::ConnectFailed(t("cli-none-reachable")))?.1);
            connect(app, target, wait, json, timeout)?;
        }
        SubCmd::Update { sub, all: _ } => {
            let cat = catalog(app)?;
            let targets: Vec<usize> = match &sub {
                Some(q) => vec![group_ref(&cat, q, true)?],
                None => (0..cat.groups.len()).filter(|&i| cat.groups[i].subscription).collect(),
            };
            let mut res = Vec::new();
            for i in targets {
                let g = &cat.groups[i];
                let r = app.call(Request::SubUpdate { group: g.id.clone() });
                if let Err(Fail::Unreachable(_)) = r {
                    return r.map(drop);
                }
                if !json {
                    match &r {
                        Ok(_) => println!("{}", t_with("cli-sub-updated", &[("name", &g.name)])),
                        Err(e) => eprintln!("{}", e.message()),
                    }
                }
                res.push((g, r.err().map(|e| e.message().to_string())));
            }
            if json {
                out(json!({ "updated": res.iter().map(|(g, e)| json!({ "id": g.id, "name": g.name, "error": e })).collect::<Vec<_>>() }));
            }
            let failed = res.iter().filter(|(_, e)| e.is_some()).count();
            if failed > 0 {
                // each failure is already printed (or in the JSON); this sums them up for the exit code
                return Err(Fail::Other(t_with("cli-update-failed", &[("n", &failed.to_string()), ("total", &res.len().to_string())])));
            }
        }
        SubCmd::Remove { sub, yes } => {
            let cat = catalog(app)?;
            let g = &cat.groups[group_ref(&cat, &sub, true)?];
            if !yes {
                if !std::io::stdin().is_terminal() {
                    return Err(Fail::Usage(t("cli-remove-needs-yes")));
                }
                eprint!("{} ", t_with("cli-confirm-remove", &[("name", &g.name), ("n", &g.servers.to_string())]));
                let mut a = String::new();
                let _ = std::io::stdin().read_line(&mut a);
                if !matches!(a.trim().to_lowercase().as_str(), "y" | "yes" | "ب" | "بله") {
                    return Err(Fail::Other(t("cli-cancelled")));
                }
            }
            app.call(Request::SubRemove { group: g.id.clone(), keep: false })?;
            if json {
                out(json!({ "removed": { "id": g.id, "name": g.name } }));
            } else {
                println!("{}", t_with("cli-sub-removed", &[("name", &g.name)]));
            }
        }
    }
    Ok(())
}

fn speed(app: &mut App, json: bool, timeout: Duration) -> Result<(), Fail> {
    app.call(Request::SpeedStart)?;
    let end = Instant::now() + timeout;
    let tty = std::io::stderr().is_terminal() && !json;
    let sp = loop {
        let Reply::Speed(sp) = app.call(Request::SpeedStatus)? else { return Err(unexpected()) };
        if sp.state != SpeedState::Running {
            break sp;
        }
        if tty {
            let phase = match sp.phase {
                Some(ctl::SpeedPhase::Ping) => t("cli-speed-ping"),
                Some(ctl::SpeedPhase::Download) => t("cli-speed-download"),
                _ => t("cli-speed-upload"),
            };
            let live = match sp.phase {
                Some(ctl::SpeedPhase::Ping) => sp.ping_ms.map_or(String::new(), |p| format!("{p} ms")),
                Some(ctl::SpeedPhase::Download) => sp.down_bps.map_or(String::new(), mbps),
                _ => sp.up_bps.map_or(String::new(), mbps),
            };
            let bar: String = (0..20).map(|i| if (i as f32) < sp.progress * 20. { '#' } else { '.' }).collect();
            let left = t_with("cli-secs-left", &[("n", &sp.secs_left.unwrap_or(0).to_string())]);
            eprint!("\r[{bar}] {:>3}%  {phase:<10} {live:>12}  {left}   ", (sp.progress * 100.) as u32);
            let _ = std::io::stderr().flush();
        }
        if Instant::now() > end {
            return Err(Fail::Timeout(t_with("cli-timeout", &[("secs", &timeout.as_secs().to_string())])));
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    if tty {
        eprint!("\r{:80}\r", "");
    }
    if json {
        out(to_json(&sp));
    }
    match sp.state {
        SpeedState::Done => {
            if !json {
                let na = || "-".to_string();
                println!(
                    "{}",
                    t_with(
                        "cli-speed-result",
                        &[
                            ("ping", &sp.ping_ms.map_or_else(na, |v| v.to_string())),
                            ("jitter", &sp.jitter_ms.map_or_else(na, |v| v.to_string())),
                            ("down", &sp.down_bps.map_or_else(na, mbps)),
                            ("up", &sp.up_bps.map_or_else(na, mbps)),
                        ]
                    )
                );
            }
            Ok(())
        }
        // Idle: cancelled from the window
        _ => Err(Fail::Other(sp.error.unwrap_or_else(|| t("cli-cancelled")))),
    }
}

/// Imports larger than this are refused: they go to the app in one frame (the Add sheet's own limit is 10 MB).
const MAX_FILE: u64 = (ctl::MAX_FRAME - (64 << 10)) as u64;

fn too_big() -> Fail {
    Fail::Other(t_with("ui-file-too-big", &[("limit", "4 MB")]))
}

fn read_source(src: Option<&str>) -> Result<String, Fail> {
    let text = match src {
        None | Some("-") => {
            if src.is_none() && std::io::stdin().is_terminal() {
                return Err(Fail::Usage(t("cli-import-what")));
            }
            let mut b = Vec::new();
            std::io::stdin().take(MAX_FILE + 1).read_to_end(&mut b).map_err(|e| Fail::Other(e.to_string()))?;
            if b.len() as u64 > MAX_FILE {
                return Err(too_big());
            }
            decode(&b).ok_or_else(|| Fail::Other(t("ui-file-not-text")))?
        }
        Some(p) if !p.contains("://") && std::path::Path::new(p).is_file() => {
            let size = std::fs::metadata(p).map_or(0, |m| m.len());
            if size > MAX_FILE {
                return Err(too_big());
            }
            let b = std::fs::read(p).map_err(|e| Fail::Other(e.to_string()))?;
            decode(&b).ok_or_else(|| Fail::Other(t("ui-file-not-text")))?
        }
        Some(s) => s.to_string(),
    };
    Ok(text)
}

/// UTF-8 (with or without BOM) or UTF-16 LE with BOM (PowerShell's `>`), like the Add sheet's file step.
fn decode(b: &[u8]) -> Option<String> {
    if let Some(r) = b.strip_prefix(&[0xFF, 0xFE]) {
        return String::from_utf16(&r.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>()).ok();
    }
    String::from_utf8(b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b).to_vec()).ok()
}

fn bytes(n: u64) -> String {
    match n {
        n if n >= 1_000_000_000 => format!("{:.2} GB", n as f64 / 1e9),
        n if n >= 1_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        n if n >= 1_000 => format!("{:.0} KB", n as f64 / 1e3),
        n => format!("{n} B"),
    }
}

fn mbps(bps: u64) -> String {
    format!("{:.1} Mb/s", bps as f64 / 1e6)
}

fn hms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn print_status(st: &ctl::Status, version: &str) {
    let state = t(match st.state {
        State::Disconnected => "cli-state-disconnected",
        State::Connecting => "cli-state-connecting",
        State::Connected => "cli-state-connected",
        State::Error => "cli-state-error",
    });
    let mut rows = vec![(t("cli-k-state"), state)];
    if let Some(e) = &st.error {
        rows.push((t("cli-k-error"), e.clone()));
    }
    if let Some(e) = &st.service_error {
        rows.push((t("cli-k-service"), e.clone()));
    }
    if let Some(s) = &st.server {
        rows.push((t("cli-k-server"), s.name.clone()));
        rows.push((t("cli-k-protocol"), if s.detail.is_empty() { s.protocol.clone() } else { format!("{} · {}", s.protocol, s.detail) }));
        rows.push((t("cli-k-group"), s.group.clone()));
    }
    if let Some(ip) = &st.exit_ip {
        rows.push((t("cli-k-exit-ip"), st.exit_country.as_ref().map_or(ip.clone(), |c| format!("{ip} ({})", c.to_uppercase()))));
    }
    if st.state == State::Connected {
        rows.push((t("cli-k-traffic"), format!("↑ {}  ↓ {}   (↑ {}  ↓ {})", bytes(st.bytes_up), bytes(st.bytes_down), mbps(st.up_bps), mbps(st.down_bps))));
    }
    if let Some(ms) = st.uptime_ms {
        rows.push((t("cli-k-uptime"), hms(ms)));
    }
    if let Some(ms) = st.latency_ms {
        rows.push((t("cli-k-latency"), format!("{ms} ms")));
    }
    rows.push((t("cli-k-app"), version.to_string()));
    let w = rows.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0) + 1;
    for (k, v) in rows {
        println!("{:w$} {v}", format!("{k}:"));
    }
}

fn print_list(cat: &ctl::Catalog, rows: &[usize]) {
    if rows.is_empty() {
        println!("{}", t("cli-no-servers"));
        return;
    }
    let lat = |s: &ctl::Server| match (s.latency_ms, s.latency_failed) {
        (Some(ms), _) => format!("{ms} ms"),
        (None, true) => t("cli-failed-short"),
        _ => "-".into(),
    };
    let iw = rows.iter().map(|i| (i + 1).to_string().len()).max().unwrap_or(1).max(1);
    let pw = rows.iter().map(|&i| cat.servers[i].protocol.chars().count()).max().unwrap_or(0).max(t("cli-col-protocol").chars().count());
    let gw = rows.iter().map(|&i| cat.servers[i].group.chars().count()).max().unwrap_or(0).max(t("cli-col-group").chars().count());
    let lw = t("cli-col-latency").chars().count().max(8);
    let cw = rows.iter().map(|&i| cat.servers[i].country.chars().count()).max().unwrap_or(0).max(2);
    // name last and unpadded: RTL names and emoji flags break alignment anywhere else
    let row = |m: &str, i: &str, l: &str, p: &str, c: &str, g: &str, n: &str| println!("{m} {i:>iw$}  {l:>lw$}  {p:<pw$}  {c:<cw$}  {g:<gw$}  {n}");
    row(" ", "#", &t("cli-col-latency"), &t("cli-col-protocol"), "CC", &t("cli-col-group"), &t("cli-col-name"));
    for &i in rows {
        let s = &cat.servers[i];
        let mark = if s.connected { ">" } else if s.selected { "*" } else { " " };
        row(mark, &(i + 1).to_string(), &lat(s), &s.protocol, &s.country.to_uppercase(), &s.group, &s.name);
    }
}

/// Half blocks, two module rows per line, black on an explicit white background (any terminal theme), with a
/// 4-module quiet zone. Falls back to a note when the terminal can't show it.
fn print_qr(m: &[Vec<bool>]) {
    let n = m.len() + 8;
    if !std::io::stdout().is_terminal() || !VT.with(|v| *v.borrow()) || terminal_width().is_some_and(|w| w < n) {
        eprintln!("{}", t("cli-qr-no-room"));
        return;
    }
    let dark = |x: usize, y: usize| x >= 4 && y >= 4 && m.get(y - 4).and_then(|r| r.get(x - 4)).copied().unwrap_or(false);
    let mut s = String::new();
    for y in (0..n).step_by(2) {
        s.push_str("\x1b[30;107m");
        for x in 0..n {
            s.push(match (dark(x, y), dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        s.push_str("\x1b[0m\n");
    }
    print!("{s}");
}

thread_local! {
    static VT: RefCell<bool> = const { RefCell::new(false) };
}

/// Linux terminals speak VT already.
#[cfg(not(windows))]
fn enable_vt() {
    use std::io::IsTerminal;
    VT.with(|v| *v.borrow_mut() = std::io::stdout().is_terminal());
}

#[cfg(not(windows))]
fn terminal_width() -> Option<usize> {
    let mut ws = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ fills the struct for a terminal fd.
    (unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0).then_some(ws.ws_col as usize)
}

/// VT sequences on (Windows 10 consoles need it for the QR's colours). Text to a console goes out as UTF-16 already.
#[cfg(windows)]
fn enable_vt() {
    use windows::Win32::System::Console::{CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleMode};
    // SAFETY: plain console calls on our own stdout.
    unsafe {
        let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) else { return };
        let mut mode = CONSOLE_MODE::default();
        if GetConsoleMode(h, &mut mode).is_ok() && SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING).is_ok() {
            VT.with(|v| *v.borrow_mut() = true);
        }
    }
}

#[cfg(windows)]
fn terminal_width() -> Option<usize> {
    use windows::Win32::System::Console::{CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE};
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    // SAFETY: plain console call on our own stdout.
    unsafe { GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE).ok()?, &mut info).ok()? };
    Some((info.srWindow.Right - info.srWindow.Left + 1) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        let c = Cli::try_parse_from(["foxyctl", "--json", "connect", "Frankfurt 2", "-g", "Nimbus", "--wait"]).unwrap();
        assert!(c.json);
        assert!(matches!(c.cmd, Cmd::Connect { server: Some(ref s), group: Some(ref g), wait: true } if s == "Frankfurt 2" && g == "Nimbus"));
        let c = Cli::try_parse_from(["foxyctl", "sub", "connect", "2", "--wait"]).unwrap();
        assert!(matches!(c.cmd, Cmd::Subscription(SubCmd::Connect { wait: true, .. })));
        let c = Cli::try_parse_from(["foxyctl", "logs", "--since", "10", "--level", "warn"]).unwrap();
        assert!(matches!(c.cmd, Cmd::Logs { lines: 10, level: Some(ref l), no_follow: false, path: false } if l == "warn"));
        assert!(matches!(Cli::try_parse_from(["foxyctl", "logs", "--path"]).unwrap().cmd, Cmd::Logs { path: true, .. }));
        assert!(Cli::try_parse_from(["foxyctl", "logs", "--level", "loud"]).is_err());
        assert!(Cli::try_parse_from(["foxyctl", "test", "x", "--all"]).is_err());
        assert!(Cli::try_parse_from(["foxyctl", "completions", "powershell"]).is_ok());
        Cli::command().debug_assert();
    }

    fn cat() -> ctl::Catalog {
        let g = |id: &str, name: &str, sub: bool| ctl::Group { id: id.into(), name: name.into(), subscription: sub, ..Default::default() };
        let s = |id: &str, gid: &str, name: &str| ctl::Server { id: id.into(), group_id: gid.into(), group: gid.into(), name: name.into(), protocol: "VLESS".into(), ..Default::default() };
        ctl::Catalog {
            groups: vec![g("7", "Home", false), g("8", "Nimbus", true), g("9", "Other sub", true)],
            servers: vec![s("1", "7", "Router"), s("2", "8", "Frankfurt"), s("3", "9", "Frankfurt"), s("4", "9", "Tokyo")],
        }
    }

    #[test]
    fn references() {
        let c = cat();
        assert!(matches!(server_ref(&c, "frankfurt", None), Err(Fail::NotFound(_, ref v)) if v.len() == 2));
        assert_eq!(server_ref(&c, "frankfurt", Some("Other sub")).unwrap(), 2);
        assert_eq!(server_ref(&c, "4", None).unwrap(), 3);
        assert_eq!(server_ref(&c, "id:2", None).unwrap(), 1);
        assert!(matches!(server_ref(&c, "4", Some("nimbus")), Err(Fail::NotFound(_, ref v)) if v.is_empty()));
        // a subscription's number is its place in `subscription list` (Nimbus = 1), a group's its place in all groups
        assert_eq!(group_ref(&c, "1", true).unwrap(), 1);
        assert_eq!(group_ref(&c, "2", true).unwrap(), 2);
        assert_eq!(group_ref(&c, "1", false).unwrap(), 0);
        assert!(group_ref(&c, "home", true).is_err());
        assert_eq!(scope(&c, None, Some("other")).unwrap(), vec![2, 3]);
    }

    #[test]
    fn json_shapes() {
        let st = ctl::Status { state: State::Connected, exit_ip: Some("1.2.3.4".into()), uptime_ms: Some(5), ..Default::default() };
        let v = to_json(&st);
        assert_eq!(v["state"], "connected");
        for k in ["server", "error", "service_error", "exit_ip", "exit_country", "bytes_up", "bytes_down", "up_bps", "down_bps", "uptime_ms", "latency_ms"] {
            assert!(v.get(k).is_some(), "status.{k}");
        }
        let s = indexed(&cat().servers[1], 1);
        assert_eq!(s["index"], 2);
        for k in ["id", "group_id", "group", "name", "protocol", "detail", "country", "latency_ms", "latency_failed", "selected", "connected"] {
            assert!(s.get(k).is_some(), "server.{k}");
        }
        let g = to_json(&cat().groups[1]);
        for k in ["id", "name", "subscription", "servers", "used_bytes", "total_bytes", "expires_at_ms", "updated_at_ms", "update_failed"] {
            assert!(g.get(k).is_some(), "group.{k}");
        }
        assert_eq!(to_json(&ctl::Speed { state: SpeedState::Running, phase: Some(ctl::SpeedPhase::Download), ..Default::default() })["phase"], "download");
        assert_eq!(to_json(&Target::Server("8".into())), json!({ "server": "8" }));
        assert_eq!(Fail::NotFound("x".into(), vec!["a".into()]).code(), (4, "ambiguous"));
        assert_eq!(Fail::Timeout("x".into()).code().0, 6);
    }

    #[test]
    fn formats_and_decodes() {
        assert_eq!(bytes(1_200_000_000), "1.20 GB");
        assert_eq!(mbps(24_800_000), "24.8 Mb/s");
        assert_eq!(hms(4_329_000), "1:12:09");
        assert_eq!(decode(&[0xFF, 0xFE, b'h', 0, b'i', 0]).as_deref(), Some("hi"));
        assert_eq!(decode(b"\xEF\xBB\xBFvless://x").as_deref(), Some("vless://x"));
        assert_eq!(decode(&[0xC3, 0x28]), None);
    }

    #[test]
    fn every_cli_string_exists_in_both_languages() {
        let src = include_str!("main.rs").to_string() + include_str!("client.rs") + include_str!("../../app/src/presentation/ctl.rs");
        let ids: std::collections::BTreeSet<&str> =
            src.match_indices("\"cli-").map(|(i, _)| &src[i + 1..i + 1 + src[i + 1..].find('"').unwrap()]).filter(|id| id.len() > 4).collect();
        for l in ["en", "fa"] {
            let s = strings::Strings::load(l);
            for id in &ids {
                assert_ne!(&s.t(id), id, "{l}: {id}");
            }
        }
        assert!(ids.len() > 30);
    }
}

//! foxy-updater: downloads a release file, checks it against the release's signed SHA256SUMS and puts it in place,
//! because foxy can't replace itself. Started by the app's Update button (on Windows from a copy in the temp folder,
//! so the setup program can replace the installed one):
//!   foxy-updater <installed|portable|appimage> <tag> <file> <app folder, or the AppImage> <app pid>
//! It reports on stdout, one line each: `progress <percent>`; then `ready` (Windows: the file checked out; the app quits
//! and the update is applied once it has) or `done` (AppImage: replaced); or `error <code>` (see `Fail`), with nothing
//! changed. On Windows the app is started again afterwards with `--update-result ok:<version>` or `fail:<code>`.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use foxy_updater::{Fail, Kind, VERSION, agent, asset_url, check_signature, hex, listed_hash, safe};
use semver::Version;
use sha2::{Digest, Sha256};

/// Larger than any release file; a bound for a misbehaving server.
const MAX_FILE: u64 = 1 << 30;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(f) = run(&args) {
        say(&format!("error {}", f.code()));
        std::process::exit(1);
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn run(args: &[String]) -> Result<(), Fail> {
    let [kind, tag, file, target, pid] = args else { return Err(anyhow!("usage: foxy-updater <kind> <tag> <file> <target> <pid>").into()) };
    let kind = Kind::parse(kind).filter(|k| *k != Kind::Package).ok_or_else(|| anyhow!("unknown install kind {kind}"))?;
    let pid: u32 = pid.parse().map_err(|_| anyhow!("bad pid"))?;
    if !safe(tag) || !safe(file) || kind.asset(std::slice::from_ref(file)).is_none() {
        return Err(anyhow!("{file} is not a {} release file", kind.name()).into());
    }
    let version = Version::parse(tag.trim_start_matches('v')).map_err(|_| anyhow!("{tag} is not a version"))?;
    // never a downgrade or the same build again (an old signed release replayed)
    if version <= Version::parse(VERSION).map_err(|e| anyhow!("{e}"))? {
        return Err(anyhow!("{tag} is not newer than {VERSION}").into());
    }
    let target = PathBuf::from(target);
    let work = match kind {
        // the same folder, so the swap is a rename on the same file system
        Kind::AppImage => target.parent().context("the AppImage's folder")?.to_path_buf(),
        _ => {
            let d = std::env::temp_dir().join(format!("foxy-update-{}", std::process::id()));
            fs::create_dir_all(&d).context("the download folder")?;
            d
        }
    };
    // Windows starts the setup program by its name, so it keeps it (in a folder of our own); the AppImage is renamed over
    let download = work.join(if kind == Kind::AppImage { format!(".{file}.part") } else { file.clone() });
    let r = fetch(tag, file, &download).and_then(|lock| apply(kind, &version, &download, lock, &target, pid));
    if r.is_err() || kind != Kind::AppImage {
        let _ = fs::remove_file(&download);
    }
    if kind != Kind::AppImage {
        let _ = fs::remove_dir_all(&work);
    }
    r
}

/// Downloads `file` of release `tag` to `dest` and checks it. Returns it opened so that nobody can change it
/// (Windows: no write or delete sharing) until it has been used.
fn fetch(tag: &str, file: &str, dest: &Path) -> Result<File, Fail> {
    let agent = agent();
    let get = |name: &str| -> Result<Vec<u8>, Fail> {
        match agent.get(asset_url(tag, name)).call() {
            Ok(mut r) => Ok(r.body_mut().with_config().limit(1 << 20).read_to_vec().map_err(|e| anyhow!("{name}: {e}"))?),
            Err(ureq::Error::StatusCode(404)) if name.ends_with(".minisig") => Err(Fail::Unsigned),
            Err(e) => Err(anyhow!("{name}: {e}").into()),
        }
    };
    let sig = get("SHA256SUMS.minisig")?;
    let sums = get("SHA256SUMS")?;
    check_signature(&sums, &String::from_utf8_lossy(&sig), tag, foxy_updater::PUBLIC_KEY)?;
    let want = listed_hash(&String::from_utf8_lossy(&sums), file).ok_or(Fail::BadHash)?;

    let mut resp = agent.get(asset_url(tag, file)).call().map_err(|e| anyhow!("{file}: {e}"))?;
    let total = resp.body().content_length().unwrap_or(0);
    let mut body = resp.body_mut().with_config().limit(MAX_FILE).reader();
    let mut out = create_private(dest)?;
    let (mut got, mut shown, mut buf) = (0u64, 0u64, vec![0u8; 1 << 16]);
    loop {
        let n = body.read(&mut buf).map_err(|e| anyhow!("{file}: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).context("writing the download")?;
        got += n as u64;
        if total > 0 && got * 100 / total >= shown + 2 {
            shown = got * 100 / total;
            say(&format!("progress {shown}"));
        }
    }
    out.sync_all().context("writing the download")?;
    drop(out);
    let mut locked = open_locked(dest)?;
    let mut h = Sha256::new();
    std::io::copy(&mut locked, &mut h).context("reading the download")?;
    if hex(&h.finalize()) != want {
        return Err(Fail::BadHash);
    }
    Ok(locked)
}

fn apply(kind: Kind, version: &Version, file: &Path, lock: File, target: &Path, pid: u32) -> Result<(), Fail> {
    if kind == Kind::AppImage {
        return replace_appimage(file, lock, target);
    }
    say("ready");
    wait_exit(pid);
    let r = match kind {
        Kind::Installed => run_setup(file),
        _ => swap_portable(file, target),
    };
    drop(lock);
    let result = match &r {
        Ok(()) => format!("ok:{version}"),
        Err(f) => format!("fail:{}", f.code()),
    };
    let _ = std::process::Command::new(target.join(if cfg!(windows) { "foxy.exe" } else { "foxy" })).arg("--update-result").arg(result).spawn();
    r
}

#[cfg(unix)]
fn create_private(p: &Path) -> Result<File, Fail> {
    use std::os::unix::fs::OpenOptionsExt;
    Ok(fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(p).context("the download file")?)
}

#[cfg(windows)]
fn create_private(p: &Path) -> Result<File, Fail> {
    Ok(File::create(p).context("the download file")?)
}

#[cfg(windows)]
fn open_locked(p: &Path) -> Result<File, Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_SHARE_READ only: the setup program can still be started from it, nobody can rewrite it
    Ok(fs::OpenOptions::new().read(true).share_mode(1).open(p).context("the download file")?)
}

#[cfg(unix)]
fn open_locked(p: &Path) -> Result<File, Fail> {
    Ok(File::open(p).context("the download file")?)
}

#[cfg(unix)]
fn replace_appimage(file: &Path, _lock: File, target: &Path) -> Result<(), Fail> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).context("making the AppImage executable")?;
    // atomic; the running AppImage keeps its own (now unlinked) file
    fs::rename(file, target).with_context(|| format!("replacing {}", target.display()))?;
    say("done");
    Ok(())
}

#[cfg(windows)]
fn replace_appimage(_: &Path, _: File, _: &Path) -> Result<(), Fail> {
    Err(anyhow!("not on Windows").into())
}

#[cfg(windows)]
fn wait_exit(pid: u32) {
    use windows::Win32::{Foundation::CloseHandle, System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject}};
    // SAFETY: a handle we own, closed after the wait.
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, 120_000);
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(unix)]
fn wait_exit(_: u32) {}

/// The setup program, silently, elevated (Windows asks for permission). It stops the service, replaces the files
/// and starts the service again.
#[cfg(windows)]
fn run_setup(file: &Path) -> Result<(), Fail> {
    use windows::{
        Win32::{
            Foundation::{CloseHandle, ERROR_CANCELLED},
            System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
            UI::{Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW}, WindowsAndMessaging::SW_SHOWNORMAL},
        },
        core::{HRESULT, HSTRING, PCWSTR, w},
    };
    let path = HSTRING::from(file.as_os_str());
    // /NOLAUNCH=1: the app is started again from here, with the result
    let params = HSTRING::from("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /NOLAUNCH=1");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // errors come back here, not as Windows dialogs (Cancelled then means the UAC prompt only)
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(path.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: info and the strings it points to outlive the call; hProcess is closed below.
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            return Err(if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                anyhow!("administrator permission was declined").into()
            } else {
                anyhow!("starting the setup program: {e}").into()
            });
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        if code != 0 {
            return Err(anyhow!("the setup program failed (exit code {code})").into());
        }
    }
    Ok(())
}

#[cfg(unix)]
fn run_setup(_: &Path) -> Result<(), Fail> {
    Err(anyhow!("not on Linux").into())
}

/// Unpacks the zip next to the download and swaps its files into `dir`, keeping `data`. Every replaced file is kept as
/// `<name>.old` until all are in; any error puts the old ones back.
fn swap_portable(zip: &Path, dir: &Path) -> Result<(), Fail> {
    // the portable service exits with the app; until then its exe can't be opened for writing
    for name in ["foxy-service.exe", "foxy.exe", "foxy-probe.exe"] {
        let p = dir.join(name);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while p.exists() && fs::OpenOptions::new().write(true).open(&p).is_err() {
            if std::time::Instant::now() > deadline {
                return Err(anyhow!("{name} is still running").into());
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    let unpacked = zip.with_extension("d");
    let _ = fs::remove_dir_all(&unpacked);
    fs::create_dir_all(&unpacked).context("the unpack folder")?;
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join("tar.exe");
    let st = std::process::Command::new(tar).arg("-xf").arg(zip).arg("-C").arg(&unpacked).status().context("unpacking")?;
    if !st.success() {
        return Err(anyhow!("unpacking failed ({st})").into());
    }
    // the zip holds one folder, foxy-portable-<version>-<commit>-win-x64
    let mut tops = fs::read_dir(&unpacked).context("the unpacked zip")?.filter_map(|e| e.ok()).map(|e| e.path());
    let (Some(root), None) = (tops.next(), tops.next()) else { return Err(anyhow!("unexpected zip layout").into()) };
    if !root.join("portable").exists() || !root.join("foxy.exe").exists() {
        return Err(anyhow!("unexpected zip layout").into());
    }
    let mut files = Vec::new();
    list(&root, Path::new(""), &mut files).context("the unpacked zip")?;
    let r = swap(&root, dir, &files);
    let _ = fs::remove_dir_all(&unpacked);
    r
}

fn list(root: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in fs::read_dir(root.join(rel))? {
        let e = e?;
        let r = rel.join(e.file_name());
        if r == Path::new("data") {
            continue;
        }
        if e.file_type()?.is_dir() { list(root, &r, out)? } else { out.push(r) }
    }
    Ok(())
}

fn old(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".old");
    s.into()
}

fn swap(from: &Path, dir: &Path, files: &[PathBuf]) -> Result<(), Fail> {
    let mut done: Vec<&PathBuf> = Vec::new();
    let r = (|| -> anyhow::Result<()> {
        for rel in files {
            let dst = dir.join(rel);
            let _ = fs::remove_file(old(&dst));
            if dst.exists() {
                fs::rename(&dst, old(&dst)).with_context(|| format!("moving {} aside", rel.display()))?;
            }
            done.push(rel);
            if let Some(p) = dst.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(from.join(rel), &dst).with_context(|| format!("copying {}", rel.display()))?;
        }
        Ok(())
    })();
    for rel in done.iter().rev() {
        let dst = dir.join(rel);
        if r.is_ok() {
            let _ = fs::remove_file(old(&dst));
        } else {
            let _ = fs::remove_file(&dst);
            let _ = fs::rename(old(&dst), &dst);
        }
    }
    Ok(r?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_rolls_back_on_failure() {
        let base = std::env::temp_dir().join(format!("foxy-updater-test-{}", std::process::id()));
        let (from, dir) = (base.join("new"), base.join("app"));
        fs::create_dir_all(from.join("geo")).unwrap();
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(from.join("a.exe"), "new a").unwrap();
        fs::write(from.join("geo/g.dat"), "new g").unwrap();
        fs::write(dir.join("a.exe"), "old a").unwrap();
        fs::write(dir.join("data/keep"), "mine").unwrap();
        // a file missing from the unpacked folder fails the copy after a.exe was swapped
        let files = vec![PathBuf::from("a.exe"), PathBuf::from("missing.dll")];
        assert!(swap(&from, &dir, &files).is_err());
        assert_eq!(fs::read_to_string(dir.join("a.exe")).unwrap(), "old a");
        assert!(!old(&dir.join("a.exe")).exists() && !dir.join("missing.dll").exists());

        let mut files = Vec::new();
        list(&from, Path::new(""), &mut files).unwrap();
        swap(&from, &dir, &files).unwrap();
        assert_eq!(fs::read_to_string(dir.join("a.exe")).unwrap(), "new a");
        assert_eq!(fs::read_to_string(dir.join("geo/g.dat")).unwrap(), "new g");
        assert_eq!(fs::read_to_string(dir.join("data/keep")).unwrap(), "mine");
        assert!(!old(&dir.join("a.exe")).exists());
        fs::remove_dir_all(base).unwrap();
    }
}

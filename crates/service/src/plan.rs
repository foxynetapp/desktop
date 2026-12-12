//! Plan → engine documents: validate the typed plan, make sure its assets exist, call core's
//! generator. The service never edits config text.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use foxy_core::{
    assets::{AssetFormat, AssetRef, GeoAssets, GeoKind, sha256_hex},
    generate,
    plan::{ConnectPlan, Generated, Slots},
};

/// Caps on what a plan may carry (the pipe is a trust boundary).
const MAX_SERVERS: usize = 8;
const MAX_TEXT: usize = 256;

pub struct Env {
    /// The service's folder: bundled geo files live in `geo\`.
    pub install_dir: PathBuf,
    /// `%ProgramData%\Foxy\assets` (Linux: `/var/lib/foxy/assets`): content-addressed files the engines read.
    pub asset_dir: PathBuf,
    /// The engine DLLs: the install folder, or (portable) the hash-checked copies in the admin-only state folder.
    pub dll_dir: PathBuf,
}

impl Env {
    /// Xray resolves `ext:<file>:<tag>` against its asset location, which must be our asset folder.
    /// Call once at startup, before any engine thread runs (it sets a process environment variable).
    pub fn export_xray_asset_location(&self) {
        // SAFETY: called at startup, before other threads read the environment.
        unsafe { std::env::set_var("XRAY_LOCATION_ASSET", &self.asset_dir) };
    }

    pub fn from_exe() -> Result<Self> {
        let install_dir = std::env::current_exe()?.parent().context("exe folder")?.to_path_buf();
        #[cfg(windows)]
        let asset_dir = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join("Foxy").join("assets");
        #[cfg(not(windows))]
        let asset_dir = PathBuf::from("/var/lib/foxy/assets");
        Ok(Env { dll_dir: install_dir.clone(), install_dir, asset_dir })
    }

    /// Portable: assets in the run's private, admin-only state folder (`portable::state_dir`).
    pub fn portable(state_dir: &std::path::Path) -> Result<Self> {
        Ok(Env { asset_dir: state_dir.join("assets"), dll_dir: crate::portable::engine_dir(state_dir), ..Self::from_exe()? })
    }
}

/// Structural checks before anything reaches the generator; the generator then parses each server's
/// module data with its module.
// Limitation: no per-field module validation here (core has no pure `validate_plan`).
pub fn validate(plan: &ConnectPlan) -> Result<()> {
    if plan.servers.is_empty() || plan.servers.len() > MAX_SERVERS {
        bail!("plan has {} servers", plan.servers.len());
    }
    for s in &plan.servers {
        if s.name.len() > MAX_TEXT || s.name.chars().any(char::is_control) {
            bail!("bad server name");
        }
        if s.protocol.len() > 32 || !s.protocol.bytes().all(|b| b.is_ascii_lowercase() || b == b'-' || b.is_ascii_digit()) {
            bail!("bad protocol id");
        }
    }
    let st = &plan.settings;
    if st.socks_port == 0 || st.http_port == 0 {
        bail!("bad local ports");
    }
    Ok(())
}

/// One asset core asked for, at `<asset_dir>/<file_name>`. Bundled `.dat` files are copied from the
/// install folder; `.srs` rule sets are derived from them with core's converter. Both are hash-checked,
/// so a plan can't make the service write anything else.
pub fn ensure_asset(r: &AssetRef, geo: &GeoAssets, env: &Env) -> Result<()> {
    secure_dir(&env.asset_dir)?;
    let path = env.asset_dir.join(r.file_name());
    if std::fs::read(&path).is_ok_and(|b| sha256_hex(&b) == r.sha256) {
        return Ok(());
    }
    // the plan's geo file of `kind`: one the UI uploaded (a provider's, PutAsset) when it's there, else the bundled one
    let bundled = |kind: GeoKind| -> Result<Vec<u8>> {
        if let Some(d) = geo.dat(kind)
            && let Ok(b) = std::fs::read(env.asset_dir.join(d.file_name()))
            && sha256_hex(&b) == d.sha256
        {
            return Ok(b);
        }
        let p = env.install_dir.join("geo").join(format!("{}.dat", kind.prefix()));
        std::fs::read(&p).with_context(|| format!("bundled {}", p.display()))
    };
    let bytes = match r.format {
        AssetFormat::Dat => {
            let kind = [GeoKind::GeoIp, GeoKind::GeoSite]
                .into_iter()
                .find(|k| geo.dat(*k) == Some(r))
                .context("not one of the plan's geo files")?;
            bundled(kind)?
        }
        AssetFormat::Srs => {
            let s = geo.srs.iter().find(|s| &s.asset == r).context("not one of the plan's rule sets")?;
            foxy_core::geo::dat_to_srs(&bundled(s.kind)?, s.kind, &s.tag)?
        }
    };
    if sha256_hex(&bytes) != r.sha256 {
        bail!("asset {} is neither bundled nor uploaded (the app sends downloaded geo files before Connect)", r.file_name());
    }
    let tmp = env.asset_dir.join(format!("{}.tmp", r.file_name()));
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn sha_name(sha256: &str) -> Result<&str> {
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        bail!("not a lowercase SHA-256");
    }
    Ok(sha256)
}

/// Whether `<asset_dir>/<sha256>.dat` is there with that hash (`HasAsset`).
pub fn has_asset(asset_dir: &std::path::Path, sha256: &str) -> Result<bool> {
    let sha = sha_name(sha256)?;
    Ok(std::fs::read(asset_dir.join(format!("{sha}.dat"))).is_ok_and(|b| sha256_hex(&b) == sha))
}

/// One `PutAsset` chunk. Chunks come in order into `up`; the last one is hash-checked and stored as
/// `<asset_dir>/<sha256>.dat` (ACL'd folder, written through a temp file). `Ok(true)` once stored.
/// The bytes are only ever used where a plan's `AssetRef` names the same hash.
pub fn put_asset(asset_dir: &std::path::Path, up: &mut Option<(String, u64, Vec<u8>)>, sha256: String, offset: u64, total: u64, chunk: Vec<u8>) -> Result<bool> {
    let Some((sha, bytes)) = take_chunk(up, sha256, offset, total, chunk)? else { return Ok(false) };
    secure_dir(asset_dir)?;
    make_room(asset_dir, bytes.len() as u64)?;
    let path = asset_dir.join(format!("{sha}.dat"));
    let tmp = asset_dir.join(format!("{sha}.dat.tmp"));
    if let Err(e) = std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(true)
}

/// The asset folder holds at most this many uploaded or derived files and bytes: any pipe client may upload, so
/// the oldest go first (a plan whose file was evicted uploads it again on Connect).
const ASSET_DIR_FILES: usize = 16;
const ASSET_DIR_BYTES: u64 = 256 << 20;

fn make_room(asset_dir: &std::path::Path, incoming: u64) -> Result<()> {
    let mut files: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = std::fs::read_dir(asset_dir)?
        .flatten()
        .filter(|e| e.file_name().to_str().and_then(|n| n.split_once('.')).is_some_and(|(stem, _)| sha_name(stem).is_ok()))
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            Some((m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    let mut count = files.len();
    for (_, len, path) in files {
        if count < ASSET_DIR_FILES && total + incoming <= ASSET_DIR_BYTES {
            break;
        }
        std::fs::remove_file(&path)?;
        count -= 1;
        total -= len;
    }
    Ok(())
}

/// Adds a chunk to the upload; the whole, hash-checked asset once the last one is in.
fn take_chunk(up: &mut Option<(String, u64, Vec<u8>)>, sha256: String, offset: u64, total: u64, chunk: Vec<u8>) -> Result<Option<(String, Vec<u8>)>> {
    sha_name(&sha256)?;
    if total == 0 || total > foxy_ipc::MAX_ASSET {
        bail!("asset size {total} is outside 1..={}", foxy_ipc::MAX_ASSET);
    }
    if offset == 0 {
        // grows with the chunks: a client that sends one chunk and stalls holds only that
        *up = Some((sha256.clone(), total, Vec::new()));
    }
    let Some((sha, size, bytes)) = up.as_mut() else { bail!("an upload starts at offset 0") };
    if *sha != sha256 || *size != total || bytes.len() as u64 != offset || offset + chunk.len() as u64 > total {
        bail!("out-of-order asset chunk");
    }
    bytes.extend_from_slice(&chunk);
    if (bytes.len() as u64) < total {
        return Ok(None);
    }
    let (sha, _, bytes) = up.take().expect("checked");
    if sha256_hex(&bytes) != sha {
        bail!("the uploaded asset doesn't match its SHA-256");
    }
    Ok(Some((sha, bytes)))
}

#[cfg(test)]
mod asset_tests {
    use super::*;

    #[test]
    fn chunks_join_and_are_hash_checked() {
        let data = vec![7u8; 1000];
        let sha = sha256_hex(&data);
        let mut up = None;
        assert!(take_chunk(&mut up, sha.clone(), 0, 1000, data[..600].to_vec()).unwrap().is_none());
        // out of order
        assert!(take_chunk(&mut up.clone(), sha.clone(), 0 + 100, 1000, data[600..].to_vec()).is_err());
        assert_eq!(take_chunk(&mut up, sha.clone(), 600, 1000, data[600..].to_vec()).unwrap(), Some((sha.clone(), data.clone())));
        // a wrong hash, a bad name, an oversized total
        let mut up = None;
        assert!(take_chunk(&mut up, "0".repeat(64), 0, 1000, data.clone()).is_err());
        assert!(take_chunk(&mut None, "../x".into(), 0, 4, vec![0; 4]).is_err());
        assert!(take_chunk(&mut None, sha, 0, foxy_ipc::MAX_ASSET + 1, vec![]).is_err());
    }

    #[test]
    fn the_asset_folder_evicts_its_oldest_files() {
        let dir = std::env::temp_dir().join(format!("foxy-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..ASSET_DIR_FILES {
            std::fs::write(dir.join(format!("{:064x}.dat", i)), [0u8; 10]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        std::fs::write(dir.join("keep.txt"), b"not ours").unwrap();
        make_room(&dir, 10).unwrap();
        assert!(!dir.join(format!("{:064x}.dat", 0)).exists(), "the oldest goes");
        assert!(dir.join(format!("{:064x}.dat", 1)).exists() && dir.join("keep.txt").exists());
        make_room(&dir, ASSET_DIR_BYTES).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "only the foreign file stays");
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// Every asset of a plan (the e2e harness; the service answers core's NeedAssets one by one).
pub fn ensure_assets(plan: &ConnectPlan, env: &Env) -> Result<()> {
    secure_dir(&env.asset_dir)?;
    for r in plan.settings.geo.all() {
        ensure_asset(r, &plan.settings.geo, env)?;
    }
    Ok(())
}

/// Creates `dir` (the asset folder, the portable state folder) writable by the service alone, and refuses a link,
/// so a user can't pre-create it or redirect what the service writes.
#[cfg(windows)]
pub use crate::acl::secure_dir;

/// Creates `dir` (the asset folder) root-only (0700) and refuses a link or a folder someone else owns, so a user
/// can't pre-create it or redirect what the service writes.
#[cfg(not(windows))]
pub fn secure_dir(dir: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    std::fs::create_dir_all(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        bail!("{} isn't a plain folder", dir.display());
    }
    // SAFETY: plain libc call.
    if meta.uid() != unsafe { libc::geteuid() } {
        bail!("{} belongs to another account; remove it and start the service again", dir.display());
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Runtime slots for a plan whose first server speaks `protocol`.
pub fn slots(physical_if: &str, env: &Env, protocol: &str) -> Slots {
    Slots {
        l3_bridge: None,
        physical_if: Some(physical_if.to_string()),
        tunnel_if: crate::l3_adapter(protocol).map(str::to_string),
        tun_fd: None,
        // Engines read forward slashes fine on Windows; core joins with '/'.
        asset_dir: env.asset_dir.to_string_lossy().replace('\\', "/"),
        // filled by the session driver (resolve.rs) before each attempt
        ..Default::default()
    }
}

/// The first server's engine documents (the e2e harness; the service gets them from core's session).
pub fn generate(plan: &ConnectPlan, slots: &Slots) -> Result<Generated> {
    validate(plan)?;
    Ok(generate::generate(&plan.servers[0], &plan.settings, slots)?)
}


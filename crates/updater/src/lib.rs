//! Update checks shared by the app and foxy-updater: which release is newer than the running build, which of its
//! files fits this install, and whether a download matches the release's signed SHA256SUMS.
//! Manual only: nothing here runs unless the user presses Check for updates.

use std::path::Path;

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use sha2::{Digest, Sha256};

/// The running build: the release tag without its `v` (release.yml sets FOXY_VERSION), else Cargo's version.
pub const VERSION: &str = match option_env!("FOXY_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

pub const REPO: &str = "foxynetapp/desktop";

/// The release signing key, in minisign's format ("Ed", key id, Ed25519 public key). release.yml signs SHA256SUMS
/// with its private half (packaging/sign-sums.sh).
pub const PUBLIC_KEY: &str = "RWQsG2C061WhFtC7V8kPWY0Gq3jxBBvWrxTX3+J1D+RMq3MCG9/3bMgm";

/// A test build's release source (an HTTP folder: `releases.json`, `download/<tag>/<file>`); GitHub otherwise.
#[cfg(feature = "test-source")]
const TEST_SOURCE: Option<&str> = option_env!("FOXY_UPDATE_SOURCE");
#[cfg(not(feature = "test-source"))]
const TEST_SOURCE: Option<&str> = None;

pub fn releases_url() -> String {
    match TEST_SOURCE {
        Some(base) => format!("{base}/releases.json"),
        None => format!("https://api.github.com/repos/{REPO}/releases?per_page=30"),
    }
}

/// Built from the tag and file name, never taken from the API's answer.
pub fn asset_url(tag: &str, name: &str) -> String {
    match TEST_SOURCE {
        Some(base) => format!("{base}/download/{tag}/{name}"),
        None => format!("https://github.com/{REPO}/releases/download/{tag}/{name}"),
    }
}

pub fn release_page(tag: &str) -> String {
    format!("https://github.com/{REPO}/releases/tag/{tag}")
}

/// HTTPS only, except from a test build's source.
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(TEST_SOURCE.is_none())
        .user_agent(format!("foxy-desktop/{VERSION}"))
        .timeout_connect(Some(std::time::Duration::from_secs(15)))
        .build()
        .into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub assets: Vec<String>,
}

/// The newest release above `current`, from the GitHub releases API's JSON. A pre-release is offered only to a
/// pre-release build.
pub fn newest(json: &str, current: &str) -> Result<Option<Release>> {
    let cur = Version::parse(current).context("the running version")?;
    let list: serde_json::Value = serde_json::from_str(json).context("the release list")?;
    let mut best: Option<Release> = None;
    for r in list.as_array().context("the release list")? {
        if r["draft"].as_bool() == Some(true) {
            continue;
        }
        let Some(tag) = r["tag_name"].as_str().filter(|t| safe(t)) else { continue };
        let Ok(v) = Version::parse(tag.trim_start_matches('v')) else { continue };
        if (!v.pre.is_empty() && cur.pre.is_empty()) || v <= cur || best.as_ref().is_some_and(|b| b.version >= v) {
            continue;
        }
        let assets = r["assets"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str()).filter(|n| safe(n)).map(String::from).collect();
        best = Some(Release { tag: tag.into(), version: v, assets });
    }
    Ok(best)
}

/// Tag and file names go into URLs and paths: plain characters only.
pub fn safe(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Windows, installed by the setup program (Program Files, FoxyService).
    Installed,
    /// Windows, the portable zip.
    Portable,
    AppImage,
    /// .deb, .rpm, AUR, or a build that wasn't installed: updated by other means.
    Package,
}

impl Kind {
    /// This install, from the folder foxy runs from.
    pub fn detect(exe_dir: &Path) -> Kind {
        if cfg!(windows) {
            if exe_dir.join("portable").exists() {
                Kind::Portable
            } else if exe_dir.join("unins000.exe").exists() {
                Kind::Installed
            } else {
                Kind::Package
            }
        } else if std::env::var_os("APPIMAGE").is_some() {
            Kind::AppImage
        } else {
            Kind::Package
        }
    }

    /// The release file this install updates from; None for a package.
    pub fn asset(self, assets: &[String]) -> Option<&String> {
        let (start, end) = match self {
            Kind::Installed => ("foxy-setup-", "-win-x64.exe"),
            Kind::Portable => ("foxy-portable-", "-win-x64.zip"),
            Kind::AppImage => ("Foxy-", "-x86_64.AppImage"),
            Kind::Package => return None,
        };
        assets.iter().find(|a| a.starts_with(start) && a.ends_with(end))
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Installed => "installed",
            Kind::Portable => "portable",
            Kind::AppImage => "appimage",
            Kind::Package => "package",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        [Kind::Installed, Kind::Portable, Kind::AppImage, Kind::Package].into_iter().find(|k| k.name() == s)
    }
}

/// Why an update was refused or failed. `code()` and `parse()` carry it between foxy-updater and the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// The release has no SHA256SUMS.minisig.
    Unsigned,
    BadSignature,
    BadHash,
    Other(String),
}

impl Fail {
    pub fn code(&self) -> String {
        match self {
            Fail::Unsigned => "unsigned".into(),
            Fail::BadSignature => "signature".into(),
            Fail::BadHash => "hash".into(),
            Fail::Other(m) => format!("other {}", m.replace('\n', " ")),
        }
    }

    pub fn parse(s: &str) -> Fail {
        match s {
            "unsigned" => Fail::Unsigned,
            "signature" => Fail::BadSignature,
            "hash" => Fail::BadHash,
            s => Fail::Other(s.strip_prefix("other ").unwrap_or(s).into()),
        }
    }
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Fail {
        Fail::Other(format!("{e:#}"))
    }
}

/// Checks SHA256SUMS against its minisign signature (legacy Ed25519, unhashed) made by `key`, whose trusted comment
/// must name `tag`.
pub fn check_signature(sums: &[u8], minisig: &str, tag: &str, key: &str) -> Result<(), Fail> {
    let bad = || Fail::BadSignature;
    let pk = B64.decode(key.trim()).map_err(|_| bad())?;
    let lines: Vec<&str> = minisig.lines().collect();
    let [_, sig_line, trusted_line, global_line, ..] = lines[..] else { return Err(bad()) };
    let sig = B64.decode(sig_line.trim()).map_err(|_| bad())?;
    // "Ed" + key id + signature; "ED" (BLAKE2b-prehashed) isn't what release.yml makes
    if pk.len() != 42 || &pk[..2] != b"Ed" || sig.len() != 74 || &sig[..2] != b"Ed" || sig[2..10] != pk[2..10] {
        return Err(bad());
    }
    let vk = VerifyingKey::from_bytes(pk[10..].try_into().map_err(|_| bad())?).map_err(|_| bad())?;
    let s = Signature::from_slice(&sig[10..]).map_err(|_| bad())?;
    vk.verify_strict(sums, &s).map_err(|_| bad())?;
    let trusted = trusted_line.strip_prefix("trusted comment: ").ok_or_else(bad)?;
    let global = Signature::from_slice(&B64.decode(global_line.trim()).map_err(|_| bad())?).map_err(|_| bad())?;
    vk.verify_strict(&[&sig[10..], trusted.as_bytes()].concat(), &global).map_err(|_| bad())?;
    if trusted != format!("foxy-desktop {tag}") {
        return Err(bad());
    }
    Ok(())
}

/// `name`'s lowercase hex SHA-256 in a `sha256sum` listing (text or binary mode).
pub fn listed_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.split_once(' ')?;
        let file = file.strip_prefix(' ').or_else(|| file.strip_prefix('*'))?;
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hash.to_ascii_lowercase())
    })
}

pub fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUMS: &[u8] = include_bytes!("../tests/data/SHA256SUMS");
    const SIG: &str = include_str!("../tests/data/SHA256SUMS.minisig");
    const KEY: &str = include_str!("../tests/data/test-key.pub");

    #[test]
    fn signature_made_by_sign_sums_sh() {
        assert_eq!(check_signature(SUMS, SIG, "v9.9.9-test", KEY), Ok(()));
        // another release's tag, a changed list, another key
        assert_eq!(check_signature(SUMS, SIG, "v9.9.8", KEY), Err(Fail::BadSignature));
        let mut changed = SUMS.to_vec();
        changed[0] ^= 1;
        assert_eq!(check_signature(&changed, SIG, "v9.9.9-test", KEY), Err(Fail::BadSignature));
        assert_eq!(check_signature(SUMS, SIG, "v9.9.9-test", PUBLIC_KEY), Err(Fail::BadSignature));
        assert_eq!(check_signature(SUMS, "garbage", "v9.9.9-test", KEY), Err(Fail::BadSignature));
    }

    #[test]
    fn hashes_from_both_sha256sum_modes() {
        let sums = std::str::from_utf8(SUMS).unwrap();
        assert_eq!(listed_hash(sums, "foxy-setup-9.9.9-win-x64.exe").as_deref(), Some(sha256_hex(b"setup bytes").as_str()));
        assert_eq!(listed_hash(sums, "other.zip").as_deref(), Some("0".repeat(64).as_str()));
        assert_eq!(listed_hash(sums, "missing"), None);
    }

    #[test]
    fn picks_the_newest_fitting_release() {
        let json = r#"[
            {"tag_name":"v0.3.0-beta","draft":false,"assets":[{"name":"foxy-setup-0.3.0-win-x64.exe"}]},
            {"tag_name":"v0.2.0","draft":false,"assets":[{"name":"foxy-setup-0.2.0-win-x64.exe"},{"name":"foxy-portable-0.2.0-abc1234-win-x64.zip"},{"name":"Foxy-0.2.0-x86_64.AppImage"},{"name":"../evil"}]},
            {"tag_name":"v0.9.0","draft":true,"assets":[]},
            {"tag_name":"v0.1.5","draft":false,"assets":[]},
            {"tag_name":"../v9","draft":false,"assets":[]}
        ]"#;
        let r = newest(json, "0.1.5").unwrap().unwrap();
        assert_eq!((r.tag.as_str(), r.assets.len()), ("v0.2.0", 3));
        assert_eq!(Kind::Portable.asset(&r.assets).unwrap(), "foxy-portable-0.2.0-abc1234-win-x64.zip");
        assert_eq!(Kind::AppImage.asset(&r.assets).unwrap(), "Foxy-0.2.0-x86_64.AppImage");
        assert_eq!(Kind::Package.asset(&r.assets), None);
        // a pre-release build is offered pre-releases
        assert_eq!(newest(json, "0.1.5-beta").unwrap().unwrap().tag, "v0.3.0-beta");
        assert_eq!(newest(json, "0.3.0-beta").unwrap(), None);
        assert_eq!(newest(json, "0.2.0").unwrap(), None);
    }

    #[test]
    fn fail_codes_round_trip() {
        for f in [Fail::Unsigned, Fail::BadSignature, Fail::BadHash, Fail::Other("no network".into())] {
            assert_eq!(Fail::parse(&f.code()), f);
        }
    }
}

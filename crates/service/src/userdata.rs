//! `foxy-service remove-user-data`: the uninstaller's "also remove my settings". It runs elevated, and the elevated
//! account may not be the one that uses Foxy (an administrator approving UAC for a standard user), so the folder is
//! the one of the user signed in to this process's session, found by SID through ProfileList, never the caller's
//! own `%LOCALAPPDATA%`. Without a signed-in user (session 0, SSH), nothing is removed.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::{Authorization::ConvertSidToStringSidW, LookupAccountNameW, PSID, SID_NAME_USE},
        System::{
            Registry::{HKEY, HKEY_LOCAL_MACHINE, HKEY_USERS, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW},
            RemoteDesktop::{ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_INFO_CLASS, WTSDomainName, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName},
            Threading::GetCurrentProcessId,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

pub fn remove() -> Result<()> {
    let dir = folder()?;
    let meta = match std::fs::symlink_metadata(&dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("{} isn't there", dir.display());
            return Ok(());
        }
        Err(e) => return Err(e).with_context(|| dir.display().to_string()),
    };
    // the folder is the user's own: a link there must not lead an elevated delete somewhere else
    use std::os::windows::fs::MetadataExt;
    if meta.file_attributes() & 0x400 != 0 || !meta.is_dir() {
        bail!("{} is a link or not a folder: left as it is", dir.display());
    }
    std::fs::remove_dir_all(&dir).with_context(|| dir.display().to_string())?;
    println!("removed {}", dir.display());
    Ok(())
}

/// `<the session user's Local AppData>\Foxy`.
fn folder() -> Result<PathBuf> {
    let mut session = 0u32;
    // SAFETY: plain out-parameter.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }.context("session")?;
    if session == 0 {
        bail!("no signed-in user in this session");
    }
    let (user, domain) = (session_text(session, WTSUserName)?, session_text(session, WTSDomainName)?);
    if user.is_empty() {
        bail!("no signed-in user in this session");
    }
    let sid = sid_of(&format!("{domain}\\{user}"))?;
    let profile = reg(HKEY_LOCAL_MACHINE, &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"), "ProfileImagePath", false)?
        .context("no profile for the signed-in user")?;
    let profile = PathBuf::from(profile);
    // the user's hive is loaded while they're signed in; its value is unexpanded (%USERPROFILE% is theirs, not ours)
    let local = match reg(HKEY_USERS, &format!(r"{sid}\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders"), "Local AppData", true)? {
        None => profile.join("AppData").join("Local"),
        Some(v) => expand(&v, &profile)?,
    };
    Ok(local.join("Foxy"))
}

/// `%USERPROFILE%\…` against the user's profile, or an absolute path; anything else isn't guessed at.
fn expand(v: &str, profile: &Path) -> Result<PathBuf> {
    const VAR: &str = "%USERPROFILE%";
    if v.len() >= VAR.len() && v[..VAR.len()].eq_ignore_ascii_case(VAR) {
        return Ok(profile.join(v[VAR.len()..].trim_start_matches('\\')));
    }
    if v.contains('%') || !Path::new(v).is_absolute() {
        bail!("can't place the user's Local AppData ({v})");
    }
    Ok(PathBuf::from(v))
}

fn session_text(session: u32, class: WTS_INFO_CLASS) -> Result<String> {
    let mut buf = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: WTS allocates `buf`; it is read once and freed.
    unsafe {
        WTSQuerySessionInformationW(Some(WTS_CURRENT_SERVER_HANDLE), session, class, &mut buf, &mut bytes).context("session user")?;
        let s = buf.to_string().unwrap_or_default();
        WTSFreeMemory(buf.0 as _);
        Ok(s)
    }
}

fn sid_of(account: &str) -> Result<String> {
    let name = HSTRING::from(account);
    let (mut sid_len, mut dom_len, mut kind) = (0u32, 0u32, SID_NAME_USE::default());
    // SAFETY: the first call only sizes the buffers; the second fills them.
    unsafe {
        let _ = LookupAccountNameW(PCWSTR::null(), &name, None, &mut sid_len, None, &mut dom_len, &mut kind);
        let mut sid = vec![0u8; sid_len as usize];
        let mut dom = vec![0u16; dom_len as usize];
        LookupAccountNameW(PCWSTR::null(), &name, Some(PSID(sid.as_mut_ptr() as _)), &mut sid_len, Some(PWSTR(dom.as_mut_ptr())), &mut dom_len, &mut kind)
            .with_context(|| format!("account {account}"))?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(PSID(sid.as_mut_ptr() as _), &mut text).context("SID")?;
        let s = text.to_string().unwrap_or_default();
        let _ = LocalFree(Some(HLOCAL(text.0 as _)));
        Ok(s)
    }
}

/// A string value, or None when the key or value isn't there.
fn reg(root: HKEY, key: &str, value: &str, raw: bool) -> Result<Option<String>> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | if raw { RRF_NOEXPAND } else { Default::default() };
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: buf is writable for `len` bytes.
    let rc = unsafe { RegGetValueW(root, &key, &value, flags, None, Some(buf.as_mut_ptr() as _), Some(&mut len)) };
    if rc.is_err() {
        return if rc.0 == 2 { Ok(None) } else { bail!("registry {key}\\{value}: {rc:?}") };
    }
    let n = (len as usize / 2).saturating_sub(1);
    Ok(Some(String::from_utf16_lossy(&buf[..n])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_only_the_users_own_profile() {
        let p = Path::new(r"C:\Users\ann");
        assert_eq!(expand(r"%USERPROFILE%\AppData\Local", p).unwrap(), PathBuf::from(r"C:\Users\ann\AppData\Local"));
        assert_eq!(expand(r"%userprofile%\x", p).unwrap(), PathBuf::from(r"C:\Users\ann\x"));
        assert_eq!(expand(r"D:\Data\ann", p).unwrap(), PathBuf::from(r"D:\Data\ann"));
        assert!(expand(r"%LOCALAPPDATA%", p).is_err());
        assert!(expand(r"relative", p).is_err());
    }
}

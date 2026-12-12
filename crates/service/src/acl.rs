//! Windows folder ACLs: the service's own folders (assets, portable state) SYSTEM/Administrators-only, and the
//! logs folder readable by each account that ran Foxy.

use anyhow::{Result, bail};

/// SYSTEM and Administrators: full control (inherited by files and subfolders).
const ADMIN_ONLY: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// The logs folder's DACL: [`ADMIN_ONLY`] plus read and list (FILE_GENERIC_READ | FILE_GENERIC_EXECUTE, inherited by
/// files) for each account that ran Foxy (string SIDs, see [`grant_read`]). Never all Users.
pub fn logs_sddl(users: &[String]) -> String {
    let mut s = ADMIN_ONLY.to_string();
    for u in users.iter().filter(|u| is_user_sid(u)) {
        s.push_str(&format!("(A;OICI;0x1200a9;;;{u})"));
    }
    s
}

/// A plain account SID (`S-1-5-21-…`, an Entra ID `S-1-12-1-…`), not SYSTEM, a group alias or anything that could
/// break out of an SDDL ACE.
pub fn is_user_sid(s: &str) -> bool {
    (s.starts_with("S-1-5-21-") || s.starts_with("S-1-12-1-")) && s[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

/// The account SIDs a DACL in SDDL form grants (its allow ACEs for [`is_user_sid`] SIDs), in order, once each.
pub fn granted_users(sddl: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for ace in sddl.split('(').skip(1).filter_map(|a| a.split(')').next()) {
        let f: Vec<&str> = ace.split(';').collect();
        if f.len() == 6 && f[0] == "A" && is_user_sid(f[5]) && !out.iter().any(|u| u == f[5]) {
            out.push(f[5].to_string());
        }
    }
    out
}

/// The DACL of `dir` as SDDL.
pub fn dacl_sddl(dir: &std::path::Path) -> Result<String> {
    use windows::{
        Win32::{
            Foundation::{HLOCAL, LocalFree},
            Security::{
                Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT},
                DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            },
        },
        core::{HSTRING, PWSTR},
    };
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let mut text = PWSTR::null();
    // SAFETY: out-pointers are valid; both buffers are LocalAlloc'd by the API and freed here.
    unsafe {
        GetNamedSecurityInfoW(&HSTRING::from(dir.as_os_str()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, None, None, &mut sd).ok()?;
        let r = ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut text, None);
        LocalFree(Some(HLOCAL(sd.0)));
        r?;
        let s = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(s?)
    }
}

/// Lets account `sid` (taken from a pipe client's token, never from a message) read the logs folder `dir`, unless
/// its DACL already does. The ACL is the only record of who was granted.
pub fn grant_read(dir: &std::path::Path, sid: &str) -> Result<()> {
    anyhow::ensure!(is_user_sid(sid), "not an account SID");
    // the built-in Administrator is in Administrators, which has full access (and Windows writes it back as `LA`)
    if sid.ends_with("-500") {
        return Ok(());
    }
    // read-modify-write of the DACL: one at a time across the pipe threads
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut users = granted_users(&dacl_sddl(dir)?);
    if users.iter().any(|u| u == sid) {
        return Ok(());
    }
    users.push(sid.to_string());
    protect(dir, &logs_sddl(&users))
}

/// The account (string SID) process `pid` runs as.
// Limitation: the pid is looked up again after the image check (pid reuse in between); no gain for an attacker, who can
// just run foxy.exe.
pub fn process_user(pid: u32) -> Result<String> {
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
            Security::{Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
            System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        core::PWSTR,
    };
    // SAFETY: handles are closed below; the buffer is sized by the first GetTokenInformation call.
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let mut token = HANDLE::default();
        let r = OpenProcessToken(proc, TOKEN_QUERY, &mut token);
        let _ = CloseHandle(proc);
        r?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len);
        let _ = CloseHandle(token);
        r?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let s = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(s?)
    }
}

/// Creates the asset folder admin/SYSTEM-only and refuses a junction or symlink, so a user can't
/// pre-create it or redirect what SYSTEM writes.
pub fn secure_dir(dir: &std::path::Path) -> Result<()> {
    secure_dir_with(dir, ADMIN_ONLY)
}

/// [`secure_dir`] with another protected DACL (`sddl`), e.g. [`logs_sddl`]. Never one that lets users write.
pub fn secure_dir_with(dir: &std::path::Path, sddl: &str) -> Result<()> {
    use windows::{
        Win32::{
            Foundation::{HLOCAL, LocalFree},
            Security::{
                Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
                PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
            },
            Storage::FileSystem::CreateDirectoryW,
        },
        core::HSTRING,
    };
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !dir.exists() {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid SDDL; sd is freed after use.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(sddl),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            };
            let r = CreateDirectoryW(&HSTRING::from(dir.as_os_str()), Some(&sa));
            LocalFree(Some(HLOCAL(sd.0)));
            r?;
        }
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        bail!("{} isn't a plain folder", dir.display());
    }
    // A folder a user pre-created (here or its parent) is theirs to swap for a junction: refuse it. Ours gets its
    // protected SYSTEM/Administrators-only DACL back, whatever was done to it since.
    for d in [Some(dir), dir.parent()].into_iter().flatten() {
        if !owned_by_system(d)? {
            bail!("{} isn't owned by SYSTEM or Administrators; remove it and start the service again", d.display());
        }
    }
    protect(dir, sddl)
}

fn owned_by_system(path: &std::path::Path) -> Result<bool> {
    use windows::{
        Win32::{
            Foundation::{HLOCAL, LocalFree},
            Security::{
                Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT},
                IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, WinBuiltinAdministratorsSid,
                WinLocalSystemSid,
            },
        },
        core::HSTRING,
    };
    let (mut owner, mut sd) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: out-pointers are valid; `owner` points into `sd`, which is freed after the checks.
    unsafe {
        GetNamedSecurityInfoW(&HSTRING::from(path.as_os_str()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, &mut sd).ok()?;
        let ok = IsWellKnownSid(owner, WinLocalSystemSid).as_bool() || IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool();
        LocalFree(Some(HLOCAL(sd.0)));
        Ok(ok)
    }
}

/// Re-applies the folder's protected DACL.
fn protect(dir: &std::path::Path, sddl: &str) -> Result<()> {
    use windows::{
        Win32::{
            Foundation::{HLOCAL, LocalFree},
            Security::{
                ACL, Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW},
                DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            },
        },
        core::{BOOL, HSTRING},
    };
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid SDDL; the DACL points into `sd`, freed after use.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None)?;
        let (mut present, mut defaulted) = (BOOL::default(), BOOL::default());
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let r = GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted).map_err(anyhow::Error::from).and_then(|()| {
            SetNamedSecurityInfoW(&HSTRING::from(dir.as_os_str()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, None, None, Some(dacl), None)
                .ok()
                .map_err(anyhow::Error::from)
        });
        LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_dacl_grants_only_admins_and_foxy_accounts() {
        let me = "S-1-5-21-1004336348-1177238915-682003330-1001".to_string();
        assert_eq!(logs_sddl(&[]), "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
        let s = logs_sddl(&[me.clone(), "S-1-12-1-1-2-3-4".into(), "BU".into(), "S-1-5-32-545".into(), "S-1-5-21-1)(A;;FA;;;WD".into()]);
        assert_eq!(s, format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;{me})(A;OICI;0x1200a9;;;S-1-12-1-1-2-3-4)"));
        assert!(!s.contains("BU") && !s.contains("WD") && !s.contains("545"));
        // read back as Windows renders it: aliases, other masks, duplicates
        let back = format!("D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;FRFX;;;{me})(A;OICI;0x1200a9;;;{me})(D;OICI;FA;;;S-1-5-21-9-9-9-500)");
        assert_eq!(granted_users(&back), vec![me.clone()]);
        assert_eq!(granted_users(&logs_sddl(&[me.clone()])), vec![me]);
        assert!(!is_user_sid("S-1-5-18") && !is_user_sid("S-1-5-21-1;x"));
    }

    /// The Win32 part on a folder this (unprivileged) test owns: the owner may always rewrite the DACL.
    #[test]
    fn grant_read_adds_the_account_once() {
        let dir = std::env::temp_dir().join(format!("foxy-logs-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("foxy.log"), "x").unwrap();
        let me = process_user(std::process::id()).unwrap();
        assert!(is_user_sid(&me), "{me}");
        protect(&dir, &logs_sddl(&[])).unwrap();
        assert!(granted_users(&dacl_sddl(&dir).unwrap()).is_empty());
        grant_read(&dir, &me).unwrap();
        grant_read(&dir, &me).unwrap();
        if me.ends_with("-500") {
            // the built-in Administrator (CI runners) gets no entry: it has full access through Administrators
            assert!(granted_users(&dacl_sddl(&dir).unwrap()).is_empty());
            protect(&dir, &format!("D:P(A;OICI;FA;;;{me})")).unwrap();
            return std::fs::remove_dir_all(&dir).unwrap();
        }
        assert_eq!(granted_users(&dacl_sddl(&dir).unwrap()), vec![me.clone()]);
        // the existing file inherits it
        assert!(std::fs::read_to_string(dir.join("foxy.log")).is_ok());
        assert!(std::fs::write(dir.join("foxy.log"), "y").is_err());
        protect(&dir, &format!("D:P(A;OICI;FA;;;{me})")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

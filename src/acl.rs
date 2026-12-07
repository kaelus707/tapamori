//! Owner-only data files: a protected DACL granting full access to the current user, SYSTEM and
//! Administrators and inheriting nothing from the folder, so other Windows accounts cannot read the pairing
//! tokens, the pairing code or TOML credentials even when the install folder is shared.
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// Creates `path` afresh for writing, owner-only before the caller writes a byte. A failed ACL is logged
/// once and the file is still returned.
pub fn create(path: &Path) -> io::Result<File> {
    let (file, acl) = create_unlogged(path)?;
    if let Err(error) = acl {
        warn(path, &error);
    }
    Ok(file)
}

/// `create` that returns the ACL result instead of logging it (the log file cannot log while locked).
pub fn create_unlogged(path: &Path) -> io::Result<(File, io::Result<()>)> {
    // A new file is always ours, so as owner we may set its DACL even if someone planted one at this name.
    let _ = fs::remove_file(path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // No sharing until the DACL is set, so no other account can hold a handle opened under the folder's ACL.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    let exclusive = options.open(path)?;
    let acl = restrict(path);
    drop(exclusive);
    // Reopened with normal sharing so the log stays readable while Tapamori runs.
    Ok((OpenOptions::new().write(true).open(path)?, acl))
}

/// Empties an existing file in place, for the log whose old copy a viewer without delete sharing keeps alive.
/// Only a plain file owned by an account its DACL trusts is touched, and only once it is owner-only again.
/// Hard links need no check: NTFS lets a co-user hard-link only to a file they can already write.
#[cfg(windows)]
pub fn truncate_owned(path: &Path) -> io::Result<File> {
    truncate_checked(path, windows_acl::owner_trusted)
}

#[cfg(windows)]
fn truncate_checked(path: &Path, owner_ok: impl Fn(&File) -> io::Result<bool>) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    // A symlink or junction is opened itself, never followed, and refused below. The checks read the handle,
    // not the name, so nothing can be swapped in between them and the truncation.
    let file = OpenOptions::new().write(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !owner_ok(&file)? {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a plain file of this account"));
    }
    restrict(path)?;
    file.set_len(0)?;
    Ok(file)
}

/// Reads a secret file only if it is a plain file (no link followed) owned by an account its DACL trusts, so a
/// file another local account planted under the folder's ACL is refused.
#[cfg(windows)]
pub fn read_owned(path: &Path) -> io::Result<String> {
    read_checked(path, windows_acl::owner_trusted)
}

#[cfg(windows)]
fn read_checked(path: &Path, owner_ok: impl Fn(&File) -> io::Result<bool>) -> io::Result<String> {
    use std::io::Read;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let mut file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !owner_ok(&file)? {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a plain file of this account"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// Restricts a file that already exists; a missing file is fine.
pub fn restrict_existing(path: &Path) {
    if let Err(error) = restrict_if_present(path) {
        warn(path, &error);
    }
}

fn restrict_if_present(path: &Path) -> io::Result<()> {
    // SetFileSecurityW fails through windows::core::Error, so the code is an HRESULT (0x80070002), not Win32 2.
    const MISSING: [i32; 4] = [2, 3, 0x8007_0002_u32 as i32, 0x8007_0003_u32 as i32];
    match restrict(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound && !error.raw_os_error().is_some_and(|c| MISSING.contains(&c)) => {
            Err(error)
        }
        _ => Ok(()),
    }
}

static WARNED: AtomicBool = AtomicBool::new(false);

fn warn(path: &Path, error: &io::Error) {
    if !WARNED.swap(true, Ordering::Relaxed) {
        // File name only: the folder path can carry the account name.
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        logln!("[acl] could not make {name} private to this Windows account ({error}); other accounts may read it");
    }
}

#[cfg(not(windows))]
pub fn restrict(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub use windows_acl::{restrict, same_user};

#[cfg(windows)]
mod windows_acl {
    use std::{
        io,
        mem::size_of,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        path::Path,
    };
    use windows::{
        core::{BOOL, PCWSTR},
        Win32::{
            Foundation::{CloseHandle, HANDLE},
            Security::{
                AddAccessAllowedAce, CreateWellKnownSid, EqualSid, GetKernelObjectSecurity, GetLengthSid,
                GetSecurityDescriptorOwner, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
                SetFileSecurityW, SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenUser,
                WinBuiltinAdministratorsSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION,
                DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_DESCRIPTOR,
                SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, WELL_KNOWN_SID_TYPE,
            },
            System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };

    // Not in the enabled windows features (Storage_FileSystem, System_SystemServices).
    pub(super) const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

    /// Replaces the file's DACL with a protected one: current user, SYSTEM and Administrators, Full.
    pub fn restrict(path: &Path) -> io::Result<()> {
        let sids = sids()?;
        // ACCESS_ALLOWED_ACE ends in the first DWORD of the SID.
        let ace_base = size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>();
        let acl_len = size_of::<ACL>() + sids.iter().map(|sid| ace_base + sid.len()).sum::<usize>();
        let mut acl = vec![0u32; acl_len.div_ceil(4)]; // u32 storage: an ACL must be DWORD-aligned
        let acl = acl.as_mut_ptr().cast::<ACL>();
        let mut sd = SECURITY_DESCRIPTOR::default();
        let psd = PSECURITY_DESCRIPTOR((&raw mut sd).cast());
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            InitializeAcl(acl, acl_len as u32, ACL_REVISION)?;
            for sid in &sids {
                AddAccessAllowedAce(acl, ACL_REVISION, FILE_ALL_ACCESS, PSID(sid.as_ptr() as _))?;
            }
            InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION)?;
            SetSecurityDescriptorDacl(psd, true, Some(acl), false)?;
            SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED)?;
            SetFileSecurityW(PCWSTR(wide.as_ptr()), DACL_SECURITY_INFORMATION, psd).ok()?;
        }
        Ok(())
    }

    /// Whether the open file's owner is one of `sids()`. An elevated run owns its files as Administrators, and a
    /// co-user cannot make any of these accounts the owner of a file they plant.
    pub(super) fn owner_trusted(file: &std::fs::File) -> io::Result<bool> {
        let mut buffer = [0u64; 64]; // u64 storage for alignment; an owner-only descriptor is far smaller
        let psd = PSECURITY_DESCRIPTOR(buffer.as_mut_ptr().cast());
        let (mut owner, mut defaulted, mut needed) = (PSID::default(), BOOL::default(), 0);
        unsafe {
            let handle = HANDLE(file.as_raw_handle());
            GetKernelObjectSecurity(handle, OWNER_SECURITY_INFORMATION.0, Some(psd), size_of_val(&buffer) as u32, &mut needed)?;
            GetSecurityDescriptorOwner(psd, &mut owner, &mut defaulted)?;
            Ok(!owner.0.is_null() && sids()?.iter().any(|sid| EqualSid(owner, PSID(sid.as_ptr() as _)).is_ok()))
        }
    }

    /// The SIDs granted access, in ACE order: current user, SYSTEM, Administrators.
    pub(super) fn sids() -> io::Result<[Vec<u8>; 3]> {
        Ok([user_sid()?, well_known(WinLocalSystemSid)?, well_known(WinBuiltinAdministratorsSid)?])
    }

    fn user_sid() -> io::Result<Vec<u8>> {
        // SAFETY: the pseudo handle of the current process is always valid.
        unsafe { process_user_sid(GetCurrentProcess()) }
    }

    /// Whether process `pid` runs as this process's Windows account.
    pub fn same_user(pid: u32) -> bool {
        // SAFETY: the process handle is checked, used for one token query and closed.
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let sid = process_user_sid(process);
            let _ = CloseHandle(process);
            sid.is_ok_and(|sid| user_sid().is_ok_and(|own| own == sid))
        }
    }

    /// SAFETY: `process` must be a valid process handle with query access.
    unsafe fn process_user_sid(process: HANDLE) -> io::Result<Vec<u8>> {
        // TOKEN_USER plus a SID of at most SECURITY_MAX_SID_SIZE bytes; u64 storage for the pointer's alignment.
        let mut buffer = [0u64; 16];
        let mut len = 0;
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
            let result = GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                size_of_val(&buffer) as u32,
                &mut len,
            );
            let _ = CloseHandle(token);
            result?;
            let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            Ok(std::slice::from_raw_parts(sid.0.cast::<u8>(), GetLengthSid(sid) as usize).to_vec())
        }
    }

    fn well_known(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Vec<u8>> {
        let mut sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut len = SECURITY_MAX_SID_SIZE;
        unsafe { CreateWellKnownSid(kind, None, Some(PSID(sid.as_mut_ptr().cast())), &mut len)? };
        sid.truncate(len as usize);
        Ok(sid)
    }
}

/// Asserts that `path` carries exactly the owner-only protected DACL.
#[cfg(all(test, windows))]
pub fn assert_private(path: &Path) {
    use std::{mem::size_of, os::windows::ffi::OsStrExt};
    use windows::{
        core::PCWSTR,
        Win32::Security::{
            GetAce, GetFileSecurityW, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, ACCESS_ALLOWED_ACE,
            ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
        },
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buffer = vec![0u64; 512];
    let mut needed = 0;
    let psd = PSECURITY_DESCRIPTOR(buffer.as_mut_ptr().cast());
    let expected = windows_acl::sids().unwrap();
    unsafe {
        let info = DACL_SECURITY_INFORMATION.0;
        GetFileSecurityW(PCWSTR(wide.as_ptr()), info, Some(psd), (buffer.len() * 8) as u32, &mut needed)
            .ok()
            .unwrap();
        let (mut control, mut revision) = (0u16, 0u32);
        GetSecurityDescriptorControl(psd, &mut control, &mut revision).unwrap();
        assert_ne!(control & SE_DACL_PROTECTED.0, 0, "DACL must not inherit from the folder");
        let (mut present, mut defaulted) = (Default::default(), Default::default());
        let mut acl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorDacl(psd, &mut present, &mut acl, &mut defaulted).unwrap();
        assert!(present.as_bool() && !acl.is_null());
        assert_eq!((*acl).AceCount, 3);
        for (index, sid) in expected.iter().enumerate() {
            let mut ace = std::ptr::null_mut();
            GetAce(acl, index as u32, &mut ace).unwrap();
            let ace = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            assert_eq!((ace.Header.AceType, ace.Header.AceFlags), (0, 0), "allow ACE, not inherited");
            assert_eq!(ace.Mask, windows_acl::FILE_ALL_ACCESS);
            let start = (&raw const ace.SidStart).cast::<u8>();
            let len = ace.Header.AceSize as usize - (size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>());
            assert_eq!(std::slice::from_raw_parts(start, len), sid.as_slice());
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tapamori-acl-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn read_checked_refuses_an_untrusted_owner() {
        let dir = temp_dir();
        let path = dir.join("key");
        fs::write(&path, "secret").unwrap();
        assert_eq!(read_checked(&path, |_| Ok(true)).unwrap(), "secret");
        assert_eq!(read_checked(&path, |_| Ok(false)).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(read_owned(&path).unwrap(), "secret"); // our own file passes the real check
    }

    #[test]
    fn restrict_sets_a_protected_owner_only_dacl() {
        let dir = temp_dir();
        let path = dir.join("secret.json");
        fs::write(&path, "x").unwrap();
        restrict(&path).unwrap();
        assert_private(&path);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_file_is_skipped_not_an_error() {
        let dir = temp_dir();
        restrict_if_present(&dir.join("tapamori.toml.tmp")).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn create_is_private_and_replaces_a_planted_file() {
        let dir = temp_dir();
        let path = dir.join("secret.tmp");
        fs::write(&path, "planted").unwrap();
        let (mut file, acl) = create_unlogged(&path).unwrap();
        acl.unwrap();
        io::Write::write_all(&mut file, b"new").unwrap();
        drop(file);
        assert_private(&path);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn truncate_owned_empties_our_file_and_makes_it_private() {
        let dir = temp_dir();
        let path = dir.join("tapamori.log");
        fs::write(&path, "old").unwrap();
        drop(truncate_owned(&path).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        assert_private(&path);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn truncate_refuses_a_file_of_another_owner() {
        let dir = temp_dir();
        let path = dir.join("tapamori.log");
        fs::write(&path, "theirs").unwrap();
        let error = truncate_checked(&path, |_| Ok(false)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "creating a symlink needs Developer Mode or elevation; run by hand"]
    fn truncate_does_not_follow_a_symlink() {
        let dir = temp_dir();
        let (target, link) = (dir.join("target.txt"), dir.join("tapamori.log"));
        fs::write(&target, "keep").unwrap();
        std::os::windows::fs::symlink_file(&target, &link).expect("symlinks need Developer Mode or elevation");
        assert!(truncate_owned(&link).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        fs::remove_dir_all(dir).unwrap();
    }
}

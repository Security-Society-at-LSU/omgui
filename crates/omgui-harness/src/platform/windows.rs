use std::ffi::OsString;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

#[cfg(test)]
use omgui_util_api::error::{Errc, Result};
#[cfg(test)]
use windows_sys::Win32::Security::SECURITY_WORLD_SID_AUTHORITY;
#[cfg(test)]
use windows_sys::Win32::System::SystemServices::SECURITY_WORLD_RID;
#[cfg(test)]
use windows_sys::Win32::Storage::FileSystem::FILE_ADD_SUBDIRECTORY;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GENERIC_ALL, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GetSecurityInfo, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID,
    TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, AllocateAndInitializeSid, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, FreeSid, GetAce,
    GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation, INHERIT_ONLY_ACE, InitializeSecurityDescriptor,
    IsWellKnownSid, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SECURITY_NT_AUTHORITY, SE_DACL_PROTECTED, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, TOKEN_QUERY, TOKEN_USER, TokenUser,
    WinBuiltinAdministratorsSid, WinCreatorOwnerSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, CreateFileW, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    OPEN_EXISTING, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub(crate) use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Registry::{KEY_READ, KEY_WOW64_64KEY, RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX64, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

pub(crate) fn reparse_point(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

pub(crate) fn reparse_components(path: &Path) -> bool {
    path.ancestors().any(|part| !part.as_os_str().is_empty() && reparse_point(part))
}

pub(crate) fn program_files() -> Option<PathBuf> {
    known_folder(&FOLDERID_ProgramFilesX64).or_else(|| known_folder(&FOLDERID_ProgramFiles))
}

pub(crate) fn program_data() -> Option<PathBuf> {
    #[cfg(any(test, feature = "testing"))]
    if let Some(path) = test_env_dir("OMGUI_TEST_PROGRAM_DATA") {
        return Some(path);
    }
    known_folder(&FOLDERID_ProgramData)
}

#[cfg(any(test, feature = "testing"))]
fn test_env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut ptr: *mut u16 = null_mut();
    if unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, null_mut(), &mut ptr) } != 0 || ptr.is_null() {
        return None;
    }
    let mut len = 0;
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    let path = PathBuf::from(OsString::from_wide(unsafe { std::slice::from_raw_parts(ptr, len) }));
    unsafe { CoTaskMemFree(ptr.cast::<std::ffi::c_void>()) };
    Some(path)
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

pub(crate) fn registry_value_exists(hive: HKEY, subkey: &str, name: &str) -> io::Result<bool> {
    let key = wide_str(subkey);
    let mut handle: HKEY = null_mut();
    let result = unsafe { RegOpenKeyExW(hive, key.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut handle) };
    if result == ERROR_FILE_NOT_FOUND || result == ERROR_PATH_NOT_FOUND {
        return Ok(false);
    }
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let key = RegKey(handle);
    let name = wide_str(name);
    let mut kind = 0u32;
    let mut size = 0u32;
    let result = unsafe { RegQueryValueExW(key.0, name.as_ptr(), null(), &mut kind, null_mut(), &mut size) };
    match result {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

struct Acl(*mut ACL);

impl Drop for Acl {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0.cast::<std::ffi::c_void>()) };
    }
}

struct Sd(PSECURITY_DESCRIPTOR);

impl Drop for Sd {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0.cast::<std::ffi::c_void>()) };
    }
}

struct UserSid(Vec<usize>);

impl UserSid {
    fn current() -> io::Result<Self> {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut needed = 0u32;
        unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
        if unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, buffer.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(buffer))
    }

    fn ptr(&self) -> PSID {
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

fn user_acl(sid: &UserSid, inheritance: u32) -> io::Result<Acl> {
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: SET_ACCESS,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: sid.ptr().cast(),
        },
    };
    let mut acl = null_mut();
    let result = unsafe { SetEntriesInAclW(1, &access, null(), &mut acl) };
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    Ok(Acl(acl))
}

pub(crate) struct PrivateDir {
    recursive: bool,
    migrate: bool,
}

impl PrivateDir {
    pub(crate) fn new() -> Self {
        Self { recursive: false, migrate: false }
    }

    pub(crate) fn recursive(&mut self, recursive: bool) -> &mut Self {
        self.recursive = recursive;
        self
    }

    pub(crate) fn migrate(&mut self, migrate: bool) -> &mut Self {
        self.migrate = migrate;
        self
    }

    pub(crate) fn create(&self, path: &Path) -> io::Result<()> {
        if !path.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "private directory path is not absolute"));
        }
        let mut missing = Vec::new();
        let mut cursor = Some(path);
        while let Some(part) = cursor {
            if part.as_os_str().is_empty() { break; }
            match std::fs::symlink_metadata(part) {
                Ok(meta) => {
                    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_dir() {
                        return Err(io::Error::new(io::ErrorKind::InvalidInput, "private directory path is not a plain directory"));
                    }
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if !self.recursive && part != path { return Err(error); }
                    missing.push(part);
                    if !self.recursive { break; }
                    cursor = part.parent();
                }
                Err(error) => return Err(error),
            }
        }
        if missing.is_empty() {
            if !self.recursive {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "private directory already exists"));
            }
            return verify_private_dir(path, self.migrate);
        }
        if reparse_components(missing.last().unwrap()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "private directory path passes through a reparse point"));
        }
        let sid = UserSid::current()?;
        let acl = user_acl(&sid, SUB_CONTAINERS_AND_OBJECTS_INHERIT)?;
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let desc: PSECURITY_DESCRIPTOR = (&raw mut descriptor).cast();
        let initialized = unsafe {
            InitializeSecurityDescriptor(desc, SECURITY_DESCRIPTOR_REVISION) != 0
                && SetSecurityDescriptorOwner(desc, sid.ptr(), 0) != 0
                && SetSecurityDescriptorDacl(desc, 1, acl.0, 0) != 0
                && SetSecurityDescriptorControl(desc, SE_DACL_PROTECTED, SE_DACL_PROTECTED) != 0
        };
        if !initialized {
            return Err(io::Error::last_os_error());
        }
        let attrs = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: desc, bInheritHandle: 0 };
        for dir in missing.iter().rev() {
            let wide = wide(dir)?;
            if unsafe { CreateDirectoryW(wide.as_ptr(), &attrs) } == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
                    return Err(error);
                }
            }
        }
        verify_private_dir(path, false)
    }
}

struct DirHandle(OwnedHandle);

impl DirHandle {
    fn open(path: &Path) -> io::Result<Self> {
        Self::open_access(path, READ_CONTROL | WRITE_DAC)
    }

    fn open_access(path: &Path, access: u32) -> io::Result<Self> {
        let wide = wide(path)?;
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a plain directory"));
        }
        Ok(Self(handle))
    }

    fn security(&self, information: u32) -> io::Result<(PSID, Sd)> {
        let mut owner: PSID = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        let result = unsafe {
            GetSecurityInfo(
                self.0.as_raw_handle(),
                SE_FILE_OBJECT,
                information,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        Ok((owner, Sd(descriptor)))
    }

    fn owner_and_dacl(&self) -> io::Result<(PSID, Sd)> {
        self.security(OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION)
    }

    fn replace_dacl(&self, acl: &Acl) -> io::Result<()> {
        let result = unsafe {
            SetSecurityInfo(
                self.0.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl.0,
                null_mut(),
            )
        };
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        Ok(())
    }
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn is_current_user(owner: PSID, sid: &UserSid) -> bool {
    !owner.is_null() && unsafe { EqualSid(owner, sid.ptr()) } != 0
}

struct TrustedInstallerSid(PSID);

impl TrustedInstallerSid {
    fn new() -> io::Result<Self> {
        let mut sid: PSID = null_mut();
        let created = unsafe {
            AllocateAndInitializeSid(
                &SECURITY_NT_AUTHORITY,
                6,
                80,
                956008885,
                3418522649,
                1831038044,
                1853292631,
                2271478464,
                0,
                0,
                &mut sid,
            )
        };
        if created == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(sid))
    }
}

impl Drop for TrustedInstallerSid {
    fn drop(&mut self) {
        unsafe { FreeSid(self.0) };
    }
}

fn trusted_owner(owner: PSID, sid: &UserSid, trusted_installer: &TrustedInstallerSid) -> bool {
    if owner.is_null() {
        return false;
    }
    is_current_user(owner, sid)
        || unsafe {
            IsWellKnownSid(owner, WinLocalSystemSid) != 0
                || IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0
                || EqualSid(owner, trusted_installer.0) != 0
        }
}

#[cfg(test)]
pub(crate) fn check_private_dir(path: &Path) -> Result<()> {
    verify_private_dir(path, false).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => omgui_util::error::err(Errc::InvalidArgument, format!("Unsafe delegated session directory: {}", path.display())),
        _ => error.into(),
    })
}

fn verify_private_dir(path: &Path, migrate: bool) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(denied("not a plain directory"));
    }
    let sid = UserSid::current()?;
    let ancestors = verify_ancestors(path, &sid)?;
    let dir = DirHandle::open(path)?;
    let (owner, descriptor) = dir.owner_and_dacl()?;
    if !is_current_user(owner, &sid) {
        return Err(denied("not owned by the current user"));
    }
    match verify_dacl(&descriptor, &sid) {
        Ok(()) => {
            drop(ancestors);
            Ok(())
        }
        Err(error) if migrate && error.kind() == io::ErrorKind::PermissionDenied => {
            drop(descriptor);
            let acl = user_acl(&sid, SUB_CONTAINERS_AND_OBJECTS_INHERIT)?;
            dir.replace_dacl(&acl)?;
            let (owner, descriptor) = dir.owner_and_dacl()?;
            if !is_current_user(owner, &sid) {
                return Err(denied("not owned by the current user"));
            }
            verify_dacl(&descriptor, &sid)
        }
        Err(error) => Err(error),
    }
}

fn verify_ancestors(path: &Path, sid: &UserSid) -> io::Result<Vec<DirHandle>> {
    let trusted_installer = TrustedInstallerSid::new()?;
    let mut handles = Vec::new();
    for ancestor in path.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let handle = DirHandle::open_access(ancestor, READ_CONTROL)?;
        let (owner, descriptor) = handle.owner_and_dacl()?;
        if !trusted_owner(owner, sid, &trusted_installer) {
            return Err(denied("ancestor is not owned by a trusted principal"));
        }
        verify_ancestor_dacl(&descriptor, sid, &trusted_installer)?;
        handles.push(handle);
    }
    Ok(handles)
}

// An existing path component is only displaced by deleting, renaming or re-ACLing it; creating entries cannot displace it.
const DISPLACE_RIGHTS: u32 = FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL;

fn trusted_principal(ace_sid: PSID, sid: &UserSid, trusted_installer: &TrustedInstallerSid) -> bool {
    trusted_owner(ace_sid, sid, trusted_installer) || unsafe { IsWellKnownSid(ace_sid, WinCreatorOwnerSid) != 0 }
}

fn verify_ancestor_dacl(descriptor: &Sd, sid: &UserSid, trusted_installer: &TrustedInstallerSid) -> io::Result<()> {
    let mut present: i32 = 0;
    let mut dacl: *mut ACL = null_mut();
    let mut defaulted: i32 = 0;
    if unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if present == 0 || dacl.is_null() {
        return Err(denied("ancestor has no access control list"));
    }
    let count = unsafe { (*dacl).AceCount } as u32;
    for index in 0..count {
        let mut ace: *mut std::ffi::c_void = null_mut();
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
        if u32::from(unsafe { (*allowed).Header.AceType }) != ACCESS_ALLOWED_ACE_TYPE {
            continue;
        }
        let flags = unsafe { (*allowed).Header.AceFlags } as u32;
        if flags & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        if unsafe { (*allowed).Mask } & DISPLACE_RIGHTS == 0 {
            continue;
        }
        let ace_sid = unsafe { (&raw mut (*allowed).SidStart).cast::<std::ffi::c_void>() };
        if !trusted_principal(ace_sid, sid, trusted_installer) {
            return Err(denied("ancestor is mutable by another principal"));
        }
    }
    Ok(())
}

fn verify_dacl(descriptor: &Sd, sid: &UserSid) -> io::Result<()> {
    let mut control = 0u16;
    let mut revision = 0u32;
    if unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if control & SE_DACL_PROTECTED == 0 {
        return Err(denied("inherits access from its parent"));
    }
    let mut present: i32 = 0;
    let mut dacl: *mut ACL = null_mut();
    let mut defaulted: i32 = 0;
    if unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if present == 0 || dacl.is_null() {
        return Err(denied("has no access control list"));
    }
    let count = unsafe { (*dacl).AceCount } as u32;
    if count == 0 {
        return Err(denied("has an empty access control list"));
    }
    for index in 0..count {
        let mut ace: *mut std::ffi::c_void = null_mut();
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
        let ace_type = unsafe { (*allowed).Header.AceType };
        if u32::from(ace_type) != ACCESS_ALLOWED_ACE_TYPE {
            return Err(denied("has an access entry that is not an allow entry"));
        }
        let ace_sid = unsafe { (&raw mut (*allowed).SidStart).cast::<std::ffi::c_void>() };
        if unsafe { EqualSid(ace_sid, sid.ptr()) } == 0 {
            return Err(denied("grants access to another principal"));
        }
        let flags = unsafe { (*allowed).Header.AceFlags } as u32;
        if flags & (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) != (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) {
            return Err(denied("does not propagate access to both files and subdirectories"));
        }
    }
    Ok(())
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    if wide[..wide.len() - 1].contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"));
    }
    Ok(wide)
}

fn wide_str(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> tempfile::TempDir {
        match std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()).map(PathBuf::from) {
            Some(base) if base.is_dir() => tempfile::tempdir_in(base).unwrap(),
            _ => tempfile::tempdir().unwrap(),
        }
    }

    #[test]
    fn fresh_private_dir_passes_validation() {
        let root = temp_root();
        let dir = root.path().join("private").join("nested");
        let mut builder = PrivateDir::new();
        builder.recursive(true).create(&dir).unwrap();
        check_private_dir(&dir).unwrap();
    }

    #[test]
    fn existing_inherited_acl_directory_is_migrated() {
        let root = temp_root();
        let dir = root.path().join("mcp");
        std::fs::create_dir(&dir).unwrap();
        assert!(check_private_dir(&dir).is_err(), "an inherited ACL must not pass reuse validation");
        let mut builder = PrivateDir::new();
        builder.recursive(true).migrate(true).create(&dir).unwrap();
        check_private_dir(&dir).unwrap();
    }

    #[test]
    fn acl_missing_either_inherit_bit_is_rejected() {
        for inheritance in [OBJECT_INHERIT_ACE, CONTAINER_INHERIT_ACE, 0] {
            let root = temp_root();
            let dir = root.path().join("private");
            PrivateDir::new().create(&dir).unwrap();
            let sid = UserSid::current().unwrap();
            let handle = DirHandle::open(&dir).unwrap();
            handle.replace_dacl(&user_acl(&sid, inheritance).unwrap()).unwrap();
            assert!(check_private_dir(&dir).is_err(), "inheritance flags {inheritance:#x} must be rejected");
        }
    }

    #[test]
    fn temp_dir_ancestors_are_trusted() {
        let root = temp_root();
        let sid = UserSid::current().unwrap();
        let handles = verify_ancestors(root.path(), &sid).unwrap();
        assert!(!handles.is_empty(), "the temp directory has existing ancestors");
    }

    #[test]
    fn temp_parent_writable_by_everyone_is_refused() {
        let root = temp_root();
        let parent = root.path().join("shared");
        std::fs::create_dir(&parent).unwrap();
        let sid = UserSid::current().unwrap();
        let mut everyone: PSID = null_mut();
        assert!(
            unsafe {
                AllocateAndInitializeSid(&SECURITY_WORLD_SID_AUTHORITY, 1, SECURITY_WORLD_RID as u32, 0, 0, 0, 0, 0, 0, 0, &mut everyone)
            } != 0
        );
        let trustee = |name: *mut std::ffi::c_void| TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: name.cast(),
        };
        let entries = [
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_ALL_ACCESS,
                grfAccessMode: SET_ACCESS,
                grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                Trustee: trustee(sid.ptr().cast()),
            },
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_DELETE_CHILD,
                grfAccessMode: SET_ACCESS,
                grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                Trustee: trustee(everyone.cast()),
            },
        ];
        let mut acl = null_mut();
        assert_eq!(unsafe { SetEntriesInAclW(2, entries.as_ptr(), null(), &mut acl) }, ERROR_SUCCESS);
        let acl = Acl(acl);
        unsafe { FreeSid(everyone) };
        let handle = DirHandle::open(&parent).unwrap();
        handle.replace_dacl(&acl).unwrap();
        let error = PrivateDir::new().recursive(true).create(&parent.join("private")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "ancestor is mutable by another principal");
        assert!(check_private_dir(&parent).is_err());
    }

    #[test]
    fn temp_parent_where_everyone_may_only_add_subdirectories_is_accepted() {
        let root = temp_root();
        let parent = root.path().join("shared");
        std::fs::create_dir(&parent).unwrap();
        let sid = UserSid::current().unwrap();
        let mut everyone: PSID = null_mut();
        assert!(
            unsafe {
                AllocateAndInitializeSid(&SECURITY_WORLD_SID_AUTHORITY, 1, SECURITY_WORLD_RID as u32, 0, 0, 0, 0, 0, 0, 0, &mut everyone)
            } != 0
        );
        let entries = [
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_ALL_ACCESS,
                grfAccessMode: SET_ACCESS,
                grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: sid.ptr().cast(),
                },
            },
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_ADD_SUBDIRECTORY,
                grfAccessMode: SET_ACCESS,
                grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: everyone.cast(),
                },
            },
        ];
        let mut acl = null_mut();
        assert_eq!(unsafe { SetEntriesInAclW(2, entries.as_ptr(), null(), &mut acl) }, ERROR_SUCCESS);
        let acl = Acl(acl);
        unsafe { FreeSid(everyone) };
        let handle = DirHandle::open(&parent).unwrap();
        handle.replace_dacl(&acl).unwrap();
        PrivateDir::new().recursive(true).create(&parent.join("private")).unwrap();
        check_private_dir(&parent.join("private")).unwrap();
    }

    #[test]
    fn junction_is_rejected() {
        let root = temp_root();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = root.path().join("link");
        let status = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&real).status().unwrap();
        assert!(status.success());
        let mut builder = PrivateDir::new();
        assert!(builder.recursive(true).migrate(true).create(&link).is_err());
        assert!(check_private_dir(&link).is_err());
        std::fs::remove_dir(&link).unwrap();
    }
}

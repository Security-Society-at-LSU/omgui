use super::{FsError, next_temp_name, valid_segment};
use crate::wire::WireEntry;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};
use std::ptr::{null, null_mut};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation, NtCreateFile,
    NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE,
    RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK,
    FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FileDispositionInfo, FileIdBothDirectoryInfo,
    BY_HANDLE_FILE_INFORMATION, GetDriveTypeW, GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType,
    GetFinalPathNameByHandleW, OPEN_EXISTING, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};

const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const SHARE_NO_DELETE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const NOT_ORDINARY: u32 = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE;
const NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
const NAME_COLLISION: i32 = 0xC000_0035u32 as i32;
const SHARING_VIOLATION: i32 = 0xC000_0043u32 as i32;
const DELETE_PENDING: i32 = 0xC000_0056u32 as i32;
const PATH_NOT_FOUND: i32 = 0xC000_003Au32 as i32;
const FILE_IS_A_DIRECTORY: i32 = 0xC000_00BAu32 as i32;
const REPARSE_POINT_ENCOUNTERED: i32 = 0xC000_0465u32 as i32;
const REPARSE_POINT_NOT_RESOLVED: i32 = 0xC000_0280u32 as i32;

pub(in crate::protocols::folder::fs) struct Root(File);

enum TargetKind {
    Missing,
    Regular,
}

#[repr(C)]
struct DispositionInfo {
    delete_file: u8,
}

#[repr(C)]
struct RenameInfoPrefix {
    replace_if_exists: u32,
    root_directory: HANDLE,
    file_name_length: u32,
    file_name: [u16; 1],
}

#[derive(Default)]
struct DirGuards {
    dirs: Vec<File>,
}

impl Drop for DirGuards {
    fn drop(&mut self) {
        for dir in self.dirs.drain(..).rev() {
            drop(dir);
        }
    }
}

struct CreatedDir {
    parent: File,
    name: OsString,
    dir: File,
}

#[derive(Clone, Copy)]
enum ParentRef {
    Staging,
    Created(usize),
    Existing(usize),
}

fn resolve_parent<'a>(
    which: ParentRef,
    staging: &'a File,
    created: &'a [CreatedDir],
    existing: &'a DirGuards,
) -> &'a File {
    match which {
        ParentRef::Staging => staging,
        ParentRef::Created(index) => &created[index].dir,
        ParentRef::Existing(index) => &existing.dirs[index],
    }
}

// Another writer's rollback can briefly hold a freshly created folder delete-pending or remove it mid-walk.
fn transient_race(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::WouldBlock) || err.raw_os_error() == Some(32)
}

fn nt_error(status: i32) -> FsError {
    match status {
        REPARSE_POINT_ENCOUNTERED | REPARSE_POINT_NOT_RESOLVED => FsError::Link,
        FILE_IS_A_DIRECTORY => FsError::IsDir,
        NAME_NOT_FOUND | PATH_NOT_FOUND => FsError::Io(io::ErrorKind::NotFound.into()),
        NAME_COLLISION => FsError::Io(io::ErrorKind::AlreadyExists.into()),
        SHARING_VIOLATION => FsError::Io(io::Error::from_raw_os_error(32)),
        DELETE_PENDING => FsError::Io(io::Error::new(io::ErrorKind::WouldBlock, "folder is pending deletion")),
        _ => FsError::Io(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)),
    }
}

fn check_kind(file: &File, directory: bool) -> Result<(), FsError> {
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(FsError::NotFile);
    }
    let flags = file.metadata()?.file_attributes();
    if flags & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(FsError::Link);
    }
    if flags & FILE_ATTRIBUTE_DEVICE != 0 {
        return Err(FsError::NotFile);
    }
    let is_dir = flags & FILE_ATTRIBUTE_DIRECTORY != 0;
    if is_dir != directory {
        return Err(if is_dir { FsError::IsDir } else { FsError::Io(io::ErrorKind::InvalidInput.into()) });
    }
    Ok(())
}

fn nt_create(
    parent: &File,
    name: &OsStr,
    desired_access: u32,
    file_attributes: u32,
    share_access: u32,
    create_disposition: u32,
    create_options: u32,
) -> Result<File, FsError> {
    let mut wide: Vec<u16> = name.encode_wide().collect();
    let length = u16::try_from(wide.len() * 2).map_err(|_| FsError::Io(io::ErrorKind::InvalidInput.into()))?;
    let unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: if wide.is_empty() { null_mut() } else { wide.as_mut_ptr() },
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &unicode,
        Attributes: OBJ_DONT_REPARSE | OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut handle = null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            desired_access,
            &attrs,
            &mut status,
            null(),
            file_attributes,
            share_access,
            create_disposition,
            create_options,
            null(),
            0,
        )
    };
    if result < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(nt_error(result));
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn open_dir_child(parent: &File, name: &OsStr, list: bool, share_access: u32) -> Result<File, FsError> {
    if name.is_empty() {
        return Err(FsError::Io(io::ErrorKind::InvalidInput.into()));
    }
    let access = FILE_READ_ATTRIBUTES
        | SYNCHRONIZE
        | FILE_TRAVERSE
        | if list { FILE_LIST_DIRECTORY } else { 0 };
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE;
    let file = nt_create(parent, name, access, 0, share_access, FILE_OPEN, options)?;
    check_kind(&file, true)?;
    Ok(file)
}

fn reopen_dir(dir: &File, list: bool, share_access: u32) -> Result<File, FsError> {
    let access = FILE_READ_ATTRIBUTES
        | SYNCHRONIZE
        | FILE_TRAVERSE
        | if list { FILE_LIST_DIRECTORY } else { 0 };
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DIRECTORY_FILE;
    let file = nt_create(dir, OsStr::new(""), access, 0, share_access, FILE_OPEN, options)?;
    check_kind(&file, true)?;
    Ok(file)
}

fn not_file_error(parent: &File, name: &OsStr) -> FsError {
    match probe_target(parent, name) {
        Ok(TargetKind::Missing) => FsError::Io(io::ErrorKind::NotFound.into()),
        Ok(TargetKind::Regular) | Err(FsError::IsDir) => FsError::NotFile,
        Err(err) => err,
    }
}

fn open_file_for_read(parent: &File, name: &OsStr) -> Result<File, FsError> {
    let access = FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let options = FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    let file = match nt_create(parent, name, access, 0, SHARE, FILE_OPEN, options) {
        Ok(file) => file,
        Err(FsError::IsDir) => return Err(not_file_error(parent, name)),
        Err(err) => return Err(err),
    };
    match check_kind(&file, false) {
        Ok(()) => {
            if file_info(&file)?.nNumberOfLinks != 1 {
                return Err(FsError::Outside);
            }
            Ok(file)
        }
        Err(FsError::IsDir) => Err(FsError::NotFile),
        Err(err) => Err(err),
    }
}

fn probe_target(parent: &File, name: &OsStr) -> Result<TargetKind, FsError> {
    let access = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    let file = match nt_create(parent, name, access, 0, SHARE, FILE_OPEN, options) {
        Ok(file) => file,
        Err(FsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => return Ok(TargetKind::Missing),
        Err(err) => return Err(err),
    };
    check_kind(&file, false)?;
    Ok(TargetKind::Regular)
}

fn create_temp_file_in(dir: &File, name: &OsStr) -> Result<File, FsError> {
    let access = FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | DELETE | SYNCHRONIZE;
    let options = FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    nt_create(dir, name, access, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_CREATE, options)
}

fn create_hold_file_in(dir: &File, name: &OsStr) -> Result<File, FsError> {
    let access = FILE_READ_ATTRIBUTES | DELETE | SYNCHRONIZE;
    let options = FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | FILE_DELETE_ON_CLOSE;
    nt_create(dir, name, access, FILE_ATTRIBUTE_NORMAL, 0, FILE_CREATE, options)
}

fn single_link_file(dir: &File, name: &OsStr) -> bool {
    let access = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    match nt_create(dir, name, access, 0, SHARE, FILE_OPEN, options) {
        Ok(file) => check_kind(&file, false).is_ok() && file_info(&file).is_ok_and(|info| info.nNumberOfLinks == 1),
        Err(_) => false,
    }
}

fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn file_identity(file: &File) -> io::Result<(u32, u32, u32)> {
    let info = file_info(file)?;
    Ok((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}

fn remove_created_dir(parent: &File, name: &OsStr, identity: (u32, u32, u32)) -> Result<(), FsError> {
    let access = DELETE | SYNCHRONIZE | FILE_READ_ATTRIBUTES;
    let options = FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    let dir = nt_create(parent, name, access, 0, SHARE_NO_DELETE, FILE_OPEN, options)?;
    check_kind(&dir, true)?;
    if file_identity(&dir)? != identity { return Err(FsError::Outside); }
    mark_delete_on_close(&dir)?;
    Ok(())
}

fn create_dir_in(parent: &File, name: &OsStr) -> Result<File, FsError> {
    let access = FILE_TRAVERSE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let options = FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    let dir = nt_create(parent, name, access, FILE_ATTRIBUTE_DIRECTORY, SHARE_NO_DELETE, FILE_CREATE, options)?;
    if let Err(err) = check_kind(&dir, true) {
        let identity = file_identity(&dir);
        drop(dir);
        if let Ok(identity) = identity {
            let _ = remove_created_dir(parent, name, identity);
        }
        return Err(err);
    }
    Ok(dir)
}

fn mark_delete_on_close(file: &File) -> io::Result<()> {
    let info = DispositionInfo { delete_file: 1 };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<DispositionInfo>() as u32,
        )
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn rename_into(file: &File, target_parent: &File, name: &OsStr, replace_if_exists: bool) -> io::Result<()> {
    let wide: Vec<u16> = name.encode_wide().collect();
    if wide.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name_bytes = u32::try_from(wide.len() * 2).map_err(|_| io::ErrorKind::InvalidInput)?;
    let offset = std::mem::offset_of!(RenameInfoPrefix, file_name);
    let total_bytes = (offset + name_bytes as usize).max(size_of::<RenameInfoPrefix>());
    let mut words = vec![0u64; total_bytes.div_ceil(size_of::<u64>())];
    let ptr = words.as_mut_ptr().cast::<u8>();
    unsafe {
        ptr.cast::<RenameInfoPrefix>().write(RenameInfoPrefix {
            replace_if_exists: u32::from(replace_if_exists),
            root_directory: target_parent.as_raw_handle(),
            file_name_length: name_bytes,
            file_name: [0],
        });
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.add(offset).cast::<u16>(), wide.len());
    }
    let mut iosb = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut iosb,
            words.as_ptr().cast(),
            total_bytes as u32,
            FileRenameInformation,
        )
    };
    if status < 0 { Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)) } else { Ok(()) }
}

fn final_path(file: &File) -> Result<String, FsError> {
    let needed = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), null_mut(), 0, 0) };
    if needed == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut buf = vec![0u16; needed as usize];
    let written = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), needed, 0) };
    if written == 0 || written >= needed {
        return Err(io::Error::last_os_error().into());
    }
    let os = OsString::from_wide(&buf[..written as usize]);
    let simplified = omgui_exec::paths::simplify(Path::new(&os));
    simplified.to_str().map(str::to_owned).ok_or(FsError::Outside)
}

fn enumerate(
    file: &File,
    mut visit: impl FnMut(Option<String>, bool, bool, i64) -> Result<bool, FsError>,
) -> Result<(), FsError> {
    const END_OF_FILE: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, EndOfFile);
    const NAME: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    const NAME_LEN: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength);
    const ATTRS: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes);
    let mut buffer = [0u64; 2048];
    let size = size_of_val(&buffer);
    loop {
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdBothDirectoryInfo,
                buffer.as_mut_ptr().cast(),
                size as u32,
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(())
            } else {
                Err(error.into())
            };
        }
        let mut entry = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
        loop {
            if entry.len() < NAME {
                return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
            }
            let field = |offset| u32::from_ne_bytes(entry[offset..offset + 4].try_into().unwrap());
            let next = field(0) as usize;
            let length = field(NAME_LEN) as usize;
            let attrs = field(ATTRS);
            let end_of_file = i64::from_ne_bytes(entry[END_OF_FILE..END_OF_FILE + 8].try_into().unwrap());
            let limit = if next == 0 { entry.len() } else { next.min(entry.len()) };
            let Some(name_bytes) = NAME
                .checked_add(length)
                .filter(|&end| end <= limit)
                .and_then(|end| entry.get(NAME..end))
            else {
                return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
            };
            let (pairs, remainder) = name_bytes.as_chunks::<2>();
            if !remainder.is_empty() {
                return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
            }
            let units = pairs.iter().copied().map(u16::from_ne_bytes);
            let name = char::decode_utf16(units).collect::<Result<String, _>>().ok();
            if !visit(name, attrs & FILE_ATTRIBUTE_DIRECTORY != 0, attrs & NOT_ORDINARY != 0, end_of_file)? {
                return Ok(());
            }
            if next == 0 {
                break;
            }
            entry = &entry[next..];
        }
    }
}

impl Root {
    pub(in crate::protocols::folder::fs) fn open(path: &Path) -> Result<(Self, String), FsError> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(FsError::Outside);
        };
        let (Prefix::Disk(disk) | Prefix::VerbatimDisk(disk)) = prefix.kind() else {
            return Err(FsError::Outside);
        };
        if components.next() != Some(Component::RootDir) {
            return Err(FsError::Outside);
        }
        let mut segments = Vec::new();
        for component in components {
            let Component::Normal(name) = component else {
                return Err(FsError::Outside);
            };
            let name_str = name.to_str().ok_or(FsError::Outside)?;
            if !valid_segment(name_str) {
                return Err(FsError::Outside);
            }
            segments.push(name);
        }
        let drive = [u16::from(disk), b':' as u16, b'\\' as u16, 0];
        let handle = unsafe {
            if !matches!(GetDriveTypeW(drive.as_ptr()), DRIVE_FIXED | DRIVE_REMOVABLE) {
                return Err(FsError::Outside);
            }
            CreateFileW(
                drive.as_ptr(),
                FILE_TRAVERSE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                SHARE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error().into());
        }
        let mut cur = unsafe { File::from_raw_handle(handle) };
        check_kind(&cur, true)?;
        for name in segments {
            cur = open_dir_child(&cur, name, false, SHARE)?;
        }
        let canonical = final_path(&cur)?;
        Ok((Self(cur), canonical))
    }

    fn open_dir_chain(&self, segments: &[String], list_leaf: bool) -> Result<DirGuards, FsError> {
        let mut guards = DirGuards::default();
        if segments.is_empty() {
            guards.dirs.push(reopen_dir(&self.0, list_leaf, SHARE)?);
            return Ok(guards);
        }
        for (index, seg) in segments.iter().enumerate() {
            let parent = guards.dirs.last().unwrap_or(&self.0);
            let is_last = index + 1 == segments.len();
            let next = open_dir_child(parent, OsStr::new(seg), is_last && list_leaf, SHARE_NO_DELETE)?;
            guards.dirs.push(next);
        }
        Ok(guards)
    }

    pub(in crate::protocols::folder::fs) fn check_list(&self, segments: &[String]) -> Result<(), FsError> {
        self.open_dir_chain(segments, true).map(drop)
    }

    pub(in crate::protocols::folder::fs) fn check_read(&self, segments: &[String]) -> Result<(), FsError> {
        let (last, ancestors) = segments.split_last().ok_or(FsError::NotFile)?;
        let guards = self.open_dir_chain(ancestors, false)?;
        let parent = guards.dirs.last().expect("dir chain non-empty");
        open_file_for_read(parent, OsStr::new(last)).map(drop)
    }

    pub(in crate::protocols::folder::fs) fn check_write(&self, segments: &[String]) -> Result<(), FsError> {
        let (file_name, parent_segments) = segments.split_last().ok_or(FsError::NameRequired)?;
        let mut guards = DirGuards::default();
        for seg in parent_segments {
            let parent = guards.dirs.last().unwrap_or(&self.0);
            match open_dir_child(parent, OsStr::new(seg), false, SHARE_NO_DELETE) {
                Ok(next) => guards.dirs.push(next),
                Err(FsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err),
            }
        }
        probe_target(guards.dirs.last().unwrap_or(&self.0), OsStr::new(file_name)).map(drop)
    }

    pub(in crate::protocols::folder::fs) fn visit(&self, segments: &[String], mut visit: impl FnMut(Option<WireEntry>) -> Result<(), FsError>) -> Result<(), FsError> {
        let guards = self.open_dir_chain(segments, true)?;
        let dir = guards.dirs.last().expect("dir chain non-empty");
        enumerate(dir, |name, directory, redirect, end_of_file| {
            visit(None)?;
            let Some(name) = name.filter(|_| !redirect) else {
                return Ok(true);
            };
            if name == "." || name == ".." || !valid_segment(&name) {
                return Ok(true);
            }
            if !directory && !single_link_file(dir, OsStr::new(&name)) {
                return Ok(true);
            }
            let size = if directory { 0 } else { u64::try_from(end_of_file).unwrap_or(0) };
            visit(Some(WireEntry { name, dir: directory, size }))?;
            Ok(true)
        })
    }

    pub(in crate::protocols::folder::fs) fn open_read(&self, segments: &[String]) -> Result<File, FsError> {
        let (last, ancestors) = segments.split_last().ok_or(FsError::NotFile)?;
        let guards = self.open_dir_chain(ancestors, false)?;
        let parent = guards.dirs.last().expect("dir chain non-empty");
        open_file_for_read(parent, OsStr::new(last))
    }

    pub(in crate::protocols::folder::fs) fn write_atomic_checked(
        &self,
        segments: &[String],
        bytes: &[u8],
        before_commit: impl Fn() -> io::Result<()>,
    ) -> Result<(), FsError> {
        let (file_name, parent_segments) = segments.split_last().ok_or(FsError::NameRequired)?;
        let mut ancestor_guards = DirGuards::default();
        let mut missing_dirs: &[String] = &[];
        for (index, seg) in parent_segments.iter().enumerate() {
            let parent = ancestor_guards.dirs.last().unwrap_or(&self.0);
            match open_dir_child(parent, OsStr::new(seg), false, SHARE_NO_DELETE) {
                Ok(next) => ancestor_guards.dirs.push(next),
                Err(FsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                    missing_dirs = &parent_segments[index..];
                    break;
                }
                Err(err) => return Err(err),
            }
        }
        let staging_dir = ancestor_guards.dirs.last().unwrap_or(&self.0);
        let target_existed = if missing_dirs.is_empty() {
            matches!(probe_target(staging_dir, OsStr::new(file_name))?, TargetKind::Regular)
        } else {
            false
        };

        let mut dir_guard = scopeguard::guard(Vec::<CreatedDir>::new(), |created| {
            for CreatedDir { parent, name, dir } in created.into_iter().rev() {
                let identity = file_identity(&dir);
                drop(dir);
                if let Ok(identity) = identity {
                    let _ = remove_created_dir(&parent, &name, identity);
                }
            }
        });
        let mut existing_missing_guards = DirGuards::default();
        let tmp_file = loop {
            let candidate = next_temp_name();
            match create_temp_file_in(staging_dir, OsStr::new(&candidate)) {
                Ok(file) => break file,
                Err(FsError::Io(err)) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        };
        let mut tmp_guard = scopeguard::guard(tmp_file, |file| {
            let _ = mark_delete_on_close(&file);
        });
        tmp_guard.write_all(bytes)?;
        tmp_guard.sync_all()?;

        before_commit().map_err(FsError::Io)?;

        let target_parent_ref = if missing_dirs.is_empty() {
            let _ = probe_target(staging_dir, OsStr::new(file_name))?;
            ParentRef::Staging
        } else {
            let mut parent_ref = ParentRef::Staging;
            for seg in missing_dirs {
                // A concurrent rollback can remove or delete-pend the folder between create and open, so bounded-retry that race.
                let mut attempts = 0u32;
                parent_ref = loop {
                    let parent = resolve_parent(parent_ref, staging_dir, &dir_guard, &existing_missing_guards);
                    let parent_handle = parent.try_clone()?;
                    let retry = match create_dir_in(parent, OsStr::new(seg)) {
                        Ok(dir) => {
                            let idx = dir_guard.len();
                            dir_guard.push(CreatedDir { parent: parent_handle, name: OsString::from(seg), dir });
                            break ParentRef::Created(idx);
                        }
                        Err(FsError::Io(err)) if err.kind() == io::ErrorKind::AlreadyExists => {
                            drop(parent_handle);
                            let parent = resolve_parent(parent_ref, staging_dir, &dir_guard, &existing_missing_guards);
                            match open_dir_child(parent, OsStr::new(seg), false, SHARE_NO_DELETE) {
                                Ok(next) => {
                                    let idx = existing_missing_guards.dirs.len();
                                    existing_missing_guards.dirs.push(next);
                                    break ParentRef::Existing(idx);
                                }
                                Err(FsError::Io(err)) if transient_race(&err) => err,
                                Err(err) => return Err(err),
                            }
                        }
                        Err(FsError::Io(err)) if transient_race(&err) => {
                            drop(parent_handle);
                            err
                        }
                        Err(err) => return Err(err),
                    };
                    attempts += 1;
                    if attempts >= 1000 {
                        return Err(FsError::Io(retry));
                    }
                    std::thread::yield_now();
                };
            }
            let target_parent = resolve_parent(parent_ref, staging_dir, &dir_guard, &existing_missing_guards);
            let _ = probe_target(target_parent, OsStr::new(file_name))?;
            parent_ref
        };

        let target_parent_dir = resolve_parent(target_parent_ref, staging_dir, &dir_guard, &existing_missing_guards);
        let hold = if missing_dirs.is_empty() {
            None
        } else {
            let candidate = next_temp_name();
            Some(create_hold_file_in(target_parent_dir, OsStr::new(&candidate))?)
        };
        before_commit().map_err(FsError::Io)?;

        if let Err(err) = rename_into(&tmp_guard, target_parent_dir, OsStr::new(file_name), target_existed) {
            if !target_existed && err.kind() == io::ErrorKind::AlreadyExists {
                let _ = probe_target(target_parent_dir, OsStr::new(file_name))?;
            }
            return Err(err.into());
        }

        drop(hold);
        drop(scopeguard::ScopeGuard::into_inner(tmp_guard));
        dir_guard.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocols::folder::fs::sort_entries;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn visit_lists_shared_root_repeatedly_and_across_root_rename() {
        let (_temp, base, share) = crate::test_peers::shared_folder();
        let moved = base.join("share_moved");
        std::fs::create_dir_all(share.join("docs")).unwrap();
        std::fs::write(share.join("notes.txt"), b"hello").unwrap();
        std::fs::write(share.join("docs/sub.txt"), b"sub").unwrap();

        let (root, _) = Root::open(&share).unwrap();
        root.check_list(&[]).unwrap();

        let check_listing = || {
            let mut entries = Vec::new();
            root.visit(&[], |entry| {
                entries.extend(entry);
                Ok(())
            }).unwrap();
            sort_entries(&mut entries);
            let names = entries.iter().map(|e| (e.name.as_str(), e.dir, e.size)).collect::<Vec<_>>();
            assert_eq!(names, [("docs", true, 0), ("notes.txt", false, 5)]);
        };
        check_listing();
        check_listing();

        std::fs::rename(&share, &moved).unwrap();
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("replacement.txt"), b"other").unwrap();

        check_listing();
    }

    #[test]
    fn descendant_directory_guards_block_moves_while_in_use_without_breaking_root_rename() {
        let (_temp, base, share) = crate::test_peers::shared_folder();
        std::fs::create_dir_all(share.join("a/b")).unwrap();
        std::fs::write(share.join("a/b/file.txt"), b"inside").unwrap();

        let (root, _) = Root::open(&share).unwrap();
        let mut saw_entry = false;
        root.visit(&["a".to_owned(), "b".to_owned()], |entry| {
            if entry.is_some() {
                saw_entry = true;
                assert!(std::fs::rename(share.join("a"), base.join("moved_a")).is_err());
                assert!(std::fs::rename(share.join("a/b"), base.join("moved_b")).is_err());
            }
            Ok(())
        })
        .unwrap();
        assert!(saw_entry);

        root.write_atomic_checked(&["a".to_owned(), "b".to_owned(), "out.txt".to_owned()], b"ok", || {
            assert!(std::fs::rename(share.join("a"), base.join("moved_a")).is_err());
            assert!(std::fs::rename(share.join("a/b"), base.join("moved_b")).is_err());
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read(share.join("a/b/out.txt")).unwrap(), b"ok");

        let moved_root = base.join("share_renamed");
        std::fs::rename(&share, &moved_root).unwrap();
        assert_eq!(std::fs::read(moved_root.join("a/b/out.txt")).unwrap(), b"ok");
    }

    #[test]
    fn final_grant_callback_and_mkdir_rollback_clean_up_on_denial() {
        let (_temp, _, share) = crate::test_peers::shared_folder();
        std::fs::write(share.join("existing.txt"), b"old").unwrap();
        let (root, _) = Root::open(&share).unwrap();
        let reject_commit = |path: &[String]| {
            let calls = AtomicUsize::new(0);
            let err = root.write_atomic_checked(path, b"new", || {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "revoked"))
                }
            }).unwrap_err();
            assert!(matches!(err, FsError::Io(ref e) if e.kind() == io::ErrorKind::PermissionDenied));
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            assert_eq!(std::fs::read_dir(&share).unwrap().count(), 1);
        };
        reject_commit(&["existing.txt".to_owned()]);
        assert_eq!(std::fs::read(share.join("existing.txt")).unwrap(), b"old");
        reject_commit(&["new_a".to_owned(), "new_b".to_owned(), "out.txt".to_owned()]);
        assert!(!share.join("new_a").exists());

        std::thread::scope(|scope| {
            let t1 = scope.spawn(|| {
                root.write_atomic_checked(&["concurrent".to_owned(), "one.txt".to_owned()], b"one", || Ok(()))
            });
            let t2 = scope.spawn(|| {
                root.write_atomic_checked(&["concurrent".to_owned(), "two.txt".to_owned()], b"two", || Ok(()))
            });
            t1.join().unwrap().unwrap();
            t2.join().unwrap().unwrap();
        });
        assert_eq!(std::fs::read(share.join("concurrent/one.txt")).unwrap(), b"one");
        assert_eq!(std::fs::read(share.join("concurrent/two.txt")).unwrap(), b"two");
    }
}

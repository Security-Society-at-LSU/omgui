use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

use rustix::fs::{
    CWD, FileType, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, fstat, fstatfs,
    open, openat, openat2,
};

use crate::valid_path;

pub struct Root(OwnedFd);

impl Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let root = openat2(CWD, path, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(),
            ResolveFlags::NO_SYMLINKS)?;
        if fstatfs(&root)?.f_type == PROC_SUPER_MAGIC {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self(root))
    }

    pub fn open_relative(&self, segments: &[String], access: OFlags) -> io::Result<OwnedFd> {
        let allowed = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::RDONLY;
        if !allowed.contains(access) || !valid_path(segments, false) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = super::unix::relative_path(segments);
        Ok(openat2(&self.0, path, access | OFlags::CLOEXEC, Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV)?)
    }

    pub fn file(&self, segments: &[String]) -> io::Result<File> {
        let file = self.open_relative(segments, OFlags::PATH)?;
        let stat = fstat(&file)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let proc = open("/proc/self/fd", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        if fstatfs(&proc)?.f_type != PROC_SUPER_MAGIC {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let readable = openat(&proc, file.as_raw_fd().to_string(), OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty())?;
        let reopened = fstat(&readable)?;
        if (reopened.st_dev, reopened.st_ino) != (stat.st_dev, stat.st_ino) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(File::from(readable))
    }

    pub(super) fn directory(&self, segments: &[String]) -> io::Result<OwnedFd> {
        self.open_relative(segments, OFlags::RDONLY | OFlags::DIRECTORY)
    }
}

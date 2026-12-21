use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{AtFlags, Dev, FileType, Mode, OFlags, fstat, fstatfs, getpath, open, openat, statat};

use crate::valid_path;

const NO_LINKS: OFlags = OFlags::NOFOLLOW_ANY.union(OFlags::CLOEXEC);
const MAX_LOOKUP_BYTES: usize = 1023;

pub(crate) struct Root {
    fd: OwnedFd,
    id: (Dev, u64),
}

impl Root {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let fd = open(path, OFlags::RDONLY | OFlags::DIRECTORY | NO_LINKS, Mode::empty())?;
        let fs_type = fstatfs(&fd)?.f_fstypename;
        if fs_type.iter().take_while(|&&byte| byte != 0).map(|&byte| byte as u8).eq(*b"devfs") {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let stat = fstat(&fd)?;
        Ok(Self { fd, id: (stat.st_dev, stat.st_ino) })
    }

    pub(crate) fn canonical_path(&self) -> io::Result<CString> {
        Ok(getpath(&self.fd)?)
    }

    pub(super) fn directory(&self, segments: &[String]) -> io::Result<OwnedFd> {
        if !valid_path(segments, false) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | NO_LINKS;
        let path = super::unix::relative_path(segments);
        let mut rest = path.as_str();
        let mut parent = None;
        while rest.len() > MAX_LOOKUP_BYTES {
            let end = rest.as_bytes()[..=MAX_LOOKUP_BYTES].iter()
                .rposition(|&c| c == b'/').ok_or(io::ErrorKind::InvalidInput)?;
            parent = Some(openat(parent.as_ref().unwrap_or(&self.fd), &rest[..end], flags, Mode::empty())?);
            rest = &rest[end + 1..];
        }
        let dir = openat(parent.as_ref().unwrap_or(&self.fd), rest, flags, Mode::empty())?;
        if fstat(&dir)?.st_dev != self.id.0 {
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        self.check_inside(&dir, segments.len())?;
        Ok(dir)
    }

    fn check_inside(&self, dir: &OwnedFd, depth: usize) -> io::Result<()> {
        let up = if depth == 0 { ".".to_owned() } else { vec![".."; depth].join("/") };
        let ancestor = statat(dir, up.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        if (ancestor.st_dev, ancestor.st_ino) == self.id {
            Ok(())
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    pub(crate) fn file(&self, segments: &[String]) -> io::Result<File> {
        let Some((name, parents)) = segments.split_last().filter(|_| valid_path(segments, true)) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let parent = self.directory(parents)?;
        let expected = statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(expected.st_mode) != FileType::RegularFile || expected.st_dev != self.id.0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let file = openat(&parent, name.as_str(), OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | NO_LINKS,
            Mode::empty())?;
        let opened = fstat(&file)?;
        if FileType::from_raw_mode(opened.st_mode) != FileType::RegularFile
            || (opened.st_dev, opened.st_ino) != (expected.st_dev, expected.st_ino)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.check_inside(&parent, parents.len())?;
        Ok(File::from(file))
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::{fs, io::Read};

    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};

    use super::Root;

    #[test]
    fn a_directory_moved_outside_the_root_after_opening_is_refused() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let registered = base.join("project");
        fs::create_dir_all(registered.join("docs/guides")).unwrap();

        let root = Root::open(&registered).unwrap();
        let guides = root.directory(&["docs".to_owned(), "guides".to_owned()]).unwrap();
        fs::rename(registered.join("docs"), base.join("docs")).unwrap();
        assert!(root.check_inside(&guides, 2).is_err());
        fs::rename(base.join("docs"), registered.join("docs")).unwrap();
        assert!(root.check_inside(&guides, 2).is_ok());
        assert!(root.check_inside(&guides, 1).is_err(), "the wrong depth is not the root");
    }

    #[test]
    fn folders_beyond_the_kernel_path_length_limit_can_be_browsed_and_read() {
        let fixture = tempfile::tempdir().unwrap();
        let root_path = fixture.path().canonicalize().unwrap();
        let segments: Vec<String> = (0..5).map(|i| format!("{i}{}", "d".repeat(240))).collect();
        let relative = segments.join("/").len();
        assert!(relative >= 1024 && root_path.as_os_str().len() + 1 + relative > 1024);
        let mut dir = open(&root_path, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        for name in &segments {
            mkdirat(&dir, name.as_str(), Mode::from_raw_mode(0o755)).unwrap();
            dir = openat(&dir, name.as_str(), OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        }
        let notes = openat(&dir, "notes.txt", OFlags::WRONLY | OFlags::CREATE, Mode::from_raw_mode(0o644)).unwrap();
        File::from(notes).write_all(b"Deep content").unwrap();

        let root = Root::open(&root_path).unwrap();
        let mut remaining = 16;
        let listing = root.list(&segments, &mut remaining).unwrap();
        assert_eq!(listing.entries.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["notes.txt"]);
        let mut file = segments.clone();
        file.push("notes.txt".to_owned());
        let mut text = String::new();
        root.file(&file).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "Deep content");
    }

    #[test]
    fn device_and_linked_system_roots_are_refused() {
        assert!(Root::open(Path::new("/dev")).is_err());
        assert!(Root::open(Path::new("/tmp")).is_err());
        assert!(Root::open(Path::new("/private/tmp")).is_ok());
    }
}

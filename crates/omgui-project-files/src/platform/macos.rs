use std::fs::File;
use std::io::{self, ErrorKind::{CrossesDevices, InvalidData, InvalidInput, PermissionDenied, Unsupported}};
use std::{os::fd::OwnedFd, path::Path};

use rustix::fs::{AtFlags, Dev, Dir, FileType, Mode, OFlags, fstat, fstatfs, getpath, open, openat, statat};

use super::{diff::DiffKind, require, unix::relative_path};
use crate::valid_path;

const NO_LINKS: OFlags = OFlags::NOFOLLOW_ANY.union(OFlags::CLOEXEC);
const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(NO_LINKS);
const MAX_LOOKUP_BYTES: usize = 1023;

pub(crate) struct Root {
    fd: OwnedFd,
    id: (Dev, u64),
}

impl Root {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        require(path.is_absolute(), InvalidInput)?;
        let fd = open(path, DIRECTORY, Mode::empty())?;
        let fs_type = fstatfs(&fd)?.f_fstypename;
        require(!fs_type.map(|byte| byte as u8).starts_with(b"devfs\0"), Unsupported)?;
        let stat = fstat(&fd)?;
        Ok(Self { fd, id: (stat.st_dev, stat.st_ino) })
    }

    pub(super) fn confine(&self) -> io::Result<()> {
        super::sandbox::confine(&getpath(&self.fd)?)
    }

    pub(super) fn directory(&self, segments: &[String]) -> io::Result<OwnedFd> {
        let open_dir = |fd: &OwnedFd, path: &str| openat(fd, path, DIRECTORY, Mode::empty());
        let path = relative_path(segments)?;
        let mut rest = path.as_str();
        let mut parent = None;
        while rest.len() > MAX_LOOKUP_BYTES {
            let end = rest.as_bytes()[..=MAX_LOOKUP_BYTES].iter()
                .rposition(|&c| c == b'/').ok_or(InvalidInput)?;
            parent = Some(open_dir(parent.as_ref().unwrap_or(&self.fd), &rest[..end])?);
            rest = &rest[end + 1..];
        }
        let dir = open_dir(parent.as_ref().unwrap_or(&self.fd), rest)?;
        require(fstat(&dir)?.st_dev == self.id.0, CrossesDevices)?;
        self.check_inside(&dir, segments.len())?;
        Ok(dir)
    }

    fn check_inside(&self, dir: &OwnedFd, depth: usize) -> io::Result<()> {
        let up = if depth == 0 { ".".to_owned() } else { vec![".."; depth].join("/") };
        let ancestor = statat(dir, up.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        require((ancestor.st_dev, ancestor.st_ino) == self.id, PermissionDenied)
    }

    pub(crate) fn file(&self, segments: &[String]) -> io::Result<File> {
        require(valid_path(segments, true), InvalidInput)?;
        let (name, parents) = segments.split_last().ok_or(InvalidInput)?;
        let parent = self.directory(parents)?;
        let expected = statat(&parent, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        require(expected.st_dev == self.id.0 && FileType::from_raw_mode(expected.st_mode).is_file(), InvalidInput)?;
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | NO_LINKS;
        let file = openat(&parent, name.as_str(), flags, Mode::empty())?;
        let opened = fstat(&file)?;
        require(FileType::from_raw_mode(opened.st_mode).is_file(), InvalidData)?;
        require((opened.st_dev, opened.st_ino) == (expected.st_dev, expected.st_ino), InvalidData)?;
        self.check_inside(&parent, parents.len())?;
        Ok(File::from(file))
    }

    pub(crate) fn diff_entries(&self, segments: &[String], limit: usize) -> io::Result<Vec<(String, DiffKind)>> {
        let mut dir = Dir::new(self.directory(segments)?)?;
        let mut entries = Vec::new();
        let mut visited = 0;
        while let Some(entry) = dir.read() {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            visited += 1;
            if visited > limit {
                return Err(io::Error::other("This project exceeds the diff viewer’s traversal limit."));
            }
            let text = name.to_str().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "A file name is not valid UTF-8."))?;
            let file_type = match entry.file_type() {
                FileType::Unknown => match statat(dir.fd()?, name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                    Err(rustix::io::Errno::NOENT) => FileType::Unknown,
                    Err(error) => return Err(error.into()),
                },
                file_type => file_type,
            };
            let kind = match file_type {
                FileType::Directory => DiffKind::Directory,
                FileType::RegularFile => DiffKind::File,
                FileType::Symlink => DiffKind::Link,
                _ => DiffKind::Special,
            };
            entries.push((text.to_owned(), kind));
        }
        Ok(entries)
    }

    pub(crate) fn diff_directory(&self, segments: &[String]) -> io::Result<()> {
        self.directory(segments).map(drop)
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

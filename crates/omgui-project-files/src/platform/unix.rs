use std::io;

use rustix::fs::{AtFlags, Dir, FileType, statat};

use super::Root;
use crate::{EntryKind, Listing, valid_path};

pub(super) fn relative_path(segments: &[String]) -> io::Result<String> {
    if !valid_path(segments, false) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(if segments.is_empty() { ".".to_owned() } else { segments.join("/") })
}

impl Root {
    pub(crate) fn list(&self, segments: &[String], remaining: &mut usize) -> io::Result<Listing> {
        let mut dir = Dir::new(self.directory(segments)?)?;
        let mut listing = Listing::default();
        while let Some(entry) = dir.read() {
            if !listing.visit(remaining) {
                break;
            }
            let entry = entry?;
            let name = entry.file_name();
            let Ok(text) = name.to_str() else { continue };
            let mut file_type = entry.file_type();
            if file_type == FileType::Unknown {
                let Ok(stat) = statat(dir.fd()?, name, AtFlags::SYMLINK_NOFOLLOW) else { continue };
                file_type = FileType::from_raw_mode(stat.st_mode);
            }
            let kind = match file_type {
                FileType::Directory => EntryKind::Directory,
                FileType::RegularFile => EntryKind::File,
                _ => continue,
            };
            listing.add(text, kind);
        }
        Ok(listing.sorted())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Read, os::unix::fs::symlink};

    use super::Root;

    #[test]
    fn opened_root_is_not_retargeted_when_its_name_is_replaced_with_a_link() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let registered = base.join("project");
        let outside = base.join("outside");
        fs::create_dir(&registered).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(registered.join("file.txt"), "Project content").unwrap();
        fs::write(outside.join("file.txt"), "Outside content").unwrap();

        let root = Root::open(&registered).unwrap();
        fs::rename(&registered, base.join("renamed")).unwrap();
        symlink(outside, &registered).unwrap();

        let mut text = String::new();
        root.file(&["file.txt".to_owned()]).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "Project content");
        assert!(Root::open(&registered).is_err());
    }
}

mod platform;

use omgui_util_api::error::{Context, Errc, OrCode, Result, fail};
use std::{fs, io::{self, Write}, path::{Path, PathBuf}};

pub fn checked_entry(path: &Path, directory: bool, context: &str) -> io::Result<Option<fs::Metadata>> {
    let Some(meta) = optional(path.symlink_metadata())? else { return Ok(None) };
    let expected = if directory { meta.is_dir() } else { meta.is_file() };
    if is_link(&meta) || !expected {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("Unsafe {context} path: {}", path.display())));
    }
    Ok(Some(meta))
}

pub fn confined(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    use std::path::Component::{CurDir, Normal};
    let mut path = root.to_path_buf();
    if fs::symlink_metadata(root).is_ok_and(|meta| is_link(&meta)) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "symlinked root"));
    }
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            CurDir => continue,
            Normal(name) if platform::has_drive_or_stream(name) =>
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "drive or alternate stream in path")),
            Normal(name) => path.push(name),
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a relative path without '..'")),
        }
        let Some(meta) = optional(path.symlink_metadata())? else { continue };
        if is_link(&meta) { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "symlinks are not permitted")); }
        if parts.peek().is_some() && !meta.is_dir() { return Err(io::ErrorKind::NotADirectory.into()); }
    }
    Ok(path)
}

pub fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    write_atomic_checked(path, bytes, mode, || Ok(()))
}

pub fn write_atomic_checked(path: &Path, bytes: &[u8], mode: Option<u32>, before_commit: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let resolved = path.is_symlink().then(|| path.canonicalize()).transpose()?;
    let target = resolved.as_deref().unwrap_or(path);
    let dir = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut parents = dir.ancestors().map(|p| if p.as_os_str().is_empty() { Path::new(".") } else { p }).peekable();
    let missing: Vec<_> = std::iter::from_fn(|| parents.next_if(|p| !p.is_dir())).collect();
    let staging = parents.next().ok_or(io::ErrorKind::NotFound)?;
    let mut tmp = tempfile::NamedTempFile::new_in(staging)?;
    tmp.write_all(bytes)?;
    if let Some(perms) = platform::permissions(mode).or_else(|| target.metadata().ok().map(|meta| meta.permissions())) {
        tmp.as_file().set_permissions(perms)?;
    }
    tmp.as_file().sync_all()?;
    before_commit()?;
    let mut created = Vec::new();
    let commit = || -> io::Result<()> {
        for parent in missing.into_iter().rev() {
            match fs::create_dir(parent) {
                Ok(()) => created.push(parent),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists && parent.is_dir() => {}
                Err(err) => return Err(err),
            }
        }
        if staging != dir { before_commit()?; }
        tmp.persist(target).map(drop).map_err(Into::into)
    };
    commit().inspect_err(|_| {
        for parent in created.into_iter().rev() { let _ = fs::remove_dir(parent); }
    })?;
    sync_dir(dir)
}

pub fn write_json_atomic<T: serde::Serialize>(path: &Path, v: &T) -> Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(v).context(path.display())?, None).context(path.display())
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    read_optional(path).context(path.display())?.as_deref().map(serde_json::from_slice).transpose().context(path.display())
}

pub fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> { optional(fs::read(path)) }

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    result.map(Some).or_else(|err| if err.kind() == io::ErrorKind::NotFound { Ok(None) } else { Err(err) })
}

pub use crate::platform::*;

#[derive(Clone, Debug)]
pub struct Snapshot {
    path: PathBuf,
    original: Option<Vec<u8>>,
}

impl Snapshot {
    pub fn load(path: &Path) -> io::Result<Self> { Ok(Self { path: path.to_path_buf(), original: read_optional(path)? }) }
    pub fn path(&self) -> &Path { &self.path }
    pub fn contents(&self) -> Option<&[u8]> { self.original.as_deref() }

    pub fn text(&self) -> Result<&str> {
        std::str::from_utf8(self.contents().unwrap_or_default()).or_code(Errc::Parse).context(self.path.display())
    }

    pub fn is_current(&self) -> io::Result<bool> { Ok(read_optional(&self.path)? == self.original) }

    fn checked(result: io::Result<bool>, path: &Path) -> Result<()> {
        if result.context(path.display())? { return Ok(()); }
        fail(Errc::Conflict, format!("{} changed on disk since it was loaded", path.display()))
    }

    pub fn ensure_current(&self) -> Result<()> { Self::checked(self.is_current(), &self.path) }

    pub fn save(&mut self, bytes: &[u8]) -> io::Result<bool> {
        if !self.is_current()? {
            return Ok(false);
        }
        write_atomic(&self.path, bytes, None)?;
        self.original = Some(bytes.to_vec());
        Ok(true)
    }

    pub fn save_checked(&mut self, bytes: &[u8]) -> Result<()> { Self::checked(self.save(bytes), &self.path) }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn rejecting_atomic_commit_preserves_the_target_and_leaves_no_staging_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    fs::write(&target, b"original").unwrap();

    let denied = || Err(io::ErrorKind::PermissionDenied.into());
    let err = write_atomic_checked(&target, b"replacement", None, denied).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read(&target).unwrap(), b"original");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let parent = dir.path().join("new");
    let new_target = parent.join("file");
    for reject_immediately in [true, false] {
        let check = || if reject_immediately || parent.exists() { denied() } else { Ok(()) };
        assert_eq!(write_atomic_checked(&new_target, b"new", None, check).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!parent.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    write_atomic(&new_target, b"new", None).unwrap();
    assert_eq!(fs::read(new_target).unwrap(), b"new");
}

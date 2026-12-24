use std::io;
use std::path::Path;

use omgui_util_api::error::Errc;

#[cfg(windows)]
mod windows;

pub(crate) const UNRECOGNISED_KEYCHAIN_FAILURE: Errc = if cfg!(target_os = "macos") { Errc::Io } else { Errc::Unsupported };

#[cfg(windows)]
pub(crate) fn store_private(path: &Path, secret: &[u8]) -> io::Result<()> {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new().prefix(".node-key-").make_in(dir, windows::create)?;
    io::Write::write_all(file.as_file_mut(), secret)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn store_private(path: &Path, secret: &[u8]) -> io::Result<()> { omgui_fs::write_atomic(path, secret, Some(0o600)) }

#[cfg(target_os = "macos")]
pub(crate) fn os_status(error: &(dyn std::error::Error + Send + Sync + 'static)) -> Option<i32> {
    error.downcast_ref::<security_framework::base::Error>().map(|error| error.code())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn os_status(_: &(dyn std::error::Error + Send + Sync + 'static)) -> Option<i32> { None }

use omgui_util_api::error::Result;
use std::{fs, path::Path};

pub fn reparse_components(path: &Path) -> bool {
    #[cfg(windows)]
    {
        omgui_harness_runtime::platform::windows::reparse_components(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

pub fn is_linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

pub fn verify_private_dir(dir: &Path) -> Result<()> {
    omgui_harness_runtime::platform::verify_private_dir(dir, "Unsafe delegated session directory")
}

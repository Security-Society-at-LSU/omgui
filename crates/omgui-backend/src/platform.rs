use omgui_util_api::error::Result;
use std::path::Path;

pub use omgui_fs::is_link as is_linked;
#[cfg(windows)]
pub use omgui_harness_runtime::platform::windows::reparse_components;
#[cfg(not(windows))]
pub fn reparse_components(_: &Path) -> bool { false }

pub fn verify_private_dir(dir: &Path) -> Result<()> {
    omgui_harness_runtime::platform::verify_private_dir(dir, "Unsafe delegated session directory")
}

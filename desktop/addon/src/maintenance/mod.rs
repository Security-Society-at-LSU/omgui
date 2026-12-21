pub mod updates;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_napi::{blocking, operation_error};

#[cfg_attr(test, allow(dead_code, reason = "napi registers it outside test builds; calling it in tests would switch the test process to packaged helper lookup"))]
#[napi]
fn use_packaged_companions() -> Result<()> {
    let exe = std::env::current_exe().map_err(|error| operation_error("Find the packaged app", error))?;
    let dir = exe.parent().ok_or_else(|| Error::new(Status::GenericFailure, "The packaged app has no folder"))?;
    omgui_exec::program::use_packaged_companions(dir.to_path_buf());
    Ok(())
}

#[napi]
async fn migrate_legacy_data(data_dir: String) -> Result<()> {
    blocking(move || {
        let data = std::path::Path::new(&data_dir);
        let base = data.parent().filter(|_| data.file_name().is_some_and(|name| name == "omgui"))
            .ok_or_else(|| Error::new(Status::InvalidArg, "Expected the Oh My GUI data directory"))?;
        match omgui_exec::paths::migrate_data_dir(base, "loa", "omgui") {
            Ok(_) => Ok(()),
            Err(_) if data.is_dir() => Ok(()),
            Err(error) => Err(operation_error("Move the legacy loa data directory to omgui", error)),
        }
    }).await
}

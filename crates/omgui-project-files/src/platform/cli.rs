use std::process::ExitCode;

pub(super) fn run() -> ExitCode {
    #[cfg(target_os = "macos")]
    match omgui_project_files::helper::serve() {
        Ok(()) => return ExitCode::SUCCESS,
        Err(error) => eprintln!("omgui-files: {error}"),
    }
    #[cfg(not(target_os = "macos"))]
    eprintln!("omgui-files is only used on macOS");
    ExitCode::FAILURE
}

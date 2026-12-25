pub(crate) mod process;

pub fn opener_command(url: &str) -> (&'static str, Vec<&str>) {
    if cfg!(windows) {
        ("rundll32.exe", vec!["url.dll,FileProtocolHandler", url])
    } else {
        (PATH_OPENER, vec![url])
    }
}

pub const PATH_OPENER: &str = if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer.exe" } else { "xdg-open" };

pub const HOME_KEY: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

pub use process::{ManagedChild, reap, take_output};

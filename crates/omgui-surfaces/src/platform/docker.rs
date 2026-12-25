use super::io_error;
use omgui_util_api::error::{Errc, Result, fail};
use std::path::PathBuf;

#[cfg(unix)]
pub(super) type Connection = tokio::net::UnixStream;
#[cfg(windows)]
pub(super) type Connection = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
pub(super) const DEFAULT_HOST: &str = "unix:///var/run/docker.sock";
#[cfg(windows)]
pub(super) const DEFAULT_HOST: &str = "npipe:////./pipe/docker_engine";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Endpoint {
    #[cfg(unix)]
    Unix(PathBuf),
    #[cfg(windows)]
    Pipe(PathBuf),
}

impl Endpoint {
    pub(super) fn parse(host: &str) -> Result<Self> {
        if !host.contains(['?', '#', '%', '\\']) && !host.chars().any(char::is_control) {
            #[cfg(unix)]
            if let Some(path) = host.strip_prefix("unix://")
                && path.starts_with('/') && !path.starts_with("//") && path.len() > 1
            {
                return Ok(Self::Unix(path.into()));
            }
            #[cfg(windows)]
            if let Some(name) = host.strip_prefix("npipe:////./pipe/")
                && !name.is_empty() && !name.contains(['/', '*', ':', '"', '<', '>', '|'])
                && name.trim() == name && !name.ends_with('.')
            {
                return Ok(Self::Pipe(format!(r"\\.\pipe\{name}").into()));
            }
        }
        fail(Errc::Unsupported, "Docker requires a local Unix socket or Windows named pipe; remote endpoints are not supported")
    }

    pub(super) async fn connect(&self) -> Result<Connection> {
        let io = match self {
            #[cfg(unix)]
            Self::Unix(path) => tokio::net::UnixStream::connect(path).await,
            #[cfg(windows)]
            Self::Pipe(path) => {
                use tokio::net::windows::named_pipe::ClientOptions;
                const ERROR_PIPE_BUSY: i32 = 231;
                let options = ClientOptions::new();
                loop {
                    match options.open(path) {
                        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                        }
                        result => break result,
                    }
                }
            }
        };
        io.map_err(|e| io_error(e, "Could not connect to the selected local Docker Engine"))
    }
}

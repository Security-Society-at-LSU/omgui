use std::time::{Duration, Instant};

use crate::{BoxReader, BoxWriter};

#[cfg(windows)]
use std::{pin::Pin, task::{Context, Poll}};
#[cfg(windows)]
use tokio::{io::AsyncWrite, net::windows::named_pipe::ClientOptions};

#[cfg(unix)]
pub type Stream = tokio::net::UnixStream;
#[cfg(windows)]
pub type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

pub fn new_endpoint() -> String {
    let suffix = omgui_id::random_hex(16);
    #[cfg(unix)]
    { std::env::temp_dir().join(format!("omgui-netd-{suffix}/ipc.sock")).to_string_lossy().into_owned()}
    #[cfg(windows)]
    format!(r"\\.\pipe\omgui-netd-{suffix}")
}

pub fn split_stream(stream: Stream) -> (BoxReader, BoxWriter) {
    #[cfg(unix)]
    { let (read, write) = stream.into_split(); (Box::new(read), Box::new(write))}
    #[cfg(windows)]
    { let (read, write) = tokio::io::split(stream); (Box::new(read), Box::new(HalfCloseWriter(write))) }
}

pub fn is_transient(e: &std::io::Error) -> bool {
    #[cfg(windows)]
    if e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32) {
        return true;
    }
    e.kind() == std::io::ErrorKind::NotFound || (cfg!(unix) && e.kind() == std::io::ErrorKind::ConnectionRefused)
}

pub async fn connect_retry(
    endpoint: &str,
    deadline: Duration,
    mut abort: impl FnMut() -> Option<String>,
) -> std::io::Result<Stream> {
    let start = Instant::now();
    loop {
        #[cfg(unix)]
        let res = Stream::connect(endpoint).await;
        #[cfg(windows)]
        let res = ClientOptions::new().open(endpoint);
        let Err(ref e) = res else { return res };
        if !is_transient(e) || start.elapsed() >= deadline { return res; }
        if let Some(reason) = abort() { return Err(std::io::Error::other(reason)); }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(windows)]
pub struct HalfCloseWriter<W>(W);

#[cfg(windows)]
impl<W: AsyncWrite + Unpin> AsyncWrite for HalfCloseWriter<W> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_write(cx, &[]).map(|r| r.map(|_| ()))
    }
}

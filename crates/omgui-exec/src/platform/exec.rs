use std::io;
use std::path::Path;
#[cfg(unix)]
use std::process::Stdio;

#[cfg(unix)]
pub fn write_executable(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    use std::io::Write;
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    let written = writer.stdin.take().expect("stdin is piped").write_all(contents.as_ref());
    let status = writer.wait()?;
    written?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("writing {} failed: {status}", path.display()))) }
}

#[cfg(windows)]
pub fn write_executable(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    use std::ffi::{OsStr, OsString};
    let sidecar = |suffix: &str| OsString::from_iter([path.as_os_str(), OsStr::new(suffix)]);
    let contents = contents.as_ref();
    let script: Vec<_> = contents.iter().copied().enumerate()
        .filter_map(|(i, b)| (b != b'\r' || contents.get(i + 1) != Some(&b'\n')).then_some(b))
        .collect();
    std::fs::write(sidecar(".sh"), script)?;
    std::fs::write(sidecar(".cmd"), b"@bash.exe --noprofile --norc \"%~dpn0.sh\" %*\r\n")
}

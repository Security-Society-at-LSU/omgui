#[cfg(windows)]
pub(crate) fn try_junction(link: &std::path::Path, target: &std::path::Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
pub(crate) fn junction(link: &std::path::Path, target: &std::path::Path) {
    assert!(try_junction(link, target), "mklink /J {} -> {}", link.display(), target.display());
}

#[cfg(windows)]
pub(crate) fn convert_to_junction_in_place(dir: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

    let wide = |path: &std::path::Path| path.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let dir_w = wide(dir);
    let handle = unsafe {
        CreateFileW(
            dir_w.as_ptr(),
            windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let shown = target.display().to_string();
    let plain = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
    let substitute: Vec<u16> = format!("\\??\\{plain}").encode_utf16().collect();
    let print: Vec<u16> = plain.encode_utf16().collect();
    let (sub_chars, print_chars) = (substitute.len() as u16, print.len() as u16);
    let data_len = 8 + 2 * (sub_chars + print_chars + 2);
    let mut buffer = Vec::with_capacity(8 + data_len as usize);
    buffer.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_ne_bytes());
    buffer.extend_from_slice(&data_len.to_ne_bytes());
    buffer.extend_from_slice(&0u16.to_ne_bytes());
    for field in [0u16, 2 * sub_chars, 2 * (sub_chars + 1), 2 * print_chars] {
        buffer.extend_from_slice(&field.to_ne_bytes());
    }
    for unit in substitute.iter().chain(&[0]).chain(print.iter()).chain(&[0]) {
        buffer.extend_from_slice(&unit.to_ne_bytes());
    }
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let result = if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) };
    unsafe { CloseHandle(handle) };
    result
}

pub(crate) fn assert_no_temp_files(dir: &std::path::Path) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".omgui-tmp-"), "temporary file left behind in {}", current.display());
            if entry.file_type().unwrap().is_dir() && !entry.path().is_symlink() {
                stack.push(entry.path());
            }
        }
    }
}

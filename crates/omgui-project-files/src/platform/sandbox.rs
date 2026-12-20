use std::ffi::{CStr, c_char, c_int};
use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut};

const PROFILE: &CStr = c"(version 1)
(deny default)
(allow file-read-metadata (subpath (param \"ROOT\")))
(allow file-read-data (require-all (subpath (param \"ROOT\")) (vnode-type REGULAR-FILE DIRECTORY)))
(deny file-read-data (with no-log) (require-not (vnode-type REGULAR-FILE DIRECTORY)))
";

unsafe extern "C" {
    fn sandbox_init_with_parameters(
        profile: *const c_char,
        flags: u64,
        parameters: *const *const c_char,
        error: *mut *mut c_char,
    ) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

pub fn confine(root: &CStr) -> io::Result<()> {
    let parameters = [c"ROOT".as_ptr(), root.as_ptr(), null()];
    let mut error = null_mut();
    if unsafe { sandbox_init_with_parameters(PROFILE.as_ptr(), 0, parameters.as_ptr(), &mut error) } == 0 {
        return Ok(());
    }
    let reason = if error.is_null() {
        "sandbox_init_with_parameters failed".to_owned()
    } else {
        let reason = unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned();
        unsafe { sandbox_free_error(error) };
        reason
    };
    Err(io::Error::new(io::ErrorKind::PermissionDenied, reason))
}

pub fn close_inherited_descriptors() -> io::Result<()> {
    for entry in open_descriptors()? {
        if entry.proc_fd > 2 && unsafe { libc::close(entry.proc_fd) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn open_descriptors() -> io::Result<Vec<libc::proc_fdinfo>> {
    let mut capacity = 64;
    loop {
        let mut entries = Vec::<libc::proc_fdinfo>::with_capacity(capacity);
        let bytes = c_int::try_from(capacity * size_of::<libc::proc_fdinfo>())
            .map_err(|_| io::Error::other("too many open descriptors to list"))?;
        let filled = unsafe {
            libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDLISTFDS, 0, entries.as_mut_ptr().cast(), bytes)
        };
        let Ok(filled @ 1..) = usize::try_from(filled) else { return Err(io::Error::last_os_error()) };
        let listed = filled / size_of::<libc::proc_fdinfo>();
        if listed < capacity {
            unsafe { entries.set_len(listed) };
            return Ok(entries);
        }
        capacity *= 2;
    }
}

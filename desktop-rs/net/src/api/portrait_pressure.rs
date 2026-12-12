//! The socket, cropper and decoder share the process's file descriptors.

use std::error::Error;

#[cfg(unix)]
const DESCRIPTOR_ERRORS: [i32; 2] = [libc::EMFILE, libc::ENFILE];

#[cfg(windows)]
const DESCRIPTOR_ERRORS: [i32; 2] = [
    windows_sys::Win32::Foundation::ERROR_TOO_MANY_OPEN_FILES as i32,
    windows_sys::Win32::Networking::WinSock::WSAEMFILE,
];

/// A socket or file open failed due to local or system descriptor pressure.
pub fn descriptor_exhausted(mut error: &(dyn Error + 'static)) -> bool {
    loop {
        if let Some(io) = error.downcast_ref::<std::io::Error>()
            && io.raw_os_error().is_some_and(|code| DESCRIPTOR_ERRORS.contains(&code))
        {
            return true;
        }
        let Some(cause) = error.source() else { return false };
        error = cause;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_descriptor_exhaustion_is_retryable() {
        use std::io;
        for code in DESCRIPTOR_ERRORS {
            assert!(descriptor_exhausted(&io::Error::from_raw_os_error(code)));
        }
        #[cfg(unix)]
        let other = [libc::ECONNREFUSED, libc::EACCES, libc::ETIMEDOUT];
        #[cfg(windows)]
        let other = {
            use windows_sys::Win32::Networking::WinSock::{WSAEACCES, WSAECONNREFUSED, WSAETIMEDOUT};
            [WSAECONNREFUSED, WSAEACCES, WSAETIMEDOUT]
        };
        for code in other {
            assert!(!descriptor_exhausted(&io::Error::from_raw_os_error(code)));
        }
        assert!(!descriptor_exhausted(&io::Error::other("EMFILE")));
    }
}

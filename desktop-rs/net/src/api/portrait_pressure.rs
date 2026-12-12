//! The socket, cropper and decoder share the process's file descriptors.

use std::error::Error;

/// A socket or file open failed due to local or system descriptor pressure.
pub fn descriptor_exhausted(mut error: &(dyn Error + 'static)) -> bool {
    loop {
        if let Some(io) = error.downcast_ref::<std::io::Error>()
            && matches!(io.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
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
        for code in [libc::EMFILE, libc::ENFILE] {
            assert!(descriptor_exhausted(&io::Error::from_raw_os_error(code)));
        }
        for code in [libc::ECONNREFUSED, libc::EACCES, libc::ETIMEDOUT] {
            assert!(!descriptor_exhausted(&io::Error::from_raw_os_error(code)));
        }
        assert!(!descriptor_exhausted(&io::Error::other("EMFILE")));
    }
}

//! What carries the sound and the pictures of calls. The library that does it
//! is only in an app that was built with it, and runs there in a process of
//! its own: this program, started once more.

use clarp_engine::people::Begin;

#[cfg(feature = "e2e")]
pub(super) fn carrier() -> Option<Begin> {
    crate::e2e::calls::begin()
}

#[cfg(all(feature = "calls", not(feature = "e2e")))]
pub(super) fn carrier() -> Option<Begin> {
    // The file may be replaced by an update while this one runs.
    let this = if cfg!(target_os = "linux") { "/proc/self/exe".into() } else { std::env::current_exe().ok()? };
    Some(Box::new(move |wake| {
        let mut program = std::process::Command::new(&this);
        program.arg(clarp_calls::media::ARGUMENT);
        Some(Box::new(clarp_calls::Process::start(program, wake)?))
    }))
}

#[cfg(not(any(feature = "calls", feature = "e2e")))]
pub(super) fn carrier() -> Option<Begin> {
    None
}

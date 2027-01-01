//! The sound and the pictures of a call in a check: a stage that does what
//! the check says, or the process that carries them in a release
//! (`CLARP_CHECK_CALL_MEDIA` names it).

use std::cell::RefCell;

use clarp_calls::fake::Stage;
use clarp_engine::people::Begin;

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
}

/// None in a check of an app that cannot carry calls.
pub fn begin() -> Option<Begin> {
    if let Some(program) = std::env::var_os("CLARP_CHECK_CALL_MEDIA") {
        return Some(Box::new(move |wake| {
            let engine = clarp_calls::Process::start(std::process::Command::new(&program), wake)?;
            Some(Box::new(engine))
        }));
    }
    (std::env::var_os("CLARP_CHECK_NO_CALLS").is_none()).then(|| stage().begin())
}

pub fn stage() -> Stage {
    STAGE.with_borrow_mut(|stage| stage.get_or_insert_default().clone())
}

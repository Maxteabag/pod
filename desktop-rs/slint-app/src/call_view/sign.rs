//! Whether the person knows that a call is written down: they were told
//! aloud, and can see the red sign at this moment. Only then does the
//! organization hear that they do, and without that nothing is written down.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use clarp_engine::people::LiveCall;
use slint::ComponentHandle;

use super::sound;
use crate::{App, AppWindow, ChatLook, panel_webview};

/// Before the notice is tried again where it could not be said.
const AGAIN: Duration = Duration::from_secs(5);

/// The spoken notice of a call, by the call's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notice {
    None,
    Saying(u64),
    Said(u64),
    Failed(u64, Instant),
}

impl Notice {
    /// Whether it is to be said now, in call `call`.
    fn is_due(self, call: u64, now: Instant) -> bool {
        match self {
            Self::Saying(of) | Self::Said(of) => of != call,
            Self::Failed(of, at) => of != call || now.saturating_duration_since(at) >= AGAIN,
            Self::None => true,
        }
    }
}

thread_local! {
    static NOTICE: Cell<Notice> = const { Cell::new(Notice::None) };
    /// What the organization was told last.
    static SEEN: Cell<bool> = const { Cell::new(false) };
}

/// What is not shown is not seen, and what is hidden neither.
fn sees(sign: bool, notice: Notice, call: u64, in_sight: bool) -> bool {
    sign && notice == Notice::Said(call) && in_sight
}

pub(super) fn follow(app: &Rc<App>, window: &AppWindow) {
    let call = app.people.borrow().call().map(|call| (LiveCall::id(call), call.sign()));
    let (id, sign) = call.unwrap_or_default();
    if sign && NOTICE.get().is_due(id, Instant::now()) {
        NOTICE.set(Notice::Saying(id));
        sound::say_notice(move |said| {
            if NOTICE.get() == Notice::Saying(id) {
                NOTICE.set(if said { Notice::Said(id) } else { Notice::Failed(id, Instant::now()) });
            }
            crate::with_window(super::sync);
        });
    }
    let in_sight = window.global::<ChatLook>().get_window_shown() && !window.window().is_minimized() && !panel_webview::hides_calls(window);
    let seen = sees(sign, NOTICE.get(), id, in_sight);
    if SEEN.replace(seen) != seen {
        app.people.borrow_mut().sign_seen(seen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_says_that_they_see_a_sign_which_is_not_there_or_was_not_announced() {
        for sign in [true, false] {
            for in_sight in [true, false] {
                for notice in [Notice::None, Notice::Saying(7), Notice::Said(6), Notice::Said(7), Notice::Failed(7, Instant::now())] {
                    let all = sign && in_sight && notice == Notice::Said(7);
                    assert_eq!(sees(sign, notice, 7, in_sight), all, "{sign} {in_sight} {notice:?}");
                }
            }
        }
    }

    #[test]
    fn it_is_said_once_in_each_call() {
        let now = Instant::now();
        assert!(Notice::None.is_due(7, now));
        assert!(!Notice::Saying(7).is_due(7, now) && !Notice::Said(7).is_due(7, now));
        assert!(Notice::Said(6).is_due(7, now), "another call is another one");
        assert!(!Notice::Failed(7, now).is_due(7, now) && Notice::Failed(7, now).is_due(7, now + AGAIN), "and again where it did not work");
    }
}

//! Whose doing a request is. What a command of an agent has this app send,
//! answer or change goes to the Host with `X-Pod-Agent-Action: 1`; what the
//! person at this window does goes without (docs/protocol.md, "App command
//! attribution").
//!
//! The word belongs to the action and not to the request: whoever keeps
//! something to send it later keeps the word with it, and sends it under
//! [`acting`] then.

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::pin::pin;

use reqwest::header::{HeaderMap, HeaderValue};

/// Says that an agent has the app do it. The Host only ever takes something
/// away for it.
pub const HEADER: &str = "x-pod-agent-action";

thread_local! {
    static AGENT: Cell<bool> = const { Cell::new(false) };
}

/// Puts back what held before, also when what was done panics.
struct Before(bool);

impl Drop for Before {
    fn drop(&mut self) {
        AGENT.set(self.0);
    }
}

/// Whether what is done now is an agent's doing.
pub fn acts() -> bool {
    AGENT.get()
}

/// Does `what` as an agent's doing, or as the person's where `agent` is false.
pub fn acting<R>(agent: bool, what: impl FnOnce() -> R) -> R {
    let _before = Before(AGENT.replace(agent));
    what()
}

/// The same for something that waits in between. What others do on this
/// thread meanwhile is not part of it.
pub async fn acting_through<R>(agent: bool, what: impl Future<Output = R>) -> R {
    let mut what = pin!(what);
    poll_fn(|context| acting(agent, || what.as_mut().poll(context))).await
}

/// For a request that changes something. What only reads goes without.
pub(crate) fn mark(headers: &mut HeaderMap) {
    if acts() {
        headers.insert(HEADER, HeaderValue::from_static("1"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_holds_for_what_is_done_inside_and_no_longer() {
        assert!(!acts());
        acting(true, || {
            assert!(acts());
            acting(false, || assert!(!acts(), "what came meanwhile is not the agent's"));
            assert!(acts());
        });
        assert!(!acts());
        let broken = std::panic::catch_unwind(|| acting(true, || panic!("on purpose")));
        assert!(broken.is_err() && !acts());
    }

    #[tokio::test]
    async fn what_others_do_while_it_waits_is_theirs() {
        let (tell, told) = tokio::sync::oneshot::channel::<()>();
        let agents = acting_through(true, async {
            assert!(acts());
            told.await.unwrap();
            assert!(acts(), "also after it waited");
        });
        let persons = async {
            assert!(!acts());
            tell.send(()).unwrap();
        };
        tokio::join!(agents, persons);
        assert!(!acts());
    }
}

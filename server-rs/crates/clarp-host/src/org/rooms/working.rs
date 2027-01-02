//! The sign that an agent is at work on an answer, for the two whose chat it sits in.
//!
//! The chat's server hands it on and keeps nothing of it. It says until when it holds, and is given
//! again while the answer goes on: nobody sees an agent at work for long whose computer is gone. That
//! the answer is over is told at once, whatever ended it. A server that does not know this sign is
//! not given it, and nobody is told where giving it fails: no answer waits for that.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};

use super::{Seat, held};
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::routes::beside;

/// It is given again after so long.
const AGAIN: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(15)
};
/// It holds for so long each time, in milliseconds.
const HOLDS_MS: i64 = 30_000;
/// A place that is handed over waits no longer than this for its sign to be taken back.
const WAIT_MOST: Duration = Duration::from_secs(5);

/// The signs that are out now, each by where it is given.
#[derive(Default)]
pub(crate) struct Signs {
    out: Mutex<Vec<String>>,
    fewer: Notify,
}

impl Signs {
    fn given(self: &Arc<Self>, path: String) -> Out {
        held(&self.out).push(path.clone());
        let signs = self.clone();
        Out { signs, path }
    }
}

/// One of them, until it has been taken back.
struct Out {
    signs: Arc<Signs>,
    path: String,
}

impl Drop for Out {
    fn drop(&mut self) {
        let mut out = held(&self.signs.out);
        if let Some(at) = out.iter().position(|path| *path == self.path) {
            out.swap_remove(at);
        }
        drop(out);
        self.signs.fewer.notify_waiters();
    }
}

/// Where the sign of an agent is given that sits here. `None`: its room's server has no place for it
/// that it could be told of.
fn path(seat: &Seat) -> Option<String> {
    let place = &seat.let_in.as_ref()?.seat_id;
    Some(format!("/v1/rooms/{}/agents/{place}/working", seat.room_id))
}

/// Waits until nobody is told any more that the agents of these seats are at work, which answer
/// nothing there now: who has the place next has no say in what was said of it before.
pub(super) async fn are_over(app: &App, seats: &[Seat]) {
    let paths: Vec<String> = seats.iter().filter_map(path).collect();
    let signs = &app.org.rooms().signs;
    let all = async {
        loop {
            let fewer = signs.fewer.notified();
            if !held(&signs.out).iter().any(|path| paths.contains(path)) {
                return;
            }
            fewer.await;
        }
    };
    // The sign ends by itself where its server cannot be told.
    let _ = tokio::time::timeout(WAIT_MOST, all).await;
}

/// An agent is at work on an answer for as long as this is there.
pub(super) struct AtWork {
    _until: oneshot::Sender<()>,
}

impl AtWork {
    /// The agent of this seat begins an answer. `None`: nobody can be told.
    pub(super) fn begins(app: &App, seat: &Seat, org: &Arc<Membership>) -> Option<Self> {
        let sign = Sign {
            path: path(seat)?,
            org: org.clone(),
        };
        let out = app.org.rooms().signs.given(sign.path.clone());
        let clock = app.clock.clone();
        let (until, mut is_over) = oneshot::channel();
        tokio::spawn(async move {
            let _out = out;
            let mut was_given = false;
            loop {
                let holds_until = clock.now_ms() + HOLDS_MS;
                let works = json!({ "working": true, "until_ms": holds_until });
                was_given |= sign.is_given(works).await;
                // The other half of this is gone as soon as the answer is over.
                if tokio::time::timeout(AGAIN, &mut is_over).await.is_ok() {
                    break;
                }
            }
            if was_given {
                sign.is_given(json!({ "working": false })).await;
            }
        });
        Some(Self { _until: until })
    }
}

/// Where the sign is given.
struct Sign {
    org: Arc<Membership>,
    path: String,
}

impl Sign {
    /// Gives it. Answers whether its server knows it: one that did not answer may have heard it.
    async fn is_given(&self, sign: Value) -> bool {
        let (org, path) = (self.org.clone(), self.path.clone());
        let given = beside(move || {
            let knows_it = org.card()?.agent_working;
            if knows_it {
                // The next one may come through, and this one holds for half a minute at most.
                let _ = org.server().post(&path, &sign);
            }
            Ok(knows_it)
        });
        given.await.unwrap_or(false)
    }
}

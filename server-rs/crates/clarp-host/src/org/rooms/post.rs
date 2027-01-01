//! Having a message be in a room, once.
//!
//! A server that does not answer may have taken the message all the same. One that has chats
//! between two people knows a message by a name that its sender gives it, and has it once by that
//! name however often it comes. So what an agent answers is sent until it is there: nobody stands
//! beside it to say it again. Whoever has something said waits for it, and is told soon where no
//! answer comes. What they have said once more then goes by the same name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clarp_org::sha256_hex;
use serde_json::{Value, json};

use super::{AGAIN_LATEST, AGAIN_SOONEST, held};
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;

/// So often a message may be answered with an error, and is sent again.
const ERRORS_MOST: u32 = 5;
/// For how long a message that somebody waits for is sent again.
const WAITED_FOR: Duration = Duration::from_secs(3);
/// For how long it is known by which name a message went out that may be there or not.
const KEPT_FOR: Duration = Duration::from_secs(10 * 60);

/// A message for a room.
pub(in crate::org) struct Post<'a> {
    pub org: &'a Arc<Membership>,
    pub room_id: &'a str,
    pub message: Value,
}

/// Why it is not known to be there.
struct Missing {
    why: OrgRefusal,
    /// Sent again it would be there once, and that may do.
    again: bool,
}

impl Post<'_> {
    /// Sends it by this name.
    async fn goes(&self, name: &str) -> Result<Value, Missing> {
        let (org, name) = (self.org.clone(), name.to_owned());
        let path = format!("/v1/rooms/{}/messages", self.room_id);
        let mut message = self.message.clone();
        let sent = beside(move || {
            let knows_names = org.card()?.dms;
            if knows_names {
                message["client_message_id"] = json!(name);
            }
            Ok((knows_names, org.server().post(&path, &message)))
        });
        // Where its card could not be read, nothing went out.
        let (once, sent) = sent.await.unwrap_or_else(|why| (true, Err(why)));
        sent.map_err(|why| Missing {
            again: once && why.passing(),
            why,
        })
    }

    /// Has it be there as an agent's answer, for as long as the agent may speak: `None` where it may
    /// not any more. While its server is away nothing else is heard of the room either. One that
    /// its server has an error for each time is given up: the next answer waits behind it.
    pub(in crate::org) async fn answers<F: Future<Output = bool>>(
        &self,
        name: &str,
        may_speak: impl Fn() -> F,
    ) -> Option<Result<Value, OrgRefusal>> {
        let (mut waits, mut errors) = (AGAIN_SOONEST, 0);
        loop {
            let missing = match self.goes(name).await {
                Ok(there) => return Some(Ok(there)),
                Err(missing) => missing,
            };
            errors += u32::from(!missing.why.is_silence());
            if !missing.again || errors > ERRORS_MOST {
                return Some(Err(missing.why));
            }
            tokio::time::sleep(waits).await;
            if !may_speak().await {
                return None;
            }
            waits = (waits * 2).min(AGAIN_LATEST);
        }
    }

    /// Has it be there for somebody who waits for that.
    pub(super) async fn is_said(&self, app: &App) -> Result<Value, OrgRefusal> {
        let unsure = &app.org.rooms().unsure;
        let says = json!([self.org.org_id(), self.room_id, self.message]).to_string();
        let says = sha256_hex(says.as_bytes());
        let name = unsure.name_of(&says);
        let began = Instant::now();
        let mut waits = AGAIN_SOONEST;
        let missing = loop {
            match self.goes(&name).await {
                Err(missing) if missing.again && began.elapsed() < WAITED_FOR => {}
                Err(missing) if missing.why.passing() => break missing,
                sent => {
                    unsure.forgets(&says);
                    return sent.map_err(|missing| missing.why);
                }
            }
            tokio::time::sleep(waits).await;
            waits *= 2;
        };
        let then = if missing.again {
            "Have the same said again: then it is there once, and not twice."
        } else {
            "Read the room before you have it said again."
        };
        let message = format!(
            "{} It is not known whether the message is there. {then}",
            missing.why.message
        );
        Err(OrgRefusal {
            message,
            ..missing.why
        })
    }
}

/// The names of what went out and may be there or not, each by what it says.
#[derive(Default)]
pub(super) struct Unsure(Mutex<HashMap<String, (String, Instant)>>);

impl Unsure {
    /// The name for a message that says this: the one it went out by before, or else a new one.
    fn name_of(&self, says: &str) -> String {
        let mut names = held(&self.0);
        names.retain(|_, (_, since)| since.elapsed() < KEPT_FOR);
        let named = names.entry(says.to_owned());
        let (name, _) = named.or_insert_with(|| (crate::ids::hex(16), Instant::now()));
        name.clone()
    }

    /// It is known by now what became of it. The next one that says the same is another one.
    fn forgets(&self, says: &str) {
        held(&self.0).remove(says);
    }
}

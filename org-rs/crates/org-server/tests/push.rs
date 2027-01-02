//! What a member's phone is told while their app is not running: which phones, in what words, and
//! when nothing at all. How a push gets to a phone is in `org-core/tests/push_ways.rs`.
use org::*;
use org_core::push::{Notification, Outcome};
use org_core::{now_ms, AppState};
use org_server::push::{due, run, Due};
use phones::{with_phones, Phones};
use serde_json::{json, Value};
use std::sync::Arc;

#[path = "push/android.rs"]
mod android;
#[path = "push/attention.rs"]
mod attention;
#[path = "push/calls.rs"]
mod calls;
#[path = "push/delivery.rs"]
mod delivery;
#[path = "push/key.rs"]
mod key;
#[path = "push/messages.rs"]
mod messages;
#[path = "people/org.rs"]
mod org;
#[path = "push/phones.rs"]
mod phones;
#[path = "push/registration.rs"]
mod registration;
#[path = "push/rooms.rs"]
mod rooms;
#[path = "push/sealed.rs"]
mod sealed;
#[path = "calls/sfu.rs"]
mod sfu;

pub const PUSH: &str = "/v1/me/push";
/// Longer than a message waits for being read.
pub const LATER: i64 = 10_000;

/// alice, bob and carol, each with a phone that is told things, and the room of alice and bob.
pub struct Scene {
    pub org: Org,
    pub phones: Arc<Phones>,
    pub carol: Person,
    pub alice: Person,
    pub bob: Person,
    pub room: String,
}

/// A registration as an app sends it, reached by this.
pub fn registration(address: &str) -> Value {
    json!({"platform":"ios","environment":"production","alert_grant":format!("pg1.{address}"),
        "voip_grant":null,"features":[],"origin":"https://org-alpha.example.test"})
}

/// The same of an Android app.
pub fn android(address: &str) -> Value {
    json!({"platform":"android","environment":"production","alert_grant":format!("pg1.{address}")})
}

pub async fn register(org: &Org, who: &Person, body: Value) -> Reply {
    org.ask("PUT", PUSH, who).json(body).await
}

impl Scene {
    pub async fn new() -> Self {
        let phones = Arc::default();
        let org = with_phones(AppState::new_in_memory("org-alpha").unwrap(), &phones);
        Self::of(org, phones).await
    }

    pub async fn of(org: Org, phones: Arc<Phones>) -> Self {
        let carol = org.found("carol").await;
        let alice = org.join(&carol, "alice", json!({})).await;
        let bob = org.join(&carol, "bob", json!({})).await;
        for (who, name) in [(&carol, "carol"), (&alice, "alice"), (&bob, "bob")] {
            register(&org, who, registration(name)).await.is(200);
        }
        let room = org.post("/v1/dms", &alice, json!({"user_id":bob.id})).await;
        Self {
            room: text(&room.is(201)["room_id"]),
            org,
            phones,
            carol,
            alice,
            bob,
        }
    }

    pub fn path(&self, rest: &str) -> String {
        format!("/v1/rooms/{}{rest}", self.room)
    }

    pub async fn say(&self, who: &Person, body: &str) -> Value {
        let message = json!({ "body": body });
        self.org
            .post(&self.path("/messages"), who, message)
            .await
            .is(201)
    }

    pub fn taken(&self, after_ms: i64) -> Vec<Due> {
        due(&self.org.state, now_ms() + after_ms).unwrap()
    }

    /// What the phones are told by this time from now, each by what it is reached by.
    pub async fn told_by(&self, after_ms: i64) -> Vec<(String, Notification)> {
        for push in self.taken(after_ms) {
            push.send(&self.org.state).await.unwrap();
        }
        let mut given = std::mem::take(&mut *self.phones.given.lock().unwrap());
        given.sort_by(|a, b| a.0.cmp(&b.0));
        given
    }

    /// What they are told if nobody opens an app.
    pub async fn told(&self) -> Vec<(String, Notification)> {
        self.told_by(LATER).await
    }

    /// Whose phones are told something.
    pub async fn who(&self) -> Vec<String> {
        self.told().await.into_iter().map(|(to, _)| to).collect()
    }
}

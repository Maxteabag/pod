//! Two members call each other: who may, how a call goes and ends, who is told of it, when it is
//! recorded, and what the two then have of it. Nothing of what they say goes through this server, so a stand-in for the
//! media server says who is in the call. Who else gets in is in `dm_privacy.rs`.
use org::*;
use org_core::AppState;
use serde_json::{json, Value};
use sfu::Sfu;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[path = "calls/consent.rs"]
mod consent;
#[path = "people/idp.rs"]
mod idp;
#[path = "calls/joining.rs"]
mod joining;
#[path = "calls/lifecycle.rs"]
mod lifecycle;
#[path = "people/org.rs"]
mod org;
#[path = "calls/recordings.rs"]
mod recordings;
#[path = "calls/scribed.rs"]
mod scribed;
#[path = "calls/sfu.rs"]
mod sfu;
#[path = "calls/told.rs"]
mod told;
#[path = "calls/transcripts.rs"]
mod transcripts;
#[path = "calls/watched.rs"]
mod watched;

pub const STANDING: &str = "/v1/me/transcription-consent";
/// As long as it rings.
pub const RING: i64 = 45_000;

/// alice and bob, who has a second device, in an organization of carol's that has calls.
pub struct Scene {
    pub org: Org,
    pub sfu: Arc<Sfu>,
    pub carol: Person,
    pub alice: Person,
    pub bob: Person,
    pub desktop: Person,
    pub room: String,
    pub audio: PathBuf,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.audio);
    }
}

/// How somebody is called at the media server.
pub fn seat(person: &Person) -> String {
    format!("{}:{}", person.id, person.device)
}

impl Scene {
    pub async fn new() -> Self {
        Self::with(true).await
    }

    pub async fn with(records: bool) -> Self {
        Self::over(AppState::new_in_memory("org-alpha").unwrap(), records).await
    }

    pub async fn over(mut state: AppState, records: bool) -> Self {
        let sfu = Arc::new(Sfu::default());
        let audio = std::env::temp_dir().join(format!("calls-{}", uuid::Uuid::new_v4().simple()));
        state.calls = Some(Arc::new(sfu::calls(&sfu, records)));
        state.call_audio = Some(audio.clone());
        let org = Org::over(state);
        let carol = org.found("carol").await;
        let alice = org.join(&carol, "alice", json!({})).await;
        let bob = org.join(&carol, "bob", json!({})).await;
        let desktop = org.second(&carol, &bob, "bob").await;
        let room = open(&org, &alice, &bob).await;
        Self {
            org,
            sfu,
            carol,
            alice,
            bob,
            desktop,
            room,
            audio,
        }
    }

    /// The same data and the same media server, with a recorder or without one.
    pub fn restarted(&mut self, records: bool) {
        let mut state = self.org.state.clone();
        state.calls = Some(Arc::new(sfu::calls(&self.sfu, records)));
        self.org = Org::over(state);
    }

    /// The same, with its recordings here.
    pub fn records_in(&mut self, audio: PathBuf) {
        let mut state = self.org.state.clone();
        state.call_audio = Some(audio);
        self.org = Org::over(state);
    }

    pub fn calls(&self) -> String {
        format!("/v1/rooms/{}/calls", self.room)
    }

    pub async fn call(&self, who: &Person, media: &str, nonce: &str) -> Reply {
        let body = json!({"media":media,"client_nonce":nonce});
        self.org.post(&self.calls(), who, body).await
    }

    /// alice calls bob.
    pub async fn rings(&self) -> String {
        let nonce = uuid::Uuid::new_v4().to_string();
        let made = self.call(&self.alice, "audio", &nonce).await.is(201);
        text(&made["call"]["call_id"])
    }

    pub async fn act(&self, who: &Person, call: &str, what: &str, body: Value) -> Reply {
        self.org
            .post(&format!("/v1/calls/{call}/{what}"), who, body)
            .await
    }

    /// The call, as it is to alice.
    pub async fn now(&self, call: &str) -> Value {
        let path = format!("/v1/calls/{call}");
        self.org.get(&path, &self.alice).await["call"].take()
    }

    pub async fn state(&self, call: &str) -> String {
        text(&self.now(call).await["state"])
    }

    /// Says who is there now, and has the server look.
    pub async fn there(&self, call: &str, people: &[&Person]) {
        for person in [&self.alice, &self.bob, &self.desktop] {
            self.sfu.leave(call, &seat(person));
        }
        for person in people {
            self.sfu.enter(call, &seat(person));
        }
        self.look(call).await;
    }

    /// Has the server look at this call, as a word from the media server does.
    pub async fn look(&self, call: &str) {
        self.org.sql(&format!(
            "UPDATE calls SET checked_at = 0 WHERE id = '{call}'"
        ));
        org_calls::watch(&self.org.state).await;
    }

    /// A call that both of them are in.
    pub async fn talks(&self) -> String {
        let call = self.rings().await;
        self.act(&self.bob, &call, "answer", json!({}))
            .await
            .is(200);
        self.there(&call, &[&self.alice, &self.bob]).await;
        assert_eq!(self.state(&call).await, "active");
        call
    }

    /// Lets this much time go by for all that is written down of calls, and has the server see it.
    pub async fn later(&self, ms: i64) {
        self.pass(ms);
        org_calls::watch(&self.org.state).await;
    }

    pub fn pass(&self, ms: i64) {
        self.org.sql(&format!(
            "UPDATE calls SET created_at = created_at - {ms}, expires_at = expires_at - {ms},
                 answered_at = answered_at - {ms}, active_at = active_at - {ms},
                 ended_at = ended_at - {ms}, transcript_since = transcript_since - {ms},
                 checked_at = checked_at - {ms}, sfu_lost_at = sfu_lost_at - {ms};
             UPDATE call_people SET joined_at = joined_at - {ms}, left_at = left_at - {ms},
                 consent_at = consent_at - {ms};
             UPDATE call_windows SET start_ms = start_ms - {ms}, end_ms = end_ms - {ms};
             UPDATE call_absences SET start_ms = start_ms - {ms}, end_ms = end_ms - {ms};
             UPDATE call_jobs SET lease_until = lease_until - {ms}, due_ms = due_ms - {ms};
             UPDATE call_recordings SET expires_at = expires_at - {ms};
             UPDATE push_queue SET due_ms = due_ms - {ms};"
        ));
    }

    /// Somebody went back from a later version, whose table knows more words than this one. This
    /// call has one of them.
    pub fn cannot_be_read(&self, call: &str) {
        self.org.sql(&format!(
            "PRAGMA ignore_check_constraints = ON;
             UPDATE calls SET media = 'a_later_word' WHERE id = '{call}';
             PRAGMA ignore_check_constraints = OFF;"
        ));
    }

    /// Says once and for all whether calls may be recorded, as somebody who was shown the text.
    pub async fn answers(&self, who: &Person, answer: &str) {
        let body = json!({"answer":answer,"text_version":3});
        self.org.ask("PUT", STANDING, who).json(body).await.is(200);
    }

    pub async fn consents(&self, who: &Person, call: &str, answer: &str) -> Value {
        let said = self
            .act(who, call, "consent", json!({"answer":answer}))
            .await;
        said.is(200)["call"].take()
    }

    pub async fn shows(&self, who: &Person, call: &str, shown: bool) -> Value {
        let said = self.act(who, call, "sign", json!({"shown":shown})).await;
        said.is(200)["call"].take()
    }

    /// Asks as the recorder does.
    pub async fn scribe(&self, path: &str, body: Value) -> Reply {
        let scribe = Person {
            token: sfu::SCRIBE.to_string(),
            ..Person::nobody()
        };
        self.org
            .post(&format!("/v1/scribe/jobs{path}"), &scribe, body)
            .await
    }

    /// The next thing there is for the recorder to do, or null.
    pub async fn job(&self) -> Value {
        self.scribe("", json!({"wait_ms":0})).await.is(200)["job"].take()
    }

    /// Waits until this is so. What the server does on its own takes a moment.
    pub async fn until(&self, what: &str, so: impl Fn(&Self) -> bool) {
        for _ in 0..400 {
            if so(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("{what}");
    }

    /// What the log of actions has about calls, as administrators read it.
    pub async fn audited(&self) -> Vec<Value> {
        let log = self.org.get("/v1/audit?limit=1000", &self.carol).await;
        let entries = log["entries"].as_array().expect("entries").iter();
        let calls = entries.filter(|entry| text(&entry["action"]).starts_with("call."));
        calls.cloned().collect()
    }
}

/// The room of these two.
pub async fn open(org: &Org, one: &Person, other: &Person) -> String {
    let opened = org.post("/v1/dms", one, json!({"user_id":other.id})).await;
    text(&opened.json()["room_id"])
}

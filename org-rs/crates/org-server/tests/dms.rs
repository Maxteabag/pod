//! Two members talk to each other: how their room comes to be, what is said in it, what each keeps
//! about it for themselves, and the agents and files they bring. Who else gets in is in
//! `dm_privacy.rs`. What a list says of a room for more than two is here as well.
use org::*;
use serde_json::{json, Value};

#[path = "dms/all_agents.rs"]
mod all_agents;
#[path = "dms/copies.rs"]
mod copies;
#[path = "dms/files.rs"]
mod files;
#[path = "dms/for_owner.rs"]
mod for_owner;
#[path = "dms/groups.rs"]
mod groups;
#[path = "dms/messages.rs"]
mod messages;
#[path = "dms/moves.rs"]
mod moves;
#[path = "dms/open.rs"]
mod open;
#[path = "people/org.rs"]
mod org;
#[path = "dms/own.rs"]
mod own;
#[path = "dms/seats.rs"]
mod seats;
#[path = "dms/working.rs"]
mod working;

pub const DMS: &str = "/v1/dms";
pub const CREDENTIAL: &str = "/v1/me/host/credential";

/// alice and bob, and the room they have.
pub struct Two {
    pub org: Org,
    pub carol: Person,
    pub alice: Person,
    pub bob: Person,
    pub room: String,
}

impl Two {
    pub async fn new() -> Self {
        Self::of(Org::memory()).await
    }

    pub async fn of(org: Org) -> Self {
        let carol = org.found("carol").await;
        let alice = org.join(&carol, "alice", json!({})).await;
        let bob = org.join(&carol, "bob", json!({})).await;
        let opened = open(&org, &alice, &bob).await.is(201);
        Self {
            room: text(&opened["room_id"]),
            org,
            carol,
            alice,
            bob,
        }
    }

    pub fn path(&self, rest: &str) -> String {
        format!("/v1/rooms/{}{rest}", self.room)
    }

    pub async fn post(&self, who: &Person, message: Value) -> Reply {
        self.org.post(&self.path("/messages"), who, message).await
    }

    /// Says something, and gives the message as the server has it.
    pub async fn say(&self, who: &Person, body: &str) -> Value {
        self.post(who, json!({ "body": body })).await.is(201)
    }

    /// The bodies of a page of the history.
    pub async fn history(&self, who: &Person, query: &str) -> Vec<String> {
        let path = self.path(&format!("/history{query}"));
        let history = self.org.get(&path, who).await;
        let messages = history["messages"].as_array().unwrap().iter();
        messages.map(|message| text(&message["body"])).collect()
    }

    /// The room in the list of this person, or null.
    pub async fn listed(&self, who: &Person) -> Value {
        let dms = self.org.get(DMS, who).await;
        let mut dms = dms["dms"].as_array().unwrap().iter();
        let found = dms.find(|dm| dm["room_id"] == self.room.as_str());
        found.cloned().unwrap_or(Value::Null)
    }

    /// A Host that the organization runs for this member, who signed it in.
    pub async fn managed(&self, who: &Person) -> Person {
        let made = json!({"id":"hst_managed","user_id":who.id,"host_name":"host-managed",
            "host_url":"https://host.example.test","host_token":"test-owner-key"});
        let made = self.org.post("/v1/managed-hosts", &self.carol, made).await;
        made.is(201);
        let given = json!({"host_id":"hst_managed"});
        let given = self.org.post(CREDENTIAL, who, given).await.is(201);
        Person {
            id: who.id.clone(),
            device: "hst_managed".to_string(),
            token: text(&given["org_token"]),
            refresh: String::new(),
        }
    }

    /// Lets an agent of this Host in.
    pub async fn seat(&self, who: &Person, host: &Person, agent: &str, history: &str) -> Value {
        let seat = json!({"host_id":host.device,"agent_name":agent,"history":history});
        let made = self.org.post(&self.path("/agents"), who, seat).await;
        made.is(201)
    }
}

pub async fn open(org: &Org, who: &Person, with: &Person) -> Reply {
    org.post(DMS, who, json!({"user_id":with.id})).await
}

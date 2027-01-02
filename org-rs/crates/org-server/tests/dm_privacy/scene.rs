//! alice and bob talk to each other, with a file, an artifact, an agent of alice and two calls.
//! Whatever they say, name or show has one word in it, by which it is known wherever it turns up.
use super::calls::Calls;
use super::org::*;
use super::sfu::{self, Sfu};
use org_core::{sha256_hex, AppState};
use serde_json::{json, Value};
use std::sync::Arc;

pub const WORD: &str = "marigold";
const FILE: &str = "marigold seeds, in a file\n";
const FIRST: &str = "# marigold, the first draft";
const SECOND: &str = "# marigold, the second draft";

/// The people, before anything was said.
pub struct Cast {
    pub org: Org,
    pub sfu: Arc<Sfu>,
    /// Where their calls are recorded.
    audio: Arc<Disk>,
    pub owner: Person,
    pub alice: Person,
    pub bob: Person,
    /// The Host of alice.
    pub host: Person,
}

pub struct Scene {
    pub org: Org,
    pub sfu: Arc<Sfu>,
    audio: Arc<Disk>,
    pub owner: Person,
    pub alice: Person,
    pub bob: Person,
    /// The Host of alice. Its agent `agent-alice` sits in the room and reads all of it.
    pub host: Person,
    pub room: String,
    /// An artifact with a text, at its second revision, and one with a file.
    pub plan: String,
    pub notes: String,
    pub file: String,
    /// A file that alice has only begun to send.
    pub upload: String,
    pub seat: String,
    /// The seat that `agent-alice-2` of the same Host asks for.
    pub asked: String,
    /// A call that is over, what became of it, and one that both of them are in.
    pub call: String,
    pub transcript: String,
    pub running: String,
    /// Those of everything that was shown.
    pub hashes: Vec<String>,
}

/// Somebody who has no part in it.
pub struct Caller {
    pub name: &'static str,
    pub who: Person,
    /// What they are told at each door.
    pub code: &'static str,
    /// The ID of a Host of their own, to invite an agent of.
    pub host: String,
    /// Whether it is a person's own app.
    pub is_person: bool,
    /// Whether it is a Host whose owner is one of the two.
    pub may_ask: bool,
}

impl Caller {
    fn new(name: &'static str, who: &Person, code: &'static str) -> Self {
        Self {
            name,
            who: who.clone(),
            code,
            host: "hst_unknown".to_string(),
            is_person: false,
            may_ask: false,
        }
    }

    /// Another device of one of the two.
    pub fn own(name: &'static str, who: &Person, code: &'static str) -> Self {
        Self::new(name, who, code)
    }

    fn person(name: &'static str, who: &Person) -> Self {
        Self {
            is_person: true,
            ..Self::new(name, who, "room_forbidden")
        }
    }

    pub fn machine(name: &'static str, who: &Person, may_ask: bool) -> Self {
        Self {
            may_ask,
            host: who.device.clone(),
            ..Self::new(name, who, "room_forbidden")
        }
    }
}

impl Cast {
    /// Everybody who was never let in. Among them are those who may do anything else.
    pub async fn bystanders(&self) -> Vec<Caller> {
        let Self { org, owner, .. } = self;
        let team = |role: &str| json!({"role":role,"groups":["team"]});
        let admin = org.join(owner, "carol", json!({"role":"org_admin"})).await;
        let mut carol = Caller::person("an administrator", &admin);
        carol.host = org.host(&admin).await.device;
        let team_admin = org.join(owner, "team-carol", team("org_admin")).await;
        let team_owner = org.join(owner, "team-owner", team("member")).await;
        let path = format!("/v1/users/{}", team_owner.id);
        let role = json!({"role":"org_owner"});
        org.ask("PATCH", &path, owner).json(role).await.is(200);
        let group_admin = org.join(owner, "group-admin", team("group_admin")).await;
        let colleague = org.join(owner, "colleague", team("member")).await;
        let member = org.join(owner, "member", json!({})).await;
        let guest = org
            .join(owner, "guest", json!({"role":"external_guest"}))
            .await;
        let runner = org.runner(owner, "runner", &["team"]).await;
        let hosts = [
            org.host(&self.alice).await,
            org.host(&self.bob).await,
            org.host(&admin).await,
        ];
        let held = org.again(owner, "alice", "alice host", "host").await;
        let silent = org.again(owner, "alice", "alice old phone", "").await;
        let new = org.again(owner, "alice", "alice new phone", "app").await;
        vec![
            carol,
            Caller::person("an owner", owner),
            Caller::person("an administrator of their group", &team_admin),
            Caller::person("an owner of their group", &team_owner),
            Caller::person("the administrator of their group", &group_admin),
            Caller::person("a member of their group", &colleague),
            Caller::person("a member", &member),
            Caller::person("guest", &guest),
            Caller::machine("a runner of their group", &runner, false),
            Caller::machine("another Host of alice", &hosts[0], true),
            Caller::machine("the Host of bob", &hosts[1], true),
            Caller::machine("the Host of an administrator", &hosts[2], false),
            Caller::own(
                "a device of alice that a Host holds",
                &held,
                "room_forbidden",
            ),
            Caller::own(
                "an app of alice from before",
                &silent,
                "app_update_required",
            ),
            Caller::own(
                "an app that alice did not allow",
                &new,
                "device_not_approved",
            ),
        ]
    }

    pub async fn talk(self) -> Scene {
        let open = json!({"user_id":self.bob.id});
        let room = self.org.post("/v1/dms", &self.alice, open).await.is(201);
        let room = text(&room["room_id"]);
        let calls = self.call(&room).await;
        let Self {
            org,
            sfu,
            audio,
            owner,
            alice,
            bob,
            host,
        } = self;
        let agents = format!("/v1/rooms/{room}/agents");
        let seat = json!({"host_id":host.device,"agent_name":"agent-alice","history":"all"});
        let seat = org.post(&agents, &alice, seat).await.is(201);
        let follow = json!({"agent_name":"agent-alice","topics":["artifact.created"],
            "room_id":room});
        let follow = org.post("/v1/subscriptions", &host, follow).await;
        follow.is(201);
        let asked = json!({"agent_name":"agent-alice-2"});
        let asked = org.post(&format!("{agents}/request"), &host, asked).await;

        let path = format!("/v1/media?room_id={room}");
        let file = org.ask("POST", &path, &alice);
        let file = file.header("content-type", "text/plain").send(FILE).await;
        let file = text(&file.is(201)["media_id"]);
        let upload = json!({"room_id":room,"content_type":"text/plain","bytes":1000,
            "client_upload_id":"marigold"});
        let upload = org.post("/v1/media/uploads", &alice, upload).await;
        let scope = format!("room:{room}");
        let notes = json!({"title":"marigold.txt","summary":"seeds of marigold","media_id":file,
            "scope":scope,"source_room_id":room});
        let notes = org.post("/v1/artifacts", &alice, notes).await.is(201);
        let plan = json!({"title":"The marigold plan","content":FIRST,"scope":scope});
        let plan = org.post("/v1/artifacts", &bob, plan).await.is(201);
        let plan = text(&plan["id"]);
        let change = json!({"content":SECOND,"expected_revision":1});
        let change = org
            .ask("PUT", &format!("/v1/artifacts/{plan}"), &alice)
            .json(change);
        change.await.is(200);

        let Calls {
            over: call,
            transcript,
            running,
        } = calls;
        let words = org.get(&format!("/v1/artifacts/{transcript}"), &bob).await;
        let mut hashes = [FILE, FIRST, SECOND]
            .map(|text| sha256_hex(text.as_bytes()))
            .to_vec();
        hashes.push(text(&words["sha256"]));
        let scene = Scene {
            hashes,
            seat: text(&seat["seat_id"]),
            asked: text(&asked.is(201)["seat_id"]),
            notes: text(&notes["id"]),
            call,
            transcript,
            running,
            org,
            sfu,
            audio,
            owner,
            alice,
            bob,
            host,
            room,
            plan,
            file,
            upload: text(&upload.is(201)["upload_id"]),
        };
        let said = json!({"body":"Here are the marigold seeds","artifacts":[scene.notes]});
        scene.post(&scene.alice, said).await;
        scene.say(&scene.bob, "Marigold it is").await;
        let said = json!({"body":"marigold, says the agent","from_agent":"agent-alice"});
        scene.post(&scene.host, said).await;
        scene
    }
}

impl Scene {
    pub async fn people() -> Cast {
        let sfu = Arc::new(Sfu::default());
        let mut state = AppState::new_in_memory("org-alpha").unwrap();
        state.calls = Some(Arc::new(sfu::calls(&sfu, true)));
        let audio = Arc::new(Disk::new());
        state.call_audio = Some(audio.0.clone());
        let org = Org::over(state);
        let owner = org.found("dave").await;
        let team = |role: &str| json!({"role":role,"groups":["team"]});
        let alice = org.join(&owner, "alice", team("group_admin")).await;
        let bob = org.join(&owner, "bob", team("member")).await;
        let host = org.host(&alice).await;
        Cast {
            org,
            sfu,
            audio,
            owner,
            alice,
            bob,
            host,
        }
    }

    pub async fn new() -> Self {
        Self::people().await.talk().await
    }

    fn cast(&self) -> Cast {
        Cast {
            org: self.org.clone(),
            sfu: self.sfu.clone(),
            audio: self.audio.clone(),
            owner: self.owner.clone(),
            alice: self.alice.clone(),
            bob: self.bob.clone(),
            host: self.host.clone(),
        }
    }

    /// The bystanders, and a Host whose agent was sent away.
    pub async fn others(&self) -> Vec<Caller> {
        let mut others = self.cast().bystanders().await;
        let host = self.org.host(&self.bob).await;
        let agents = format!("/v1/rooms/{}/agents", self.room);
        let seat = json!({"host_id":host.device,"agent_name":"agent-bob","history":"all"});
        let seat = self.org.post(&agents, &self.bob, seat).await.is(201);
        let seat = format!("{agents}/{}", text(&seat["seat_id"]));
        let removed = self.org.ask("DELETE", &seat, &self.alice).send("").await;
        removed.is(200);
        let name = "a Host whose agent was sent away";
        others.push(Caller::machine(name, &host, true));
        others
    }

    pub async fn post(&self, who: &Person, message: Value) -> Value {
        let path = format!("/v1/rooms/{}/messages", self.room);
        self.org.post(&path, who, message).await.is(201)
    }

    pub async fn say(&self, who: &Person, body: &str) -> Value {
        self.post(who, json!({ "body": body })).await
    }

    /// What the room has to show, to somebody who is in it.
    pub async fn listed(&self, who: &Person) -> Vec<Value> {
        let path = format!("/v1/artifacts?scope=room:{}", self.room);
        let found = self.org.get(&path, who).await;
        found["artifacts"].as_array().unwrap().clone()
    }
}

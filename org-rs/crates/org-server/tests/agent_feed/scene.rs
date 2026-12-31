//! alice has a Host with two agents, and each of them sits in another conversation of hers. bob is
//! in a group with her. erin administers the organization, and is in no group.
use super::*;

pub const ARTIFACTS: &str = "/v1/artifacts";
pub const SUBSCRIPTIONS: &str = "/v1/subscriptions";

pub struct Scene {
    pub org: Org,
    pub alice: Person,
    pub bob: Person,
    pub erin: Person,
    /// The Host of alice.
    pub host: Person,
    /// alice and bob, with `agent-one` in it, and alice and erin, with `agent-two`.
    pub with_bob: String,
    pub with_erin: String,
    /// The room of the group.
    pub team: String,
}

impl Scene {
    pub async fn new() -> Self {
        let org = Org::memory();
        let carol = org.found("carol").await;
        let group = json!({"groups":["engineering"]});
        let alice = org.join(&carol, "alice", group.clone()).await;
        let bob = org.join(&carol, "bob", group).await;
        let erin = org.join(&carol, "erin", json!({"role":"org_admin"})).await;
        let host = org.host(&alice).await;
        let team = json!({"name":"Team","group_slug":"engineering"});
        let team = org.post("/v1/rooms", &bob, team).await.is(201);
        let mut scene = Self {
            with_bob: String::new(),
            with_erin: String::new(),
            team: text(&team["room_id"]),
            org,
            alice,
            bob,
            erin,
            host,
        };
        scene.with_bob = scene.dm(&scene.bob).await;
        scene
            .say(&scene.bob, &scene.with_bob, "before the agent")
            .await;
        scene.seat(&scene.with_bob, "agent-one", "new").await;
        scene.with_erin = scene.dm(&scene.erin).await;
        scene.seat(&scene.with_erin, "agent-two", "all").await;
        scene
    }

    async fn dm(&self, with: &Person) -> String {
        let open = json!({"user_id": with.id});
        let room = self.org.post("/v1/dms", &self.alice, open).await.is(201);
        text(&room["room_id"])
    }

    /// Where the agent of alice sits from now on.
    pub async fn seat(&self, room: &str, agent: &str, history: &str) -> String {
        let agents = format!("/v1/rooms/{room}/agents");
        let seat = json!({"host_id":self.host.device,"agent_name":agent,"history":history});
        let seat = self.org.post(&agents, &self.alice, seat).await.is(201);
        format!("{agents}/{}", text(&seat["seat_id"]))
    }

    pub async fn post(&self, who: &Person, room: &str, message: Value) -> Value {
        let path = format!("/v1/rooms/{room}/messages");
        self.org.post(&path, who, message).await.is(201)
    }

    pub async fn say(&self, who: &Person, room: &str, body: &str) {
        self.post(who, room, json!({ "body": body })).await;
    }

    /// The ID of a new artifact. It is for all unless its fields say otherwise.
    pub async fn publish(&self, who: &Person, title: &str, fields: Value) -> String {
        let mut body = json!({"title":title,"content":"The first draft","scope":"org"});
        merge(&mut body, fields);
        text(&self.org.post(ARTIFACTS, who, body).await.is(201)["id"])
    }

    /// Changes the artifact, from how it is now to whoever does.
    pub async fn change(&self, who: &Person, id: &str, fields: Value) {
        let path = format!("{ARTIFACTS}/{id}");
        let now = self.org.get(&path, who).await;
        let mut body = json!({"expected_revision": now["revision"]});
        merge(&mut body, fields);
        self.org.ask("PUT", &path, who).json(body).await.is(200);
    }

    /// The owner of the artifact has it for these alone.
    pub async fn share(&self, owner: &Person, id: &str, members: &[&Person]) {
        let path = format!("{ARTIFACTS}/{id}/sharing");
        let now = self.org.get(&path, owner).await;
        let members = members.iter();
        let members = members.map(|who| json!({"user_id": who.id, "role": "view"}));
        let wish = json!({"scope":"private","scope_role":"view",
            "members": members.collect::<Vec<_>>(),
            "expected_sharing_revision": now["sharing_revision"]});
        self.org.ask("PUT", &path, owner).json(wish).await.is(200);
    }

    pub async fn delete(&self, who: &Person, path: &str) {
        self.org.ask("DELETE", path, who).send("").await.is(200);
    }

    pub async fn pull(&self, who: &Person, asked: &str) -> Value {
        self.org.get(&format!("/v1/pull?{asked}"), who).await
    }
}

/// These fields of a list, in order.
pub fn fields(list: &Value, name: &str) -> Vec<String> {
    let list = list.as_array().expect("a list");
    list.iter().map(|item| text(&item[name])).collect()
}

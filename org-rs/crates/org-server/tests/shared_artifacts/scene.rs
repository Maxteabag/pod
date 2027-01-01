//! Everybody who can ask for an artifact: its owner alice, who is in a group with bob and a shared
//! machine; erin and frank, who are members; carol, who owns the organization; dave, a guest; and
//! a Host of each member.
use super::*;
use std::collections::BTreeMap;

pub const ARTIFACTS: &str = "/v1/artifacts";
pub const TITLE: &str = "Quarterly zebra";

pub struct Scene {
    pub org: Org,
    people: BTreeMap<String, Person>,
}

impl Scene {
    pub async fn memory() -> Self {
        Self::of(Org::memory()).await
    }

    pub async fn of(org: Org) -> Self {
        let carol = org.found("carol").await;
        let mut people = BTreeMap::new();
        for (name, more) in [
            ("alice", json!({"groups":["engineering"]})),
            ("bob", json!({"groups":["engineering"]})),
            ("erin", json!({})),
            ("frank", json!({})),
            ("dave", json!({"role":"external_guest"})),
        ] {
            people.insert(name.to_string(), org.join(&carol, name, more).await);
        }
        let machine = org.runner(&carol, "machine", &["engineering"]).await;
        people.insert("machine".to_string(), machine);
        people.insert("carol".to_string(), carol);
        for name in ["alice", "bob", "erin", "frank", "carol"] {
            let host = org.host(&people[name]).await;
            people.insert(format!("{name}-host"), host);
        }
        Self { org, people }
    }

    pub fn names(&self) -> Vec<String> {
        self.people.keys().cloned().collect()
    }

    pub fn who(&self, name: &str) -> &Person {
        &self.people[name]
    }

    pub fn members(&self, roles: &[(&str, &str)]) -> Value {
        let listed = roles.iter().map(|(name, role)| {
            let id = &self.who(name).id;
            json!({"user_id": id, "role": role})
        });
        listed.collect()
    }

    /// The ID of a new artifact. It is private unless its fields say otherwise.
    pub async fn publish(&self, name: &str, fields: Value) -> String {
        let mut body = json!({"title":TITLE,"content":"","scope":"private"});
        merge(&mut body, fields);
        let made = self.org.post(ARTIFACTS, self.who(name), body).await;
        text(&made.is(201)["id"])
    }

    pub async fn read(&self, name: &str, path: &str) -> Reply {
        self.org.read(path, self.who(name)).await
    }

    pub async fn ask(&self, method: &str, name: &str, path: &str, body: Value) -> Reply {
        let ask = self.org.ask(method, path, self.who(name));
        ask.json(body).await
    }

    /// Changes who the artifact is for, from how that is now.
    pub async fn share(
        &self,
        name: &str,
        id: &str,
        scope: &str,
        role: &str,
        members: &[(&str, &str)],
    ) -> Reply {
        let path = format!("{ARTIFACTS}/{id}/sharing");
        let now = self.read(name, &path).await.is(200);
        let wish = json!({"scope": scope, "scope_role": role, "members": self.members(members),
            "expected_sharing_revision": now["sharing_revision"]});
        self.ask("PUT", name, &path, wish).await
    }

    /// Changes the artifact, from how it is now.
    pub async fn change(&self, name: &str, id: &str, fields: Value) -> Reply {
        let path = format!("{ARTIFACTS}/{id}");
        let now = self.read("alice", &path).await.is(200);
        let mut body = json!({"expected_revision": now["revision"]});
        merge(&mut body, fields);
        self.ask("PUT", name, &path, body).await
    }

    pub async fn restore(&self, name: &str, id: &str, revision: u64, seen: u64) -> Reply {
        let body = json!({"revision": revision, "expected_revision": seen});
        let path = format!("{ARTIFACTS}/{id}/restore");
        self.ask("POST", name, &path, body).await
    }

    pub async fn upload(&self, name: &str, bytes: impl Into<Vec<u8>>) -> String {
        self.upload_to(name, "/v1/media", bytes).await
    }

    pub async fn upload_to(&self, name: &str, path: &str, bytes: impl Into<Vec<u8>>) -> String {
        let ask = self.org.ask("POST", path, self.who(name));
        let bytes: Vec<u8> = bytes.into();
        let sent = ask.header("content-type", "image/png").send(bytes).await;
        text(&sent.is(201)["media_id"])
    }

    /// What this file is to somebody who knows its ID, as a whole and in part.
    pub async fn opens(&self, name: &str, file: &str) -> bool {
        let path = format!("/v1/media/{file}");
        let whole = self.read(name, &path).await;
        let ask = self.org.ask("GET", &path, self.who(name));
        let part = ask.header("range", "bytes=0-0").send("").await;
        match (whole.status, part.status) {
            (200, 206) => true,
            _ => {
                whole.refused(404, "media_not_found");
                part.refused(404, "media_not_found");
                false
            }
        }
    }

    /// Everything on the stream of the organization from this place on, up to now.
    pub async fn told(&self, name: &str, place: &str) -> Vec<(String, Value)> {
        let mut events = self.org.listen(EVENTS, self.who(name), place).await;
        let last = self.mark().await;
        until(&mut events, &last).await
    }

    /// Something that everybody hears of.
    pub async fn mark(&self) -> String {
        let to_dave = self.members(&[("dave", "view")]);
        let fields = json!({"title":"Mark","content":"-","scope":"org","members":to_dave});
        self.publish("alice", fields).await
    }
}

/// What a stream says before it comes to this mark.
pub async fn until(events: &mut Events, mark: &str) -> Vec<(String, Value)> {
    let mut told = Vec::new();
    loop {
        let frame = events.event().await.expect("the mark");
        if frame.data["artifact_id"] == mark {
            return told;
        }
        told.push((frame.event, frame.data));
    }
}

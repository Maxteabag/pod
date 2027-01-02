//! Artifacts that are shared, with an organization's server beside them: what goes there, what
//! comes back, who reads it, and how it ends.

use axum::body::Bytes;
use axum::http::{HeaderMap, Method};
use serde_json::{Value, json};

use super::Shared;
use crate::bound_privacy::{OTHER_ORG, Reader};
use crate::client_control::driven;
use crate::org::testing::{Host, OrgServer, Printed, done, settled, until};
use crate::org::who::Asker;

mod came;
mod decided;
mod ending;
mod first;
mod going;
mod heard;
mod listed;
mod meanwhile;
mod named;
mod new_device;
mod news;
mod older;
mod readers;
mod reading;
mod refused;
mod removal;
mod theirs;
mod thrown_away;
mod together;
mod unsaved;
mod wall;

const HERS: &str = "agent-alice";
const OWN: &str = "agent-own";
/// Something that must not leave a computer, and what stands there instead.
const KEY: &str = "ghp_1234567890abcdefghij";
const TAKEN_OUT: &str = "[REDACTED:GITHUB_TOKEN]";

/// Alice's Host, with an agent that works for the organization and one that is her own.
struct Scene {
    host: Host,
    org: OrgServer,
}

impl Scene {
    async fn new(name: &str) -> Self {
        let org = OrgServer::start("org-alpha");
        for who in ["alice", "bob"] {
            org.person(who, "member");
        }
        let host = Host::new(name).await;
        host.sets_its_clock();
        crate::org::artifacts::start(&host.app);
        host.joins(&org, "usr-alice").await;
        for (session, org_id) in [(HERS, Some("org-alpha")), (OWN, None)] {
            host.agent(session, org_id).await;
            // It had its turn, so that what follows is not the first thing it hears.
            host.agent_asks(session, Method::GET, "/server-info", Value::Null)
                .await;
        }
        Self { host, org }
    }

    /// An artifact of this agent's. Answers its id.
    async fn publishes(&self, session: &str, kind: &str, payload: Value) -> String {
        let asked = json!({
            "session": session, "type": kind, "title": "The plan", "payload": payload,
        });
        let made = done(self.host.asks(Method::POST, "/artifacts", asked).await);
        made["artifact"]["artifact_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn writes(&self, session: &str, content: &str) -> String {
        self.publishes(session, "document", json!({ "content": content }))
            .await
    }

    /// The owner changes what stands in it.
    async fn rewrites(&self, id: &str, content: &str) {
        self.changes("", id, json!({ "payload_patch": { "content": content } }))
            .await;
    }

    /// The same by the owner (`""`) or by this agent, with any fields.
    async fn changes(&self, by: &str, id: &str, change: Value) {
        let path = format!("/artifacts/{id}");
        done(match by {
            "" => self.host.asks(Method::POST, &path, change).await,
            by => self.host.agent_asks(by, Method::POST, &path, change).await,
        });
    }

    /// A file of this agent's. Answers its id.
    async fn stores(&self, session: &str, name: &str, kind: &str, bytes: &[u8]) -> String {
        let (app, bytes) = (&self.host.app, Bytes::copy_from_slice(bytes));
        let member = app.member(session).unwrap();
        let stored = crate::media::store_bytes(app, &member, bytes, name, kind, "", "agent").await;
        stored.ok().unwrap().asset.asset_id
    }

    /// `pod-admin org artifact` with these words, by this agent or by the owner (`""`).
    async fn artifact(&self, by: &str, words: &[&str]) -> Printed {
        self.host
            .admin(by, &[&["org", "artifact"], words].concat())
            .await
    }

    /// The owner shares it. Answers what it is called in the organization.
    async fn shares(&self, id: &str) -> String {
        let shared = self
            .artifact("", &["share", id, "--org", "org-alpha"])
            .await;
        assert_eq!(shared.exit, 0, "{shared:?}");
        shared.out["org_sync"]["org_artifact_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// An agent has an app of its owner's share it.
    async fn is_shared_by_an_app(&self, id: &str) -> (u16, Value) {
        self.by_an_app_of(&[], id, "share-to-org").await
    }

    /// An agent has an app of its owner's share it or send it now, which is at work on a command of
    /// each of these agents. One that nobody here has the name of is gone.
    async fn by_an_app_of(&self, agents: &[&str], id: &str, what: &str) -> (u16, Value) {
        let (app, path) = (&self.host.app, format!("/artifacts/{id}/{what}"));
        let asked = json!({ "org_id": "org-alpha" });
        let of = |agent: &&str| {
            let member = app.member(agent);
            member.map_or((*agent).to_owned(), |it| it.record.agent_id.clone())
        };
        let ids: Vec<String> = agents.iter().map(of).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        driven(app, &ids, self.host.asks(Method::POST, &path, asked)).await
    }

    /// The artifact as its owner is shown it.
    async fn shown(&self, id: &str) -> Value {
        let path = format!("/artifacts/{id}");
        done(self.host.asks(Method::GET, &path, Value::Null).await)["artifact"].clone()
    }

    /// The same as this agent reads it.
    async fn read_by(&self, session: &str, id: &str) -> Value {
        let path = format!("/artifacts/{id}");
        let read = self
            .host
            .agent_asks(session, Method::GET, &path, Value::Null)
            .await;
        done(read)["artifact"].clone()
    }

    async fn text_of(&self, id: &str) -> String {
        self.shown(id).await["payload"]["content"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Where it is shared, as the artifact says itself.
    async fn sync_of(&self, id: &str) -> Value {
        self.shown(id).await["org_sync"].clone()
    }

    /// Waits until the artifact says this of its being shared.
    async fn stands(&self, id: &str, state: &str, revision: u64) {
        let what = format!("{state} at {revision}");
        until(&what, async || {
            let sync = self.sync_of(id).await;
            sync["state"] == state && sync["revision"] == revision
        })
        .await;
    }

    /// What it was, the newest first.
    async fn history(&self, id: &str) -> Vec<Value> {
        let path = format!("/artifacts/{id}/revisions");
        let said = done(self.host.asks(Method::GET, &path, Value::Null).await);
        said["revisions"].as_array().unwrap().clone()
    }

    /// The organization's copy, once it has come this far.
    async fn there(&self, org_artifact_id: &str, revision: u64) -> Value {
        let copy = || self.org.artifact(org_artifact_id).unwrap();
        let what = format!("revision {revision} there");
        until(&what, async || copy()["revision"] == revision).await;
        copy()
    }

    /// The names of what is kept here of the organization's artifacts in this folder.
    fn kept_in(&self, folder: &str) -> Vec<String> {
        let folder = self.host.app.org.folder("org-alpha").unwrap().join(folder);
        let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let names = all.map(|entry| entry.file_name().into_string().unwrap());
        names.filter(|name| name != "index.json").collect()
    }

    /// Somebody there changed it, and this Host hears of it.
    fn heard(&self, id: &str) {
        self.host.app.org.desk().hears(id, super::ANY);
    }

    /// How many versions were sent on top of another.
    fn sent(&self) -> usize {
        self.org.asked("PUT", "/v1/artifacts/")
    }

    /// How often this agent was given something to do or to know.
    async fn turns(&self, session: &str) -> usize {
        let log = format!("/log?session={session}");
        let log = done(self.host.asks(Method::GET, &log, Value::Null).await);
        log["turns"].as_array().unwrap().len()
    }
}

/// The names of the kinds of what was taken out, and how many there were.
fn taken_out(said: &Value) -> (u64, Vec<&str>) {
    let kinds = said["kinds"].as_array().unwrap().iter();
    (
        said["count"].as_u64().unwrap(),
        kinds.map(|kind| kind.as_str().unwrap()).collect(),
    )
}

fn png(tag: &[u8]) -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n".as_slice(), tag].concat()
}

#[tokio::test]
async fn artifact_sync_keeps_local_work_but_rechecks_a_cross_organization_grant() {
    let scene = Scene::new("artifact-sync-org").await;
    let id = scene.writes(HERS, "Private working notes").await;
    let agent_id = scene.host.record(HERS).agent_id;
    let mut ask = json!({"chat":{"agent_id":agent_id,"session":HERS,"known":[{"artifact_id":id}]}});
    let readers = |ids| {
        scene
            .host
            .app
            .fleet
            .amend(agent_id.clone(), crate::fleet::Amend::Readers(ids))
    };
    readers(vec![scene.host.record(OWN).agent_id])
        .await
        .unwrap()
        .unwrap();
    let first = done(
        scene
            .host
            .agent_asks(OWN, Method::POST, "/artifact-sync", ask.clone())
            .await,
    );
    let row = &first["chat"]["known"][0];
    assert_eq!(row["status"], "changed", "{first}");
    ask["chat"]["known"][0]["validator"] = row["validator"].clone();
    readers(Vec::new()).await.unwrap().unwrap();
    let second = done(
        scene
            .host
            .agent_asks(OWN, Method::POST, "/artifact-sync", ask.clone())
            .await,
    );
    assert_eq!(
        second,
        json!({"chat":{"status":"unavailable","known":[{"artifact_id":id,"status":"unavailable"}]}})
    );

    let org = scene.host.app.org.member("org-alpha").unwrap();
    org.entrance
        .refuses(&org.joined().host_token, "user_inactive");
    let local = done(scene.host.asks(Method::POST, "/artifact-sync", ask).await);
    assert_eq!(local["chat"]["known"][0]["status"], "changed");
    assert_eq!(local["chat"]["known"][0]["artifact"]["artifact_id"], id);
}

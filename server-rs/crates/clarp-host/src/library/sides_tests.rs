//! An artifact that others in an organization had a part in, on this Host: its owner is shown what
//! they made of it, its agent goes on from its own text, and what either of them changes reaches
//! the other's side. No server takes part here: what came from one is written down as it is by
//! `crate::org`.

use axum::http::Method;
use clarp_kernel::artifacts::history::InOrg;
use clarp_kernel::artifacts::shared::{self, Arrival, Linked, Says};
use clarp_org::{OrgLink, link};
use serde_json::{Value, json};

use super::*;
use crate::bound_privacy::Reader;
use crate::org::testing::{Host, done};

const AGENT: &str = "agent-alice";
const OURS: &str = "One\n\nTwo\n\nThree\n";
const THEIRS: &str = "One\n\nTwo, says bob\n\nThree\n";

struct Scene {
    host: Host,
}

impl Scene {
    /// A Host with one agent that works for its owner alone.
    async fn new(name: &str) -> Self {
        let host = Host::new(name).await;
        host.agent(AGENT, None).await;
        Self { host }
    }

    /// An artifact of the agent's, shared as revision 1 there.
    async fn shared(&self, id: &str, kind: &str, payload: Value) {
        let asked = json!({
            "session": AGENT, "artifact_id": id, "type": kind, "title": "Notes", "payload": payload,
        });
        done(self.host.asks(Method::POST, "/artifacts", asked).await);
        let first = Linked {
            at: Some(1),
            link: Some(live(1)),
            same: Some((1, by(1, "alice"))),
            ..Linked::default()
        };
        self.became(id, first, Vec::new()).await;
    }

    /// A document that bob has changed there since.
    async fn changed_by_bob(name: &str) -> Self {
        let scene = Self::new(name).await;
        scene
            .shared("doc", "document", json!({ "content": OURS }))
            .await;
        let says = says("document", json!({ "content": THEIRS }));
        scene.arrives("doc", 2, says, Vec::new()).await;
        scene
    }

    /// Bob made this of it, as this revision there.
    async fn arrives(&self, id: &str, revision: u64, says: Says, texts: Vec<(Page, String)>) {
        let arrival = Arrival {
            says,
            org: Some(by(revision, "bob")),
            others: true,
            author: Author::Unknown,
            made_at: None,
            restored_from: None,
        };
        let news = Linked {
            link: Some(live(revision)),
            arrivals: vec![arrival],
            ..Linked::default()
        };
        self.became(id, news, texts).await;
    }

    async fn became(&self, id: &str, linked: Linked, texts: Vec<(Page, String)>) {
        let want = Want::Linked {
            artifact_id: id.to_owned(),
            linked: Box::new(linked),
            texts,
        };
        let member = self.host.app.member(AGENT).unwrap();
        member.agent.artifact(want).await.unwrap().unwrap();
    }

    async fn owner(&self, path: &str) -> Value {
        done(self.host.asks(Method::GET, path, Value::Null).await)
    }

    async fn agent(&self, path: &str) -> Value {
        done(
            self.host
                .agent_asks(AGENT, Method::GET, path, Value::Null)
                .await,
        )
    }

    /// What the owner is shown of it, and what its agent is given.
    async fn both(&self, id: &str) -> (Value, Value) {
        let path = format!("/artifacts/{id}");
        let (owner, agent) = (self.owner(&path).await, self.agent(&path).await);
        (owner["artifact"].clone(), agent["artifact"].clone())
    }

    /// The same, as texts.
    async fn texts(&self, id: &str) -> (String, String) {
        let (owner, agent) = self.both(id).await;
        let text = |row: Value| row["payload"]["content"].as_str().unwrap().to_owned();
        (text(owner), text(agent))
    }

    async fn owner_writes(&self, id: &str, change: Value) -> Value {
        let path = format!("/artifacts/{id}");
        done(self.host.asks(Method::POST, &path, change).await)["artifact"].clone()
    }

    async fn agent_writes(&self, id: &str, change: Value) -> Value {
        let path = format!("/artifacts/{id}");
        done(
            self.host
                .agent_asks(AGENT, Method::POST, &path, change)
                .await,
        )["artifact"]
            .clone()
    }

    fn link(&self, id: &str) -> OrgLink {
        let view = self.host.app.member(AGENT).unwrap().agent.view();
        let link = view.books.artifacts.get(id).unwrap().org_sync.clone();
        serde_json::from_value(link.unwrap()).unwrap()
    }
}

fn live(revision: u64) -> Value {
    json!({
        "org_id": "org-alpha", "org_artifact_id": "art_1", "auto_push": true,
        "revision": revision, "state": "live", "kept": {},
    })
}

fn by(revision: u64, name: &str) -> InOrg {
    InOrg {
        artifact_id: "art_1".to_owned(),
        revision,
        user_id: format!("usr-{name}"),
        name: name.to_owned(),
        agent: String::new(),
    }
}

fn says(kind: &str, payload: Value) -> Says {
    Says {
        kind: kind.to_owned(),
        title: "Notes, by bob too".to_owned(),
        payload: payload.as_object().cloned().unwrap(),
        ..Says::default()
    }
}

fn numbers(rows: &Value) -> Vec<u64> {
    let rows = rows["revisions"].as_array().unwrap();
    rows.iter()
        .map(|row| row["revision"].as_u64().unwrap())
        .collect()
}

#[test]
fn what_is_only_for_this_computer_has_one_name() {
    assert_eq!(shared::INTERNAL, link::INTERNAL);
    assert_eq!(shared::SO, link::SO);
}

/// Everywhere an artifact is listed or opened, and in what a model looks through.
#[tokio::test]
async fn the_owner_is_shown_what_others_made_and_an_agent_what_it_wrote() {
    let scene = Scene::changed_by_bob("sides-shown").await;
    let (owner, agent) = scene.both("doc").await;
    assert_eq!(
        (&owner["title"], &owner["payload"]["content"]),
        (&json!("Notes, by bob too"), &json!(THEIRS))
    );
    assert_eq!(
        (&agent["title"], &agent["payload"]["content"]),
        (&json!("Notes"), &json!(OURS))
    );
    // Both are told where it is shared, and nobody what this computer keeps about that.
    for row in [&owner, &agent] {
        assert_eq!(row["org_sync"]["revision"], 2, "{row}");
        assert!(row["org_sync"].get(shared::INTERNAL).is_none(), "{row}");
        assert!(row.get("there").is_none(), "{row}");
    }
    assert_eq!(
        (&owner["history_revision"], &agent["history_revision"]),
        (&json!(2), &json!(1))
    );

    done(
        scene
            .host
            .asks(
                Method::POST,
                "/artifacts/doc/pin",
                json!({ "pinned": true }),
            )
            .await,
    );
    for list in [
        "/artifacts?full=1",
        "/artifacts?full=1&search=by%20bob",
        "/pinned-artifacts",
    ] {
        let rows = scene.owner(list).await;
        assert_eq!(
            rows["artifacts"][0]["title"], "Notes, by bob too",
            "{list}: {rows}"
        );
    }
    assert_eq!(
        scene.agent("/artifacts?full=1").await["artifacts"][0]["title"],
        "Notes"
    );
    assert_eq!(
        scene.agent("/pinned-artifacts").await["artifacts"][0]["title"],
        "Notes"
    );
    // It is not even told that something it cannot read has such a name.
    let found = scene.agent("/artifacts?full=1&search=by%20bob").await;
    assert_eq!(found["artifacts"], json!([]));

    let inbox = scene.owner("/attention/inbox").await.to_string();
    assert!(inbox.contains("Notes, by bob too"), "{inbox}");
    let inbox = scene.agent("/attention/inbox").await.to_string();
    assert!(inbox.contains("Notes") && !inbox.contains("bob"), "{inbox}");

    // What a model or a command looks through is an agent's side, whoever asks.
    let titles = |reader: &Reader| {
        let app = &scene.host.app;
        search_readable(app, reader, "", 10, |_| true, |found| json!(found.title))
    };
    assert_eq!(titles(&Reader::Owner), [json!("Notes")]);
    let found = find(&scene.host.app, "doc").unwrap();
    assert_eq!(found["title"], "Notes");
}

#[tokio::test]
async fn an_agent_is_told_that_others_changed_it_and_not_what_they_wrote() {
    let scene = Scene::changed_by_bob("sides-history").await;
    let path = "/artifacts/doc/revisions";
    let (owner, agent) = (scene.owner(path).await, scene.agent(path).await);
    assert_eq!((numbers(&owner), numbers(&agent)), (vec![2, 1], vec![2, 1]));
    assert_eq!(
        (&owner["current_revision"], &agent["current_revision"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(owner["revisions"][0]["title"], "Notes, by bob too");
    assert!(
        !agent["revisions"][0].to_string().contains("by bob too"),
        "{agent}"
    );

    let one = scene.owner(&format!("{path}?revision=2")).await;
    assert_eq!(one["revision"]["payload"]["content"], THEIRS);
    let one = |number: u64| format!("{path}?revision={number}");
    let host = &scene.host;
    let (status, said) = host
        .agent_asks(AGENT, Method::GET, &one(2), Value::Null)
        .await;
    assert_eq!(status, 403, "{said}");
    assert!(!said.to_string().contains("says bob"), "{said}");
    let (status, _) = host
        .agent_asks(AGENT, Method::GET, &one(1), Value::Null)
        .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn what_the_owner_changes_reaches_the_agents_text_without_what_others_wrote() {
    let scene = Scene::changed_by_bob("sides-owner").await;
    let change = json!({
        "expected_revision": 2, "title": "Better notes",
        "payload_patch": { "content": "One!\n\nTwo, says bob\n\nThree\n" },
    });
    let answered = scene.owner_writes("doc", change).await;
    assert_eq!(
        answered["payload"]["content"],
        "One!\n\nTwo, says bob\n\nThree\n"
    );
    let (owner, agent) = scene.texts("doc").await;
    assert_eq!(owner, "One!\n\nTwo, says bob\n\nThree\n");
    assert_eq!(agent, "One!\n\nTwo\n\nThree\n");
    let (owner, agent) = scene.both("doc").await;
    assert_eq!(
        (&owner["title"], &agent["title"]),
        (&json!("Better notes"), &json!("Notes"))
    );

    // It waits to be sent, made from the revision that was shown.
    let link = scene.link("doc");
    let waits = link.pending().unwrap();
    assert_eq!((waits.base_revision, waits.author.as_str()), (2, "human"));
    assert_eq!(owner["org_sync"]["state"], "sending");
    // The number the owner is shown is of what is shown, and one that is past is refused.
    let late = json!({ "expected_revision": 2, "title": "Late" });
    let (status, said) = scene.host.asks(Method::POST, "/artifacts/doc", late).await;
    assert_eq!(
        (status, &said["code"]),
        (409, &json!("revision_conflict")),
        "{said}"
    );
    assert_eq!(said["current_revision"], owner["history_revision"]);
}

#[tokio::test]
async fn what_an_agent_changes_is_put_together_with_what_others_made() {
    let scene = Scene::changed_by_bob("sides-agent").await;
    let change = json!({
        "expected_revision": 1,
        "payload_patch": { "content": "One\n\nTwo\n\nThree, and four\n" },
    });
    let answered = scene.agent_writes("doc", change).await;
    // It is answered with what it wrote.
    assert_eq!(
        answered["payload"]["content"],
        "One\n\nTwo\n\nThree, and four\n"
    );
    let (owner, agent) = scene.texts("doc").await;
    assert_eq!(owner, "One\n\nTwo, says bob\n\nThree, and four\n");
    assert_eq!(agent, "One\n\nTwo\n\nThree, and four\n");
    let link = scene.link("doc");
    let waits = link.pending().unwrap();
    assert_eq!(
        (waits.base_revision, waits.author.as_str()),
        (2, "agent:agent-alice")
    );

    // The same said again is no revision of either.
    let revisions = async || {
        let (owner, agent) = scene.both("doc").await;
        (
            owner["history_revision"].clone(),
            agent["history_revision"].clone(),
        )
    };
    let before = revisions().await;
    let same = json!({ "payload_patch": { "content": "One\n\nTwo\n\nThree, and four\n" } });
    scene.agent_writes("doc", same).await;
    assert_eq!(revisions().await, before);
    assert_eq!(scene.texts("doc").await, (owner, agent));
}

/// Both changed the same line. What the agent wrote is shown, and it waits as a change of what it
/// had read: whether the two go together is for the organization's server to say.
#[tokio::test]
async fn a_change_that_clashes_waits_on_what_its_agent_had_read() {
    let scene = Scene::changed_by_bob("sides-clash").await;
    let clash = "One\n\nTwo, says alice\n\nThree\n";
    scene
        .agent_writes("doc", json!({ "payload_patch": { "content": clash } }))
        .await;
    assert_eq!(
        scene.texts("doc").await,
        (clash.to_owned(), clash.to_owned())
    );
    let link = scene.link("doc");
    assert_eq!(link.revision, 2);
    assert_eq!(link.pending().unwrap().base_revision, 1);
    // What bob made is in the history still.
    let bobs = scene.owner("/artifacts/doc/revisions?revision=2").await;
    assert_eq!(bobs["revision"]["payload"]["content"], THEIRS);
}

/// A Host from before this one may have written it last, without what others had made of it. What
/// is changed before that is put back was made from what the agent had, and takes nothing away.
#[tokio::test]
async fn a_change_of_what_an_older_host_left_takes_nothing_from_others() {
    let scene = Scene::changed_by_bob("sides-older").await;
    let book = scene.host.app.member(AGENT).unwrap().agent.view();
    let book = &book.books.artifacts;
    let left = Artifact {
        revision: 0,
        there: None,
        org_sync: serde_json::to_value(OrgLink {
            own_revision: Some(1),
            ..scene.link("doc")
        })
        .ok(),
        ..book.get("doc").unwrap().clone()
    };
    let book = ArtifactBook::from_parts(vec![left.clone()], book.records().collect());
    let changed = says("document", json!({ "content": "One, says alice" }));
    for by in [Author::Agent("Alice".to_owned()), Author::Human] {
        let (next, _) = sides::both(&book, left.saying(changed.clone()), None, &by, &|_| None, 9);
        let link: OrgLink = serde_json::from_value(next.org_sync.unwrap()).unwrap();
        let state = link::State::Uncompared { conflict: None };
        assert_eq!((link.revision, link.state), (1, state), "{by}");
    }
}

/// A report has a page of its own, on both sides.
#[tokio::test]
async fn the_page_of_a_report_that_others_changed_is_shown_whole() {
    let scene = Scene::new("sides-report").await;
    let page = |words: &str| format!("<p>First</p>\n\n<p>{words}</p>\n\n<p>Last</p>\n");
    let report = json!({ "content": page("Ours"), "version": "v1", "read_only": true });
    scene.shared("report", "html_form", report).await;
    let theirs = page("Theirs");
    let kept = Page::of(&theirs);
    let mut there = says(
        "html_form",
        json!({ "version": "v1", "read_only": true, "answer_schema": reports::read_only_schema() }),
    );
    there.page = Some(kept.clone());
    scene
        .arrives("report", 2, there, vec![(kept, theirs.clone())])
        .await;
    assert_eq!(scene.texts("report").await, (theirs, page("Ours")));

    let next = "<p>First of all</p>\n\n<p>Ours</p>\n\n<p>Last</p>\n";
    let change = json!({ "payload_patch": { "content": next, "version": "v2" } });
    scene.agent_writes("report", change).await;
    let (owner, agent) = scene.texts("report").await;
    assert_eq!(
        owner,
        "<p>First of all</p>\n\n<p>Theirs</p>\n\n<p>Last</p>\n"
    );
    assert_eq!(agent, next);
    let history = scene.owner("/artifacts/report/revisions").await;
    assert_eq!(history["current_revision"], 4, "{history}");
    // Each revision has the page it had.
    let first = scene.owner("/artifacts/report/revisions?revision=1").await;
    assert_eq!(first["revision"]["payload"]["content"], page("Ours"));
}

/// The user listens to what the user is shown. What an agent reads of it later has no word of
/// the others.
#[tokio::test]
async fn a_recording_others_changed_is_listened_to_as_it_is_shown() {
    let scene = Scene::new("sides-playback").await;
    let app = &scene.host.app;
    let member = app.member(AGENT).unwrap();
    // The beginning of a recording is enough to be one.
    let tone = [b"ID3\x04\0\0\0\0\0\0\xff\xfb\x90\x64".as_slice(), &[0; 64]].concat();
    let stored = crate::media::store_bytes(
        app,
        &member,
        tone.into(),
        "a.mp3",
        "audio/mpeg",
        "",
        "agent",
    );
    let file = stored.await.ok().unwrap().asset.asset_id;
    let ours = json!({
        "url": format!("/media/{file}"), "file_name": "a.mp3",
        "mime_type": "audio/mpeg", "duration_ms": 60_000,
        "chapters": [{ "title": "Ours", "start_ms": 0 }],
    });
    scene.shared("talk", "audio", ours).await;
    let theirs = json!({
        "url": "/orgs/org-alpha/artifacts/art_1/media/med_0123456789abcdef0123456789abcdef",
        "file_name": "b.mp3", "mime_type": "audio/mpeg", "duration_ms": 120_000,
        "chapters": [{ "title": "Bob's", "start_ms": 0 }, { "title": "Bob's end", "start_ms": 90_000 }],
    });
    scene
        .arrives("talk", 2, says("audio", theirs), Vec::new())
        .await;

    let place = json!({
        "chapter_index": 1, "position_sec": 100.0, "device_time_ms": 1_000, "revision": 2,
    });
    let path = "/artifacts/talk/playback-progress";
    let kept = done(scene.host.asks(Method::PUT, path, place).await);
    assert_eq!(kept["playback_progress"]["position_sec"], 100.0, "{kept}");
    let row = scene.owner("/artifacts/talk").await;
    assert_eq!(
        row["artifact"]["playback_progress"]["chapter_index"], 1,
        "{row}"
    );

    let heard = json!({ "sessions": [{
        "session_id": "s1", "chapter_index": 1, "started_at_ms": 1_000, "ended_at_ms": 11_000,
        "position_start_ms": 90_000, "position_end_ms": 100_000, "listened_ms": 10_000,
    }] });
    done(
        scene
            .host
            .asks(Method::PUT, "/artifacts/talk/playback-history", heard)
            .await,
    );
    let history = scene.owner("/artifacts/playback-history").await;
    assert_eq!(
        history["sessions"][0]["artifact_title"], "Notes, by bob too",
        "{history}"
    );
    assert_eq!(history["coverage"][0]["duration_ms"], 120_000, "{history}");
    let history = scene.agent("/artifacts/playback-history").await;
    assert_eq!(
        history["sessions"][0]["artifact_title"], "Notes",
        "{history}"
    );
    assert!(!history.to_string().contains("ob's"), "{history}");
}

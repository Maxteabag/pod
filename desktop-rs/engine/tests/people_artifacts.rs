//! What an organization keeps and a person opened, against the fake
//! organization.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::{Duration, Instant};

use clarp_core::org_client::OrgKey;
use clarp_engine::people::{Link, People, PeopleChange};
use common::Host;
use desk::{Desk, answered, connection, org, say};
use serde_json::{Value, json};

fn shared(org: &Host, content: &str) -> String {
    let made = org.control_json("/__control/artifact", json!({"title": "Plan", "content": content, "content_type": "text/markdown"}));
    made["artifact_id"].as_str().unwrap().to_owned()
}

/// What bob made, and alice may read.
fn theirs(org: &Host, content: &str) -> String {
    let made = org.control_json("/__control/artifact", json!({
        "by": "bob", "title": "Plan", "content": content, "content_type": "text/markdown", "scope": "private",
        "members": [{"user_id": "usr_alice", "role": "view"}],
    }));
    made["artifact_id"].as_str().unwrap().to_owned()
}

/// bob decides what alice may do with it now.
fn share(org: &Host, id: &str, role: Option<&str>) {
    let members: Vec<_> = role.into_iter().map(|role| json!({"user_id": "usr_alice", "role": role})).collect();
    org.control("/__control/share_artifact", json!({"id": id, "scope": "private", "members": members}));
}

fn text<'a>(people: &'a People, org: &OrgKey, id: &str) -> Option<&'a str> {
    people.opened_artifact(org, id)?.detail.as_ref().map(|detail| detail.content.as_str())
}

fn title<'a>(people: &'a People, org: &OrgKey, id: &str) -> Option<&'a str> {
    people.opened_artifact(org, id)?.detail.as_ref().map(|detail| detail.summary.title.as_str())
}

fn reads(org: &Host, id: &str) -> Vec<Value> {
    answered(org, "GET", &format!("/v1/artifacts/{id}"))
}

#[test]
fn an_artifact_somebody_looks_at_is_read_again_when_it_changes() {
    let org = org("artifact-open", &[]);
    let id = shared(&org, "# The plan");
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    assert!(desk.people.opened_artifact(&key, &id).is_none(), "nobody asked for it");
    desk.people.open_artifact(&key, &id);
    desk.until("its text", |people| text(people, &key, &id) == Some("# The plan"));
    assert!(desk.changes.contains(&PeopleChange::Artifact(key.clone(), id.clone())));

    org.control("/__control/rename_artifact", json!({"id": id, "title": "Plan for Friday"}));
    desk.until("its new title", |people| title(people, &key, &id) == Some("Plan for Friday"));
    assert_eq!(desk.people.known_artifact(&key, &id).unwrap().title, "Plan for Friday");
    assert!(desk.people.known_artifact(&key, "art_other").is_none() && !desk.people.artifact_closed(&key, &id));

    // The other person changes it while nobody is there to hear of it.
    org.control("/__control/offline", json!({}));
    org.control("/__control/rename_artifact", json!({"id": id, "title": "Plan for Monday"}));
    desk.settle(Duration::from_millis(300));
    assert_eq!(text(&desk.people, &key, &id), Some("# The plan"), "what was read stays to be read");
    org.control("/__control/online", json!({}));
    desk.until("what was missed", |people| title(people, &key, &id) == Some("Plan for Monday"));

    desk.people.leave_artifact(&key, &id);
    // One that was asked for before that may still be on its way.
    desk.settle(Duration::from_millis(300));
    let before = reads(&org, &id).len();
    org.control("/__control/rename_artifact", json!({"id": id, "title": "Plan for later"}));
    desk.settle(Duration::from_millis(300));
    assert!(desk.people.opened_artifact(&key, &id).is_none());
    assert_eq!(reads(&org, &id).len(), before, "nobody looks at it any more");
}

/// The words of a refusal are the ones a person can do something with, and
/// asking again is all it takes.
#[test]
fn what_could_not_be_read_says_so_and_is_read_when_asked_again() {
    let org = org("artifact-fail", &[]);
    let id = shared(&org, "# The plan");
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    org.control("/__control/fail", json!({"method": "GET", "path": format!("/artifacts/{id}"), "status": 500, "error": "internal"}));
    desk.people.open_artifact(&key, &id);
    desk.until("a reason", |people| people.opened_artifact(&key, &id).is_some_and(|open| open.problem.is_some()));
    let open = desk.people.opened_artifact(&key, &id).unwrap();
    assert!(!open.gone && open.detail.is_none());
    desk.people.open_artifact(&key, &id);
    desk.until("its text", |people| text(people, &key, &id).is_some());
    assert_eq!(desk.people.opened_artifact(&key, &id).unwrap().problem, None);
}

/// The one who shared it took it back. The chat says so too, and no word of
/// it is held.
#[test]
fn what_is_not_shared_any_more_is_let_go_everywhere() {
    let org = org("artifact-gone", &[]);
    let id = shared(&org, "marigold");
    say(&org, "bob", "Hi");
    org.control("/__control/say", json!({"from": "bob", "body": "Have a look", "artifacts": [id]}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    let bob = desk.open("bob");
    desk.until("its card", |people| people.artifact(&bob, &id).is_some());
    desk.people.open_artifact(&key, &id);
    desk.until("its text", |people| text(people, &key, &id) == Some("marigold"));

    org.control("/__control/drop_artifact", json!({"id": id}));
    desk.people.open_artifact(&key, &id);
    desk.until("it is gone", |people| people.opened_artifact(&key, &id).is_some_and(|open| open.gone));
    let open = desk.people.opened_artifact(&key, &id).unwrap();
    assert!(open.detail.is_none() && open.problem.is_none());
    assert!(desk.people.artifact_gone(&bob, &id), "its card says so at once");
}

/// The same ID in two organizations is two artifacts, and one organization
/// is never asked about the other's.
#[test]
fn an_artifact_is_read_where_it_is_kept() {
    let (alpha, beta) = (org("artifact-alpha", &[]), org("artifact-beta", &["--org", "org-beta"]));
    let (one, other) = (shared(&alpha, "alpha words"), shared(&beta, "beta words"));
    assert_eq!(one, other);
    let mut desk = Desk::new(&alpha.dir.join("people"));
    desk.join(connection(&alpha, "org-alpha"));
    desk.join(connection(&beta, "org-beta"));
    let (here, there) = (connection(&alpha, "org-alpha").key(), connection(&beta, "org-beta").key());
    desk.people.open_artifact(&there, &other);
    desk.until("its text", |people| text(people, &there, &other) == Some("beta words"));
    assert!(desk.people.opened_artifact(&here, &one).is_none());
    assert_eq!(reads(&alpha, &one).len(), 0);
    desk.leave(&there);
    assert!(desk.people.opened_artifact(&there, &other).is_none());
}

/// The organization says so by itself, and asking is not needed for it.
#[test]
fn an_artifact_closes_the_moment_it_is_for_this_person_no_more() {
    let org = org("artifact-ended", &[]);
    let id = theirs(&org, "marigold");
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the connection", |people| people.organizations()[0].link == Link::Connected);
    desk.people.open_artifact(&key, &id);
    desk.until("its text", |people| text(people, &key, &id) == Some("marigold"));
    let before = reads(&org, &id).len();
    share(&org, &id, None);
    desk.until("it is gone", |people| people.opened_artifact(&key, &id).is_some_and(|open| open.gone && open.detail.is_none()));
    assert_eq!(reads(&org, &id).len(), before);

    share(&org, &id, Some("edit"));
    desk.until("its text again", |people| text(people, &key, &id) == Some("marigold"));
    assert!(!desk.people.opened_artifact(&key, &id).unwrap().gone);

    org.control("/__control/delete_artifact", json!({"id": id}));
    desk.until("it was deleted", |people| people.opened_artifact(&key, &id).is_some_and(|open| open.gone && open.detail.is_none()));
}

/// A page can show one that nobody opened and that came with no message.
#[test]
fn what_was_taken_back_stays_closed_wherever_it_was_shown() {
    let org = org("artifact-closed", &[]);
    let id = theirs(&org, "marigold");
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the connection", |people| people.organizations()[0].link == Link::Connected);
    assert!(!desk.people.artifact_closed(&key, &id));
    share(&org, &id, None);
    desk.until("it is closed", |people| people.artifact_closed(&key, &id));
    let elsewhere = OrgKey::new("org-beta", "https://beta.example.test");
    assert!(desk.people.artifact_closed(&elsewhere, &id), "nobody is signed in there");
    share(&org, &id, Some("view"));
    desk.until("it is open again", |people| !people.artifact_closed(&key, &id));

    org.control("/__control/delete_artifact", json!({"id": id}));
    desk.until("it was deleted", |people| people.artifact_closed(&key, &id));
}

#[test]
fn what_was_deleted_is_gone_from_the_chat_it_came_with() {
    let org = org("artifact-deleted", &[]);
    say(&org, "bob", "Hi");
    let made = org.control_json("/__control/artifact", json!({
        "by": "bob", "title": "Plan", "content": "marigold", "content_type": "text/markdown", "scope": "room:room_alice_bob",
        "source_room_id": "room_alice_bob",
    }));
    let id = made["artifact_id"].as_str().unwrap().to_owned();
    org.control("/__control/say", json!({"from": "bob", "body": "Have a look", "artifacts": [id]}));
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("its card", |people| people.artifact(&bob, &id).is_some());
    org.control("/__control/delete_artifact", json!({"id": id}));
    desk.until("its card says so", |people| people.artifact_gone(&bob, &id));
    assert!(desk.people.artifact(&bob, &id).is_none() && desk.people.shared(&bob).next().is_none());
}

/// What was asked for while it could be read arrives after it cannot.
#[test]
fn an_answer_that_was_under_way_brings_nothing_back() {
    let org = org("artifact-late", &[]);
    let id = theirs(&org, "marigold");
    say(&org, "bob", "Hi");
    org.control("/__control/say", json!({"from": "bob", "body": "Have a look", "artifacts": [id]}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    org.control("/__control/hold", json!({"path": format!("/artifacts/{id}")}));
    desk.people.open_artifact(&key, &id);
    let bob = desk.open("bob");
    // For whoever looks at it, and for the chat it came with.
    desk.until("both are under way", |_| org.requests("GET", &format!("/v1/artifacts/{id}")).len() == 2);
    share(&org, &id, None);
    desk.until("it is gone", |people| people.opened_artifact(&key, &id).is_some_and(|open| open.gone));
    org.control("/__control/release", json!({}));
    let nothing = |people: &People| text(people, &key, &id).is_none() && people.artifact(&bob, &id).is_none();
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        desk.pump();
        assert!(nothing(&desk.people), "what came late is never held, not for a moment");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(desk.people.opened_artifact(&key, &id).unwrap().gone && desk.people.artifact_gone(&bob, &id));
}

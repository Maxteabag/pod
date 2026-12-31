//! What an organization keeps and a person opened, against the fake
//! organization.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::org_client::OrgKey;
use clarp_engine::people::{People, PeopleChange};
use common::Host;
use desk::{Desk, answered, connection, org, say};
use serde_json::{Value, json};

fn shared(org: &Host, content: &str) -> String {
    let made = org.control_json("/__control/artifact", json!({"title": "Plan", "content": content, "content_type": "text/markdown"}));
    made["artifact_id"].as_str().unwrap().to_owned()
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

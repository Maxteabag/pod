//! What an organization keeps and a person opened, against the fake
//! organization.

mod common;
#[path = "common/people.rs"]
mod desk;
#[path = "common/history.rs"]
mod panel;

use std::time::{Duration, Instant};

use clarp_core::org_client::{OrgKey, Turn};
use clarp_core::versions::Author;
use clarp_engine::history::Outcome;
use clarp_engine::people::{Link, People, PeopleChange, Remote};
use clarp_net::history::HistoryProblem;
use common::Host;
use desk::{Desk, answered, connection, everything_in, org, say};
use panel::Panel;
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

/// What it was before is read where it is kept, and brought back there.
#[test]
fn an_earlier_version_is_looked_at_and_brought_back() {
    let org = org("artifact-history", &[]);
    let id = shared(&org, "One boat.");
    org.control("/__control/change_artifact", json!({"id": id, "by": "bob", "agent": "agent-bob", "content": "Two boats.", "version_label": "v2"}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the organization has said what it can do", |people| people.history_of(&key, &id).is_some());
    let mut panel = Panel::of(desk.people.history_of(&key, &id).unwrap());
    let rows: Vec<_> = panel.versions().page.versions.iter().map(|version| (version.number, version.label.as_str(), version.author.clone())).collect();
    let agent = Author::Agent { name: "agent-bob".into(), owner: Some("bob".into()) };
    assert_eq!(rows, [(2, "v2", agent), (1, "", Author::Me)]);

    let row = panel.looks_at(1, "shared:7:1").row.clone().unwrap();
    assert_eq!((&row["artifact_id"], &row["content"], &row["title"]), (&json!("shared:7:1"), &json!("One boat."), &json!("Plan")));
    panel.history.restore(1);
    assert_eq!(panel.told(), Outcome::Restored { number: 1, before: 2 });
    let newest = panel.versions().page.versions[0].clone();
    assert_eq!((newest.number, newest.restored_from, newest.author), (3, Some(1), Author::Me));

    // Somebody takes it back while its versions are on screen.
    org.control("/__control/drop_artifact", json!({"id": id}));
    panel.history.again();
    panel.until("it is over", |open| open.problem == Some(HistoryProblem::Closed));
    assert!(panel.numbers().is_empty());
    desk.people.open_artifact(&key, &id);
    desk.until("nobody asks for them any more", |people| people.artifact_closed(&key, &id));
    assert!(desk.people.history_of(&key, &id).is_none());
}

/// Which agent brings one back is told there. One that is not known reads
/// them, and that is all.
#[test]
fn an_agent_brings_one_back_under_its_own_name() {
    let org = org("artifact-history-agent", &[]);
    org.control("/__control/own", json!({"agents_may": {"decide": "always"}}));
    let id = shared(&org, "One boat.");
    org.control("/__control/change_artifact", json!({"id": id, "by": "alice", "content": "Two boats."}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the organization has said what it can do", |people| people.history_of(&key, &id).is_some());
    let restored = |org: &Host| org.requests("POST", &format!("/v1/artifacts/{id}/restore"));
    desk.people.acts_for(Some(Remote::Unsaid));
    let mut panel = Panel::of(desk.people.history_of(&key, &id).unwrap());
    assert_eq!(panel.numbers(), [2, 1]);
    panel.history.restore(1);
    assert!(matches!(panel.told(), Outcome::Failed(_)));
    assert!(restored(&org).is_empty());

    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Other)));
    panel.history.through(desk.people.history_of(&key, &id).unwrap());
    panel.history.restore(1);
    assert_eq!(panel.told(), Outcome::Restored { number: 1, before: 2 });
    let by: Vec<_> = restored(&org).iter().map(|asked| (asked["by_agent"].clone(), asked["turn"].clone())).collect();
    assert_eq!(by, [(json!("agent-alice"), json!("other"))]);
}

/// An organization that has not learned it yet, and one that isn't there.
#[test]
fn only_an_organization_that_keeps_versions_is_asked_for_them() {
    let old = org("artifact-no-history", &["--old"]);
    let id = shared(&old, "One boat.");
    let mut desk = Desk::at(&old);
    let key = connection(&old, "org-alpha").key();
    desk.until("it has said what it can do", |people| people.organization(&key).is_some_and(|org| org.link == Link::Outdated));
    assert!(desk.people.history_of(&key, &id).is_none());
    assert!(desk.people.history_of(&OrgKey::new("org_beta", "https://beta.example.test"), &id).is_none());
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

/// Each new thing in a chat reads the list of what was shared there. What was
/// refused is not asked for with it, until something may have been missed.
#[test]
fn what_was_refused_is_asked_for_once_in_a_connection() {
    let org = org("artifact-refused", &[]);
    say(&org, "bob", "Hi");
    let id = theirs(&org, "marigold");
    share(&org, &id, None);
    let post = |artifacts: Value| org.control("/__control/say", json!({"from": "bob", "body": "Have a look", "artifacts": artifacts, "agent": "agent-bob"}));
    post(json!([id]));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    let bob = desk.open("bob");
    desk.until("its card says so", |people| people.artifact_gone(&bob, &id));
    assert_eq!(reads(&org, &id).len(), 1);

    let new = shared(&org, "larkspur");
    post(json!([new]));
    desk.until("the new one is there", |people| people.artifact(&bob, &new).is_some());
    desk.settle(Duration::from_millis(200));
    assert!(desk.people.artifact_gone(&bob, &id) && desk.people.artifact_closed(&key, &id));
    assert_eq!(reads(&org, &id).len(), 1, "nobody said that it may be read now");

    // It is shared while nobody is there to hear of it.
    org.control("/__control/offline", json!({}));
    share(&org, &id, Some("view"));
    desk.settle(Duration::from_millis(300));
    org.control("/__control/online", json!({}));
    desk.until("what was missed", |people| people.artifact(&bob, &id).is_some());
    assert!(!desk.people.artifact_gone(&bob, &id) && !desk.people.artifact_closed(&key, &id));

    share(&org, &id, None);
    desk.until("it is taken back", |people| people.artifact_gone(&bob, &id));
    share(&org, &id, Some("view"));
    desk.until("it is there again", |people| people.artifact(&bob, &id).is_some() && !people.artifact_gone(&bob, &id));
}

/// Nothing is open to somebody whom the organization has taken out.
#[test]
fn everything_closes_for_somebody_who_was_taken_out() {
    let org = org("artifact-taken-out", &[]);
    let id = theirs(&org, "marigold");
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.open_artifact(&key, &id);
    desk.until("its text", |people| text(people, &key, &id) == Some("marigold"));
    assert!(!desk.people.artifact_closed(&key, &id));
    org.control("/__control/dismiss", json!({}));
    desk.people.open_artifact(&key, &id);
    desk.until("it is known", |people| people.organization(&key).unwrap().link == Link::Removed);
    assert!(desk.people.artifact_closed(&key, &id) && desk.people.artifact_closed(&key, "art_other"));
    assert!(desk.people.known_artifact(&key, &id).is_none() && desk.people.history_of(&key, &id).is_none());
    assert!(desk.changes.contains(&PeopleChange::Artifact(key.clone(), id.clone())), "whoever shows it is told");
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

/// bob's plan, which came with a message of theirs.
fn plan_in_chat(org: &Host) -> String {
    say(org, "bob", "Hi");
    let made = org.control_json("/__control/artifact", json!({
        "by": "bob", "title": "Marigold plan", "content": "# Two boats", "content_type": "text/markdown", "scope": "room:room_alice_bob",
        "source_room_id": "room_alice_bob",
    }));
    let id = made["artifact_id"].as_str().unwrap().to_owned();
    org.control("/__control/say", json!({"from": "bob", "body": "Have a look", "artifacts": [id]}));
    id
}

/// What it was called stands in the chat's own file, and nobody has that open.
#[test]
fn what_was_deleted_goes_from_every_chat_that_was_saved() {
    let org = org("artifact-deleted-closed", &[]);
    let id = plan_in_chat(&org);
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("its card", |people| people.artifact(&bob, &id).is_some());
    let folder = desk.folder.clone();
    desk.close();
    assert!(everything_in(&folder).contains("Marigold plan"));

    let mut desk = Desk::new(&folder);
    let key = desk.join(connection(&org, "org-alpha"));
    desk.open("carol");
    org.control("/__control/delete_artifact", json!({"id": id}));
    desk.until("it is over", |people| people.artifact_closed(&key, &id));
    desk.people.flush();
    let kept = everything_in(&folder);
    assert!(!kept.contains("Marigold plan") && kept.contains("Have a look"), "{kept}");
    desk.close();

    org.control("/__control/offline", json!({}));
    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.people.open(&bob);
    desk.until("what was saved", |people| people.conversation(&bob).is_some_and(|chat| chat.len() == 2));
    assert!(desk.people.artifact(&bob, &id).is_none());
}

/// Nobody was there to hear of it. Its chat is read for the first time since
/// the app began, so all that came with it is asked for.
#[test]
fn what_was_deleted_while_the_app_was_closed_goes_when_its_chat_is_read() {
    let org = org("artifact-deleted-away", &[]);
    let id = plan_in_chat(&org);
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    desk.until("its card", |people| people.artifact(&bob, &id).is_some());
    let folder = desk.folder.clone();
    desk.close();
    org.control("/__control/delete_artifact", json!({"id": id}));

    let mut desk = Desk::new(&folder);
    desk.join(connection(&org, "org-alpha"));
    desk.until("it listens", |people| people.organizations()[0].link == Link::Connected && people.chats().len() == 1);
    desk.people.open(&bob);
    desk.until("its card says so", |people| people.artifact_gone(&bob, &id));
    assert!(desk.people.artifact(&bob, &id).is_none());
    desk.close();
    assert!(!everything_in(&folder).contains("Marigold plan"));
}

/// A computer lists what an agent made in this order, too.
#[test]
fn what_was_shared_in_a_chat_is_listed_with_the_latest_change_first() {
    let org = org("artifact-order", &[]);
    say(&org, "bob", "Hi");
    let ids = ["one", "two", "three"].map(|content| shared(&org, content));
    org.control("/__control/say", json!({"from": "bob", "body": "All three", "artifacts": ids}));
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let listed = |people: &People| people.shared(&bob).map(|artifact| artifact.artifact_id.clone()).collect::<Vec<_>>();
    let [one, two, three] = ids.clone();
    desk.until("the last one first", |people| listed(people) == [three.clone(), two.clone(), one.clone()]);
    org.control("/__control/rename_artifact", json!({"id": one, "title": "Plan for Friday"}));
    desk.until("the one that changed first", |people| listed(people) == [one.clone(), three.clone(), two.clone()]);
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

/// A message in a group room has only the IDs of what came with it. The page
/// that shows them asks what they are, one after the other.
#[test]
fn what_a_page_names_is_read_and_followed_until_it_names_something_else() {
    let org = org("artifact-named", &[]);
    let (mine, bobs) = (shared(&org, "marigold"), theirs(&org, "larkspur"));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the connection", |people| people.organizations()[0].link == Link::Connected);
    for id in [&mine, &bobs] {
        org.control("/__control/hold", json!({"path": format!("/artifacts/{id}")}));
    }
    let under_way = |id: &str| org.requests("GET", &format!("/v1/artifacts/{id}")).len();
    desk.people.look_at_named(&key, [mine.clone(), bobs.clone(), "art_none".into()]);
    desk.until("the latest is known", |people| people.artifact_closed(&key, "art_none") && under_way(&bobs) == 1);
    desk.settle(Duration::from_millis(200));
    assert_eq!(under_way(&mine), 0, "one waits for the other");
    org.control("/__control/release", json!({}));
    let called = |people: &People, id: &str, title: &str| people.known_artifact(&key, id).is_some_and(|known| known.title == title);
    desk.until("what they are", |people| called(people, &mine, "Plan") && called(people, &bobs, "Plan"));
    assert!(desk.changes.contains(&PeopleChange::Artifact(key.clone(), mine.clone())));

    org.control("/__control/rename_artifact", json!({"id": bobs, "title": "Plan for Friday"}));
    desk.until("its new title", |people| called(people, &bobs, "Plan for Friday"));
    share(&org, &bobs, None);
    desk.until("it is taken back", |people| people.artifact_closed(&key, &bobs) && people.known_artifact(&key, &bobs).is_none());
    share(&org, &bobs, Some("view"));
    desk.until("it is there again", |people| called(people, &bobs, "Plan for Friday"));

    // Something changes while nobody is there to hear of it.
    org.control("/__control/offline", json!({}));
    org.control("/__control/rename_artifact", json!({"id": mine, "title": "Plan for Monday"}));
    desk.settle(Duration::from_millis(300));
    org.control("/__control/online", json!({}));
    desk.until("what was missed", |people| called(people, &mine, "Plan for Monday"));

    // Another room is open.
    desk.people.look_at_named(&key, [bobs.clone()]);
    let before = reads(&org, &mine).len();
    org.control("/__control/rename_artifact", json!({"id": mine, "title": "Plan for later"}));
    desk.settle(Duration::from_millis(300));
    assert!(desk.people.known_artifact(&key, &mine).is_none() && called(&desk.people, &bobs, "Plan for Friday"));
    assert_eq!(reads(&org, &mine).len(), before, "nobody looks at it any more");
}

/// It was asked for while it could be read, and the answer comes after it
/// can't be.
#[test]
fn what_a_page_names_does_not_come_back_with_a_late_answer() {
    let org = org("artifact-named-late", &[]);
    let (mine, bobs) = (shared(&org, "marigold"), theirs(&org, "larkspur"));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the connection", |people| people.organizations()[0].link == Link::Connected);
    org.control("/__control/hold", json!({"path": format!("/artifacts/{bobs}")}));
    desk.people.look_at_named(&key, [mine.clone(), bobs.clone()]);
    desk.until("it is under way", |_| org.requests("GET", &format!("/v1/artifacts/{bobs}")).len() == 1);
    share(&org, &bobs, None);
    desk.until("it is taken back", |people| people.artifact_closed(&key, &bobs));
    org.control("/__control/release", json!({}));
    desk.until("the other one", |people| {
        assert!(people.known_artifact(&key, &bobs).is_none() && people.artifact_closed(&key, &bobs), "it came back");
        people.known_artifact(&key, &mine).is_some()
    });
}

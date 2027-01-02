//! Who can read what one's own computer shares with an organization, and how
//! many there are to share with: asked of the organization once, for as long
//! as nothing of it changes.

mod common;
#[path = "common/people.rs"]
mod desk;
#[path = "common/sheet.rs"]
mod sheet;

use std::time::Duration;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, Audience, CopiedTo, OrgKey, Sharing, SharingChange, Turn};
use clarp_core::versions::Author;
use clarp_engine::people::{People, PeopleChange, Remote};
use clarp_engine::sharing::{Outcome, SharingProblem};
use common::Host;
use desk::{Desk, answered, connection, org, say};
use serde_json::{Value, json};

/// What alice shares with these people.
fn shared(org: &Host, with: &[&str]) -> String {
    let made = org.control_json("/__control/artifact", json!({"title": "Plan", "content": "One boat.", "scope": "private", "members": readers(with)}));
    made["artifact_id"].as_str().unwrap().to_owned()
}

fn readers(names: &[&str]) -> Vec<Value> {
    names.iter().map(|name| json!({"user_id": format!("usr_{name}"), "role": "view"})).collect()
}

fn names(people: &People, org: &OrgKey, id: &str) -> Option<Vec<String>> {
    Some(people.sharing_of(org, id)?.readers.iter().map(|reader| reader.name.clone()).collect())
}

fn asks(org: &Host, id: &str) -> usize {
    answered(org, "GET", &format!("/v1/artifacts/{id}/sharing")).len()
}

#[test]
fn who_reads_ones_own_artifact_is_asked_once_for_each_change() {
    let org = org("sharing-marks", &[]);
    let (plan, guide) = (shared(&org, &["bob"]), shared(&org, &["bob", "carol"]));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    // Asked for before anything is known of the organization.
    desk.people.look_at_sharing(&key, [(plan.clone(), 1), (guide.clone(), 1)]);
    assert!(desk.people.sharing_of(&key, &plan).is_none());
    desk.until("both are known", |people| names(people, &key, &plan).is_some() && names(people, &key, &guide).is_some());
    assert_eq!(names(&desk.people, &key, &plan).unwrap(), ["bob"]);
    assert_eq!(names(&desk.people, &key, &guide).unwrap(), ["bob", "carol"]);
    assert!(desk.changes.contains(&PeopleChange::Artifact(key.clone(), plan.clone())), "their cards are drawn again");

    desk.people.look_at_sharing(&key, [(plan.clone(), 1), (guide.clone(), 1)]);
    desk.settle(Duration::from_millis(200));
    assert_eq!((asks(&org, &plan), asks(&org, &guide)), (1, 1), "nothing of it changed");

    org.control("/__control/share_artifact", json!({"id": plan, "scope": "org"}));
    desk.people.look_at_sharing(&key, [(plan.clone(), 2)]);
    assert_eq!(names(&desk.people, &key, &plan).unwrap(), ["bob"], "what was known stands until there is an answer");
    desk.until("everybody can read it", |people| people.sharing_of(&key, &plan).is_some_and(|now| now.audience == Audience::Everyone));
    assert_eq!((asks(&org, &plan), asks(&org, &guide)), (2, 1));
}

/// Nobody is asked while nobody answers, and nothing is forgotten meanwhile.
#[test]
fn an_organization_that_is_away_is_asked_when_it_is_back() {
    let org = org("sharing-away", &[]);
    let (plan, other) = (shared(&org, &["bob"]), shared(&org, &["carol"]));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.look_at_sharing(&key, [(plan.clone(), 1)]);
    desk.until("the first is known", |people| names(people, &key, &plan).is_some());
    org.control("/__control/offline", json!({}));
    desk.people.look_at_sharing(&key, [(plan.clone(), 1), (other.clone(), 1)]);
    desk.settle(Duration::from_millis(300));
    assert_eq!(names(&desk.people, &key, &plan).unwrap(), ["bob"]);
    assert!(desk.people.sharing_of(&key, &other).is_none());
    org.control("/__control/online", json!({}));
    desk.until("the other is known", |people| names(people, &key, &other).is_some());
}

/// One that was taken back, or is gone, is asked for once.
#[test]
fn what_the_person_may_not_read_has_no_readers_here() {
    let org = org("sharing-closed", &[]);
    let id = org.control_json("/__control/artifact", json!({"by": "bob", "title": "Plan", "content": "One boat.", "scope": "private", "members": readers(&["alice"])}));
    let id = id["artifact_id"].as_str().unwrap().to_owned();
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.look_at_sharing(&key, [(id.clone(), 1)]);
    desk.until("it is known", |people| names(people, &key, &id).is_some());
    assert_eq!(names(&desk.people, &key, &id).unwrap(), ["alice"], "bob decides, so alice hears of alice");
    org.control("/__control/share_artifact", json!({"id": id, "scope": "private", "members": []}));
    desk.until("it is over", |people| people.artifact_closed(&key, &id));
    assert!(desk.people.sharing_of(&key, &id).is_none());
    let before = asks(&org, &id);
    desk.people.look_at_sharing(&key, [(id.clone(), 2)]);
    desk.settle(Duration::from_millis(200));
    assert_eq!(asks(&org, &id), before);
}

/// An artifact that its organization has shown says it by itself, and what the
/// person decided counts from the moment it was done.
#[test]
fn what_was_just_decided_is_known_at_once() {
    let org = org("sharing-decided", &[]);
    let id = shared(&org, &["bob"]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.open_artifact(&key, &id);
    desk.until("it was read", |people| people.known_artifact(&key, &id).is_some() && people.sharing_source(&key, &id).is_some());
    assert_eq!((names(&desk.people, &key, &id).unwrap(), asks(&org, &id)), (vec!["bob".to_owned()], 0));

    let (place, source) = (desk.people.place(&key).unwrap(), desk.people.sharing_source(&key, &id).unwrap());
    let mut sheet = sheet::Desk::of(place, source);
    let change = SharingChange { audience: Audience::Everyone, ..SharingChange::of(sheet.open().now.as_ref().unwrap()) };
    assert!(matches!(sheet.writes(change), Outcome::Shared(_)));
    desk.people.sharing_is(&key, sheet.open().now.clone().unwrap());
    assert_eq!(desk.people.sharing_of(&key, &id).unwrap().audience, Audience::Everyone);
    // The organization tells nobody who could read it before, so it is read again.
    desk.until("the artifact says so too", |people| people.known_artifact(&key, &id).is_some_and(|artifact| artifact.scope == "org"));
}

/// What was on its way when the person decided says how it was before.
#[test]
fn a_late_answer_does_not_undo_what_was_decided() {
    let org = org("sharing-late", &[]);
    let (plan, guide) = (shared(&org, &["bob"]), shared(&org, &["bob"]));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.look_at_sharing(&key, [(guide.clone(), 1)]);
    desk.until("one is known", |people| people.sharing_of(&key, &guide).is_some());
    org.control("/__control/hold", json!({"path": format!("/v1/artifacts/{plan}/sharing")}));
    desk.people.look_at_sharing(&key, [(plan.clone(), 1)]);
    desk.until("the other is asked for", |_| asks(&org, &plan) == 1);
    let bob = desk.people.sharing_of(&key, &guide).unwrap();
    desk.people.sharing_is(&key, Sharing { artifact_id: plan.clone(), audience: Audience::Everyone, revision: 2, ..bob });
    org.control("/__control/release", json!({}));
    desk.settle(Duration::from_millis(300));
    assert_eq!(desk.people.sharing_of(&key, &plan).unwrap().audience, Audience::Everyone);
}

/// Somebody whom the person never wrote with shares something with everybody.
#[test]
fn whoever_an_artifact_belongs_to_has_a_name() {
    let org = org("sharing-owner", &[]);
    let (carol, nobody) = (UserId::new("usr_carol").unwrap(), UserId::new("usr_erin").unwrap());
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("it is connected", |people| people.sharing_source(&key, "art_1").is_some());
    assert_eq!(desk.people.member_name(&key, &carol), None);
    for _ in 0..3 {
        desk.people.look_at_member(&key, &carol);
        desk.people.look_at_member(&key, &nobody);
        desk.settle(Duration::from_millis(100));
    }
    assert_eq!(desk.people.member_name(&key, &carol), Some("carol"));
    assert_eq!(desk.people.member_name(&key, &nobody), None, "there is no such person");
    let asked = |user: &str| org.log().iter().filter(|line| line["path"] == format!("/v1/members/{user}")).count();
    assert_eq!((asked("usr_carol"), asked("usr_erin")), (1, 1));
}

/// Who made the newest version is told beside one's own, where both changed
/// the same words.
#[test]
fn who_changed_it_at_the_same_time_is_known() {
    let org = org("sharing-clash", &[]);
    let id = shared(&org, &["bob"]);
    org.control("/__control/share_artifact", json!({"id": id, "scope": "private", "members": [{"user_id": "usr_bob", "role": "edit"}]}));
    org.control("/__control/change_artifact", json!({"id": id, "by": "bob", "content": "Two boats."}));
    org.control("/__control/change_artifact", json!({"id": id, "by": "bob", "agent": "agent-bob", "content": "Three boats."}));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.look_at_rival(&key, &id, 2);
    assert!(desk.people.rival(&key, &id, 2).is_none());
    desk.until("bob's version is known", |people| people.rival(&key, &id, 2).is_some());
    assert_eq!(desk.people.rival(&key, &id, 2).unwrap().author, Author::Member("bob".into()));
    desk.people.look_at_rival(&key, &id, 2);
    desk.people.look_at_rival(&key, &id, 3);
    desk.until("the newer one is known", |people| people.rival(&key, &id, 3).is_some());
    assert!(matches!(&desk.people.rival(&key, &id, 3).unwrap().author, Author::Agent { name, .. } if name == "agent-bob"));
    assert!(desk.people.rival(&key, &id, 2).is_none(), "one counts at a time");
    assert_eq!(answered(&org, "GET", &format!("/v1/artifacts/{id}/revisions")).len(), 2);
}

/// Everybody is more than one page. Guests, and who has left, are not among
/// them.
#[test]
fn the_members_of_an_organization_are_counted() {
    let org = org("sharing-count", &["--members", "230"]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.until("the organization is there", |people| people.place(&key).is_some());
    assert!(desk.people.members_counted(&key).is_none());
    desk.people.count_members(&key);
    desk.people.count_members(&key);
    desk.until("they are counted", |people| people.members_counted(&key).is_some());
    // alice, bob and carol, without dave.
    assert_eq!(desk.people.members_counted(&key), Some(233));
    let pages = answered(&org, "GET", "/v1/members").len();
    assert_eq!(pages, 2, "once is enough while it is on its way");
    // What was counted stands while it is counted again.
    desk.people.count_members(&key);
    assert_eq!(desk.people.members_counted(&key), Some(233));
}

/// Nothing stays of an organization that the person left.
#[test]
fn another_account_starts_without_them() {
    let org = org("sharing-left", &[]);
    let id = shared(&org, &["bob"]);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.look_at_sharing(&key, [(id.clone(), 1)]);
    desk.until("it is known", |people| names(people, &key, &id).is_some());
    desk.leave(&key);
    desk.pump();
    assert!(desk.people.sharing_of(&key, &id).is_none());
    assert!(desk.people.place(&key).is_none() && desk.people.sharing_source(&key, &id).is_none());
}

// ---- what lies in a chat of two people

/// bob sends alice a page in their chat, and alice looks at it.
fn in_the_chat(org: &Host) -> (Desk, OrgKey, String) {
    say(org, "bob", "hello");
    let made = org.control_json("/__control/artifact", json!({"by": "bob", "title": "Notes", "content": "One boat.", "scope": "room:room_alice_bob"}));
    let id = made["artifact_id"].as_str().unwrap().to_owned();
    let mut desk = Desk::at(org);
    let key = connection(org, "org-alpha").key();
    let bob = desk.open("bob");
    desk.people.open_artifact(&key, &id);
    desk.until("the page was read", |people| people.known_artifact(&key, &id).is_some() && people.person(&bob).is_some_and(|bob| bob.chat.is_some()));
    (desk, key, id)
}

fn for_everybody() -> SharingChange {
    SharingChange { audience: Audience::Everyone, audience_role: ArtifactRole::View, readers: Vec::new(), expected: 0 }
}

fn copies(org: &Host, id: &str) -> Vec<Value> {
    org.requests("POST", &format!("/v1/artifacts/{id}/copies"))
}

#[test]
fn others_get_a_copy_of_what_lies_in_a_chat() {
    let org = org("sharing-copies", &[]);
    let (mut desk, key, id) = in_the_chat(&org);
    let mine = shared(&org, &["bob"]);
    desk.people.open_artifact(&key, &mine);
    desk.until("alice's own was read", |people| people.known_artifact(&key, &mine).is_some());
    assert_eq!(desk.people.copies_from(&key, &id), Some(desk.chat("bob")));
    assert_eq!(desk.people.copies_from(&key, &mine), None, "what belongs to no chat is shared itself");
    assert!(desk.people.copy_source(&key, &mine, 1, "first").is_none() && desk.people.copies_from(&key, "art_9").is_none());

    let place = desk.people.place(&key).unwrap();
    let mut sheet = sheet::Desk::of(place.clone(), desk.people.copy_source(&key, &id, 1, "first").unwrap());
    assert!(sheet.open().now.is_none() && sheet.open().problem.is_none(), "nobody reads a copy that is not made yet");
    org.control("/__control/change_artifact", json!({"id": id, "by": "bob", "content": "Two boats."}));
    assert_eq!(sheet.writes(for_everybody()), Outcome::Failed(SharingProblem::Newer), "nobody shares what they have not seen");
    sheet.readers.through(desk.people.copy_source(&key, &id, 2, "first").unwrap());
    let Outcome::Shared(made) = sheet.writes(for_everybody()) else { panic!("it was not shared") };
    let sharing = made.sharing.expect("it says who can read it");
    assert!(sharing.audience == Audience::Everyone && sharing.can_manage && sharing.artifact_id != id, "{sharing:?}");
    assert_eq!(copies(&org, &id).iter().map(|asked| asked["body"]["expected_revision"].clone()).collect::<Vec<_>>(), [1, 2]);

    // Both of them read in the chat that it was done, and the chat stays closed.
    let bob = desk.chat("bob");
    desk.until("the chat says it", |people| people.person(&bob).unwrap().chat.unwrap().copies.len() == 1);
    let given = desk.people.person(&bob).unwrap().chat.unwrap().copies[0].clone();
    assert_eq!((given.by, given.title.as_str(), given.to, given.named), (place.me, "Notes", CopiedTo::Everyone, Some(0)));
    desk.people.open_artifact(&key, &sharing.artifact_id);
    desk.until("the copy was read", |people| people.known_artifact(&key, &sharing.artifact_id).is_some());
    let from = desk.people.known_artifact(&key, &sharing.artifact_id).unwrap().copied_from.clone().expect("it says where it came from");
    assert_eq!((from.with, from.changed), (UserId::new("usr_bob"), false));
    assert_eq!(desk.people.copies_from(&key, &sharing.artifact_id), None, "the copy is an artifact like any other");
}

/// Whoever opens the sheet and whoever presses the button can be two.
#[test]
fn the_organization_hears_which_agent_shared_something() {
    let org = org("sharing-by-agent", &[]);
    // To take something back is none of the sharing that they leave to agents.
    org.control("/__control/own", json!({"agents_may": {"share": "asked", "decide": "always"}}));
    let (mut desk, key, id) = in_the_chat(&org);
    let place = desk.people.place(&key).unwrap();
    let mut sheet = sheet::Desk::of(place, desk.people.copy_source(&key, &id, 1, "first").unwrap());
    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Owner)));
    sheet.readers.through(desk.people.copy_source(&key, &id, 1, "first").unwrap());
    desk.people.acts_for(None);
    let Outcome::Shared(made) = sheet.writes(for_everybody()) else { panic!("it was not shared") };
    let made = made.sharing.unwrap().artifact_id;
    let by = |asked: &Value| (asked["by_agent"].clone(), asked["turn"].clone());
    assert_eq!(copies(&org, &id).iter().map(by).collect::<Vec<_>>(), [(json!("agent-alice"), json!("owner"))]);
    // The same for what is shared itself, and not for what the person does.
    let changes = |org: &Host| answered(org, "PUT", &format!("/v1/artifacts/{made}/sharing")).iter().map(by).collect::<Vec<_>>();
    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Other)));
    sheet.readers.through(desk.people.sharing_source(&key, &made).unwrap());
    desk.people.acts_for(None);
    let private = |expected| SharingChange { audience: Audience::Named, expected, ..for_everybody() };
    assert!(matches!(sheet.writes(private(1)), Outcome::Shared(_)));
    sheet.readers.through(desk.people.sharing_source(&key, &made).unwrap());
    assert!(matches!(sheet.writes(SharingChange { expected: 2, ..for_everybody() }), Outcome::Shared(_)));
    assert_eq!(changes(&org), [(json!("agent-alice"), json!("other")), (Value::Null, Value::Null)]);
}

/// Neither the others nor the two of the chat see it twice.
#[test]
fn a_copy_whose_answer_got_lost_is_made_once() {
    let org = org("sharing-copy-lost", &[]);
    let (mut desk, key, id) = in_the_chat(&org);
    let source = |desk: &Desk| desk.people.copy_source(&key, &id, 1, "first").unwrap();
    let mut sheet = sheet::Desk::of(desk.people.place(&key).unwrap(), source(&desk));
    org.control("/__control/fail", json!({"method": "POST", "path": "/copies", "after": true}));
    assert_eq!(sheet.writes(for_everybody()), Outcome::Failed(SharingProblem::Unreachable));
    sheet.readers.through(source(&desk));
    let Outcome::Shared(made) = sheet.writes(for_everybody()) else { panic!("it was not shared") };
    let there = org.control_json("/__control/state", json!({}))["artifacts"].as_array().unwrap().clone();
    let copied: Vec<_> = there.iter().filter(|artifact| !artifact["copied_from"].is_null()).map(|artifact| artifact["artifact_id"].clone()).collect();
    assert_eq!(copied, [json!(made.sharing.unwrap().artifact_id)]);
    assert_eq!(copies(&org, &id).len(), 2);
    let bob = desk.chat("bob");
    desk.until("the chat says it", |people| people.person(&bob).unwrap().chat.unwrap().copies.len() == 1);
}

#[test]
fn an_older_organization_makes_no_copies() {
    let org = org("sharing-no-copies", &[]);
    org.control("/__control/capabilities", json!({"without": ["artifact_copies"]}));
    let (desk, key, id) = in_the_chat(&org);
    assert!(desk.people.copies_from(&key, &id).is_none() && desk.people.copy_source(&key, &id, 1, "first").is_none());
    assert!(desk.people.sharing_source(&key, &id).is_some(), "everything else is as before");
}

/// Nothing that the person may not read any more is given to others.
#[test]
fn what_was_deleted_in_the_chat_is_not_copied() {
    let org = org("sharing-copy-gone", &[]);
    let (mut desk, key, id) = in_the_chat(&org);
    let source = desk.people.copy_source(&key, &id, 1, "first").unwrap();
    org.control("/__control/delete_artifact", json!({"id": id}));
    let mut sheet = sheet::Desk::of(desk.people.place(&key).unwrap(), source);
    sheet.readers.write(for_everybody());
    sheet.until("it is over", |open| open.problem == Some(SharingProblem::Closed));
    desk.until("it is known here too", |people| people.artifact_closed(&key, &id));
    assert!(desk.people.copies_from(&key, &id).is_none());
}

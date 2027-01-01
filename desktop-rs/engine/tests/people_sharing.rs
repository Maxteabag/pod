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
use clarp_core::org_client::{Audience, OrgKey, SharingChange};
use clarp_core::versions::Author;
use clarp_engine::people::{People, PeopleChange};
use clarp_engine::sharing::Outcome;
use common::Host;
use desk::{Desk, answered, connection, org};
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
    assert_eq!(names(&desk.people, &key, &id).unwrap(), ["alice"], "bob decides, so alice hears of herself");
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

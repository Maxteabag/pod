//! What the person decides for their own computer in an organization. Their
//! computer keeps it, and the organization can take the decision away.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::org_client::{OrgKey, Turn};
use clarp_core::own_choices::{Choice, Matter};
use clarp_engine::people::{People, Remote};
use common::{Driver, Host};
use desk::{Desk, connection, org};
use serde_json::{Value, json};

const SETTINGS: &str = "/orgs/org_alpha/settings";

/// The person's computer, which belongs to `org` as `row` says and asks for
/// what `policy` leaves to them.
fn own_host(name: &str, org: &Host, row: Value, policy: Value) -> (Host, Driver) {
    let host = Host::start(name);
    let mut said = json!({"org_id": "org_alpha", "url": org.base, "user_id": "usr_alice", "host_id": "hst_alice", "agents": ["rachel"]});
    said.as_object_mut().unwrap().extend(row.as_object().unwrap().clone());
    let id = said["org_id"].as_str().unwrap().to_owned();
    host.control("/__control/orgs", json!({"rows": [said]}));
    host.control("/__control/artifact-sharing", json!({"on": true, "hears_agents": true, "settings": {id: {"policy": policy}}}));
    let mut driver = Driver::new(&host.base);
    driver.connect();
    (host, driver)
}

fn open() -> Value {
    json!({"contact_details": "owner_decides", "personal_agent_read": "owner_decides"})
}

/// What the only computer that is listed does about `matter`.
fn there(people: &People, org: &OrgKey, matter: Matter) -> Option<Choice> {
    let [computer] = people.choices(org) else { return None };
    computer.choices.of(matter)
}

fn problem(people: &People, org: &OrgKey) -> Option<String> {
    people.choices(org).iter().find_map(|computer| computer.problem.clone())
}

#[test]
fn the_persons_computer_says_what_it_does_and_does_as_told() {
    let org = org("choices", &[]);
    let (host, driver) = own_host("choices-host", &org, json!({}), open());
    let mut desk = Desk::at(&org);
    let alpha = connection(&org, "org-alpha").key();
    assert!(desk.people.choices(&alpha).is_empty(), "no computer was asked yet");

    desk.people.look_at_choices(&alpha, driver.engine.own_computers());
    desk.until("what the computer does", |people| there(people, &alpha, Matter::ContactDetails) == Some(Choice { on: false, free: true }));
    assert_eq!(there(&desk.people, &alpha, Matter::AgentsRead), Some(Choice { on: true, free: true }));
    let computer = desk.people.choices(&alpha)[0].clone();
    assert_eq!(computer.name, driver.engine.server_name());

    desk.people.choose(&alpha, &computer.id, Matter::ContactDetails, true);
    desk.until("they are left out", |people| there(people, &alpha, Matter::ContactDetails) == Some(Choice { on: true, free: true }));
    assert_eq!(there(&desk.people, &alpha, Matter::AgentsRead), Some(Choice { on: true, free: true }), "the other stays as it was");
    assert_eq!(host.requests("PATCH", SETTINGS)[0]["body"], json!({"scrub_contact_info": true}));
    assert_eq!(problem(&desk.people, &alpha), None);
}

/// The organization took the decision away while the person looked at it.
#[test]
fn what_is_refused_is_said_and_read_again() {
    let org = org("choices-refused", &[]);
    let (host, driver) = own_host("choices-refused-host", &org, json!({}), open());
    let mut desk = Desk::at(&org);
    let alpha = connection(&org, "org-alpha").key();
    desk.people.look_at_choices(&alpha, driver.engine.own_computers());
    desk.until("what the computer does", |people| there(people, &alpha, Matter::AgentsRead).is_some());
    let id = desk.people.choices(&alpha)[0].id.clone();
    desk.people.choose(&alpha, &id, Matter::AgentsRead, false);
    desk.until("its other agents read nothing there", |people| there(people, &alpha, Matter::AgentsRead) == Some(Choice { on: false, free: true }));

    host.control("/__control/artifact-sharing", json!({"settings": {"org_alpha": {"policy": {"contact_details": "scrub", "personal_agent_read": "never"}}}}));
    desk.people.choose(&alpha, &id, Matter::AgentsRead, true);
    desk.until("why not", |people| problem(people, &alpha).is_some());
    assert_eq!(problem(&desk.people, &alpha).unwrap(), "Your organization decides this for everyone.");
    desk.until("whose decision it is now", |people| there(people, &alpha, Matter::AgentsRead) == Some(Choice { on: false, free: false }));
    assert_eq!(there(&desk.people, &alpha, Matter::ContactDetails), Some(Choice { on: true, free: false }));
    assert!(problem(&desk.people, &alpha).is_some(), "the reason is still there to be read");
    desk.people.look_at_choices(&alpha, driver.engine.own_computers());
    desk.until("a new look at it", |people| problem(people, &alpha).is_none());
}

/// What a computer does there is not for an agent to say, whatever the person
/// leaves to them in the organization.
#[test]
fn an_agent_changes_nothing_of_what_a_computer_does() {
    let org = org("choices-agent", &[]);
    let (host, driver) = own_host("choices-agent-host", &org, json!({}), open());
    let mut desk = Desk::at(&org);
    let alpha = connection(&org, "org-alpha").key();
    desk.people.look_at_choices(&alpha, driver.engine.own_computers());
    desk.until("what the computer does", |people| there(people, &alpha, Matter::AgentsRead).is_some());
    let id = desk.people.choices(&alpha)[0].id.clone();
    let by = |remote: Option<Remote>, desk: &mut Desk| {
        desk.people.acts_for(remote);
        desk.people.choose(&alpha, &id, Matter::AgentsRead, false);
        desk.people.acts_for(None);
    };
    by(Some(Remote::Agent("agent-alice".into(), Turn::Owner)), &mut desk);
    desk.until("why not", |people| problem(people, &alpha).is_some());
    assert_eq!(problem(&desk.people, &alpha).unwrap(), "Only the owner of this computer can do this.");
    assert_eq!(there(&desk.people, &alpha, Matter::AgentsRead), Some(Choice { on: true, free: true }));

    // From another device of theirs.
    by(Some(Remote::Person), &mut desk);
    desk.until("the person does", |people| there(people, &alpha, Matter::AgentsRead) == Some(Choice { on: false, free: true }));
    let marks: Vec<_> = host.requests("PATCH", SETTINGS).iter().map(|request| request["agent_action"].clone()).collect();
    assert_eq!(marks, [json!("1"), json!(null)]);
}

#[test]
fn a_computer_that_goes_away_says_so_and_keeps_what_was_known() {
    let org = org("choices-away", &[]);
    let (host, driver) = own_host("choices-away-host", &org, json!({}), open());
    let mut desk = Desk::at(&org);
    let alpha = connection(&org, "org-alpha").key();
    desk.people.look_at_choices(&alpha, driver.engine.own_computers());
    desk.until("what the computer does", |people| there(people, &alpha, Matter::ContactDetails).is_some());
    let computer = desk.people.choices(&alpha)[0].clone();
    drop(host);
    desk.people.choose(&alpha, &computer.id, Matter::ContactDetails, true);
    desk.until("that nobody answers", |people| problem(people, &alpha).is_some());
    assert_eq!(problem(&desk.people, &alpha).unwrap(), format!("{} didn’t answer. Try again in a while.", computer.name));
    assert_eq!(there(&desk.people, &alpha, Matter::ContactDetails), Some(Choice { on: false, free: true }));
}

/// Whoever it belongs to there decides for it.
#[test]
fn only_the_persons_own_computer_in_this_organization_is_asked() {
    let org = org("choices-whose", &[]);
    let mut desk = Desk::at(&org);
    let alpha = connection(&org, "org-alpha").key();
    let others = [
        ("choices-another-person", json!({"user_id": "usr_carol"})),
        ("choices-another-server", json!({"url": "https://org-alpha.example.test"})),
        ("choices-another-org", json!({"org_id": "org_beta"})),
    ];
    for (name, row) in others {
        let (host, driver) = own_host(name, &org, row, open());
        desk.people.look_at_choices(&alpha, driver.engine.own_computers());
        desk.until("the computer answered", |_| !host.requests("GET", "/orgs").is_empty());
        desk.settle(Duration::from_millis(200));
        assert!(desk.people.choices(&alpha).is_empty(), "{name}");
        assert!(host.requests("GET", SETTINGS).is_empty(), "{name} was asked what it does there");
    }
}

#[test]
fn a_computer_from_before_has_nothing_to_choose() {
    let org = org("choices-older", &[]);
    let (host, driver) = own_host("choices-older-host", &org, json!({}), open());
    host.control("/__control/artifact-sharing", json!({"on": false}));
    let mut desk = Desk::at(&org);
    let alpha = connection(&org, "org-alpha").key();
    desk.people.look_at_choices(&alpha, driver.engine.own_computers());
    desk.until("the computer answered", |_| !host.requests("GET", SETTINGS).is_empty());
    desk.settle(Duration::from_millis(200));
    assert!(desk.people.choices(&alpha).is_empty());
}

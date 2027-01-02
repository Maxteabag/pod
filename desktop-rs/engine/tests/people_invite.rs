//! Bringing an agent of one's own into a chat with a teammate: the
//! organization gives it a seat, and the Host it runs on has it sit there.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::chat_key::{ChatKey, Session};
use clarp_core::org_client::{SeatHistory, Turn};
use clarp_engine::people::{People, Remote};
use common::{Driver, Host};
use desk::{Desk, answered, connection, org, say};
use serde_json::{Value, json};

/// A Host that works for `org` as `row` says, connected to the app.
fn own_host(name: &str, org: &Host, row: Value, refuse: Value) -> (Host, Driver) {
    let host = Host::start(name);
    let mut said = json!({"org_id": "org_alpha", "url": org.base, "user_id": "usr_alice", "host_id": "hst_alice", "agents": ["rachel"]});
    said.as_object_mut().unwrap().extend(row.as_object().unwrap().clone());
    host.control("/__control/orgs", json!({"rows": [said], "refuse": refuse}));
    host.control("/__control/artifact-sharing", json!({"hears_agents": true}));
    let mut driver = Driver::new(&host.base);
    driver.connect();
    (host, driver)
}

/// The chat with bob, and the person's own agent on the computer of `driver`.
fn offered(desk: &mut Desk, driver: &Driver) -> (ChatKey, Session) {
    let bob = desk.open("bob");
    desk.people.look_at_own_agents(&bob, driver.engine.own_computers());
    desk.until("the person's own agent", |people| !people.own_agents(&bob).is_empty());
    let agent = desk.people.own_agents(&bob)[0].session.clone();
    (bob, agent)
}

/// An agent does this here, because the person asked it to.
fn by_an_agent(desk: &mut Desk, run: impl FnOnce(&mut People)) {
    desk.people.acts_for(Some(Remote::Agent("agent-alice".into(), Turn::Owner)));
    run(&mut desk.people);
    desk.people.acts_for(None);
}

fn here(people: &People, chat: &ChatKey) -> Vec<String> {
    let person = people.person(chat).unwrap();
    person.chat.into_iter().flat_map(|chat| chat.agents()).map(|seat| seat.agent.clone()).collect()
}

fn states(org: &Host) -> Vec<Value> {
    let state = org.control_json("/__control/state", json!({}));
    state["seats"].as_array().unwrap().iter().map(|seat| seat["state"].clone()).collect()
}

const JOIN: &str = "/orgs/org_alpha/rooms/room_alice_bob/join";
const SEATS: &str = "/v1/rooms/room_alice_bob/agents";

#[test]
fn an_agent_gets_a_seat_and_its_computer_has_it_sit_there() {
    let org = org("invite", &[]);
    say(&org, "bob", "Is the migration test green?");
    let (host, driver) = own_host("invite-host", &org, json!({}), json!(null));
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    assert!(desk.people.own_agents(&bob).is_empty(), "no computer was asked yet");

    desk.people.look_at_own_agents(&bob, driver.engine.own_computers());
    desk.until("the person's own agent", |people| !people.own_agents(&bob).is_empty());
    let (agent, host_id) = {
        let found = desk.people.own_agents(&bob);
        assert_eq!((found.len(), found[0].computer.managed_by.as_deref()), (1, None));
        assert_eq!(found[0].computer.name, driver.engine.server_name());
        (found[0].session.clone(), found[0].host_id.to_owned())
    };
    assert_eq!((agent.as_str(), host_id.as_str()), ("rachel", "hst_alice"));

    desk.people.invite_agent(&bob, &agent, "Rachel", SeatHistory::New);
    desk.until("the agent sits in the chat", |people| here(people, &bob) == ["Rachel"]);
    desk.until("its computer was asked", |_| host.requests("POST", JOIN).len() == 1);
    let invited = &answered(&org, "POST", SEATS)[0]["body"];
    assert_eq!(*invited, json!({"host_id": "hst_alice", "agent_name": "Rachel", "history": "new"}));
    let asked = &host.requests("POST", JOIN)[0];
    assert_eq!(asked["body"], json!({"session": "rachel", "wake": "mention", "handles": ["Rachel"]}));
    assert_eq!(asked["agent_action"], Value::Null, "the person does it themselves");
    assert_eq!(desk.people.person(&bob).unwrap().problem, None);

    let told = host.log().iter().map(Value::to_string).collect::<String>();
    for secret in ["usr_bob", "migration", "bob's"] {
        assert!(!told.contains(secret), "the computer heard {secret}");
    }
}

#[test]
fn a_computer_that_refuses_leaves_no_seat_behind() {
    let org = org("invite-refused", &[]);
    say(&org, "bob", "Hello");
    let refuse = json!({"status": 409, "error": "agent_not_in_org", "message": "Rachel does not work for the organization."});
    let (_host, driver) = own_host("invite-refused-host", &org, json!({}), refuse);
    let mut desk = Desk::at(&org);
    let (bob, agent) = offered(&mut desk, &driver);
    desk.people.invite_agent(&bob, &agent, "Rachel", SeatHistory::All);
    desk.until("why not", |people| people.person(&bob).unwrap().problem.is_some_and(|why| why.contains("does not work for the organization")));
    assert_eq!(states(&org), ["removed"], "neither of the two sees an agent that never answers");
    desk.settle(Duration::from_millis(300));
    assert_eq!(here(&desk.people, &bob), [""; 0]);
}

/// The organization hears which agent brings another one in, and the computer
/// that it is no press of the person's.
#[test]
fn both_hear_that_an_agent_brings_another_one_in() {
    let org = org("invite-by-agent", &[]);
    org.control("/__control/own", json!({"agents_may": {"seat": "always"}}));
    say(&org, "bob", "Hello");
    let (host, driver) = own_host("invite-by-agent-host", &org, json!({}), json!(null));
    let (mut desk, key) = (Desk::at(&org), connection(&org, "org-alpha").key());
    let (bob, agent) = offered(&mut desk, &driver);
    desk.until("the organization hears of agents", |people| people.hears_agents(&key));
    by_an_agent(&mut desk, |people| people.invite_agent(&bob, &agent, "Rachel", SeatHistory::New));
    desk.until("the agent sits in the chat", |people| here(people, &bob) == ["Rachel"]);
    desk.until("its computer was asked", |_| host.requests("POST", JOIN).len() == 1);
    let invited = &answered(&org, "POST", SEATS)[0];
    assert_eq!((&invited["by_agent"], &invited["turn"]), (&json!("agent-alice"), &json!("owner")));
    assert_eq!(host.requests("POST", JOIN)[0]["agent_action"], "1");
}

/// A computer from before it could be told of agents would take it for the
/// person's own wish. So nobody is asked, and bob sees no agent come and go.
#[test]
fn a_computer_that_cannot_be_told_brings_nobody_in_for_an_agent() {
    let org = org("invite-unheard", &[]);
    org.control("/__control/own", json!({"agents_may": {"seat": "always"}}));
    say(&org, "bob", "Hello");
    let (host, _) = own_host("invite-unheard-host", &org, json!({}), json!(null));
    host.control("/__control/artifact-sharing", json!({"hears_agents": false}));
    let mut driver = Driver::new(&host.base);
    driver.connect();
    let (mut desk, key) = (Desk::at(&org), connection(&org, "org-alpha").key());
    let (bob, agent) = offered(&mut desk, &driver);
    desk.until("the organization hears of agents", |people| people.hears_agents(&key));
    by_an_agent(&mut desk, |people| people.invite_agent(&bob, &agent, "Rachel", SeatHistory::New));
    desk.until("why not", |people| {
        people.person(&bob).unwrap().problem.is_some_and(|why| why.contains("Only the owner of this computer can do this."))
    });
    assert!(answered(&org, "POST", SEATS).is_empty() && host.requests("POST", JOIN).is_empty());

    // The person brings it in as before.
    desk.people.invite_agent(&bob, &agent, "Rachel", SeatHistory::New);
    desk.until("the agent sits in the chat", |people| here(people, &bob) == ["Rachel"]);
    desk.until("its computer was asked", |_| host.requests("POST", JOIN).len() == 1);
    assert_eq!(host.requests("POST", JOIN)[0]["agent_action"], Value::Null);
}

#[test]
fn only_a_computer_that_the_organization_knows_as_the_persons_own_brings_agents() {
    let org = org("invite-whose", &[]);
    say(&org, "bob", "Hello");
    let mut desk = Desk::at(&org);
    let bob = desk.open("bob");
    let others = [
        ("invite-unnamed", json!({"host_id": null})),
        ("invite-another-person", json!({"user_id": "usr_carol"})),
        ("invite-another-server", json!({"url": "https://org-alpha.example.test"})),
        ("invite-another-org", json!({"org_id": "org_beta"})),
    ];
    for (name, row) in others {
        let (host, driver) = own_host(name, &org, row, json!(null));
        desk.people.look_at_own_agents(&bob, driver.engine.own_computers());
        desk.until("the computer answered", |_| !host.requests("GET", "/orgs").is_empty());
        desk.settle(Duration::from_millis(200));
        assert!(desk.people.own_agents(&bob).is_empty(), "{name}");
    }
}

#[test]
fn an_older_computer_is_not_asked() {
    let host = Host::start("invite-older");
    let mut driver = Driver::new(&host.base);
    driver.connect();
    assert!(driver.engine.own_computers().is_empty());
}

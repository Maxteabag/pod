//! What the person decides for their own computer in an organization: whether
//! contact details stay in what they share from it, and whether the agents
//! that work for them alone read what is shared there.

use clarp_core::json::Object;
use clarp_core::org_client::OrgKey;
use clarp_core::own_choices::{Choice, Choices, Matter};
use clarp_core::own_sharing::ShareRequest;
use serde_json::{Value, json};

fn read(answer: Value) -> Choices {
    Choices::read(answer.as_object().unwrap())
}

/// As a computer answers for an organization that leaves both to its members.
fn free() -> Value {
    json!({
        "ok": true, "org_id": "org-alpha", "scrub_contact_info": false, "personal_agent_read": true,
        "chosen": {"scrub_contact_info": false, "personal_agent_read": true},
        "policy": {"contact_details": "owner_decides", "personal_agent_read": "owner_decides"},
        "decided_by": {"scrub_contact_info": "owner", "personal_agent_read": "owner"},
    })
}

#[test]
fn what_holds_is_one_thing_and_who_decides_it_another() {
    let choices = read(free());
    assert_eq!(choices.of(Matter::ContactDetails), Some(Choice { on: false, free: true }));
    assert_eq!(choices.of(Matter::AgentsRead), Some(Choice { on: true, free: true }));

    let mut strict = free();
    (strict["scrub_contact_info"], strict["personal_agent_read"]) = (json!(true), json!(false));
    strict["decided_by"] = json!({"scrub_contact_info": "organization", "personal_agent_read": "organization"});
    let choices = read(strict);
    // What the person chose before does not count here.
    assert_eq!(choices.of(Matter::ContactDetails), Some(Choice { on: true, free: false }));
    assert_eq!(choices.of(Matter::AgentsRead), Some(Choice { on: false, free: false }));
}

#[test]
fn what_a_computer_does_not_say_is_nothing_to_choose() {
    let older = read(json!({"ok": true, "org_id": "org-alpha", "scrub_contact_info": true}));
    assert_eq!(older.of(Matter::ContactDetails), Some(Choice { on: true, free: false }), "nobody said that the person decides");
    assert_eq!(older.of(Matter::AgentsRead), None);
    assert_eq!(Choices::read(&Object::new()), Choices::default());
    assert_eq!(read(json!({"scrub_contact_info": "yes"})), Choices::default());
}

#[test]
fn one_thing_is_changed_at_a_time() {
    let org = OrgKey::new("org alpha", "https://org-alpha.example.test");
    let asked = ShareRequest::choices(&org);
    assert_eq!((asked.method(), asked.path(), asked.body()), ("GET", "/orgs/org%20alpha/settings", None));
    let asked = ShareRequest::choose(&org, Matter::ContactDetails, true);
    assert_eq!((asked.method(), asked.path(), asked.body()), ("PATCH", "/orgs/org%20alpha/settings", Some(json!({"scrub_contact_info": true}))));
    let asked = ShareRequest::choose(&org, Matter::AgentsRead, false);
    assert_eq!(asked.body(), Some(json!({"personal_agent_read": false})));
}

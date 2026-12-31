//! What one's own Host says of the organizations it works for, and how it is
//! asked to have an agent sit in a chat between people.

use clarp_core::chat_key::Session;
use clarp_core::org_client::{OrgKey, RoomId};
use clarp_core::own_host::{SeatRequest, parse_memberships};
use serde_json::json;

#[test]
fn a_host_says_where_it_belongs_and_who_works_there() {
    let said = json!({"orgs": [
        {"org_id": "org_alpha", "name": "org-alpha", "url": "https://Alpha.example.test:443/", "user_id": "usr_alice",
         "host_id": "hst_alice", "agents": ["agent-alice", "agent-alice-2", ""]},
        // From a Host that does not say what the organization calls it.
        {"org_id": "org_beta", "url": "https://beta.example.test", "user_id": "usr_alice", "agents": ["agent-alice"]},
        {"org_id": "", "url": "https://nowhere.example.test"},
        "nonsense",
    ]});
    let memberships = parse_memberships(said.as_object().unwrap());
    assert_eq!(memberships.len(), 2);
    let alpha = &memberships[0];
    assert_eq!(alpha.org, OrgKey::new("org_alpha", "https://alpha.example.test"));
    assert_eq!(alpha.host_id, "hst_alice");
    assert_eq!(alpha.agents, [Session::new("agent-alice"), Session::new("agent-alice-2")]);
    assert_eq!(memberships[1].host_id, "");
    assert!(parse_memberships(json!({"orgs": null}).as_object().unwrap()).is_empty());
}

#[test]
fn a_host_is_told_the_room_and_the_agent_and_nothing_else() {
    let org = OrgKey::new("org/alpha", "https://alpha.example.test");
    let asked = SeatRequest::new(&org, &RoomId::new("room_alice_bob").unwrap(), &Session::new("agent-alice"), "Agent Alice");
    assert_eq!(asked.path(), "/orgs/org%2Falpha/rooms/room_alice_bob/join");
    assert_eq!(asked.body(), json!({"session": "agent-alice", "wake": "mention", "handles": ["Agent Alice"]}));
    assert!(!format!("{asked:?}").contains("room_alice_bob"), "a room of two people is not written down");
}

//! A copy for others of something that lies in a chat of two people. The chat
//! stays closed to them, and the copy says where it came from.

use clarp_core::chat_key::UserId;
use clarp_core::json::Object;
use clarp_core::org_client::{
    ArtifactRole, Audience, CopiedFrom, CopiedTo, DirectChat, OrgApiBuilder, OrgApiRequest, OrgArtifactSummary, OrgEvent, OrgFailure, RoomId, Sharing, SharingChange, artifact_to_json,
    parse_artifact_detail, parse_artifact_summary, parse_direct_chats, parse_org_event, parse_peer_card,
};
use clarp_core::people::Saved;
use clarp_core::sse::SseMessage;
use serde_json::{Value, json};

/// What is asked in an example, and how the organization answers it.
fn exchange(of: &str, name: &str) -> (Value, Value) {
    let path = format!("{}/tests/fixtures/org/{of}/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let mut example: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    (example["request"].take(), example["response"].take())
}

fn answer(name: &str) -> Object {
    exchange("people-v1", name).1["body"].as_object().unwrap().clone()
}

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

fn copy(change: &SharingChange, seen: u64) -> OrgApiRequest {
    OrgApiBuilder::new("https://org-alpha.example.test", "pod_at_example").copy_artifact("art_notes", change, seen, "first")
}

fn for_everybody() -> SharingChange {
    SharingChange { audience: Audience::Everyone, audience_role: ArtifactRole::View, readers: Vec::new(), expected: 0 }
}

/// What bob makes for everybody of what alice sent.
fn made() -> OrgArtifactSummary {
    parse_artifact_detail(&answer("artifact-copy")).summary
}

#[test]
fn a_copy_is_asked_for_with_the_version_that_was_seen() {
    let asked = exchange("people-v1", "artifact-copy").0;
    let sent = copy(&for_everybody(), 1);
    assert_eq!((sent.method, sent.url.as_str()), ("POST", "https://org-alpha.example.test/v1/artifacts/art_notes/copies"));
    let body = sent.body.unwrap();
    for (field, value) in asked["body"].as_object().unwrap() {
        assert_eq!(body[field], *value, "{field}");
    }
    assert_eq!((&body["scope_role"], &body["members"]), (&json!("view"), &json!([])), "nobody may change it unless the person says so");
    assert!(body.get("expected_sharing_revision").is_none(), "nobody reads it yet");
    // A server that counts no versions is not asked for one.
    assert!(copy(&for_everybody(), 0).body.unwrap().get("expected_revision").is_none());
    let chosen = SharingChange { audience: Audience::Named, readers: vec![(user("carol"), ArtifactRole::Edit)], ..for_everybody() };
    let body = copy(&chosen, 4).body.unwrap();
    assert_eq!((&body["scope"], &body["members"], &body["expected_revision"]), (&json!("private"), &json!([{"user_id": "usr_carol", "role": "edit"}]), &json!(4)));
}

/// Whoever did not hear the answer asks for the same again. Anything else is
/// another copy.
#[test]
fn only_the_same_copy_has_the_same_name() {
    let name = |turn: &str, change: &SharingChange, seen: u64| {
        let asked = OrgApiBuilder::new("https://org-alpha.example.test", "pod_at_example").copy_artifact("art_notes", change, seen, turn);
        asked.body.unwrap()["client_artifact_id"].as_str().unwrap().to_owned()
    };
    let first = name("first", &for_everybody(), 1);
    assert!((1..=64).contains(&first.len()), "{first}");
    assert_eq!(name("first", &for_everybody(), 1), first);
    let chosen = SharingChange { audience: Audience::Named, ..for_everybody() };
    for other in [name("second", &for_everybody(), 1), name("first", &chosen, 1), name("first", &for_everybody(), 2)] {
        assert_ne!(other, first);
    }
}

#[test]
fn it_belongs_to_whoever_made_it_and_says_where_it_came_from() {
    let made = made();
    assert_eq!((made.artifact_id.as_str(), made.title.as_str(), made.revision), ("art_copy", "Release notes", 1));
    assert_eq!(made.owner_user_id, "usr_bob");
    let sharing = Sharing::of(&made).unwrap();
    assert_eq!((sharing.audience, sharing.can_manage), (Audience::Everyone, true));
    assert_eq!(made.copied_from, Some(CopiedFrom { by: user("bob"), with: Some(user("alice")), agent: None, changed: false, ts_ms: 1_767_225_600_000 }));
}

/// The names of the two are all that somebody else learns of the chat.
#[test]
fn whoever_was_not_in_the_chat_learns_whose_it_was() {
    let carols = parse_artifact_detail(&answer("artifact-copied")).summary;
    assert_eq!(carols.copied_from, made().copied_from);
    let kept = artifact_to_json(&made()).to_string();
    assert!(!kept.contains("room_alice_bob") && !kept.contains("art_notes"), "nothing here needs to know more: {kept}");
}

#[test]
fn what_an_agent_made_for_its_owner_says_so() {
    let (asked, _) = exchange("people-v1", "artifact-copy-for-owner");
    assert_eq!(asked["headers"]["Pod-By-Agent"], "agent-alice");
    let made = parse_artifact_detail(&answer("artifact-copy-for-owner")).summary;
    let from = made.copied_from.unwrap();
    assert_eq!((from.by, from.with, from.agent.as_deref(), from.changed), (user("alice"), Some(user("bob")), Some("agent-alice"), true));
    assert_eq!((made.owner_user_id.as_str(), made.updated_by_agent.as_deref()), ("usr_alice", Some("agent-alice")));
}

#[test]
fn nobody_shares_what_they_have_not_seen() {
    let (asked, said) = exchange("people-v1", "artifact-copy-stale");
    assert_eq!(copy(&for_everybody(), 2).body.unwrap()["expected_revision"], asked["body"]["expected_revision"]);
    let failure = OrgFailure::read(409, &said["body"].to_string());
    assert!(failure.is("revision_conflict"), "{failure:?}");
    assert!(!failure.closes_artifact() && !failure.passes());
}

#[test]
fn it_is_known_again_after_a_start() {
    for name in ["artifact-copy", "artifact-copied", "artifact-copy-for-owner"] {
        let read = parse_artifact_detail(&answer(name)).summary;
        assert_eq!(parse_artifact_summary(artifact_to_json(&read).as_object().unwrap()), read, "{name}");
    }
    let plain = json!({"artifact_id": "art_1", "scope": "org", "copied_from": null});
    assert_eq!(parse_artifact_summary(plain.as_object().unwrap()).copied_from, None);
    // A later server may copy from somewhere else.
    for from in [json!({"kind": "room", "user_ids": ["usr_bob"]}), json!({"kind": "dm", "user_ids": []}), json!("x")] {
        let odd = json!({"artifact_id": "art_1", "scope": "org", "copied_from": from});
        assert_eq!(parse_artifact_summary(odd.as_object().unwrap()).copied_from, None, "{odd}");
    }
}

/// What this computer knows of a chat after a start, before the organization
/// answers.
fn after_a_start(chat: &DirectChat) -> DirectChat {
    let saved = Saved { chats: vec![chat.clone()], ..Saved::default() }.to_json().to_string();
    Saved::from_json(&serde_json::from_str(&saved).unwrap()).chats.remove(0)
}

fn shared_in(name: &str) -> DirectChat {
    parse_direct_chats(&answer(name)).remove(0)
}

#[test]
fn the_chat_says_who_gave_what_to_how_many() {
    let chat = shared_in("dms-list-shared");
    let said = |chat: &DirectChat| chat.copies.iter().map(|copy| (copy.by.clone(), copy.agent.clone(), copy.title.clone(), copy.to.clone(), copy.named)).collect::<Vec<_>>();
    assert_eq!(said(&chat), [
        (user("bob"), None, "Release notes".to_owned(), CopiedTo::Everyone, Some(0)),
        (user("alice"), Some("agent-alice".to_owned()), "Notes".to_owned(), CopiedTo::Named, Some(0)),
    ]);
    assert_eq!(said(&after_a_start(&chat)), said(&chat), "it stands there without the organization too");
}

#[test]
fn the_list_is_read_again_when_a_copy_was_made() {
    let path = format!("{}/tests/fixtures/org/people-v1/event-dm-updated-shared.json", env!("CARGO_MANIFEST_DIR"));
    let example: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let told = SseMessage { id: "7".into(), event: example["event"].as_str().unwrap().into(), data: example["data"].as_object().unwrap().clone() };
    assert!(matches!(parse_org_event(&told, "org_alpha"), Some(OrgEvent::Direct(ref change)) if change.room == RoomId::new("room_alice_bob").unwrap()));
}

#[test]
fn only_what_lies_in_a_chat_is_copied() {
    let room = RoomId::new("room_alice_bob").unwrap();
    let scoped = |scope: &str| OrgArtifactSummary { scope: scope.into(), ..OrgArtifactSummary::default() };
    assert!(room.holds(&scoped("room:room_alice_bob")));
    for scope in ["org", "private", "group:sales", "room:room_alice_carol", "room_alice_bob", ""] {
        assert!(!room.holds(&scoped(scope)), "{scope}");
    }
}

#[test]
fn an_organization_that_can_says_so() {
    let mut card = answer("peer-card");
    assert!(parse_peer_card(&card).abilities().artifact_copies);
    card.insert("capabilities".into(), json!(["direct_messages", "artifact_refs"]));
    assert!(!parse_peer_card(&card).abilities().artifact_copies);
}

/// Somebody called, and nobody wrote: the chat is there all the same.
#[test]
fn a_chat_knows_the_last_call_in_it() {
    let called = parse_direct_chats(exchange("calls-v1", "dms-called").1["body"].as_object().unwrap()).remove(0);
    let call = called.last_call.as_ref().expect("it says which");
    assert!(called.last.is_none() && called.active_call.is_none() && call.state.is_over());
    assert_eq!((&call.caller, call.ended_ms), (&user("alice"), Some(1_767_225_600_000)));
    assert_eq!(after_a_start(&called).last_call, called.last_call, "also without the organization");
    assert!(shared_in("dms-list").last_call.is_none());
}

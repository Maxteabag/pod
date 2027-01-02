//! What this computer keeps of an organization's people between runs.

use std::path::Path;

use clarp_core::chat_key::UserId;
use clarp_core::json::Object;
use clarp_core::org_client::{OrgKey, Turn, artifact_to_json, parse_artifact_summary, parse_direct_chats, parse_members, parse_profile};
use clarp_core::people::{Attachment, Attachments, Outbox, Outgoing, OutgoingFile, Place, Saved};
use serde_json::{Value, json};

fn answer(name: &str) -> Object {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/org/people-v1/{name}.json"));
    let example: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    example["response"]["body"].as_object().unwrap().clone()
}

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

fn message(client_id: &str, text: &str) -> Outgoing {
    Outgoing { client_id: client_id.into(), text: text.into(), at_ms: 5, ..Outgoing::default() }
}

/// Written to a file and read again.
fn again(value: &Value) -> Value {
    serde_json::from_str(&value.to_string()).unwrap()
}

#[test]
fn the_list_and_the_people_are_the_same_after_a_restart() {
    let mut chats = parse_direct_chats(&answer("dms-list-new-device"));
    chats.extend(parse_direct_chats(&answer("dms-list-peer-left")));
    chats.extend(parse_direct_chats(&answer("dms-list-agent-left")));
    let saved = Saved {
        me: parse_profile(&answer("me")),
        members: [parse_members(&answer("members-page")).members, parse_members(&answer("members-next-page")).members].concat(),
        chats,
    };
    let mut read = Saved::from_json(&again(&saved.to_json()));
    // The line about a new device is said once.
    assert_eq!(read.chats[0].new_device_ms, None);
    read.chats[0].new_device_ms = saved.chats[0].new_device_ms;
    // What they let their agents do was so then, and may be closed since.
    let kept = |saved: &Saved| saved.me.as_ref().and_then(|me| me.settings);
    assert!(kept(&saved).is_some() && kept(&read).is_none());
    read.me.as_mut().unwrap().settings = kept(&saved);
    assert_eq!(read, saved);
    assert_eq!(Saved::from_json(&json!("?")), Saved::default());
}

#[test]
fn every_account_has_a_folder_of_its_own_and_no_name_in_it() {
    let root = Path::new("/keep");
    let alpha = OrgKey::new("org-alpha", "https://alpha.example.test");
    let place = Place::new(root, &alpha, &user("alice"));
    let others = [
        Place::new(root, &OrgKey::new("org-beta", "https://alpha.example.test"), &user("alice")),
        Place::new(root, &OrgKey::new("org-alpha", "https://beta.example.test"), &user("alice")),
        Place::new(root, &alpha, &user("carol")),
    ];
    assert!(others.iter().all(|other| *other != place));
    let paths = [place.list(), place.outbox(), place.talk(&user("bob")), place.picture(&user("bob"), "3f9a1c20"), place.attached(), place.file("example-1")];
    for path in &paths {
        assert!(path.starts_with(place.folder()) && path.parent() == Some(place.folder()), "{}", path.display());
        for private in ["alice", "bob", "alpha", "3f9a1c20"] {
            assert!(!path.to_str().unwrap().contains(private), "{private}: {}", path.display());
        }
    }
    assert_ne!(place.talk(&user("bob")), place.talk(&user("carol")));
    assert_ne!(place.picture(&user("bob"), "1"), place.picture(&user("bob"), "2"));
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name(&place.picture(&user("bob"), "2")).starts_with(&place.pictures_of(&user("bob"))));
    assert!(!name(&place.picture(&user("carol"), "2")).starts_with(&place.pictures_of(&user("bob"))));
    assert!(name(&place.file("example-1")).starts_with(Place::FILES));
    assert!(paths[..5].iter().all(|path| !name(path).starts_with(Place::FILES)), "only what is to be sent");
}

#[test]
fn a_message_goes_in_turn_and_a_refused_one_holds_nobody_back() {
    let mut outbox = Outbox::default();
    outbox.push(user("bob"), message("b1", "one"));
    outbox.push(user("bob"), message("b2", "two"));
    outbox.push(user("carol"), message("c1", "hello"));
    let due = |outbox: &Outbox| outbox.due().into_iter().map(|(_, message)| message.client_id).collect::<Vec<_>>();
    assert_eq!(due(&outbox), ["b1", "c1"], "one after the other to each person");
    outbox.find("b1").unwrap().failure = Some("No.".into());
    assert_eq!(due(&outbox), ["b2", "c1"]);
    outbox.remove("b2");
    outbox.find("b1").unwrap().failure = None;
    assert_eq!(due(&outbox), ["b1", "c1"], "it was asked for again");
    assert_eq!(outbox.people().collect::<Vec<_>>(), [&user("bob"), &user("carol")]);
    assert_eq!(outbox.forget(&user("bob")).len(), 1);
    assert_eq!(due(&outbox), ["c1"]);
    // Written while the saved ones were still being read.
    let mut later = Outbox::default();
    later.push(user("carol"), message("c2", "again"));
    outbox.join(later);
    assert_eq!(outbox.to(&user("carol")).map(|message| message.client_id.as_str()).collect::<Vec<_>>(), ["c1", "c2"]);
}

#[test]
fn what_was_not_sent_is_there_after_a_restart_with_its_files() {
    let mut outbox = Outbox::default();
    let file = OutgoingFile {
        path: "/keep/notes.txt".into(),
        name: "notes.txt".into(),
        content_type: "text/plain".into(),
        media_id: Some("med_notes".into()),
        artifact_id: None,
    };
    outbox.push(user("bob"), Outgoing { files: vec![file], failure: Some("No.".into()), ..message("b1", "æøå\nline") });
    outbox.push(user("carol"), message("c1", ""));
    outbox.push(user("carol"), Outgoing { written_by: Some("agent-alice".into()), turn: Turn::Owner, ..message("c2", "On my way") });
    let read = Outbox::restore(&again(&outbox.saved()));
    assert!(read == outbox);
    assert_eq!(read.to(&user("bob")).count(), 1);
    assert!(Outbox::restore(&json!({"waiting": [{"to": "", "client_id": "x"}, 7]})).is_empty());
    assert!(Outbox::restore(&Value::Null).is_empty());
}

#[test]
fn attached_files_stay_with_their_chat_and_a_half_made_copy_does_not() {
    let file = |id: &str| Attachment {
        id: id.into(), path: format!("/keep/{id}"), name: format!("{id}.txt"), content_type: "text/plain".into(), ..Attachment::default()
    };
    let mut attachments = Attachments::default();
    attachments.add(user("bob"), file("a"));
    attachments.add(user("carol"), file("b"));
    attachments.add(user("bob"), Attachment { copying: true, ..file("c") });
    attachments.add(user("bob"), Attachment { problem: Some("No.".into()), ..file("d") });
    let ids = |attachments: &Attachments, who: &str| attachments.to(&user(who)).map(|file| file.id.clone()).collect::<Vec<_>>();
    assert_eq!((ids(&attachments, "bob"), ids(&attachments, "carol")), (vec!["a".into(), "c".into(), "d".into()], vec!["b".to_owned()]));

    let mut read = Attachments::restore(&again(&attachments.saved()));
    assert_eq!(ids(&read, "bob"), ["a", "d"]);
    assert_eq!(read.to(&user("bob")).last().unwrap().problem.as_deref(), Some("No."));
    assert_eq!(read.to(&user("carol")).next(), Some(&file("b")));
    // Attached while the saved ones were still being read.
    let mut later = Attachments::default();
    later.add(user("bob"), file("e"));
    read.join(later);
    assert_eq!(read.remove("d").map(|file| file.name), Some("d.txt".into()));
    assert_eq!(read.take(&user("bob")).into_iter().map(|file| file.id).collect::<Vec<_>>(), ["a", "e"]);
    assert_eq!((ids(&read, "bob").len(), ids(&read, "carol").len()), (0, 1));
    assert_eq!(Attachments::restore(&Value::Null), Attachments::default());
}

#[test]
fn an_artifact_is_kept_as_it_was_read() {
    let wire = json!({
        "artifact_id": "art_notes", "org_id": "org_alpha", "title": "Release notes", "summary": "What is new",
        "content_type": "text/markdown", "sha256": "ab12", "scope": "room:room_alice_bob", "owner_user_id": "usr_bob",
        "source_room_id": "room_alice_bob", "source_agent": null, "created_at": 1000, "media_id": "med_1",
        "revision": 3, "updated_at": 2000, "updated_by": "usr_bob",
    });
    let read = parse_artifact_summary(wire.as_object().unwrap());
    assert_eq!((read.title.as_str(), read.revision, read.media_id.as_deref()), ("Release notes", 3, Some("med_1")));
    assert_eq!(parse_artifact_summary(again(&artifact_to_json(&read)).as_object().unwrap()), read);
}

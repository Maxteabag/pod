use super::*;
use crate::org_client::{parse_artifact_detail, parse_artifact_summary};
use crate::sse::SseParser;
use serde_json::json;

fn message(event: &str, data: serde_json::Value) -> SseMessage {
    SseMessage {
        id: "7".into(),
        event: event.into(),
        data: data.as_object().unwrap().clone(),
    }
}

fn updated(revision: u64) -> serde_json::Value {
    json!({
        "artifact_id": "plan", "org_id": "org-alpha", "revision": revision, "updated_at": 1_797_800_000_000_i64,
        "updated_by": "bob", "title": "Plan", "content_type": "text/markdown", "sha256": "ab",
        "source_room_id": "room-shared",
    })
}

fn change(revision: u64) -> OrgArtifactChange {
    match parse_org_event(&message("artifact_updated", updated(revision)), "org-alpha") {
        Some(OrgEvent::Artifact(change)) => change,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_artifact_event_says_what_changed() {
    let changed = change(3);
    assert_eq!(changed.artifact_id, "plan");
    assert_eq!(changed.revision, 3);
    assert_eq!(changed.updated_at, 1_797_800_000_000);
    assert_eq!(changed.updated_by, "bob");
    assert_eq!(changed.title, "Plan");
    assert_eq!(changed.source_room_id.as_deref(), Some("room-shared"));
    assert!(!changed.created);
    let new = parse_org_event(&message("artifact_created", updated(1)), "org-alpha");
    assert!(matches!(new, Some(OrgEvent::Artifact(OrgArtifactChange { created: true, .. }))));
}

#[test]
fn an_event_about_another_organization_is_refused() {
    for event in ["artifact_updated", "artifact_created", "room_updated"] {
        let mut data = updated(2);
        data["room_id"] = json!("room-shared");
        assert!(parse_org_event(&message(event, data.clone()), "org-beta").is_none(), "{event}");
        // An older sign-in may not know its own ID yet.
        assert!(parse_org_event(&message(event, data), "").is_some(), "{event}");
    }
}

#[test]
fn a_room_notice_names_its_room_and_the_rest_is_ignored() {
    let notice = |event: &str, data| parse_org_event(&message(event, data), "org-alpha");
    let room = |notice: &str| Some(OrgEvent::Room(OrgRoomNotice { room_id: "room-shared".into(), notice: notice.into(), seq: 0 }));
    let told = json!({"room_id": "room-shared", "org_id": "org-alpha", "notice": "stopped", "seq": null});
    assert_eq!(notice("room_notice", told), room("stopped"));
    // Without a word for it, the event itself says what happened.
    for (event, happened) in [("room-stopped", "stopped"), ("room_created", "created"), ("message", "message")] {
        assert_eq!(notice(event, json!({"room_id": "room-shared"})), room(happened));
    }
    assert_eq!(notice("ping", json!({"now": 4})), None);
    assert_eq!(notice("artifact_updated", json!({"revision": 4})), None, "no artifact is named");
    assert_eq!(notice("artifact_deleted", json!({"artifact_id": "plan"})), Some(OrgEvent::ArtifactGone("plan".into())));
    assert_eq!(notice("artifact_deleted", json!({})), None, "no artifact is named");
}

#[test]
fn only_a_newer_revision_changes_a_row() {
    let listed = json!({
        "id": "plan", "org_id": "org-alpha", "title": "Draft", "summary": "Kept", "scope": "org",
        "content_type": "text/plain", "sha256": "00", "revision": 2, "created_at": 5, "created_by": "alice",
    });
    let mut row = parse_artifact_summary(listed.as_object().unwrap());
    assert_eq!((row.artifact_id.as_str(), row.revision), ("plan", 2));
    assert!(!row.follow(&change(1)) && !row.follow(&change(2)));
    assert_eq!(row.title, "Draft");
    assert!(row.follow(&change(3)));
    assert_eq!((row.title.as_str(), row.revision), ("Plan", 3));
    assert_eq!((row.content_type.as_str(), row.sha256.as_str()), ("text/markdown", "ab"));
    assert_eq!((row.updated_at, row.updated_by.as_str()), (1_797_800_000_000, "bob"));
    // What the event does not carry stays.
    assert_eq!((row.summary.as_str(), row.scope.as_str(), row.created_at), ("Kept", "org", 5));
    let mut other = OrgArtifactSummary { artifact_id: "roster".into(), ..Default::default() };
    assert!(!other.follow(&change(9)));
}

#[test]
fn artifacts_with_a_file_and_those_of_an_older_server_are_both_read() {
    let photo = json!({
        "id": "photo", "title": "Photo", "content_type": "image/png", "content": "", "media_id": "media-1",
        "revision": 4, "updated_at": 9, "updated_by": "bob", "created_by": "alice",
    });
    let photo = parse_artifact_detail(photo.as_object().unwrap());
    assert_eq!(photo.summary.media_id.as_deref(), Some("media-1"));
    assert_eq!(photo.summary.owner_user_id, "alice");
    let older = json!({"artifact_id": "plan", "title": "Plan", "content": "# Plan", "owner_user_id": "alice"});
    let older = parse_artifact_detail(older.as_object().unwrap());
    assert_eq!((older.summary.revision, older.summary.media_id), (0, None));
    assert_eq!(older.summary.owner_user_id, "alice");
}

#[test]
fn requests_carry_the_session_and_the_last_event() {
    let api = OrgApiBuilder::new("https://alpha.example.test/team/", "access-alice");
    let first = api.org_events("");
    assert_eq!(first.url, "https://alpha.example.test/team/v1/events");
    let header = |request: &OrgApiRequest, name: &str| {
        request.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone())
    };
    assert_eq!(header(&first, "Authorization").as_deref(), Some("Bearer access-alice"));
    assert_eq!(header(&first, "Accept").as_deref(), Some("text/event-stream"));
    assert_eq!(header(&first, "Last-Event-ID"), None);
    // The ID belongs to the server: it goes back as it came.
    assert_eq!(header(&api.org_events("1797-0:4"), "Last-Event-ID").as_deref(), Some("1797-0:4"));
    assert_eq!(header(&api.org_events("4\r\nX-Other: 1"), "Last-Event-ID"), None);

    let media = api.media("a/../b");
    assert_eq!(media.url, "https://alpha.example.test/team/v1/media/a%2F..%2Fb");
    assert_eq!(header(&media, "Authorization").as_deref(), Some("Bearer access-alice"));
}

#[test]
fn a_stream_split_anywhere_gives_the_same_events() {
    let text = format!(
        ": ready\n\nid: 11\nevent: artifact_updated\ndata: {}\n\nid: 12\nevent: room_notice\ndata: {}\n\n",
        updated(5),
        json!({"room_id": "room-shared", "org_id": "org-alpha", "notice": "created"}),
    );
    for at in 1..text.len() {
        let mut parser = SseParser::default();
        let mut messages = parser.feed(&text.as_bytes()[..at]);
        messages.extend(parser.feed(&text.as_bytes()[at..]));
        let events: Vec<_> = messages.iter().filter_map(|m| parse_org_event(m, "org-alpha")).collect();
        let created = OrgRoomNotice { room_id: "room-shared".into(), notice: "created".into(), seq: 0 };
        assert_eq!(events, [OrgEvent::Artifact(change(5)), OrgEvent::Room(created)], "{at}");
        assert_eq!(parser.last_id(), "12");
    }
}

#[test]
fn a_block_without_data_still_moves_the_place() {
    let mut parser = SseParser::default();
    assert_eq!(parser.last_id(), "");
    assert!(parser.feed(b"id: 40\n\n").is_empty());
    assert_eq!(parser.last_id(), "40");
    assert_eq!(parser.feed(b": keep-alive\n\nevent: ping\ndata: {\"now\": 1}\n\n").len(), 1);
    assert_eq!(parser.last_id(), "40", "an event without a number is at the same place");
}

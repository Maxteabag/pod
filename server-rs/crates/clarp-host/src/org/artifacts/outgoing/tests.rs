//! What of an artifact goes to an organization, before any server is asked.

use std::path::Path;
use std::sync::Arc;

use clarp_kernel::artifacts;
use clarp_ports::blobs::BlobEngine as _;
use serde_json::{Map, Value, json};

use super::*;

const NOW: Card = Card {
    refs: true,
    dms: true,
    seat_requests: true,
    seat_moves: true,
    people: true,
    calls: true,
    call_recordings: false,
    acts_by_agent: false,
    client_artifact_id: false,
    member_hosts: false,
    media_bytes: 1024,
    bio_chars: 280,
    agent_working: true,
};
const BEFORE: Card = Card { refs: false, ..NOW };

fn blobs() -> Arc<dyn Blobs> {
    clarp_store_mem::MemBlobs::new()
        .open(Path::new("files"))
        .unwrap()
}

fn asset(id: &str, mime: &str) -> Asset {
    serde_json::from_value(json!({
        "asset_id": id, "session": "agent-alice", "source_name": "talk.mp3", "sha256": id,
        "extension": ".mp3", "mime_type": mime, "bytes": 3, "width": null, "height": null,
        "caption": "", "created_by": "", "created_at": 1,
    }))
    .unwrap()
}

fn says(kind: &str, payload: Value) -> Says {
    let Value::Object(payload) = payload else {
        panic!("a payload is an object");
    };
    Says {
        kind: kind.to_owned(),
        title: "Plan for alice@example.test".to_owned(),
        summary: String::new(),
        version_label: "v1".to_owned(),
        payload,
        page: None,
    }
}

fn link() -> OrgLink {
    let begun = clarp_org::Begun {
        since: 1,
        asked: Map::new(),
        sent: None,
        ends: false,
        refused: false,
    };
    OrgLink::begun("org-alpha", true, true, begun)
}

fn goes(says: &Says, scrub: Scrub) -> Outgoing {
    let whole = for_others(says, None, &MediaBook::new());
    Outgoing::of(&whole, &link(), scrub, None)
}

#[test]
fn it_says_what_the_artifact_shows_and_nothing_of_where_it_was_made() {
    let key = format!("ghp_{}", "abcdefghij1234567890");
    let file = says(
        "file",
        json!({
            "url": "/v1/media/med_1", "file_name": "notes.txt", "mime_type": "text/plain",
            "asset_id": "asset_1", "session": "agent-alice",
            "remarks": format!("Ask alice@example.test, with {key}, for /home/alice/notes.txt."),
        }),
    );
    let made = goes(&file, Scrub::Everything);
    let sent = Value::Object(made.whole(NOW)).to_string();
    for inside in [
        "alice@",
        key.as_str(),
        "asset_1",
        "/home/alice",
        "agent-alice",
    ] {
        assert!(!sent.contains(inside), "{inside}: {sent}");
    }
    assert!(
        sent.contains("notes.txt") && sent.contains("/v1/media/med_1"),
        "{sent}"
    );
    assert_eq!(made.said.title, "Plan for [REDACTED:EMAIL]");
    let by_kind = json!({ "email_address": 2, "github_token": 1, "local_home_path": 1 });
    let told = made.taken_out.row();
    assert_eq!((&told["count"], &told["by_kind"]), (&json!(4), &by_kind));

    // Contact details stay where the organization and the owner both let them. A key never does.
    let sent = Value::Object(goes(&file, Scrub::AllButContactDetails).whole(NOW)).to_string();
    assert!(
        sent.contains("Ask alice@example.test") && !sent.contains(&key),
        "{sent}"
    );
}

#[test]
fn what_stands_there_already_is_not_taken_out_of_it_again() {
    let text = says(
        "document",
        json!({ "content": "Write to bob@example.test and to carol@example.test." }),
    );
    let whole = for_others(&text, None, &MediaBook::new());
    let mut there = whole.clone();
    there.title = "A list".to_owned();
    there.text = Some("bob@example.test".to_owned());
    let made = Outgoing::of(&whole, &link(), Scrub::Everything, Some(&there));
    assert_eq!(
        made.said.text.as_deref(),
        Some("Write to bob@example.test and to [REDACTED:EMAIL].")
    );
}

#[test]
fn a_change_names_only_what_is_another() {
    let document = |title: &str, text: &str| {
        let mut said = says("document", json!({ "content": text }));
        said.title = title.to_owned();
        goes(&said, Scrub::Everything)
    };
    let names = |made: &Outgoing, there: &Outgoing, card| {
        let mut names: Vec<String> = made.over(&there.said, card).keys().cloned().collect();
        names.sort_unstable();
        names
    };
    let was = document("The plan", "One.");
    assert!(names(&was, &was, NOW).is_empty());
    assert_eq!(names(&document("A plan", "One."), &was, NOW), ["title"]);
    // What stands in it is one whole with its kind and its files.
    let whole = names(&document("The plan", "Two."), &was, NOW);
    for name in ["artifact_kind", "content", "content_type", "payload"] {
        assert!(whole.iter().any(|named| named == name), "{name}: {whole:?}");
    }
    assert!(
        !whole
            .iter()
            .any(|name| name == "title" || name == "summary"),
        "{whole:?}"
    );
}

/// A server that does not keep what an artifact is has no word for that.
#[test]
fn a_server_that_is_behind_gets_what_it_knows() {
    let made = goes(
        &says(
            "document",
            json!({ "content": "One.", "format": "markdown" }),
        ),
        Scrub::Everything,
    );
    let sent = made.whole(BEFORE);
    assert!(
        ONLY_LATER.iter().all(|name| !sent.contains_key(*name)),
        "{sent:?}"
    );
    assert_eq!(sent["content"], "One.");
    let mut label = made.clone();
    label.said.version_label = "v2".to_owned();
    assert!(label.over(&made.said, BEFORE).is_empty());
    assert_eq!(label.over(&made.said, NOW).len(), 1);
}

#[test]
fn what_asks_the_owner_or_works_on_this_computer_is_not_shared() {
    let refused = |kind: &&str| shareable(kind, None).is_err_and(|why| why.code == "not_shareable");
    let not: Vec<&str> = artifacts::kinds().filter(refused).collect();
    let native = clarp_artifacts::native_ui::KIND;
    for kind in [
        "decision",
        "question",
        "plan",
        "widget",
        "browser_handoff",
        "render_spec",
        native,
    ] {
        assert!(not.contains(&kind), "{kind}");
    }
    assert_eq!(not.len(), 7, "{not:?}");
}

/// Nothing is left out so that the rest gets through.
#[test]
fn what_is_too_large_for_the_server_is_refused_with_its_limit() {
    let server = Server::new("http://127.0.0.1:9", "");
    let (blobs, published) = (blobs(), MediaBook::new());
    let way = Way {
        server: &server,
        card: NOW,
        blobs: blobs.as_ref(),
        published: &published,
        scrub: Scrub::Everything,
        chat: None,
    };
    let fields = |name: &str, value: Value| Map::from_iter([(name.to_owned(), value)]);
    let long = json!({ "rows": "x".repeat(PAYLOAD_MOST) });
    let refused = way.fits(&fields("payload", long)).unwrap_err();
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (413, "payload_too_large")
    );
    let label = "x".repeat(LABEL_MOST + 1);
    let refused = way
        .fits(&fields("version_label", json!(label)))
        .unwrap_err();
    assert_eq!(refused.code, "version_label_too_long");
    let refused = way
        .takes(NOW.media_bytes + 1, "The file talk.mp3")
        .unwrap_err();
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (413, "media_too_large")
    );
    assert!(
        refused.message.starts_with("The file talk.mp3 is larger"),
        "{}",
        refused.message
    );
    assert!(way.takes(NOW.media_bytes, "The file talk.mp3").is_ok());
}

/// Half a podcast is worse than none.
#[test]
fn a_file_of_another_agents_stops_all_of_it() {
    let server = Server::new("http://127.0.0.1:9", "");
    let blobs = blobs();
    let mut published = MediaBook::new();
    published.apply(&asset("asset_own", "audio/mpeg"));
    let way = Way {
        server: &server,
        card: NOW,
        blobs: blobs.as_ref(),
        published: &published,
        scrub: Scrub::Everything,
        chat: None,
    };
    let names = |file: &str| {
        let text = format!("![a]({file})");
        for_others(
            &says("document", json!({ "content": text })),
            None,
            &published,
        )
    };
    for (file, code) in [
        ("/media/asset_other", "file_of_another"),
        (
            "/orgs/org-beta/artifacts/art_1/media/med_1",
            "file_of_another",
        ),
        // It is this agent's, and its bytes are not here any more.
        ("/media/asset_own", "file_gone"),
    ] {
        let mut link = link();
        let refused = way.bring_files(&names(file), &mut link).unwrap_err();
        assert_eq!(refused.code, code, "{file}");
        assert!(
            refused.message.contains("talk.mp3")
                || refused.message.contains(file.trim_start_matches("/media/")),
            "{}",
            refused.message
        );
        assert!(link.files.is_empty());
    }
}

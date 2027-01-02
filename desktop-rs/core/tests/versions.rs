//! One version of an artifact of one's own computer, as a row for the window.

use clarp_core::versions::row_of_host;
use serde_json::{Value, json};

const THEN: i64 = 1_767_225_600_000;

fn row(answer: Value) -> Option<Value> {
    row_of_host("shared:4:2", answer.as_object().unwrap())
}

fn version(kind: &str, payload: Value) -> Value {
    json!({"revision": {
        "artifact_id": "weekly", "revision": 2, "version": "", "version_label": "v2", "title": "Weekly update", "summary": "Second try",
        "created_at": THEN, "author": "agent:agent-alice", "restored_from": null, "size": 412, "type": kind, "payload": payload,
    }})
}

#[test]
fn an_older_version_is_the_whole_artifact_as_it_was() {
    let chapters = json!([{"title": "Opening", "start_ms": 0, "url": "/media/opening", "thumbnail_url": "/media/picture"}]);
    let kept = json!({
        "url": "/media/episode", "mime_type": "audio/mpeg", "file_name": "episode.mp3", "duration_ms": 120_000,
        "thumbnail_url": "/media/cover", "chapters": chapters, "transcript": "Welcome.",
    });
    let was = row(version("audio", kept)).unwrap();
    assert_eq!((&was["artifact_id"], &was["session"], &was["type"]), (&json!("shared:4:2"), &json!("shared:4:2"), &json!("audio")));
    assert_eq!((&was["title"], &was["summary"], &was["version_label"]), (&json!("Weekly update"), &json!("Second try"), &json!("v2")));
    assert_eq!((&was["url"], &was["thumbnail_url"], &was["chapters"]), (&json!("/media/episode"), &json!("/media/cover"), &chapters));
    assert_eq!((&was["created_at"], &was["updated_at"], &was["history_revision"]), (&json!(THEN), &json!(THEN), &json!(2)));
    assert!(was.get("payload").is_none(), "a row has the fields at its top");
}

/// What it holds is not who it is, and what was asked then is not asked now.
#[test]
fn nothing_kept_in_a_version_names_another_artifact_or_asks_again() {
    let kept = json!({
        "content": "<p>Which day?</p>", "version": "3", "answer_schema": {"type": "object"}, "read_only": false,
        "artifact_id": "other", "session": "rachel", "type": "decision", "title": "Other", "org_sync": {"state": "live"},
        "status": "pending", "revision": 9,
    });
    let was = row(version("html_form", kept)).unwrap();
    assert_eq!((&was["artifact_id"], &was["session"], &was["type"], &was["title"]), (&json!("shared:4:2"), &json!("shared:4:2"), &json!("html_form"), &json!("Weekly update")));
    assert_eq!((&was["content"], &was["version"], &was["read_only"]), (&json!("<p>Which day?</p>"), &json!("3"), &json!(true)));
    assert!(was.get("org_sync").is_none());
    assert_eq!((&was["status"], &was["history_revision"]), (&json!("ready"), &json!(2)));
}

/// Its computer says who had a part in a version. What the version holds
/// can't.
#[test]
fn a_version_says_whether_others_had_a_part_in_it() {
    let mut theirs = version("html_form", json!({"content": "<p>Which day?</p>", "others": false}));
    theirs["revision"]["others"] = json!(true);
    assert_eq!(row(theirs).unwrap()["others"], true);
    let own = version("html_form", json!({"content": "<p>Which day?</p>", "others": true}));
    assert_eq!(row(own).unwrap()["others"], false);
}

/// A layout counts its live changes itself, and is drawn by that number.
#[test]
fn a_layout_keeps_its_own_count() {
    let was = row(version("native_ui", json!({"schema": "pod.native-ui/v2", "revision": 31, "spec": {"root": "a"}}))).unwrap();
    assert_eq!((&was["revision"], &was["history_revision"], &was["spec"]), (&json!(31), &json!(2), &json!({"root": "a"})));
}

#[test]
fn an_answer_without_a_version_is_none() {
    for answer in [json!({}), json!({"revision": 3}), json!({"revision": {"title": "Weekly update"}})] {
        assert!(row(answer.clone()).is_none(), "{answer}");
    }
    // A form that this app cannot draw comes without what it holds.
    let mut bare = version("render_spec", json!({}));
    bare["revision"].as_object_mut().unwrap().remove("payload");
    assert_eq!(row(bare).unwrap()["type"], "render_spec");
}

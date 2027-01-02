//! What an artifact says, on its way to an organization and back.

use serde_json::{Map, Value, json};

use crate::egress::{Scrub, scrub_egress};
use crate::said::{Followed, Named, Said, TakenOut, files_in, renamed};

const MAIL: &str = "alice@example.test";

fn key() -> String {
    format!("ghp_{}", "abcdefghij1234567890")
}

fn said(kind: &str, payload: Value) -> Said {
    let Value::Object(payload) = payload else {
        panic!("a payload is an object");
    };
    Said::new(kind, "Work", "What it is", "v1", payload, None)
}

fn document(text: &str) -> Said {
    said("document", json!({ "content": text, "format": "markdown" }))
}

/// A podcast with chapters of their own files, pictures and a transcript.
fn podcast() -> Said {
    let chapter = |at: usize| {
        json!({ "title": format!("Part {at}, {MAIL}"), "start_ms": 0, "duration_ms": 1_000,
                "url": format!("/v1/media/med_part{at}"),
                "thumbnail_url": format!("/v1/media/med_picture{at}") })
    };
    said(
        "audio",
        json!({
            "url": "/v1/media/med_whole", "mime_type": "audio/mpeg", "file_name": "talk.mp3",
            "thumbnail_url": "/v1/media/med_cover", "duration_ms": 3_000, "size_bytes": 48_211,
            "chapters": [chapter(1), chapter(2), chapter(3)],
            "chapter_sections": [{ "title": "Act I", "first_chapter_index": 0 }],
            "transcript": format!("Write to {MAIL}.\nWith {}.", key()),
        }),
    )
}

/// As the organization's server answers what it was given, with its own fields beside it.
fn answered(sent: &Map<String, Value>) -> Value {
    let mut answered = sent.clone();
    answered.insert("id".to_owned(), json!("art_1"));
    answered.insert("revision".to_owned(), json!(1));
    Value::Object(answered)
}

fn every_kind() -> Vec<Said> {
    let page = |payload: Value| {
        let Value::Object(payload) = payload else {
            panic!("a payload is an object");
        };
        let page = "<h1>One</h1>\n<img src=\"/v1/media/med_a\">".to_owned();
        Said::new("html_form", "Work", "", "", payload, Some(page))
    };
    vec![
        document("# One\n\n![a](/v1/media/med_a)\n"),
        document(""),
        said(
            "research",
            json!({ "content": "One", "sources": [{ "title": "A", "url": "https://example.test" }] }),
        ),
        page(json!({ "version": "1", "read_only": true })),
        page(json!({ "version": "2", "answer_schema": { "type": "object" }, "read_only": false })),
        podcast(),
        said(
            "video",
            json!({ "url": "/v1/media/med_v", "mime_type": "video/mp4", "file_name": "a.mp4", "duration_ms": 9_000 }),
        ),
        said(
            "file",
            json!({ "url": "/v1/media/med_f", "mime_type": "application/pdf", "file_name": "a.pdf" }),
        ),
        said(
            "story",
            json!({ "url": "/v1/media/med_s", "mime_type": "image/png", "metadata": { "media_kind": "image" } }),
        ),
        said(
            "story",
            json!({ "url": "https://example.test/a", "metadata": { "media_kind": "text" } }),
        ),
        said(
            "data",
            json!({ "columns": ["a", "b"], "rows": [["x | y", 2], [null, 1.5]], "row_count": 2 }),
        ),
        said(
            "release",
            json!({ "version": "1.2", "notes": "One\nTwo", "content": "Beside its fields" }),
        ),
        said(
            "code_change",
            json!({ "repository": "example/app", "diff": "+one\n-two" }),
        ),
        said(
            "countdown",
            json!({ "target_at": "2027-01-01T00:00:00Z", "time_zone": "UTC" }),
        ),
        said(
            "directory",
            json!({ "root": "workspace", "relative_path": "notes" }),
        ),
        said(
            "workflow_run",
            json!({ "provider": "github", "run_id": "1" }),
        ),
    ]
}

#[test]
fn every_kind_comes_back_as_it_was_sent() {
    for sent in every_kind() {
        let there = answered(&sent.to_wire());
        let back = Said::from_wire(&there).expect("something that is read");
        assert_eq!(back.said, sent);
        assert_eq!((back.text_in, back.otherwise), (None, None));
        // Whoever does not know the kind has something to read, or the file.
        let words = there["content"].as_str().unwrap();
        assert!(
            !words.is_empty() || !there["media_id"].is_null() || sent.text.as_deref() == Some(""),
            "{there}"
        );
    }
}

#[test]
fn a_text_stands_once_in_what_is_sent_so_that_it_is_merged_as_a_text() {
    let sent = document("# One\n").to_wire();
    assert_eq!(
        (&sent["content"], &sent["content_type"]),
        (&json!("# One\n"), &json!("text/markdown"))
    );
    assert_eq!(sent["payload"], json!({ "format": "markdown" }));
    assert_eq!(
        (&sent["artifact_kind"], &sent["version_label"]),
        (&json!("document"), &json!("v1"))
    );
    assert_eq!(sent["media_id"], Value::Null);
    let sent = podcast().to_wire();
    assert_eq!(
        (&sent["content"], &sent["content_type"]),
        (&json!(""), &json!("audio/mpeg"))
    );
    assert_eq!(sent["media_id"], "med_whole");
    assert_eq!(sent["payload"]["chapters"][2]["url"], "/v1/media/med_part3");
}

#[test]
fn a_text_that_went_as_a_file_says_which_file_it_is_in() {
    let mut sent = document("long").to_wire();
    sent.insert("content".to_owned(), json!(""));
    sent.insert("media_id".to_owned(), json!("med_text"));
    let back = Said::from_wire(&answered(&sent)).unwrap();
    assert_eq!(back.text_in.as_deref(), Some("med_text"));
    assert_eq!(
        (back.said.kind.as_str(), back.said.text),
        ("document", None)
    );
}

/// Where nobody can read that file here, it is what there is of it. What else the artifact says
/// stays, and nothing of it goes back as something that was changed.
#[test]
fn a_text_that_cannot_be_read_is_the_file_it_lies_in() {
    let mut sent = document("long").to_wire();
    sent.insert("content".to_owned(), json!(""));
    sent.insert("media_id".to_owned(), json!("med_text"));
    let mut there = answered(&sent);
    there["size_bytes"] = json!(17_000_000);
    there["content_type"] = json!("text/markdown; charset=utf-8");
    let back = Said::from_wire(&there).unwrap();
    let it = back.said.as_the_file("med_text", &there);
    assert_eq!(
        it,
        Said {
            kind: "file".to_owned(),
            text: None,
            payload: json!({
                "format": "markdown", "url": "/v1/media/med_text", "mime_type": "text/markdown",
                "size_bytes": 17_000_000,
            })
            .as_object()
            .cloned()
            .unwrap(),
            ..document("")
        }
    );
    let wire = it.to_wire();
    assert_eq!(
        (&wire["media_id"], &wire["content"], &wire["content_type"]),
        (&json!("med_text"), &json!(""), &json!("text/markdown"))
    );
}

#[test]
fn a_version_that_is_called_nothing_has_no_label_there() {
    let sent = Said {
        version_label: String::new(),
        ..document("One")
    };
    let there = sent.to_wire();
    assert_eq!(there["version_label"], Value::Null);
    assert_eq!(Said::from_wire(&answered(&there)).unwrap().said, sent);
}

/// Whoever puts a new recording there may name it beside the fields, and leave those as they were.
#[test]
fn the_file_of_an_artifact_is_the_one_its_server_names() {
    let read = |kind: &str, content_type: &str, payload: &Value| {
        let there = json!({
            "id": "art_1", "revision": 2, "title": "Talk", "content_type": content_type, "content": "",
            "media_id": "med_now", "size_bytes": 9, "artifact_kind": kind, "payload": payload,
        });
        Said::from_wire(&there).unwrap()
    };
    let chapters = json!([{ "title": "One", "url": "/v1/media/med_part" }]);
    for url in [Value::Null, json!("/v1/media/med_before")] {
        let there = json!({ "url": url, "mime_type": "audio/mpeg", "chapters": chapters });
        let now = read("audio", "audio/mp4", &there).said;
        assert_eq!(now.payload["url"], "/v1/media/med_now");
        assert_eq!(
            (&now.payload["mime_type"], &now.payload["size_bytes"]),
            (&json!("audio/mp4"), &json!(9))
        );
        assert_eq!(now.payload["chapters"], chapters);
        // It goes back as what it is, whatever else is changed here.
        assert_eq!(now.to_wire()["media_id"], "med_now");
    }
    // A type its fields leave out is the one it is said to have, and it goes back with that.
    let plays = read(
        "audio",
        "audio/mpeg",
        &json!({ "url": "/v1/media/med_now" }),
    )
    .said;
    assert_eq!(plays.payload["mime_type"], "audio/mpeg");
    assert_eq!(plays.to_wire()["content_type"], "audio/mpeg");
    // Where its fields name the file already, they say what it is in there.
    let pictures = json!({ "items": [{ "url": "/v1/media/med_now" }] });
    assert_eq!(
        Value::Object(read("media_gallery", "image/png", &pictures).said.payload),
        pictures
    );
    // A document that lies in a file nobody can read as a text is that file.
    let paper = read("document", "application/pdf", &json!({}));
    assert_eq!((paper.said.kind.as_str(), paper.text_in), ("file", None));
    assert_eq!(paper.said.payload["url"], "/v1/media/med_now");
}

#[test]
fn a_text_that_came_as_a_kind_nobody_knows_here_is_not_lost() {
    let transcript = json!({
        "id": "art_1", "revision": 1, "title": "Call", "content_type": "text/markdown",
        "content": "Bob: on Monday.", "media_id": null, "artifact_kind": "call_transcript",
        "payload": { "call_id": "call_1" },
    });
    let read = Said::from_wire(&transcript).unwrap();
    assert_eq!(
        (read.said.kind.as_str(), &read.said.text),
        ("call_transcript", &None)
    );
    assert_eq!(read.otherwise.as_deref(), Some("Bob: on Monday."));
}

#[test]
fn what_members_wrote_without_a_kind_is_read_by_its_type() {
    let wrote = |content_type: &str, content: &str, media: Value| {
        let there = json!({
            "id": "art_1", "revision": 1, "title": "Plan", "summary": "", "content_type": content_type,
            "content": content, "media_id": media, "artifact_kind": null,
        });
        Said::from_wire(&there).unwrap()
    };
    assert_eq!(
        wrote("text/markdown", "# Plan", Value::Null).said.kind,
        "document"
    );
    assert_eq!(
        wrote("text/plain", "Plan", Value::Null)
            .said
            .text
            .as_deref(),
        Some("Plan")
    );
    let page = wrote("text/html", "<p>Plan</p>", Value::Null).said;
    assert_eq!(
        (page.kind.as_str(), &page.payload["read_only"]),
        ("html_form", &json!(true))
    );
    for (content_type, kind) in [
        ("audio/mpeg", "audio"),
        ("video/mp4", "video"),
        ("image/png", "file"),
        ("application/pdf", "file"),
    ] {
        let file = wrote(content_type, "", json!("med_1")).said;
        assert_eq!(
            (file.kind.as_str(), &file.payload["url"]),
            (kind, &json!("/v1/media/med_1"))
        );
        assert_eq!(file.payload["mime_type"], content_type);
    }
    assert_eq!(
        wrote("text/plain", "", json!("med_1")).text_in.as_deref(),
        Some("med_1")
    );
    // What the server says of itself is no artifact.
    assert_eq!(Said::from_wire(&json!({ "error": "forbidden" })), None);
}

#[test]
fn the_files_a_text_names_are_found_wherever_they_stand() {
    let text = "![a](clarp-media://asset/asset_a-1) /media/asset_b, https://studio.example:7799/media/asset_c?x=1 \
                /v1/media/med_1 https://other.example/v1/media/med_2 /home/media/folder /media/other";
    let found: Vec<_> = files_in(text)
        .into_iter()
        .map(|(at, named)| (&text[at], named))
        .collect();
    assert_eq!(
        found,
        [
            ("clarp-media://asset/asset_a-1", Named::Here("asset_a-1")),
            ("/media/asset_b", Named::Here("asset_b")),
            (
                "https://studio.example:7799/media/asset_c",
                Named::Here("asset_c")
            ),
            ("/v1/media/med_1", Named::There("med_1")),
        ]
    );
    let text = renamed(text, &mut |named| match named {
        Named::Here(id) => Some(format!("<{id}>")),
        Named::There(_) | Named::Through { .. } => None,
    });
    assert!(
        text.starts_with("![a](<asset_a-1>) <asset_b>, <asset_c>?x=1 /v1/media/med_1"),
        "{text}"
    );
}

/// A Host shows a file of an organization at an address of its own, which says whose it is.
#[test]
fn a_file_of_an_organization_is_known_by_its_address_on_a_host() {
    let through = |org_id, artifact_id, media_id| Named::Through {
        org_id,
        artifact_id,
        media_id,
    };
    for (text, named) in [
        (
            "/orgs/org-alpha/artifacts/art_1/media/med_9",
            through("org-alpha", "art_1", "med_9"),
        ),
        (
            "https://studio.example:7799/orgs/org-alpha/artifacts/art_1/media/med_9",
            through("org-alpha", "art_1", "med_9"),
        ),
        // Whatever it is called, it is none of the Host's own files.
        (
            "/orgs/org-beta/artifacts/art_2/media/asset_a",
            through("org-beta", "art_2", "asset_a"),
        ),
    ] {
        assert_eq!(files_in(text), [(0..text.len(), named)], "{text}");
    }
    assert!(files_in("/orgs/org-alpha/artifacts/art_1").is_empty());
}

/// "2 e-mail addresses and 1 key were left out" is told of what is known, and not worked out from
/// how many there were in all.
#[test]
fn how_many_of_each_kind_were_taken_out_is_told_where_it_is_known() {
    let mut taken_out = TakenOut::default();
    let nothing = json!({ "count": 0, "kinds": [], "by_kind": {} });
    assert_eq!(taken_out.row(), nothing);
    taken_out.note(scrub_egress(&format!(
        "{MAIL}, carol@example.test and {}",
        key()
    )));
    let some = json!({
        "count": 3, "kinds": ["email_address", "github_token"],
        "by_kind": { "email_address": 2, "github_token": 1 },
    });
    assert_eq!(taken_out.row(), some);
    assert_eq!(TakenOut::read(&some), taken_out);
    let mut more = taken_out.clone();
    more.and(&taken_out);
    assert_eq!(
        more.row()["by_kind"],
        json!({ "email_address": 4, "github_token": 2 })
    );
    // A Host from before that wrote down how many there were, and of which kinds.
    let before = json!({ "count": 2, "kinds": ["email_address"] });
    let read = TakenOut::read(&before);
    assert_eq!(read.row(), before);
    taken_out.and(&read);
    assert_eq!(
        taken_out.row(),
        json!({ "count": 5, "kinds": ["email_address", "github_token"] })
    );
}

#[test]
fn every_text_is_scrubbed_at_any_depth_and_no_address_of_a_file_is() {
    let (shared, taken_out) = podcast().scrubbed(Scrub::Everything, &|_| false);
    let whole = shared.to_wire();
    let whole = Value::Object(whole).to_string();
    assert!(!whole.contains(MAIL) && !whole.contains(&key()), "{whole}");
    assert!(whole.contains("med_part2") && whole.contains("med_cover"));
    // Three chapters and the transcript's address, and its key.
    assert_eq!(taken_out.count, 5);
    assert_eq!(
        taken_out.row(),
        json!({
            "count": 5, "kinds": ["email_address", "github_token"],
            "by_kind": { "email_address": 4, "github_token": 1 },
        })
    );
    let (shared, taken_out) = podcast().scrubbed(Scrub::AllButContactDetails, &|_| false);
    assert_eq!(
        (
            taken_out.count,
            shared.payload["chapters"][0]["title"].as_str()
        ),
        (1, Some("Part 1, alice@example.test"))
    );
}

#[test]
fn where_it_was_made_is_not_told() {
    let made = said(
        "story",
        json!({
            "url": "/media/asset_a", "asset_id": "asset_a", "session": "agent-alice",
            "conversation_id": "c1", "cwd": "/work", "artifact_ids": ["artifact-1"],
            "metadata": { "media_kind": "image", "source_session": "agent-alice" },
            "note": "asset_a",
        }),
    );
    let told = made.for_others();
    assert_eq!(
        told.payload,
        *json!({ "url": "/media/asset_a", "metadata": { "media_kind": "image" } })
            .as_object()
            .unwrap()
    );
}

// ---- two that wrote at the same time -----------------------------------------------------------

#[test]
fn texts_are_put_together_and_files_are_one_whole() {
    let base = document("One\n\nTwo\n\nThree\n");
    let one = Said {
        title: "Better".into(),
        ..document("One!\n\nTwo\n\nThree\n")
    };
    let other = Said {
        summary: "Said anew".into(),
        ..document("One\n\nTwo\n\nThree!\n")
    };
    let there = Said::merged(&base, &one, &other).unwrap();
    assert_eq!(there.text.as_deref(), Some("One!\n\nTwo\n\nThree!\n"));
    assert_eq!(
        (there.title.as_str(), there.summary.as_str()),
        ("Better", "Said anew")
    );
    let other = Said {
        title: "Best".into(),
        ..document("One?\n\nTwo\n\nThree\n")
    };
    assert_eq!(
        Said::merged(&base, &one, &other),
        Err(vec!["title", "content"])
    );

    // Without files it is field by field.
    let table = |rows: Value, notes: &str| {
        said(
            "data",
            json!({ "columns": ["a"], "rows": rows, "notes": notes }),
        )
    };
    let base = table(json!([[1]]), "none");
    let there = Said::merged(
        &base,
        &table(json!([[2]]), "none"),
        &table(json!([[1]]), "some"),
    )
    .unwrap();
    assert_eq!(there, table(json!([[2]]), "some"));
    let two = Said::merged(
        &base,
        &table(json!([[2]]), "none"),
        &table(json!([[3]]), "none"),
    );
    assert_eq!(two, Err(vec!["payload"]));

    // Of two recordings the one that is sent now stands, with its own chapters.
    let recording = |file: &str, chapter: &str| {
        said(
            "audio",
            json!({ "url": format!("/v1/media/{file}"), "chapters": [{ "title": chapter }] }),
        )
    };
    let (base, mine, theirs) = (
        recording("med_1", "a"),
        recording("med_2", "b"),
        recording("med_3", "c"),
    );
    assert_eq!(Said::merged(&base, &mine, &theirs).unwrap(), mine);
    let titled = Said {
        title: "Better".into(),
        ..base.clone()
    };
    let there = Said::merged(&base, &titled, &theirs).unwrap();
    assert_eq!(
        there,
        Said {
            title: "Better".into(),
            ..theirs
        }
    );
}

/// A new recording comes with what it is called. Two of them are no question to anybody: the one
/// that is given now stands with its own names, and the other is a revision before it.
#[test]
fn of_two_new_files_the_one_that_is_given_now_stands_with_what_it_is_called() {
    let recording = |file: &str, label: &str| Said {
        version_label: label.to_owned(),
        ..said("audio", json!({ "url": format!("/v1/media/{file}") }))
    };
    let base = recording("med_1", "v1");
    let mine = Said {
        title: "Work, again".into(),
        ..recording("med_2", "v2")
    };
    let theirs = Said {
        title: "Work, once more".into(),
        summary: "Said anew".into(),
        ..recording("med_3", "v2 of bob's")
    };
    let there = Said::merged(&base, &mine, &theirs).unwrap();
    // What only the other changed goes along.
    assert_eq!(
        there,
        Said {
            summary: "Said anew".into(),
            ..mine.clone()
        }
    );
    let there = Said::merged(&base, &theirs, &mine).unwrap();
    assert_eq!(there, theirs);

    // Where only one of them has a new file, a name that both changed is to be decided.
    let named = Said {
        version_label: "the first".into(),
        ..base.clone()
    };
    assert_eq!(
        Said::merged(&base, &mine, &named),
        Err(vec!["version_label"])
    );
}

/// What is no text is its file, and what it is goes with it.
#[test]
fn a_recording_that_was_made_of_a_text_stands_as_it_is_given() {
    let base = document("a\nb\nc\n");
    let mine = said(
        "audio",
        json!({ "url": "/v1/media/med_1", "mime_type": "audio/mpeg" }),
    );
    let theirs = Said {
        summary: "Said anew".into(),
        ..document("a\nb\nC\n")
    };
    let there = Said::merged(&base, &mine, &theirs).unwrap();
    assert_eq!(
        there,
        Said {
            summary: "Said anew".into(),
            ..mine.clone()
        }
    );
    assert_eq!(Said::merged(&base, &theirs, &mine).unwrap(), theirs);
    // A name that only one of them gave it is no reason to hold on to the text.
    let named = Said {
        title: "Better".into(),
        ..base.clone()
    };
    let there = Said::merged(&base, &named, &mine).unwrap();
    assert_eq!(
        there,
        Said {
            title: "Better".into(),
            ..mine
        }
    );
}

#[test]
fn what_is_of_another_kind_goes_by_itself_and_a_text_goes_with_its_kind() {
    let base = document("a\nb\nc\n");
    let research = Said {
        kind: "research".into(),
        ..base.clone()
    };
    let titled = Said {
        title: "Better".into(),
        ..base.clone()
    };
    let there = Said::merged(&base, &research, &titled).unwrap();
    assert_eq!(
        there,
        Said {
            title: "Better".into(),
            ..research.clone()
        }
    );
    // Nobody can say whether other words are still what the other one made of it.
    let words = document("a\nb\nC\n");
    assert_eq!(Said::merged(&base, &research, &words), Err(vec!["content"]));
    assert_eq!(Said::merged(&base, &words, &research), Err(vec!["content"]));

    let base = said("data", json!({ "unit": "km", "rows": [1] }));
    let table = Said {
        kind: "table".into(),
        ..base.clone()
    };
    let there = Said::merged(
        &base,
        &table,
        &said("data", json!({ "unit": "m", "rows": [1] })),
    )
    .unwrap();
    assert_eq!(
        there,
        Said {
            kind: "table".into(),
            ..said("data", json!({ "unit": "m", "rows": [1] }))
        }
    );
}

/// The owner changes what others had a part in. What of it goes into the text that was written
/// here alone is what the owner did, and never what the others had written.
#[test]
fn what_the_owner_changes_goes_into_their_own_version_and_nothing_else_does() {
    let own = document("One\n\nTwo\n\nThree\n");
    let was = document("One\n\nTwo, says bob\n\nThree\n");
    let mut now = document("One, really\n\nTwo, says bob\n\nThree\n");
    now.title = "Better work".to_owned();
    let carried = Said::carried(&own, &was, &now);
    assert_eq!(
        carried.text.as_deref(),
        Some("One, really\n\nTwo\n\nThree\n")
    );
    assert_eq!(carried.title, "Better work");
    // A place that others had written is none of its own, and holds nothing else back.
    let now = document("One\n\nTwo, says bob, and alice\n\nThree\n");
    assert_eq!(Said::carried(&own, &was, &now), own);
    let now = document("One\n\nTwo, says bob, and alice\n\nThree!\n");
    let carried = Said::carried(&own, &was, &now);
    assert_eq!(carried.text.as_deref(), Some("One\n\nTwo\n\nThree!\n"));

    // Fields go one by one, and those that belong to a file together or not at all.
    let sheet = |of: &str, by: &str| said("data", json!({ "columns": [of], "rows": [], "by": by }));
    let (own, was, now) = (sheet("a", "x"), sheet("a", "bob"), sheet("b", "bob"));
    assert_eq!(Said::carried(&own, &was, &now), sheet("b", "x"));
    let talk = |file: &str, title: &str| {
        said(
            "audio",
            json!({ "url": format!("/orgs/org-alpha/artifacts/art_1/media/{file}"),
                              "mime_type": "audio/mpeg", "chapters": [{ "title": title }] }),
        )
    };
    let (own, was, now) = (
        talk("med_1", "Mine"),
        talk("med_2", "Bob's"),
        talk("med_2", "Ours"),
    );
    assert_eq!(Said::carried(&own, &was, &now), own);
    assert_eq!(Said::carried(&own, &own, &now), now);
    // One of another kind is another one altogether.
    assert_eq!(Said::carried(&own, &document("One"), &document("Two")), own);
}

#[test]
fn what_only_its_maker_has_comes_back_with_its_file() {
    let own = said(
        "audio",
        json!({
            "url": "/media/asset_a", "asset_id": "asset_a", "mime_type": "audio/mpeg",
            "metadata": { "session": "agent-alice", "made": "today" },
        }),
    );
    let there = own.clone().for_others();
    assert!(!there.payload.contains_key("asset_id"));
    assert_eq!(there.clone().with_makers(&own), own);
    let mut another = there;
    another
        .payload
        .insert("url".to_owned(), json!("/media/asset_b"));
    assert_eq!(another.clone().with_makers(&own), another);
}

#[test]
fn a_page_that_would_come_apart_is_not_put_together() {
    let page = |text: &str| {
        Said::new(
            "html_form",
            "Work",
            "",
            "",
            Map::new(),
            Some(text.to_owned()),
        )
    };
    let base = page("<div>\n<p>One</p>\n</div>\n<p>Two</p>\n<p>Three</p>\n");
    let one = page("<p>One</p>\n<p>Two</p>\n<p>Three</p>\n");
    let other = page("<div>\n<p>One</p>\n</div>\n<p>Two</p>\n<p>Three!</p>\n");
    assert!(Said::merged(&base, &one, &other).is_ok());
    // One closes the box further down, and the other ends the page before that.
    let one = page("<div>\n<p>One</p>\n<p>Two</p>\n<p>Three</p>\n</div>\n");
    let other = page("<div>\n<p>One</p>\n</div>\n<p>Two</p>\n<p>Three</p>\n<p>Four</p>\n");
    if let Ok(there) = Said::merged(&base, &one, &other) {
        let text = there.text.unwrap();
        assert_eq!(
            text.matches("<div>").count(),
            text.matches("</div>").count(),
            "{text}"
        );
    }
}

// ---- the owner's own text ----------------------------------------------------------------------

/// What the others see of a text of the owner's.
fn shared(own: &Said) -> Said {
    own.scrubbed(Scrub::Everything, &|_| false).0
}

/// What the others would see of the answer is what they have.
fn followed(own: &Said, shared: &Said, now: &Said) -> Followed {
    let came = Said::followed(own, shared, now);
    assert!(came.alike, "{came:?}");
    came
}

#[test]
fn the_owners_text_takes_in_what_others_changed_and_keeps_what_was_taken_out() {
    let own = document(&format!(
        "Plan\n\nWrite to {MAIL} before Friday.\n\nThe key: {}\n\nEnd\n",
        key()
    ));
    let there = shared(&own);
    let text = there.text.clone().unwrap();
    assert!(!text.contains(MAIL));

    // Another line.
    let now = Said {
        text: Some(text.replace("End", "The end, says bob")),
        ..there.clone()
    };
    let came = followed(&own, &there, &now);
    assert_eq!(
        came.said.text.unwrap(),
        own.text
            .clone()
            .unwrap()
            .replace("End", "The end, says bob")
    );
    assert!(!came.gave_way);

    // The same line, beside what was taken out.
    let now = Said {
        text: Some(text.replace("Friday", "Monday")),
        ..there.clone()
    };
    let came = followed(&own, &there, &now);
    assert_eq!(
        came.said.text.unwrap(),
        own.text.clone().unwrap().replace("Friday", "Monday")
    );
    assert!(!came.gave_way);

    // Right beside it, and in another place altogether.
    let now = text.replace(
        "[REDACTED:EMAIL]",
        "[REDACTED:EMAIL], and to bob,\nand to carol,",
    );
    let now = Said {
        text: Some(now),
        ..there.clone()
    };
    let came = followed(&own, &there, &now);
    let with_others = format!("{MAIL}, and to bob,\nand to carol,");
    assert_eq!(
        came.said.text.unwrap(),
        own.text.clone().unwrap().replace(MAIL, &with_others)
    );
    assert!(!came.gave_way);
    let line = "Write to [REDACTED:EMAIL] before Friday.\n\n";
    let now = format!("{line}{}", text.replace(line, ""));
    let now = Said {
        text: Some(now),
        ..there.clone()
    };
    let came = followed(&own, &there, &now);
    let begins = format!(
        "Write to {MAIL} before Friday.\n\nPlan\n\nThe key: {}",
        key()
    );
    assert!(came.said.text.unwrap().starts_with(&begins));
    assert!(!came.gave_way);

    // What stood there itself: theirs stands, and the owner is told.
    let now = Said {
        text: Some(text.replace("[REDACTED:EMAIL]", "bob")),
        ..there.clone()
    };
    let came = followed(&own, &there, &now);
    let text = came.said.text.unwrap();
    assert!(
        text.contains("Write to bob before Friday.") && text.contains(&key()),
        "{text}"
    );
    assert!(came.gave_way);

    // An address somebody there wrote is theirs, and is no reason to stop.
    let now = Said {
        title: "Ask bob@example.test".into(),
        ..there.clone()
    };
    let came = followed(&own, &there, &now);
    assert_eq!(
        (came.said.title.as_str(), came.said.text),
        ("Ask bob@example.test", own.text.clone())
    );
}

#[test]
fn the_owners_chapters_keep_what_was_taken_out_wherever_they_go() {
    let own = podcast();
    let there = shared(&own);
    let mut now = there.clone();
    let chapters = now.payload["chapters"].as_array_mut().unwrap();
    let last = chapters.remove(2);
    chapters.insert(0, last);
    chapters.insert(
        1,
        json!({ "title": "New, by bob", "url": "/v1/media/med_new" }),
    );
    chapters[2]["duration_ms"] = json!(2_000);
    let came = followed(&own, &there, &now);
    let titles: Vec<_> = came.said.payload["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chapter| chapter["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Part 3, alice@example.test",
            "New, by bob",
            "Part 1, alice@example.test",
            "Part 2, alice@example.test"
        ]
    );
    assert_eq!(came.said.payload["chapters"][2]["duration_ms"], 2_000);
    assert_eq!(came.said.payload["transcript"], own.payload["transcript"]);
}

/// The name of a field may have had something taken out as well.
#[test]
fn a_field_that_was_called_by_an_address_is_called_so_again() {
    let own = said(
        "data",
        json!({
            "columns": ["a"], "rows": [[1]],
            "seats": { MAIL: "first", "carol": "second", "bob@example.test": "third" },
        }),
    );
    let there = shared(&own);
    let seats = there.payload["seats"].as_object().unwrap();
    assert_eq!(
        seats.keys().collect::<Vec<_>>(),
        ["[REDACTED:EMAIL]", "carol", "[REDACTED:EMAIL] (2)"]
    );
    let mut now = there.clone();
    now.payload["seats"]["[REDACTED:EMAIL] (2)"] = json!("fourth");
    now.payload["seats"]["dave"] = json!("fifth");
    let came = followed(&own, &there, &now);
    assert_eq!(
        came.said.payload["seats"],
        json!({ MAIL: "first", "carol": "second", "bob@example.test": "fourth", "dave": "fifth" })
    );
    assert!(!came.gave_way);
}

/// A Host from before this one took out more. What it took out for nothing comes back where its
/// mark still stands, and the others are to get it too; what is taken out now goes on as it does.
#[test]
fn what_an_older_host_took_out_for_nothing_comes_back() {
    let own = said(
        "document",
        json!({
            "content": format!(
                "Use pkg@1.2.3 and logo@2x.png.\nBuilt as 1.0.0+20261231 for {MAIL}.\nThen\nrun\n\
                 it.\nThe key: {}\n",
                key(),
            ),
            "builds": ["1.0.0+20261231", { "pkg@1.2.3": MAIL }, "last"],
        }),
    );
    let there = own.scrubbed_before();
    let text = there.text.clone().unwrap();
    assert!(
        text.starts_with(
            "Use [REDACTED:EMAIL] and [REDACTED:EMAIL].\nBuilt as 1.0.0[REDACTED:PHONE] for \
             [REDACTED:EMAIL].\n"
        ),
        "{text}"
    );
    assert!(own.is_to_be_put_right(&there) && !own.is_to_be_put_right(&shared(&own)));

    // Nobody changed anything.
    let came = followed(&own, &there, &there);
    assert_eq!((&came.said, came.gave_way), (&own, false));

    // Bob wrote on in the very lines, put the last one first, and a word in front of the list.
    let by_bob = |text: &str| {
        let text = text
            .replace("Use ", "Do use ")
            .replace(" for ", ", says bob, for ");
        let (before, key_line) = text.split_once("The key").unwrap();
        format!("The key{key_line}{before}")
    };
    let mut now = Said {
        text: Some(by_bob(&text)),
        ..there.clone()
    };
    let builds = now.payload["builds"].as_array_mut().unwrap();
    builds.insert(0, json!("first"));
    let came = followed(&own, &there, &now);
    assert_eq!(came.said.text, own.text.as_deref().map(by_bob));
    assert_eq!(
        came.said.payload["builds"],
        json!(["first", "1.0.0+20261231", { "pkg@1.2.3": MAIL }, "last"])
    );
    assert!(!came.gave_way);
    assert!(came.said.is_to_be_put_right(&now));
    // What goes out now has it, and none of what is taken out still.
    let out = shared(&came.said);
    let text = out.text.as_deref().unwrap();
    assert!(text.contains("pkg@1.2.3 and logo@2x.png") && text.contains("1.0.0+20261231"));
    assert!(
        !out.to_wire()
            .values()
            .any(|it| it.to_string().contains(MAIL))
    );
    assert!(!came.said.is_to_be_put_right(&out));

    // One of which only a part is an address.
    let own = document(&format!("Ask {MAIL}.2, or nobody.\n"));
    let there = own.scrubbed_before();
    assert_eq!(
        there.text.as_deref(),
        Some("Ask [REDACTED:EMAIL], or nobody.\n")
    );
    let now = document("Ask [REDACTED:EMAIL], or bob.\n");
    let came = followed(&own, &there, &now);
    assert_eq!(
        came.said.text.as_deref(),
        Some(format!("Ask {MAIL}.2, or bob.\n").as_str())
    );
}

/// What is known of a text is what somebody has of it now: what they wrote where a mark stood is
/// theirs, and a mark somebody types stands for nothing.
#[test]
fn a_mark_that_stands_for_nothing_here_stays() {
    let own = document("Use pkg@1.2.3.\nEnd\n");
    let there = own.scrubbed_before();
    let now = document("Use theirs.\nEnd\nAsk [REDACTED:EMAIL]\n");
    let came = followed(&own, &there, &now);
    assert_eq!(came.said.text, now.text);
    assert!(came.gave_way && !came.said.is_to_be_put_right(&now));

    // Of two in the same words one is gone. The mark that is left may be of either, and its owner
    // is told that something of theirs is not there.
    let own = document("Use pkg@1.2.3.\nUse lib@2.3.4.\nEnd\n");
    let there = own.scrubbed_before();
    let now = document("Use [REDACTED:EMAIL].\nEnd\n");
    let came = followed(&own, &there, &now);
    assert_eq!((&came.said.text, came.gave_way), (&now.text, true));
}

// ---- back on the computer it was written on ----------------------------------------------------

/// One file can be named in more than one way. Whoever wrote a line finds it as it was.
#[test]
fn what_nobody_touched_is_spelled_as_its_owner_spelled_it() {
    let own = said(
        "document",
        json!({
            "content": "![a](clarp-media://asset/asset_a)\n![a](/media/asset_a)\n[b](https://studio.example:7799/media/asset_b)\nEnd\n",
            "cover": "clarp-media://asset/asset_a",
        }),
    );
    let there = own.with_files(&mut |named| match named {
        Named::Here(id) => Some(format!("/v1/media/med_{}", &id[6..])),
        _ => None,
    });
    assert_eq!(
        there.text.as_deref(),
        Some("![a](/v1/media/med_a)\n![a](/v1/media/med_a)\n[b](/v1/media/med_b)\nEnd\n")
    );
    let mut name = |named: Named<'_>| match named {
        Named::There(id) => Some(format!("/media/asset_{}", id.trim_start_matches("med_"))),
        _ => None,
    };
    let mut write = |line: &str| renamed(line, &mut name);
    assert_eq!(there.written_as(&own, &there, &mut write), own);

    // What somebody else wrote names its files the plain way, and so does a line that was changed.
    let text = there
        .text
        .clone()
        .unwrap()
        .replace("End", "![c](/v1/media/med_c), says bob");
    let now = Said {
        text: Some(text.replace("[b]", "[B]")),
        ..there.clone()
    };
    let back = now.written_as(&own, &there, &mut write);
    assert_eq!(
        back.text.as_deref(),
        Some(
            "![a](clarp-media://asset/asset_a)\n![a](/media/asset_a)\n[B](/media/asset_b)\n![c](/media/asset_c), says bob\n"
        )
    );
    assert_eq!(back.payload, own.payload);
}

/// Others may have newer computers, or programs of their own that say anything.
#[test]
fn what_cannot_be_shown_as_its_kind_is_shown_as_its_words() {
    let hologram = Said {
        kind: "hologram".into(),
        title: "Plan".into(),
        payload: json!({ "depth": 3 }).as_object().cloned().unwrap(),
        ..Said::default()
    };
    let shown = hologram.plainly();
    assert_eq!(
        (shown.kind.as_str(), shown.title.as_str()),
        ("document", "Plan")
    );
    assert_eq!(shown.text.as_deref(), Some("- **depth**: 3\n"));
    assert!(shown.payload.is_empty());
    let page = Said {
        kind: "html_form".into(),
        text: Some("<p>One</p>".into()),
        ..hologram
    };
    let shown = page.plainly();
    assert_eq!(
        (shown.kind.as_str(), shown.text.as_deref()),
        ("html_form", Some("<p>One</p>"))
    );
    assert_eq!(shown.payload["read_only"], true, "it takes no answers");
}

/// A server that keeps no kind and no fields answers with what it does keep.
#[test]
fn what_an_older_server_does_not_tell_is_as_it_was_sent() {
    let older = |said: &Said, revision: u64| {
        let mut there = said.to_wire();
        for name in ["artifact_kind", "payload", "version_label"] {
            there.remove(name);
        }
        there.insert("revision".to_owned(), json!(revision));
        there
    };
    for sent in every_kind() {
        let mut there = older(&sent, 1);
        let whole = Value::Object(there.clone());
        assert_eq!(
            Said::read_over(&sent, &whole).unwrap().said,
            sent,
            "{whole}"
        );
        // A server that does keep them has none of what an older Host published.
        for name in ["artifact_kind", "payload", "version_label"] {
            there.insert(name.to_owned(), Value::Null);
        }
        let whole = Value::Object(there);
        assert_eq!(
            Said::read_over(&sent, &whole).unwrap().said,
            sent,
            "{whole}"
        );
    }
    // Others there changed the text, or the title.
    let sent = document("One\n");
    let mut there = older(&sent, 2);
    there.insert("content".to_owned(), json!("One\nTwo\n"));
    there.insert("title".to_owned(), json!("Better"));
    let now = Said::read_over(&sent, &Value::Object(there)).unwrap().said;
    assert_eq!(
        now,
        Said {
            title: "Better".into(),
            ..document("One\nTwo\n")
        }
    );
    // Or put another file there: nothing that was said of the one before is said of it.
    let mut there = older(&podcast(), 2);
    there.insert("media_id".to_owned(), json!("med_other"));
    let now = Said::read_over(&podcast(), &Value::Object(there))
        .unwrap()
        .said;
    assert_eq!(now.payload["url"], "/v1/media/med_other");
    assert!(!now.payload.contains_key("chapters"), "{now:?}");
    // One that does keep them is believed.
    let mut there = document("One\n").to_wire();
    there.insert("payload".to_owned(), json!({}));
    let now = Said::read_over(&sent, &Value::Object(there)).unwrap().said;
    assert!(now.payload.is_empty());
}

/// What a server has of a file that an older Host published is its type and its name there. A file
/// that is a text is that file all the same, and no text of its own.
#[test]
fn a_file_that_is_a_text_stays_a_file_where_its_kind_is_not_told() {
    for kind in [
        "text/plain",
        "text/markdown",
        "text/html",
        "application/pdf",
        "text/csv",
        "application/json",
    ] {
        let sent = said(
            "file",
            json!({ "url": "/v1/media/med_1", "mime_type": kind, "file_name": "notes" }),
        );
        let there = json!({
            "title": sent.title, "summary": sent.summary, "content_type": kind, "content": "",
            "media_id": "med_1", "revision": 1,
        });
        assert!(sent.is_told_by(&there), "{kind}");
        let read = Said::read_over(&sent, &there).unwrap();
        assert_eq!((&read.said, &read.text_in), (&sent, &None), "{kind}");
        // Another file there is another one, and is read as what it is.
        let mut other = there;
        other["media_id"] = json!("med_2");
        let read = Said::read_over(&sent, &other).unwrap();
        assert!(read.said != sent && !sent.is_told_by(&other), "{kind}");
    }
    // A text that was too long to be sent as one still lies in its file.
    let there = json!({
        "title": "The plan", "summary": "", "content_type": "text/markdown", "content": "",
        "media_id": "med_1", "revision": 1,
    });
    let read = Said::read_over(&document("Long.\n"), &there).unwrap();
    assert_eq!(read.text_in.as_deref(), Some("med_1"));
}

/// Numbers that look like chance and are the same in every run.
struct Chance(u64);

impl Chance {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % most as u64).unwrap_or(0)
    }

    fn line(&mut self) -> String {
        let words = [
            "Plan",
            "for",
            MAIL,
            "and",
            "+12025550143",
            "then",
            "/home/alice/notes",
            "pkg@1.2.3",
            "1.0.0+20261231",
            "rest.",
        ];
        let mut line: Vec<String> = (0..1 + self.below(5))
            .map(|_| words[self.below(words.len())].to_owned())
            .collect();
        if self.below(6) == 0 {
            line.push(key());
        }
        line.join(" ")
    }

    fn lines(&mut self) -> Vec<String> {
        (0..self.below(9)).map(|_| self.line()).collect()
    }

    /// What somebody makes of these lines who never saw what was taken out of them.
    fn edited(&mut self, lines: &[String]) -> Vec<String> {
        let mut now = lines.to_vec();
        for nth in 0..1 + self.below(3) {
            let at = self.below(now.len() + 1);
            match self.below(5) {
                0 if at < now.len() => {
                    now.remove(at);
                }
                1 if at < now.len() => now[at] = format!("Bob wrote {nth}"),
                2 if at < now.len() => now[at] = now[at].replacen(' ', " really ", 1),
                3 if at < now.len() => now[at].push_str(", says bob"),
                _ => now.insert(at, format!("Bob put in {nth}")),
            }
        }
        now
    }
}

#[test]
fn what_the_owner_has_scrubbed_is_always_what_the_others_have() {
    let mut chance = Chance(0x2545_f491_4f6c_dd1d);
    let (mut kept_all, mut untouched, mut beside_another) = (0, 0, 0);
    for _ in 0..3_000 {
        let lines = chance.lines();
        let titles = chance.lines();
        let own = Said::new(
            "document",
            &chance.line(),
            &chance.line(),
            "",
            json!({ "content": lines.join("\n"), "parts": titles })
                .as_object()
                .unwrap()
                .clone(),
            None,
        );
        let by_now = chance.below(3) > 0;
        let there = match by_now {
            true => shared(&own),
            false => own.scrubbed_before(),
        };
        let there_lines: Vec<String> = there
            .text
            .clone()
            .unwrap()
            .split('\n')
            .map(str::to_owned)
            .collect();
        let now_lines = chance.edited(&there_lines);
        let mut now = Said {
            text: Some(now_lines.join("\n")),
            ..there.clone()
        };
        if chance.below(2) == 0 {
            let parts: Vec<String> = now.payload["parts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part.as_str().unwrap().to_owned())
                .collect();
            now.payload
                .insert("parts".to_owned(), json!(chance.edited(&parts)));
        }
        let came = followed(&own, &there, &now);
        if by_now {
            assert_eq!(shared(&came.said), now, "{own:?}");
        }
        // A line nobody there touched stands as the owner wrote it.
        let text = came.said.text.unwrap();
        let now_has = |line: &String| now_lines.iter().filter(|now| *now == line).count();
        for (own_line, there_line) in lines.iter().zip(&there_lines) {
            let twice = there_lines
                .iter()
                .filter(|line| *line == there_line)
                .count()
                > 1;
            // One of nothing but marks says of nobody whose it is.
            let says = |word: &str| !word.contains("[REDACTED:") || word.starts_with("1.0.0");
            if !twice && now_has(there_line) == 1 && there_line.split(' ').any(says) {
                untouched += 1;
                if text.split('\n').all(|line| line != own_line) {
                    // Who stands right beside it may be another now: then the owner is told.
                    beside_another += 1;
                    assert!(
                        came.gave_way,
                        "{own_line:?} in {text:?}, of {lines:?}, who had {now_lines:?}"
                    );
                }
            }
        }
        kept_all += usize::from(!came.gave_way);
    }
    assert!(kept_all > 1_000, "{kept_all}");
    assert!(
        beside_another * 1_000 < untouched,
        "{beside_another} of {untouched}"
    );
}

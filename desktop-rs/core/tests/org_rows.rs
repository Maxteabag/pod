//! An organization's artifact as the row this app's cards, viewers and
//! players read. Somebody else wrote it, so a row holds only what is known
//! here: it never says which file of a computer to read, which address to
//! fetch, or whom to answer.

use std::sync::Arc;

use clarp_core::artifact_summary::complete;
use clarp_core::chat_key::UserId;
use clarp_core::org_client::{OrgArtifactSummary, OrgKey, artifact_row, artifact_scope, text_in};
use clarp_core::text::report_for_artifact;
use serde_json::{Value, json};

fn artifact(kind: &str, content_type: &str, payload: Value) -> OrgArtifactSummary {
    OrgArtifactSummary {
        artifact_id: "art_plan".into(),
        org_id: "org_alpha".into(),
        title: "Lake survey".into(),
        summary: "What was counted".into(),
        content_type: content_type.into(),
        sha256: "ab".repeat(32),
        revision: 3,
        created_at: 1_767_225_600_000,
        updated_at: 1_767_225_660_000,
        kind: kind.into(),
        version_label: "v2".into(),
        payload: Arc::new(payload.as_object().cloned().unwrap_or_default()),
        ..Default::default()
    }
}

fn row(artifact: &OrgArtifactSummary, content: &str) -> Value {
    artifact_row("shared:4", artifact, Some(content))
}

/// A recording with a cover, and a file and a picture for each chapter.
fn podcast() -> OrgArtifactSummary {
    let chapter = |n: u64| {
        json!({
            "title": format!("Chapter {n}"), "start_ms": n * 60_000, "end_ms": n * 60_000 + 60_000, "duration_ms": 60_000,
            "url": format!("/v1/media/med_ch{n}"), "thumbnail_url": format!("/v1/media/med_pic{n}"),
            "file_name": format!("ch{n}.mp3"), "mime_type": "audio/mpeg", "level": 0,
        })
    };
    OrgArtifactSummary {
        media_id: Some("med_whole".into()),
        size_bytes: Some(4_096),
        ..artifact("audio", "audio/mpeg", json!({
            "url": "/v1/media/med_whole", "mime_type": "audio/mpeg", "file_name": "survey.mp3", "duration_ms": 120_000,
            "thumbnail_url": "/v1/media/med_cover", "author": "agent-alice", "chapters": [chapter(0), chapter(1)],
        }))
    }
}

#[test]
fn what_is_kept_about_an_artifact_is_never_mixed_up() {
    let org = |name: &str| OrgKey::new(&format!("org_{name}"), &format!("https://{name}.example.test"));
    let (alice, bob) = (UserId::new("usr_alice").unwrap(), UserId::new("usr_bob").unwrap());
    let one = artifact_scope(&org("alpha"), &alice, "art_plan");
    assert_eq!(artifact_scope(&org("alpha"), &alice, "art_plan"), one, "it is the same after a restart");
    for other in [
        artifact_scope(&org("beta"), &alice, "art_plan"),
        artifact_scope(&org("alpha"), &bob, "art_plan"),
        artifact_scope(&org("alpha"), &alice, "art_notes"),
        artifact_scope(&OrgKey::new("org_alpha", "https://elsewhere.example.test"), &alice, "art_plan"),
    ] {
        assert_ne!(other, one);
    }
    assert!(["alpha", "alice", "plan"].iter().all(|word| !one.contains(word)), "{one}");
}

#[test]
fn a_recording_keeps_its_cover_and_its_chapters() {
    let row = row(&podcast(), "");
    assert_eq!(row["type"], "audio");
    assert_eq!(row["status"], "ready");
    assert_eq!(row["url"], "/v1/media/med_whole");
    assert_eq!(row["thumbnail_url"], "/v1/media/med_cover");
    assert_eq!(row["author"], "agent-alice");
    assert_eq!((&row["duration_ms"], &row["size_bytes"]), (&json!(120_000), &json!(4_096)));
    let chapters = row["chapters"].as_array().unwrap();
    assert_eq!(chapters.len(), 2);
    assert_eq!(chapters[1], json!({
        "title": "Chapter 1", "start_ms": 60_000, "end_ms": 120_000, "duration_ms": 60_000, "url": "/v1/media/med_ch1",
        "thumbnail_url": "/v1/media/med_pic1", "file_name": "ch1.mp3", "mime_type": "audio/mpeg", "level": 0,
    }));
}

#[test]
fn it_is_named_as_this_window_names_it_and_says_which_version_it_is() {
    let row = row(&podcast(), "");
    assert_eq!((&row["artifact_id"], &row["session"]), (&json!("shared:4"), &json!("shared:4")));
    assert_eq!((&row["title"], &row["summary"], &row["version_label"]), (&json!("Lake survey"), &json!("What was counted"), &json!("v2")));
    assert_eq!((&row["revision"], &row["updated_at"], &row["created_at"]), (&json!(3), &json!(1_767_225_660_000_i64), &json!(1_767_225_600_000_i64)));
}

/// What a row of one's own computer says about where it is from, whom it
/// answers and what may be done with it is never taken from somebody else.
#[test]
fn nothing_in_it_steers_this_computer() {
    let sly = json!({
        "artifact_id": "a1", "session": "rachel", "agent_id": "a1", "host": "work", "type": "decision", "status": "cancelled",
        "org_sync": {"org_id": "org_beta", "state": "live"}, "can_share": true, "deleted_at": 1, "read_only": false, "allow_network": true,
        "answer_schema": {"properties": {"password": {"type": "string"}}}, "connect_origins": ["https://example.test"],
        "playback_progress": {"position_sec": 7}, "asset_id": "med_mine", "payload": {"url": "/media/mine"}, "content": "another text",
        "file_url": "/media/mine", "download_url": "/media/mine", "ws_path": "/terminal", "reason": "sign in", "metadata": {"cwd": "/srv"},
    });
    for (kind, content_type) in [("html_form", "text/html"), ("document", "text/markdown"), ("file", "application/pdf"), ("video", "video/mp4")] {
        let row = row(&artifact(kind, content_type, sly.clone()), "<p>Read me</p>");
        assert_eq!((&row["artifact_id"], &row["session"], &row["type"]), (&json!("shared:4"), &json!("shared:4"), &json!(kind)));
        assert_eq!(row["status"], "ready", "{kind}");
        for field in ["agent_id", "host", "org_sync", "can_share", "deleted_at", "allow_network", "answer_schema", "connect_origins", "playback_progress",
            "asset_id", "payload", "file_url", "download_url", "ws_path", "reason", "metadata", "url"]
        {
            assert!(row.get(field).is_none(), "{kind} takes {field}: {}", row[field]);
        }
    }
}

/// The text of a text is its content. For every other kind that says in words
/// what its fields say, for an app that does not know the kind.
#[test]
fn a_text_is_not_mistaken_for_what_its_fields_say_in_words() {
    let fields = json!({"content": "Notes of the release", "version": "1.4"});
    assert_eq!(row(&artifact("document", "text/markdown", fields.clone()), "# The text")["content"], "# The text");
    assert_eq!(row(&artifact("document", "text/markdown", fields.clone()), "")["content"], "Notes of the release");
    assert_eq!(row(&artifact("release", "text/markdown", fields.clone()), "version: 1.4")["content"], "Notes of the release");
    assert!(row(&artifact("video", "video/mp4", fields.clone()), "version: 1.4").get("content").is_none());
    // Where nobody said what it is, the words were written by its maker.
    let mut picture = artifact("", "image/png", json!({}));
    picture.media_id = Some("med_1".into());
    assert_eq!(row(&picture, "The north shore")["content"], "The north shore");
}

/// A text can have a file beside it: something that this app has no viewer
/// for, or a plan that somebody described in words. The file is below them
/// where they are read. Whoever changes the text changes what was written, and
/// nobody wrote that link.
#[test]
fn the_file_beside_a_text_is_below_it() {
    let shown = |kind: &str, content_type: &str, payload: Value| {
        let mut it = artifact(kind, content_type, payload);
        it.media_id = Some("med_1".into());
        let row = row(&it, "In words\n");
        assert_eq!(row["type"], "document", "{kind}");
        assert!(row.get("url").is_none(), "its viewer shows a text");
        assert_eq!(row["content"], "In words\n", "{kind}");
        let read = report_for_artifact(std::slice::from_ref(&row), "shared:4", "").unwrap();
        assert_eq!(read["rawSource"], "In words\n", "{kind}");
        (read["body"].as_str().unwrap().to_owned(), (row["beside"]["url"].clone(), row["beside"]["file_name"].clone()))
    };
    let beside = |name: &str| (json!("/v1/media/med_1"), json!(name));
    let link = |name: &str| format!("In words\n\n[{name}](/v1/media/med_1)");
    assert_eq!(shown("hologram", "application/x-hologram", json!({})), (link("Lake survey"), beside("Lake survey")));
    assert_eq!(shown("hologram", "application/pdf", json!({})), (link("Lake survey.pdf"), beside("Lake survey.pdf")));
    let named = json!({"file_name": "survey [2].holo", "mime_type": "application/x-hologram"});
    assert_eq!(shown("hologram", "text/markdown", named), (link("survey \\[2\\].holo"), beside("survey [2].holo")));
    assert_eq!(shown("document", "text/markdown", json!({})), (link("Lake survey"), beside("Lake survey")));
    // A picture is seen there.
    let picture = "In words\n\n![Lake survey](/v1/media/med_1)".to_owned();
    assert_eq!(shown("hologram", "image/png", json!({})), (picture.clone(), beside("Lake survey.png")));
    assert_eq!(shown("document", "text/markdown", json!({"mime_type": "image/png"})), (picture, beside("Lake survey.png")));
    let drawing = shown("hologram", "image/svg+xml", json!({})).0;
    assert_eq!(drawing, link("Lake survey.svg"), "one made of shapes can name files of its own");
    // A text that shows the file itself has it once.
    let mut album = artifact("document", "text/markdown", json!({"mime_type": "image/png"}));
    album.media_id = Some("med_1".into());
    let album = row(&album, "The lake: ![](/v1/media/med_1)");
    let read = report_for_artifact(std::slice::from_ref(&album), "shared:4", "").unwrap();
    assert_eq!((&read["body"], read.get("rawSource")), (&album["content"], None));
    assert_eq!(album["beside"]["url"], "/v1/media/med_1", "it can be saved all the same");
}

/// The file that a long text lies in is not another one, and a page has no
/// place for a file.
#[test]
fn a_text_has_no_file_below_it_where_there_is_none() {
    let mut plan = artifact("document", "text/markdown", json!({}));
    plan.media_id = Some("med_1".into());
    let unread = artifact_row("shared:4", &plan, None);
    assert!(unread.get("beside").is_none() && unread.get("content").is_none(), "nobody knows yet what the file is");
    let empty = row(&plan, "");
    assert!(empty.get("beside").is_none() && empty["content"] == "", "the text is in it");
    plan.media_id = None;
    assert!(row(&plan, "In words").get("beside").is_none());
    let mut page = artifact("html_form", "text/html", json!({}));
    page.media_id = Some("med_1".into());
    let page = row(&page, "<p>Page</p>");
    assert_eq!((&page["content"], &page["beside"]["url"]), (&json!("<p>Page</p>"), &json!("/v1/media/med_1")));
}

/// A page is read and answers nobody.
#[test]
fn a_page_is_only_read() {
    let row = row(&artifact("html_form", "text/html", json!({"read_only": false, "version": "2", "mode": "report"})), "<form></form>");
    assert_eq!((&row["read_only"], &row["mode"]), (&json!(true), &json!("report")));
    assert_eq!(row["content"], "<form></form>");
}

/// A file is one that the organization keeps. Asking another address for it
/// would tell its owner who reads this, and a path of one's own computer
/// would show the wrong file.
#[test]
fn a_file_is_only_one_of_the_organization() {
    for address in ["https://example.test/a.mp3", "http://127.0.0.1/a", "//example.test/a", "/media/mine", "/orgs/org_alpha/artifacts/a/media/b",
        "/v1/media/", "/v1/media/../me", "/v1/media/a/b", "/v1/media/a?download=1", "file:///etc/hosts", "data:audio/mpeg;base64,AA", ""]
    {
        let taken = json!({
            "url": address, "thumbnail_url": address, "poster_url": address, "mime_type": "audio/mpeg",
            "chapters": [{"title": "One", "start_ms": 0, "url": address, "thumbnail_url": address}, {"title": "Two", "start_ms": 9}],
        });
        let row = row(&artifact("audio", "audio/mpeg", taken), "");
        for field in ["url", "thumbnail_url", "poster_url"] {
            assert!(row.get(field).is_none(), "{field} is {}", row[field]);
        }
        // Without its file a chapter would play another one from there.
        let chapters = row["chapters"].as_array().unwrap();
        let titles: Vec<_> = chapters.iter().map(|chapter| chapter["title"].as_str().unwrap()).collect();
        assert_eq!(titles, if address.is_empty() { vec!["One", "Two"] } else { vec!["Two"] }, "{address:?}");
        assert!(chapters.iter().all(|chapter| chapter.get("url").is_none() && chapter.get("thumbnail_url").is_none()));
    }
}

/// The file beside it is its file, whatever its fields say.
#[test]
fn the_file_it_has_is_the_one_the_organization_says() {
    let mut film = artifact("video", "video/mp4", json!({"url": "/v1/media/med_other", "duration_ms": 9_000}));
    film.media_id = Some("med_film".into());
    film.size_bytes = Some(77);
    let row = row(&film, "");
    assert_eq!((&row["url"], &row["size_bytes"], &row["mime_type"]), (&json!("/v1/media/med_film"), &json!(77), &json!("video/mp4")));
}

#[test]
fn only_encrypted_addresses_can_be_pressed() {
    let change = |address: &str| {
        let row = row(&artifact("code_change", "text/markdown", json!({"repository": "lakes", "source_url": address, "additions": 4, "diff": "+ one"})), "");
        assert_eq!((&row["repository"], &row["additions"], &row["diff"]), (&json!("lakes"), &json!(4), &json!("+ one")));
        row.get("source_url").cloned()
    };
    assert_eq!(change("https://example.test/pull/4"), Some(json!("https://example.test/pull/4")));
    for address in ["http://example.test/pull/4", "file:///etc/hosts", "pod://org-join?code=1", "javascript:alert(1)", ""] {
        assert_eq!(change(address), None, "{address}");
    }
    let brief = artifact("research", "text/markdown", json!({"sources": [
        {"title": "A map", "url": "https://example.test/map", "agent_id": "a1"}, {"title": "A file", "url": "file:///etc/hosts"}, "https://example.test", 7,
    ]}));
    assert_eq!(row(&brief, "# Lakes")["sources"], json!([{"title": "A map", "url": "https://example.test/map"}]));
}

#[test]
fn a_table_holds_plain_values() {
    let table = artifact("data", "text/markdown", json!({
        "columns": ["Lake", "Birds", {"x": 1}], "rows": [["North", 12, null], "no row", ["South", 7.5, true]],
        "chart": {"kind": "bar", "category_column": "Lake", "value_column": "Birds", "url": "https://example.test"},
    }));
    let row = row(&table, "");
    assert_eq!(row["columns"], json!(["Lake", "Birds", ""]));
    assert_eq!(row["rows"], json!([["North", 12, null], ["South", 7.5, true]]));
    assert_eq!(row["chart"], json!({"kind": "bar", "category_column": "Lake", "value_column": "Birds"}));
}

/// A folder is on the computer it was shared from.
#[test]
fn a_folder_opens_nothing_here() {
    let row = row(&artifact("directory", "text/markdown", json!({"root": "home", "relative_path": "lakes/north"})), "");
    assert_eq!(row["relative_path"], "lakes/north");
    assert!(row.get("root").is_none());
}

/// Every kind that a computer shares is shown as what it is.
#[test]
fn every_kind_that_is_shared_is_shown_as_itself() {
    for kind in ["audio", "code_change", "countdown", "data", "directory", "document", "file", "html_form", "release", "research", "video", "workflow_run"] {
        assert_eq!(row(&artifact(kind, "text/markdown", json!({})), "words")["type"], kind);
    }
    let run = artifact("workflow_run", "text/markdown", json!({
        "workflow_name": "Survey", "run_id": "42", "run_url": "https://github.com/lakes/survey/actions/runs/42", "total_steps": 3, "completed_steps": 2, "status": "active",
    }));
    let row = row(&run, "");
    assert_eq!((&row["status"], &row["run_id"], &row["completed_steps"]), (&json!("active"), &json!("42"), &json!(2)));
}

/// A chat and its lists leave out an agent's own stories, which have their own
/// place. Whoever gets one from somebody sees what is in it.
#[test]
fn a_story_is_the_picture_the_film_or_the_words_in_it() {
    let shown = |content_type: &str, file: Option<&str>| {
        let mut it = artifact("story", content_type, json!({"url": "/v1/media/med_1", "media_kind": "image", "thumbnail_url": "/v1/media/med_small"}));
        it.media_id = file.map(str::to_owned);
        row(&it, "Lake survey: what was counted")
    };
    let picture = shown("image/png", Some("med_1"));
    assert_eq!((&picture["type"], &picture["url"], &picture["summary"]), (&json!("file"), &json!("/v1/media/med_1"), &json!("What was counted")));
    let film = shown("video/mp4", Some("med_1"));
    assert_eq!((&film["type"], &film["thumbnail_url"]), (&json!("video"), &json!("/v1/media/med_small")));
    assert_eq!(film["summary"], "What was counted", "its words say that again");
    let words = shown("text/markdown", None);
    assert_eq!((&words["type"], &words["content"]), (&json!("document"), &json!("Lake survey: what was counted")));
    for row in [picture, film, words] {
        assert!(clarp_core::artifact_summary::shows_in_chat(row["type"].as_str().unwrap()));
    }
}

/// Nobody said what it is, or it is something this app does not know: then
/// what it holds decides, and its words are shown.
#[test]
fn what_nobody_named_is_told_by_its_type() {
    let shown = |kind: &str, content_type: &str, file: Option<&str>, content: &str| {
        let mut it = artifact(kind, content_type, json!({}));
        it.media_id = file.map(str::to_owned);
        let row = row(&it, content);
        (row["type"].as_str().unwrap().to_owned(), row.get("url").and_then(Value::as_str).map(str::to_owned))
    };
    let file = || Some("/v1/media/med_1".to_owned());
    assert_eq!(shown("", "text/markdown", None, "# Plan"), ("document".into(), None));
    assert_eq!(shown("", "text/plain; charset=utf-8", None, "Plan"), ("document".into(), None));
    assert_eq!(shown("", "text/html", None, "<p>Plan</p>"), ("html_form".into(), None));
    assert_eq!(shown("", "audio/mpeg", Some("med_1"), ""), ("audio".into(), file()));
    assert_eq!(shown("", "video/mp4", Some("med_1"), ""), ("video".into(), file()));
    assert_eq!(shown("", "image/png", Some("med_1"), ""), ("file".into(), file()));
    assert_eq!(shown("", "application/pdf", Some("med_1"), ""), ("file".into(), file()));
    for kind in ["hologram", "decision", "question", "plan", "widget", "browser_handoff", "render_spec", "native_ui"] {
        assert_eq!(shown(kind, "text/markdown", None, "In words"), ("document".into(), None), "{kind}");
        assert_eq!(shown(kind, "text/markdown", Some("med_1"), "In words"), ("document".into(), None), "{kind}");
        assert_eq!(shown(kind, "application/x-hologram", Some("med_1"), ""), ("file".into(), file()), "{kind}");
    }
}

/// A recording plays and a film is seen, whatever its maker calls it, and what
/// was said about it stands under its name.
#[test]
fn a_recording_plays_under_any_name() {
    let shown = |content_type: &str, summary: &str, content: &str| {
        let chapters = json!([{"title": "North shore", "start_ms": 0, "url": "/v1/media/med_north"}]);
        let mut it = artifact("podcast", content_type, json!({"thumbnail_url": "/v1/media/med_cover", "chapters": chapters}));
        (it.media_id, it.summary) = (Some("med_1".into()), summary.to_owned());
        row(&it, content)
    };
    let podcast = shown("audio/mpeg", "", "Two shores in ten minutes.");
    assert_eq!((&podcast["type"], &podcast["url"]), (&json!("audio"), &json!("/v1/media/med_1")));
    assert_eq!(podcast["thumbnail_url"], "/v1/media/med_cover");
    assert_eq!(podcast["chapters"][0]["title"], "North shore");
    assert_eq!(podcast["summary"], "Two shores in ten minutes.");
    assert!(podcast.get("content").is_none() && podcast.get("beside").is_none(), "it is no text");
    assert_eq!(shown("audio/mpeg", "Herons", "Two shores.")["summary"], "Herons\n\nTwo shores.");
    assert_eq!(shown("audio/mpeg", "Herons", "Herons")["summary"], "Herons");
    assert_eq!(shown("audio/mpeg", "Herons", "")["summary"], "Herons");
    assert_eq!(shown("video/mp4", "", "")["type"], "video");
    // A list has not read what is said about it, and shows the same card.
    let mut listed = artifact("podcast", "audio/mpeg", json!({}));
    listed.media_id = Some("med_1".into());
    assert_eq!(artifact_row("shared:4", &listed, None)["type"], "audio");
}

/// A list says what there is and not what it says. The viewer waits for the
/// rest, as it does for a long page of one's own.
#[test]
fn what_was_not_read_yet_is_not_taken_for_empty() {
    for (kind, content_type) in [("html_form", "text/html"), ("document", "text/markdown"), ("research", "text/markdown")] {
        let listed = artifact_row("shared:4", &artifact(kind, content_type, json!({})), None);
        assert!(listed.get("content").is_none(), "{kind}");
        assert!(!complete(&listed), "{kind}");
        assert!(clarp_core::text::artifact_is_viewable_report(listed.as_object().unwrap()), "{kind}");
        let read = row(&artifact(kind, content_type, json!({})), "Words");
        assert!(complete(&read) && read["content"] == "Words", "{kind}");
    }
    let film = artifact_row("shared:4", &artifact("video", "video/mp4", json!({})), None);
    assert!(complete(&film) && film.get("content").is_none());
}

/// A text that is too long to be sent as one lies in a file.
#[test]
fn a_long_text_is_read_from_its_file() {
    let mut page = artifact("html_form", "text/html", json!({}));
    assert_eq!(text_in(&page, ""), None);
    page.media_id = Some("med_page".into());
    assert_eq!(text_in(&page, ""), Some("med_page"));
    assert_eq!(text_in(&page, "<p>Here</p>"), None, "its text came with it");
    let mut plan = artifact("", "text/markdown", json!({}));
    plan.media_id = Some("med_plan".into());
    assert_eq!(text_in(&plan, ""), Some("med_plan"));
    let mut picture = artifact("file", "image/png", json!({}));
    picture.media_id = Some("med_picture".into());
    assert_eq!(text_in(&picture, ""), None, "a file is itself");
    // It is too long to be sent once it was changed, so whoever reads it is
    // not asked to.
    assert!(artifact_row("shared:4", &plan, Some("# Plan")).get("text_file").is_none());
    plan.text_file = plan.media_id.take();
    let row = artifact_row("shared:4", &plan, Some("# Plan"));
    assert_eq!((&row["content"], &row["text_file"]), (&json!("# Plan"), &json!(true)));
    assert!(row.get("beside").is_none());
}

/// The outline beside a text lists its headings. In what was said in a call
/// they are times.
#[test]
fn a_long_call_can_be_gone_through_by_its_times() {
    let call = artifact("call_transcript", "text/markdown", json!({}));
    let said = "# Call between alice and bob\n2026-01-01 00:00 UTC · 74 min\n\n**alice** 00:03  Hello  \n**b*o*b** 04:59  Hi  \n\
                _Transcription paused 05:10–06:00_  \n**alice** 06:01  Where were we?  \n**bob** 06:20  At 15:00 tomorrow.  \n\
                **alice** 21:00  Right.  \n**bob** 1:13:07  Goodbye.  \n";
    let shown = row(&call, said)["content"].as_str().unwrap().to_owned();
    let headings: Vec<_> = shown.lines().filter(|line| line.starts_with("## ")).collect();
    assert_eq!(headings, ["## 05:00", "## 20:00", "## 1:10:00"]);
    assert!(shown.contains("\n## 05:00\n\n**alice** 06:01  Where were we?"), "{shown}");
    let words: String = shown.lines().filter(|line| !line.starts_with("## ") && !line.is_empty()).collect();
    assert_eq!(words, said.lines().filter(|line| !line.is_empty()).collect::<String>(), "and every word of it is there");
    assert_eq!(row(&call, "**alice** 00:03  Hello  \n")["content"], "**alice** 00:03  Hello  \n", "a short one stays as it is");
    let note = artifact("document", "text/markdown", json!({}));
    assert!(!row(&note, said)["content"].as_str().unwrap().contains("## "), "and so does everything that is no call");
}

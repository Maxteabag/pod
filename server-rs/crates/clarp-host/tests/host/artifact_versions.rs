//! What artifacts were, at a running Host: every kind keeps it, an earlier revision comes back with
//! its files, who wrote each one is known, and a Host that is killed leaves one whole version
//! (feature `artifact_history`).

use super::agent_capabilities::scene;
use super::archived_dormant::threads_named;
use super::audio_artifacts::{TOKEN, upload};
use super::bound_privacy::agent_id;
use super::*;

/// A recording of one tone, this many seconds long: 8 kHz, one byte a sample.
pub(super) fn wav(seconds: u32, tone: u8) -> Vec<u8> {
    let data = vec![tone; seconds as usize * 8_000];
    let size = u32::try_from(data.len()).unwrap();
    [
        b"RIFF".as_slice(),
        &(36 + size).to_le_bytes(),
        b"WAVEfmt ",
        &16_u32.to_le_bytes(),
        &1_u16.to_le_bytes(),
        &1_u16.to_le_bytes(),
        &8_000_u32.to_le_bytes(),
        &8_000_u32.to_le_bytes(),
        &1_u16.to_le_bytes(),
        &8_u16.to_le_bytes(),
        b"data",
        &size.to_le_bytes(),
        &data,
    ]
    .concat()
}

/// A film this many milliseconds long, as far as its head says it.
pub(super) fn film(ms: u32) -> Vec<u8> {
    let boxed = |kind: &[u8; 4], body: &[u8]| {
        let size = u32::try_from(body.len() + 8).unwrap();
        [&size.to_be_bytes()[..], kind, body].concat()
    };
    let mut head = vec![0_u8; 100];
    head[12..16].copy_from_slice(&1_000_u32.to_be_bytes());
    head[16..20].copy_from_slice(&ms.to_be_bytes());
    [
        boxed(b"ftyp", b"isom\0\0\0\0isom"),
        boxed(b"moov", &boxed(b"mvhd", &head)),
        boxed(b"mdat", b"frames"),
    ]
    .concat()
}

pub(super) fn png(name: &str) -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n".as_slice(), name.as_bytes()].concat()
}

pub(super) fn made(host: &Host, body: &Value) -> Value {
    let (status, answer) = host.ask("POST", "/artifacts", Some(body));
    assert_eq!(status, 201, "{body}: {answer}");
    answer["artifact"].clone()
}

/// The rows of an artifact's history, the newest first.
pub(super) fn history(host: &Host, id: &str) -> Vec<Value> {
    let listed = host.get(&format!("/artifacts/{id}/revisions"));
    let rows = listed["revisions"].as_array().unwrap().clone();
    assert_eq!(listed["current_revision"], rows[0]["revision"], "{listed}");
    rows
}

pub(super) fn numbers(rows: &[Value]) -> Vec<u64> {
    rows.iter()
        .map(|row| row["revision"].as_u64().unwrap())
        .collect()
}

/// One revision whole.
pub(super) fn one(host: &Host, id: &str, number: u64) -> Value {
    host.get(&format!("/artifacts/{id}/revisions?revision={number}"))["revision"].clone()
}

pub(super) fn restored(host: &Host, id: &str, number: u64) -> Value {
    host.post(
        &format!("/artifacts/{id}/restore"),
        json!({ "revision": number }),
    )
}

/// The bytes of every file a payload names by a path of this Host, wherever it does.
pub(super) fn files_of(host: &Host, payload: &Value, found: &mut Vec<Vec<u8>>) {
    match payload {
        Value::String(path) if path.starts_with("/media/") => {
            let file = fetch(host, &host.token, "GET", path, &[], b"");
            assert_eq!(file.status, 200, "{path}");
            found.push(file.body);
        }
        Value::Array(items) => items.iter().for_each(|item| files_of(host, item, found)),
        Value::Object(fields) => fields.values().for_each(|item| files_of(host, item, found)),
        _ => {}
    }
}

/// Three versions of an artifact of each of the kinds people read, see and hear.
fn versions(host: &Host, session: &str) -> Vec<(&'static str, [Value; 3])> {
    let file = |name: &str, mime: &str, bytes: &[u8]| {
        let asset = upload(host, session, name, mime, bytes);
        json!({ "url": asset["url"], "mime_type": asset["mime_type"], "file_name": name })
    };
    let words = |text: &str| json!({ "content": text });
    let report = |text: &str| json!({ "content": text, "version": text, "read_only": true });
    let form = |text: &str| {
        let answers = json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } });
        json!({ "content": format!("<form>{text}</form>"), "version": text, "answer_schema": answers })
    };
    let table = |cell: &str| json!({ "columns": ["name"], "rows": [[cell]] });
    let sound = |at: u8| {
        file(
            &format!("talk-{at}.wav"),
            "audio/x-wav",
            &wav(u32::from(at), at),
        )
    };
    let picture = |at: u8| {
        file(
            &format!("plan-{at}.png"),
            "image/png",
            &png(&at.to_string()),
        )
    };
    let paper = |at: u8| {
        file(
            &format!("paper-{at}.pdf"),
            "application/pdf",
            &[b"%PDF-", &[at][..]].concat(),
        )
    };
    let clip = |at: u8| {
        file(
            &format!("clip-{at}.mp4"),
            "video/mp4",
            &film(u32::from(at) * 1_000),
        )
    };
    vec![
        ("document", [words("one"), words("two"), words("three")]),
        ("html_form", [report("1"), report("2"), report("3")]),
        ("html_form", [form("1"), form("2"), form("3")]),
        ("data", [table("one"), table("two"), table("three")]),
        ("audio", [sound(1), sound(2), sound(3)]),
        ("file", [picture(1), picture(2), picture(3)]),
        ("file", [paper(1), paper(2), paper(3)]),
        ("video", [clip(1), clip(2), clip(3)]),
    ]
}

#[test]
fn each_kind_lists_what_it_was_and_an_earlier_revision_comes_back_with_its_files() {
    let place = Place::new("artifact-versions");
    let host = place.start_with_token(TOKEN);
    let session = host.new_agent("Maker");
    for (at, (kind, payloads)) in versions(&host, &session).into_iter().enumerate() {
        let id = format!("work-{at}");
        let path = format!("/artifacts/{id}");
        let first = made(
            &host,
            &json!({ "session": session, "artifact_id": id, "type": kind, "title": "Work",
                     "payload": payloads[0], "version_label": "v1" }),
        );
        assert_eq!(
            (&first["history_revision"], &first["version_label"]),
            (&json!(1), &json!("v1"))
        );
        for (at, payload) in payloads.iter().enumerate().skip(1) {
            let change = json!({ "payload": payload, "version_label": format!("v{}", at + 1) });
            let (status, answer) = host.ask("PATCH", &path, Some(&change));
            assert_eq!(
                (status, &answer["changed"]),
                (200, &json!(true)),
                "{kind}: {answer}"
            );
            assert_eq!(
                answer["artifact"]["history_revision"],
                at + 1,
                "{kind}: {answer}"
            );
        }
        let rows = history(&host, &id);
        assert_eq!(numbers(&rows), [3, 2, 1], "{kind}");
        assert!(
            rows.iter()
                .all(|row| row["author"] == "human" && row["restored_from"].is_null())
        );
        let before: Vec<Value> = (1..=3).map(|number| one(&host, &id, number)).collect();
        for (row, payload) in before.iter().zip(&payloads) {
            for (key, value) in payload.as_object().unwrap() {
                assert_eq!(&row["payload"][key], value, "{kind} {key}");
            }
            assert!(row["size"].as_u64().unwrap() > 0, "{row}");
            files_of(&host, &row["payload"], &mut Vec::new());
        }

        let answer = restored(&host, &id, 1);
        assert_eq!(answer["changed"], true, "{kind}: {answer}");
        let now = &answer["artifact"];
        assert_eq!(
            (&now["history_revision"], &now["version_label"]),
            (&json!(4), &json!("v1"))
        );
        let rows = history(&host, &id);
        assert_eq!(numbers(&rows), [4, 3, 2, 1], "{kind}");
        assert_eq!(rows[0]["restored_from"], 1);
        assert_eq!(
            one(&host, &id, 4)["payload"],
            before[0]["payload"],
            "{kind}"
        );
        assert_eq!(
            host.get(&path)["artifact"]["payload"],
            first["payload"],
            "{kind}"
        );
        let after: Vec<Value> = (1..=3).map(|number| one(&host, &id, number)).collect();
        assert_eq!(after, before, "{kind}: what it was stays what it was");
        // What it says already is no new version, and no change of one is.
        assert_eq!(restored(&host, &id, 1)["changed"], false, "{kind}");
        host.post(&format!("{path}/pin"), json!({ "pinned": true }));
        assert_eq!(history(&host, &id).len(), 4, "{kind}");
    }
}

#[test]
fn a_revision_is_brought_back_only_by_who_may_change_it_and_only_where_it_was_read() {
    let place = Place::new("artifact-restore-refused");
    let at = scene(&place);
    let host = &at.host;
    let maker = host.new_agent("Maker");
    let note = |id: &str, session: &str| {
        let body = json!({ "session": session, "artifact_id": id, "type": "document",
                           "title": "Note", "payload": { "content": "one" } });
        made(host, &body);
        let change = json!({ "payload": { "content": "two" } });
        assert_eq!(
            host.ask("PATCH", &format!("/artifacts/{id}"), Some(&change))
                .0,
            200
        );
    };
    note("note", &maker);
    let refused = |body: Value| host.ask("POST", "/artifacts/note/restore", Some(&body));

    let (status, why) = refused(json!({ "revision": 1, "expected_revision": 1 }));
    assert_eq!(
        (status, &why["code"]),
        (409, &json!("revision_conflict")),
        "{why}"
    );
    assert_eq!(why["current_revision"], 2);
    let (status, why) = refused(json!({ "revision": 9, "expected_revision": 2 }));
    assert_eq!(
        (status, &why["code"]),
        (404, &json!("revision_not_found")),
        "{why}"
    );
    for body in [
        json!({}),
        json!({ "revision": 0 }),
        json!({ "revision": "1" }),
    ] {
        assert_eq!(refused(body).0, 400);
    }
    let nowhere = host.ask(
        "POST",
        "/artifacts/nowhere/restore",
        Some(&json!({ "revision": 1 })),
    );
    assert_eq!(nowhere.0, 404);
    let change = json!({ "title": "Late", "expected_revision": 1 });
    let (status, why) = host.ask("PATCH", "/artifacts/note", Some(&change));
    assert_eq!(
        (status, &why["current_revision"]),
        (409, &json!(2)),
        "{why}"
    );
    assert_eq!(history(host, "note").len(), 2, "nothing was changed");

    // An answered request must not come back to life.
    let ask = json!({ "session": maker, "title": "Ship", "question": "Ship it?",
                      "payload": { "yes_label": "Yes", "no_label": "No" } });
    let (status, asked) = host.ask("POST", "/decisions", Some(&ask));
    assert_eq!(status, 201, "{asked}");
    let ship = asked["artifact"]["artifact_id"].as_str().unwrap();
    let path = format!("/artifacts/{ship}/restore");
    let (status, why) = host.ask("POST", &path, Some(&json!({ "revision": 1 })));
    assert_eq!(
        (status, &why["code"]),
        (409, &json!("not_restorable")),
        "{why}"
    );

    // A device that may only read and send, a tool without a turn, a private agent's own.
    let back = json!({ "revision": 1 });
    let (phone, _) = pair(host, "Phone", "limited");
    assert_eq!(
        host.ask_as(&phone, "POST", "/artifacts/note/restore", Some(&back))
            .0,
        403
    );
    assert_eq!(at.from("", "POST", "/artifacts/note/restore", &back).0, 403);
    let (private, turn) = at.private(&place);
    note("hidden", &private);
    for (path, body) in [("restore", &back), ("revisions", &Value::Null)] {
        let method = if body.is_null() { "GET" } else { "POST" };
        let (status, why) = at.ask(method, &format!("/artifacts/hidden/{path}"), body);
        assert_eq!(
            (status, &why["error"]),
            (403, &json!("bound_conversation")),
            "{why}"
        );
    }
    assert_eq!(
        at.from(&turn, "POST", "/artifacts/note/restore", &back).0,
        403
    );
    assert_eq!(
        at.from(&turn, "POST", "/artifacts/hidden/restore", &back).0,
        200
    );
    assert_eq!(history(host, "note").len(), 2);
}

#[test]
fn the_author_of_a_revision_is_who_asked_for_it_and_never_who_the_body_names() {
    let place = Place::new("artifact-authors");
    let at = scene(&place);
    let host = &at.host;
    let body = json!({ "session": at.open, "artifact_id": "note", "type": "document",
                       "title": "Note", "payload": { "content": "one" }, "author": "human" });
    let (status, answer) = at.ask("POST", "/artifacts", &body);
    assert_eq!(status, 201, "{answer}");
    let (phone, _) = pair(host, "Phone", "full");
    let path = "/artifacts/note";
    let renamed = |title: &str| json!({ "title": title });
    assert_eq!(
        host.ask_as(&phone, "PATCH", path, Some(&renamed("By hand")))
            .0,
        200
    );
    // The old way to change it writes in the same book.
    let forged = json!({ "title": "By the agent", "author": "human", "by": "human" });
    assert_eq!(at.ask("POST", path, &forged).0, 200);
    let forged = json!({ "title": "Forged", "author": "human" });
    assert_eq!(
        at.ask("PATCH", path, &forged).0,
        400,
        "it takes no such field"
    );
    // An agent of the owner's that changes what another made says who it is.
    let maker = host.new_agent("Maker");
    let theirs = json!({ "session": maker, "artifact_id": "theirs", "type": "document",
                         "title": "Theirs", "payload": { "content": "one" } });
    made(host, &theirs);
    at.done("PATCH", "/artifacts/theirs", &renamed("Changed"));
    at.done(
        "POST",
        "/artifacts/theirs/restore",
        &json!({ "revision": 1 }),
    );
    // A tool that proves no turn is nobody.
    let headers = [("content-type", "application/json")];
    let tools = clarp_host::tool_token(TOKEN);
    let change = renamed("By nobody").to_string();
    let done = fetch(host, &tools, "POST", path, &headers, change.as_bytes());
    assert_eq!(done.status, 200, "{}", done.text());

    let authors = |id: &str| -> Vec<Value> {
        let rows = history(host, id);
        rows.iter().map(|row| row["author"].clone()).collect()
    };
    assert_eq!(
        authors("note"),
        ["unknown", "agent:Open", "human", "agent:Open"]
    );
    assert_eq!(authors("theirs"), ["agent:Open", "agent:Open", "human"]);
}

#[test]
fn a_host_killed_between_the_files_and_the_version_shows_the_whole_version_before() {
    let place = Place::new("artifact-version-killed");
    let host = place.start_with_token(TOKEN);
    let session = host.new_agent("Maker");
    let talk = |host: &Host, name: &str, seconds: u32| {
        upload(
            host,
            &session,
            name,
            "audio/x-wav",
            &wav(seconds, seconds as u8),
        )
    };
    let one_file = talk(&host, "talk-1.wav", 4);
    let first = made(
        &host,
        &json!({ "session": session, "artifact_id": "talk", "type": "audio", "title": "Talk",
                 "payload": { "url": one_file["url"], "mime_type": one_file["mime_type"],
                              "file_name": "talk-1.wav",
                              "chapters": [{ "title": "One", "start_ms": 0, "end_ms": 4_000 }] } }),
    );
    let next_file = talk(&host, "talk-2.wav", 2);
    host.kill();

    let host = place.start_with_token(TOKEN);
    assert_eq!(host.get("/artifacts/talk")["artifact"], first);
    assert_eq!(numbers(&history(&host, "talk")), [1]);
    let change =
        json!({ "payload": { "url": next_file["url"], "chapters": [] }, "version_label": "v2" });
    let (status, answer) = host.ask("PATCH", "/artifacts/talk", Some(&change));
    assert_eq!(status, 200, "{answer}");
    host.kill();

    let host = place.start_with_token(TOKEN);
    let now = host.get("/artifacts/talk")["artifact"].clone();
    assert_eq!(now, answer["artifact"]);
    assert_eq!(
        (&now["file_name"], &now["duration_ms"]),
        (&json!("talk-2.wav"), &json!(2_000))
    );
    let was = one(&host, "talk", 1);
    assert_eq!(was["payload"], first["payload"]);
    let mut files = Vec::new();
    files_of(&host, &was["payload"], &mut files);
    assert_eq!(files, [wav(4, 4)]);
}

#[test]
fn a_picture_only_an_old_revision_shows_outlives_the_gallery() {
    let place = Place::new("artifact-version-pictures");
    let host = place.start_with_token(TOKEN);
    let session = host.new_agent("Painter");
    let picture = |name: &str| upload(&host, &session, name, "image/png", &png(name));
    let (first, second) = (picture("first.png"), picture("second.png"));
    let alone = picture("alone.png");
    let shown = json!({ "url": first["url"], "mime_type": "image/png", "file_name": "first.png" });
    made(
        &host,
        &json!({ "session": session, "artifact_id": "drawing", "type": "file", "title": "Drawing",
                 "payload": shown }),
    );
    let change = json!({ "payload": { "url": second["url"], "file_name": "second.png" } });
    assert_eq!(
        host.ask("PATCH", "/artifacts/drawing", Some(&change)).0,
        200
    );
    let path = |file: &Value| format!("/media/{}", file["asset_id"].as_str().unwrap());
    let get = |host: &Host, file: &Value| fetch(host, TOKEN, "GET", &path(file), &[], b"");

    // Nothing shows this one, and it is gone at once.
    let gone = host.ask("DELETE", &path(&alone), None);
    assert_eq!((gone.0, &gone.1["still_used_as"]), (200, &json!([])));
    assert_eq!(get(&host, &alone).status, 410);
    // The first revision shows this one: it leaves the gallery and stays where it is shown.
    let (status, answer) = host.ask("DELETE", &path(&first), None);
    let used = json!([{ "kind": "artifact", "artifact_id": "drawing", "title": "Drawing" }]);
    assert_eq!((status, &answer["still_used_as"]), (200, &used), "{answer}");
    let gallery = host.get(&format!("/media?session={session}"));
    assert_eq!(
        (&gallery["total"], &gallery["assets"][0]["asset_id"]),
        (&json!(1), &second["asset_id"])
    );
    assert_eq!(get(&host, &first).body, png("first.png"));
    host.kill();

    let host = place.start_with_token(TOKEN);
    let back = restored(&host, "drawing", 1)["artifact"].clone();
    assert_eq!(back["payload"]["url"], first["url"]);
    let mut files = Vec::new();
    files_of(&host, &back["payload"], &mut files);
    assert_eq!(files, [png("first.png")]);
    // The one that is shown no more, and is named by the second revision only.
    let batch = json!({ "asset_ids": [second["asset_id"]] });
    let (_, answer) = host.ask("POST", "/media/delete", Some(&batch));
    assert_eq!(answer["results"][0]["still_used_as"], used);
    assert_eq!(get(&host, &second).status, 200);

    // Discarding the artifact is what lets them go.
    let kept = || files_under(&place.root.join("data/media"));
    let before = kept();
    let discard = json!({ "expected_updated_at": back["updated_at"] });
    let (status, answer) = host.ask("POST", "/artifacts/drawing/discard", Some(&discard));
    assert_eq!(status, 200, "{answer}");
    for file in [&first, &second] {
        assert_eq!(get(&host, file).status, 410);
    }
    wait_for("both files to be gone", || kept() == before - 2);
}

/// A Host that was gone back to for a while keeps no histories, and leaves a sleeping agent without
/// them, and without what else it knows nothing of. What was written before is in the agent's log:
/// it is told, and a picture that only an earlier version shows stays. Nobody is woken for it.
#[test]
fn what_was_before_going_back_to_an_older_host_is_known_of_a_sleeping_agent() {
    let place = Place::new("artifact-version-back-and-up");
    let start = || place.start_in(TOKEN, &[], &[("CLARP_ACTIVE_IDLE_RETIRE_SECS", "1")]);
    let host = start();
    let session = host.new_agent("Painter");
    let picture = |name: &str| upload(&host, &session, name, "image/png", &png(name));
    let (first, second) = (picture("first.png"), picture("second.png"));
    let shown = json!({ "url": first["url"], "mime_type": "image/png", "file_name": "first.png" });
    made(
        &host,
        &json!({ "session": session, "artifact_id": "drawing", "type": "file", "title": "Drawing",
                 "payload": shown }),
    );
    let change = json!({
        "payload": { "url": second["url"], "file_name": "second.png" }, "version_label": "v2",
    });
    let (status, answer) = host.ask("PATCH", "/artifacts/drawing", Some(&change));
    assert_eq!(status, 200, "{answer}");
    let left = place
        .root
        .join("data/agents")
        .join(agent_id(&host, &session))
        .join("boot-view.json");
    let view = || -> Option<Value> {
        let bytes = std::fs::read(&left).ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    wait_for("the agent to sleep", || {
        let knows = |view: Value| {
            view["revisions"]
                .as_array()
                .is_some_and(|all| all.len() == 2)
        };
        threads_named(host.process.id(), "agent-") == 0 && view().is_some_and(knows)
    });
    drop(host);

    // As an older one leaves it.
    let mut older = view().unwrap();
    older["version"] = json!(2);
    older.as_object_mut().unwrap().remove("revisions");
    for artifact in older["artifacts"].as_array_mut().unwrap() {
        let knows_not = ["revision", "version_label"];
        let artifact = artifact.as_object_mut().unwrap();
        assert!(
            knows_not
                .iter()
                .all(|name| artifact.remove(*name).is_some())
        );
    }
    std::fs::write(&left, older.to_string()).unwrap();

    let host = start();
    let rows = history(&host, "drawing");
    assert_eq!(numbers(&rows), [2, 1]);
    let (_, shown) = host.ask("GET", "/artifacts/drawing", None);
    assert_eq!(
        (
            &shown["artifact"]["history_revision"],
            &shown["artifact"]["version_label"]
        ),
        (&json!(2), &json!("v2")),
        "{shown}"
    );
    assert!(
        rows.iter().all(|row| row["author"] != "unknown"),
        "{rows:?}"
    );
    let path = format!("/media/{}", first["asset_id"].as_str().unwrap());
    let (status, answer) = host.ask("DELETE", &path, None);
    let used = json!([{ "kind": "artifact", "artifact_id": "drawing", "title": "Drawing" }]);
    assert_eq!((status, &answer["still_used_as"]), (200, &used), "{answer}");
    let kept = fetch(&host, TOKEN, "GET", &path, &[], b"");
    assert_eq!(kept.body, png("first.png"));
    assert_eq!(view().as_ref(), Some(&older), "it slept all the while");
    assert_eq!(threads_named(host.process.id(), "agent-"), 0);
}

/// What the log and the kept files of an agent weigh.
fn weight(place: &Place) -> (u64, u64) {
    let agents = place.root.join("data/agents");
    let mut rows = 0;
    for agent in std::fs::read_dir(agents).unwrap().flatten() {
        let log = agent.path().join("log.db");
        let Ok(log) =
            rusqlite::Connection::open_with_flags(&log, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        else {
            continue;
        };
        let sum = "SELECT COALESCE(SUM(LENGTH(body)), 0) FROM item";
        rows += log
            .query_row(sum, [], |row| row.get::<_, u64>(0))
            .unwrap_or(0);
    }
    fn under(dir: &std::path::Path) -> u64 {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .map(|entry| match entry.metadata() {
                Ok(data) if data.is_dir() => under(&entry.path()),
                Ok(data) => data.len(),
                Err(_) => 0,
            })
            .sum()
    }
    (rows, under(&place.root.join("data/media")))
}

#[test]
fn a_change_costs_what_the_artifact_weighs_however_often_it_was_changed() {
    let place = Place::new("artifact-growth");
    let host = place.start_with_token(TOKEN);
    let session = host.new_agent("Writer");
    let text = "All work and no play. ".repeat(100 * 1024 / 22);
    made(
        &host,
        &json!({ "session": session, "artifact_id": "book", "type": "document",
                 "title": "Book", "payload": { "content": text } }),
    );
    let edit = |at: usize| {
        let change = json!({ "payload": { "content": format!("{at:06} {text}") } });
        let (status, answer) = host.ask("PATCH", "/artifacts/book", Some(&change));
        assert_eq!(status, 200, "{answer}");
    };
    let mut weights = Vec::new();
    for at in 1..=200 {
        edit(at);
        if [10, 20, 190, 200].contains(&at) {
            weights.push(weight(&place));
        }
    }
    let each = |from: usize| {
        let ((rows, files), (rows_after, files_after)) = (weights[from], weights[from + 1]);
        ((rows_after - rows) / 10, (files_after - files) / 10)
    };
    let (early, late) = (each(0), each(2));
    eprintln!(
        "bytes an edit of a 100 KB document adds: (log, files) {early:?} at 20, {late:?} at 200"
    );
    for (early, late) in [(early.0, late.0), (early.1, late.1)] {
        assert!(
            late.abs_diff(early) * 10 <= early,
            "{early} and then {late}"
        );
    }
    assert_eq!(numbers(&history(&host, "book")).len(), 50, "a page of them");
    let whole = host.get("/artifacts/book/revisions?limit=100&offset=101");
    assert_eq!(whole["revisions"].as_array().unwrap().len(), 100);
    assert_eq!(whole["has_more"], false);
    let first = one(&host, "book", 1);
    assert!(
        first["payload"]["content"] == text,
        "the first one is whole"
    );
}

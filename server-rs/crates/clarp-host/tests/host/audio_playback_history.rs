//! What the user has listened to (feature `audio_playback_history`): stretches reported by
//! their devices, and how much of each chapter they cover.

use super::audio_artifacts::TOKEN;
use super::audio_playback_progress::published;
use super::*;

const REPORT: &str = "/artifacts/book/playback-history";
const HISTORY: &str = "/artifacts/playback-history";
const NOON: i64 = 1_700_000_000_000;

/// `book` is ten minutes in one file, whose second chapter begins half way.
fn stretch(id: &str, chapter: u32, at: i64, from: i64, to: i64) -> Value {
    json!({"session_id": id, "chapter_index": chapter, "started_at_ms": at,
        "ended_at_ms": at + (to - from), "position_start_ms": from, "position_end_ms": to,
        "listened_ms": to - from})
}

fn report(host: &Host, path: &str, sessions: &[Value]) -> (u16, Value) {
    host.ask("PUT", path, Some(&json!({ "sessions": sessions })))
}

fn ids(answer: &Value) -> Vec<&str> {
    let sessions = answer["sessions"].as_array().unwrap();
    sessions
        .iter()
        .map(|s| s["session_id"].as_str().unwrap())
        .collect()
}

#[test]
fn stretches_are_kept_once_and_answer_when_and_how_much() {
    let place = Place::new("audio-history");
    let host = place.start_with_token(TOKEN);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["audio_playback_history"], 300);
    let author = host.new_agent("Audiobook publisher");
    published(&host, &author);
    assert_eq!(
        host.get(HISTORY),
        json!({"sessions": [], "more": false, "coverage": []})
    );

    let first = stretch("one", 0, NOON, 0, 60_000);
    let (status, answer) = report(&host, REPORT, std::slice::from_ref(&first));
    assert_eq!((status, &answer), (200, &json!({"recorded": 1})));
    // The first grew, and is sent again beside a second one; then an old copy arrives.
    let grown = stretch("one", 0, NOON, 0, 150_000);
    let second = stretch("two", 1, NOON + 1_000_000, 300_000, 600_000);
    let (status, answer) = report(&host, REPORT, &[grown, second]);
    assert_eq!((status, &answer), (200, &json!({"recorded": 2})));
    assert_eq!(report(&host, REPORT, &[first]).0, 200);
    let song = json!({"session_id": "one-song", "started_at_ms": NOON + 5_000_000,
        "ended_at_ms": NOON + 5_004_000, "position_start_ms": 0, "position_end_ms": 4_000,
        "listened_ms": 4_000, "duration_ms": 8_000});
    let song_path = "/artifacts/song/playback-history";
    assert_eq!(report(&host, song_path, &[song]).0, 200);

    let everything = host.get(HISTORY);
    assert_eq!(ids(&everything), ["one-song", "two", "one"]);
    assert_eq!(everything["coverage"][0]["artifact_id"], "song");
    assert_eq!(everything["coverage"][0]["heard_percent"], 50.0);
    let of_book = host.get(&format!("{HISTORY}?artifact_id=book"));
    let row = &of_book["sessions"][0];
    assert_eq!(
        row["artifact_title"],
        everything["coverage"][1]["artifact_title"]
    );
    for (key, value) in [
        ("artifact_id", json!("book")),
        ("chapter_index", json!(1)),
        ("chapter_title", json!("Two")),
        ("chapter_start_ms", json!(300_000)),
        ("chapter_duration_ms", json!(300_000)),
        ("started_at_ms", json!(NOON + 1_000_000)),
        ("ended_at_ms", json!(NOON + 1_300_000)),
        ("position_start_ms", json!(300_000)),
        ("position_end_ms", json!(600_000)),
        ("listened_ms", json!(300_000)),
        ("completed", json!(true)),
    ] {
        assert_eq!(row[key], value, "{key}");
    }
    let book = &of_book["coverage"][0];
    assert_eq!(book["heard_ms"], 450_000);
    assert_eq!(book["heard_percent"], 75.0);
    assert_eq!(
        (&book["chapter_count"], &book["chapters_completed"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(book["chapters"][0]["heard_percent"], 50.0);
    assert_eq!(book["chapters"][0]["completed"], false);
    assert_eq!(book["chapters"][1]["completed"], true);

    // A window holds what was playing in it, and measures that alone.
    let early = host.get(&format!(
        "{HISTORY}?since_ms={}&until_ms={}",
        NOON + 100_000,
        NOON + 900_000
    ));
    assert_eq!(ids(&early), ["one"]);
    assert_eq!(early["coverage"][0]["heard_percent"], 25.0);
    let newest = host.get(&format!("{HISTORY}?limit=1"));
    assert_eq!(
        (ids(&newest), &newest["more"]),
        (vec!["one-song"], &json!(true))
    );
    assert_eq!(
        newest["coverage"], everything["coverage"],
        "not cut by the limit"
    );
    let title = of_book["sessions"][0]["artifact_title"]
        .as_str()
        .unwrap()
        .to_uppercase();
    let found = host.get(&format!("{HISTORY}?search={}", title.replace(' ', "%20")));
    assert!(ids(&found).contains(&"two"));
    assert!(ids(&host.get("/artifacts/playback-history?search=nothing-like-it")).is_empty());

    // What an agent runs to answer the user.
    {
        let run = client_control::pod_app_raw(&place, &host);
        let said = run(&["audio", "history", &title, "--artifact", "book"]);
        assert_eq!(said, of_book);
        let day = run(&["audio", "history", "--day", "2023-11-20"]);
        assert_eq!(day["coverage"], json!([]));
    }

    // The history outlives the Host, and the artifact.
    host.kill();
    let host = place.start_with_token(TOKEN);
    assert_eq!(host.get(HISTORY), everything);
    let seen = host.get("/artifacts/book")["artifact"]["updated_at"].clone();
    let discard = json!({ "expected_updated_at": seen });
    let (status, answer) = host.ask("POST", "/artifacts/book/discard", Some(&discard));
    assert_eq!(status, 200, "{answer}");
    let after = host.get(&format!("{HISTORY}?artifact_id=book"));
    assert_eq!(after["sessions"], of_book["sessions"]);
    assert_eq!(after["coverage"], of_book["coverage"]);

    // The whole book is still what is measured when its agent is put away.
    let (status, answer) = host.ask("DELETE", &format!("/agents/{author}"), None);
    assert_eq!(status, 200, "{answer}");
    host.kill();
    let host = place.start_with_token(TOKEN);
    let away = host.get(&format!("{HISTORY}?artifact_id=book"));
    assert_eq!(away["coverage"], of_book["coverage"]);
}

#[test]
fn malformed_reports_keep_nothing_and_only_the_users_devices_report() {
    let place = Place::new("audio-history-refused");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Audiobook publisher");
    published(&host, &author);
    let good = stretch("good", 0, NOON, 0, 1_000);
    let backwards = json!({"session_id": "bad", "started_at_ms": NOON, "ended_at_ms": NOON,
        "position_start_ms": 5, "position_end_ms": 4, "listened_ms": 0});
    for bad in [
        json!({}),
        json!({"sessions": []}),
        json!({"sessions": {}}),
        json!({"sessions": [good, backwards]}),
        json!({"sessions": [good, 5]}),
    ] {
        let (status, answer) = host.ask("PUT", REPORT, Some(&bad));
        assert_eq!(status, 400, "{bad}: {answer}");
    }
    for (id, status) in [("page", 400), ("nowhere", 404)] {
        let path = format!("/artifacts/{id}/playback-history");
        assert_eq!(report(&host, &path, std::slice::from_ref(&good)).0, status);
    }
    for query in [
        "limit=0",
        "limit=1001",
        "limit=x",
        "since_ms=-1",
        "until_ms=soon",
    ] {
        let path = format!("{HISTORY}?{query}");
        assert_eq!(host.ask("GET", &path, None).0, 400, "{query}");
    }

    let body = json!({ "sessions": [good] });
    let (phone, device) = pair(&host, "Phone", "full");
    let (guest, _) = pair(&host, "Guest", "limited");
    let tools = clarp_host::tool_token(TOKEN);
    assert_eq!(host.ask_as("", "PUT", REPORT, Some(&body)).0, 401);
    assert_eq!(host.ask_as(&guest, "PUT", REPORT, Some(&body)).0, 403);
    assert_eq!(host.ask_as(&tools, "PUT", REPORT, Some(&body)).0, 403);
    assert!(ids(&host.get(HISTORY)).is_empty());
    assert_eq!(host.ask_as(&phone, "PUT", REPORT, Some(&body)).0, 200);
    // An agent's tools read it.
    let (status, read) = host.ask_as(&tools, "GET", HISTORY, None);
    assert_eq!((status, ids(&read)), (200, vec!["good"]));
    assert_eq!(read["sessions"][0]["device_id"], device.as_str());
}

#[test]
fn a_bound_agents_audio_is_left_out_for_whoever_may_not_read_it() {
    let place = Place::new("audio-history-bound");
    let codex = place.root.join("codex");
    program(&codex, bound_privacy::CODEX);
    let host = place.start_in(
        TOKEN,
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let home = bound_privacy::own_home(&place, "home-a");
    let bound = bound_privacy::bound_agent(&host, "Bound", &home);
    published(&host, &bound);
    let sessions = [stretch("secret", 0, NOON, 0, 1_000)];
    assert_eq!(report(&host, REPORT, &sessions).0, 200);
    assert_eq!(ids(&host.get(HISTORY)), ["secret"]);

    let elsewhere = [("X-Clarp-Peer", "elsewhere")];
    for path in [HISTORY.to_owned(), format!("{HISTORY}?artifact_id=book")] {
        let read = fetch(&host, TOKEN, "GET", &path, &elsewhere, b"");
        assert_eq!(read.status, 200, "{}", read.text());
        let answer: Value = serde_json::from_str(&read.text()).unwrap();
        assert_eq!(
            answer,
            json!({"sessions": [], "more": false, "coverage": []})
        );
    }
    let body = json!({ "sessions": sessions }).to_string();
    let refused = fetch(&host, TOKEN, "PUT", REPORT, &elsewhere, body.as_bytes());
    assert_eq!(refused.status, 403, "{}", refused.text());
}

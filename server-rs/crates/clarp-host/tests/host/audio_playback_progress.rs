//! Where the user is in an audio artifact (feature `audio_playback_progress`): every
//! representation of the row carries it, the newest report stands, and it outlives the Host.

use super::audio_artifacts::{TOKEN, publication, upload};
use super::*;

const PLACE: &str = "/artifacts/book/playback-progress";

/// What the tests need: `book` has chapters, `song` has none, and `page` is read.
pub(crate) fn published(host: &Host, session: &str) {
    let track = upload(host, session, "book.mp3", "audio/mpeg", b"ID3book");
    let mut book = publication(session, "book", &track);
    book["payload"]["duration_ms"] = json!(600_000);
    book["payload"]["chapters"] = json!([
        {"title": "One", "start_ms": 0}, {"title": "Two", "start_ms": 300_000}
    ]);
    let song = publication(session, "song", &track);
    let page = json!({"session": session, "artifact_id": "page", "type": "document",
        "title": "Page", "payload": {"content": "# Page"}});
    for artifact in [book, song, page] {
        let (status, answer) = host.ask("POST", "/artifacts", Some(&artifact));
        assert_eq!(status, 201, "{answer}");
    }
}

fn put(host: &Host, path: &str, report: &Value) -> (u16, Value) {
    host.ask("PUT", path, Some(report))
}

/// The row of `book` in a list the Host answers.
fn listed(host: &Host, path: &str) -> Value {
    host.get(path)["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["artifact_id"] == "book")
        .cloned()
        .unwrap_or_else(|| panic!("no book in {path}"))
}

const LISTS: [&str; 3] = [
    "/artifacts",
    "/artifacts?representation=flat-v1",
    "/artifacts?representation=summary-v1",
];

fn shown_everywhere(host: &Host, progress: &Value) {
    assert_eq!(host.get(PLACE), json!({ "playback_progress": progress }));
    for path in ["/artifacts/book", "/artifacts/book?representation=flat-v1"] {
        assert_eq!(
            &host.get(path)["artifact"]["playback_progress"],
            progress,
            "{path}"
        );
    }
    for path in LISTS {
        assert_eq!(&listed(host, path)["playback_progress"], progress, "{path}");
    }
}

#[test]
fn a_place_is_shown_in_every_representation_and_outlives_the_host() {
    let place = Place::new("audio-progress");
    let host = place.start_with_token(TOKEN);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["audio_playback_progress"], 300);
    let author = host.new_agent("Audiobook publisher");
    published(&host, &author);

    // Nothing is kept yet: the row says nothing, the read says null. The lists are read
    // here, so that the ones below would show a cached answer.
    assert_eq!(host.get(PLACE), json!({ "playback_progress": null }));
    for path in LISTS {
        assert!(
            listed(&host, path).get("playback_progress").is_none(),
            "{path}"
        );
    }
    let before = host.get("/artifacts/book")["artifact"]["updated_at"].clone();

    let heard = host.listen_at(&format!("/events?token={TOKEN}"));
    // The event is sent once, to whoever listens then.
    wait_for("the stream to be open", || {
        !heard.lock().unwrap().is_empty()
    });
    let (status, answer) = put(
        &host,
        PLACE,
        &json!({"position_sec": 312.5, "duration_sec": 600, "chapter_index": 1, "updated_at_ms": 1000}),
    );
    assert_eq!(status, 200, "{answer}");
    let first = json!({"position_sec": 312.5, "duration_sec": 600.0, "chapter_index": 1,
        "updated_at_ms": 1000, "finished": false, "revision": 1});
    assert_eq!(
        answer,
        json!({ "playback_progress": first, "changed": true })
    );
    shown_everywhere(&host, &first);
    assert_eq!(
        host.get("/artifacts/book")["artifact"]["updated_at"],
        before
    );
    let events = || -> Vec<Value> {
        let heard = heard.lock().unwrap();
        let of_progress = |event: &&Value| event["type"] == "artifact-playback-progress";
        heard.iter().filter(of_progress).cloned().collect()
    };
    wait_for("the event of the new place", || events().len() == 1);
    let event = &events()[0];
    assert_eq!(event["artifact_id"], "book");
    assert_eq!(event["session"], author.as_str());
    assert_eq!(event["playback_progress"], first);

    // The next place replaces it whole, in lists that were just read too.
    let (_, answer) = put(&host, PLACE, &json!({"position_sec": 0, "finished": true}));
    let second = answer["playback_progress"].clone();
    assert!(second["updated_at_ms"].as_i64().unwrap() > 1000);
    assert_eq!(second["finished"], true);
    assert!(second["chapter_index"].is_null() && second["duration_sec"].is_null());
    shown_everywhere(&host, &second);

    let (status, answer) = put(
        &host,
        "/artifacts/song/playback-progress",
        &json!({"position_sec": 7}),
    );
    assert_eq!((status, &answer["changed"]), (200, &json!(true)));

    host.kill();
    let host = place.start_with_token(TOKEN);
    shown_everywhere(&host, &second);
    let song = host.get("/artifacts/song/playback-progress");
    assert_eq!(song["playback_progress"]["position_sec"], 7.0);
    // What was read back is what a later report is measured against.
    let (_, stale) = put(
        &host,
        PLACE,
        &json!({"position_sec": 1, "updated_at_ms": 2000}),
    );
    assert_eq!(
        stale,
        json!({ "playback_progress": second, "changed": false })
    );
}

#[test]
fn an_older_report_is_answered_with_the_place_that_stands() {
    let place = Place::new("audio-progress-order");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Audiobook publisher");
    published(&host, &author);
    let at = |position: i64, at: i64| json!({"position_sec": position, "updated_at_ms": at});
    let (_, newer) = put(&host, PLACE, &at(50, 2000));
    assert_eq!(newer["changed"], true);
    let (status, older) = put(&host, PLACE, &at(10, 1999));
    assert_eq!(status, 200);
    assert_eq!(older["changed"], false);
    assert_eq!(older["playback_progress"], newer["playback_progress"]);
    shown_everywhere(&host, &newer["playback_progress"]);

    // A device whose clock is far ahead does not keep the others out.
    let (_, ahead) = put(&host, PLACE, &at(60, 9_000_000_000_000_000));
    assert_eq!(ahead["playback_progress"]["position_sec"], 60.0);
    let stamped = ahead["playback_progress"]["updated_at_ms"]
        .as_i64()
        .unwrap();
    assert!(stamped < 9_000_000_000_000_000);
    let (_, live) = put(&host, PLACE, &json!({"position_sec": 61}));
    assert_eq!(live["playback_progress"]["position_sec"], 61.0);
}

#[test]
fn a_malformed_report_and_a_missing_or_silent_artifact_are_refused() {
    let place = Place::new("audio-progress-refused");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Audiobook publisher");
    published(&host, &author);
    for bad in [
        json!({}),
        json!([]),
        json!({"position_sec": -1}),
        json!({"position_sec": "12"}),
        json!({"position_sec": 1, "duration_sec": -1}),
        json!({"position_sec": 1, "chapter_index": -1}),
        json!({"position_sec": 1, "updated_at_ms": "now"}),
        json!({"position_sec": 1, "finished": "yes"}),
        json!({"position_sec": 1, "revision": 0}),
        json!({"position_sec": 1, "revision": 2}),
    ] {
        let (status, answer) = put(&host, PLACE, &bad);
        assert_eq!(status, 400, "{bad}: {answer}");
    }
    for raw in ["{\"position_sec\": NaN}", "{\"position_sec\": 1e999}", ""] {
        let answered = fetch(&host, TOKEN, "PUT", PLACE, &[], raw.as_bytes());
        assert_eq!(answered.status, 400, "{raw}: {}", answered.text());
    }
    assert_eq!(host.get(PLACE), json!({ "playback_progress": null }));

    let report = json!({"position_sec": 1});
    for (id, status) in [("page", 400), ("nowhere", 404)] {
        let path = format!("/artifacts/{id}/playback-progress");
        assert_eq!(put(&host, &path, &report).0, status, "PUT {id}");
        assert_eq!(host.ask("GET", &path, None).0, status, "GET {id}");
    }
    assert!(
        host.get("/artifacts/page")["artifact"]
            .get("playback_progress")
            .is_none()
    );
}

#[test]
fn neither_a_guest_nor_an_unnamed_agent_moves_the_place() {
    let place = Place::new("audio-progress-who");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Audiobook publisher");
    published(&host, &author);
    let (phone, _) = pair(&host, "Phone", "full");
    let (guest, _) = pair(&host, "Guest", "limited");
    let report = json!({"position_sec": 5});
    let tools = clarp_host::tool_token(TOKEN);
    assert_eq!(host.ask_as("", "PUT", PLACE, Some(&report)).0, 401);
    assert_eq!(host.ask_as(&guest, "PUT", PLACE, Some(&report)).0, 403);
    assert_eq!(host.ask_as(&tools, "PUT", PLACE, Some(&report)).0, 403);
    assert_eq!(host.get(PLACE), json!({ "playback_progress": null }));
    let (status, answer) = host.ask_as(&phone, "PUT", PLACE, Some(&report));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        host.ask_as(&phone, "GET", PLACE, None).1["playback_progress"],
        answer["playback_progress"]
    );
}

#[test]
fn a_bound_agents_audio_keeps_its_place_from_whoever_may_not_read_it() {
    let place = Place::new("audio-progress-bound");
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
    let (status, kept) = put(&host, PLACE, &json!({"position_sec": 33}));
    assert_eq!(status, 200, "{kept}");

    let elsewhere = [("X-Clarp-Peer", "elsewhere")];
    let whole = fetch(&host, TOKEN, "GET", "/artifacts/book", &elsewhere, b"");
    assert_eq!(whole.status, 403, "{}", whole.text());
    for (method, body) in [("GET", ""), ("PUT", "{\"position_sec\": 99}")] {
        let refused = fetch(&host, TOKEN, method, PLACE, &elsewhere, body.as_bytes());
        assert_eq!(refused.status, whole.status, "{method}: {}", refused.text());
        assert!(
            !refused.text().contains("position_sec"),
            "{}",
            refused.text()
        );
    }
    for path in LISTS {
        let list = fetch(&host, TOKEN, "GET", path, &elsewhere, b"");
        assert!(
            !list.text().contains("playback_progress"),
            "{path}: {}",
            list.text()
        );
    }
    assert_eq!(
        host.get(PLACE)["playback_progress"],
        kept["playback_progress"]
    );
    let heard = bound_privacy::heard_as(&host, &elsewhere, || {
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(put(&host, PLACE, &json!({"position_sec": 34})).0, 200);
    });
    assert!(heard.contains("200 OK"), "{heard}");
    assert!(!heard.contains("position_sec"), "{heard}");
}

#[test]
fn a_place_belongs_to_the_revision_that_was_played() {
    let place = Place::new("audio-progress-revision");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Audiobook publisher");
    published(&host, &author);
    let shows = |position: f64, finished: bool| {
        let alone = host.get(PLACE)["playback_progress"].clone();
        shown_everywhere(&host, &alone);
        assert_eq!(
            (&alone["position_sec"], &alone["finished"]),
            (&json!(position), &json!(finished))
        );
        alone
    };
    let change = |body: Value| {
        let (status, answer) = host.ask("PATCH", "/artifacts/book", Some(&body));
        assert_eq!(status, 200, "{answer}");
    };
    let next = |name: &str, seconds: i64| {
        let file = upload(
            &host,
            &author,
            name,
            "audio/mpeg",
            format!("ID3{name}").as_bytes(),
        );
        change(
            json!({ "payload": { "url": file["url"], "duration_ms": seconds * 1000,
                                    "chapters": [{ "title": "All", "start_ms": 0 }] } }),
        );
    };
    put(
        &host,
        PLACE,
        &json!({ "position_sec": 312.5, "chapter_index": 1 }),
    );
    change(json!({ "title": "A better title" }));
    assert_eq!(
        shows(312.5, false)["chapter_index"],
        1,
        "it plays what it played"
    );

    // The new recording ends before the place: it begins there from the start.
    next("short.mp3", 200);
    let begins = shows(0.0, false);
    assert!(begins["chapter_index"].is_null(), "{begins}");
    assert_eq!(begins["revision"], 1);
    // A device that has not noticed goes on in the old one, and moves nobody in the new one.
    let (_, still) = put(
        &host,
        PLACE,
        &json!({ "position_sec": 320, "chapter_index": 1 }),
    );
    assert_eq!(
        (
            &still["changed"],
            &still["playback_progress"]["position_sec"]
        ),
        (&json!(true), &json!(0.0))
    );
    shows(0.0, false);
    // One that says what it plays is taken at its word.
    let (_, heard) = put(&host, PLACE, &json!({ "position_sec": 150, "revision": 1 }));
    assert_eq!(heard["playback_progress"]["revision"], 1);
    shows(150.0, false);
    let (_, heard) = put(
        &host,
        PLACE,
        &json!({ "position_sec": 200, "finished": true }),
    );
    assert_eq!(heard["playback_progress"]["revision"], 3);
    shows(200.0, true);

    // Another title leaves it heard. Another recording is one nobody has heard.
    change(json!({ "title": "The best title" }));
    shows(200.0, true);
    next("long.mp3", 900);
    shows(0.0, false);
    // The one that was heard is brought back, and is heard as it was, after a restart too.
    let back = json!({ "revision": 3 });
    assert_eq!(
        host.ask("POST", "/artifacts/book/restore", Some(&back)).0,
        200
    );
    shows(200.0, true);
    host.kill();
    let host = place.start_with_token(TOKEN);
    let kept = host.get(PLACE)["playback_progress"].clone();
    assert_eq!(
        (&kept["position_sec"], &kept["revision"]),
        (&json!(200.0), &json!(3))
    );
}

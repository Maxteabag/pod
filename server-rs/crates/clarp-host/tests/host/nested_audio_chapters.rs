//! Chapters inside chapters (feature `nested_audio_chapters`): what plays stays one list, and a
//! heading without audio of its own stands beside it.

use super::audio_artifacts::{TOKEN, publication, upload};
use super::*;

const NOON: i64 = 1_700_000_000_000;

fn track(host: &Host, session: &str, name: &str) -> Value {
    let bytes = format!("ID3{name}");
    upload(host, session, name, "audio/mpeg", bytes.as_bytes())
}

fn made(host: &Host, artifact: &Value) -> Value {
    let (status, answer) = host.ask("POST", "/artifacts", Some(artifact));
    assert_eq!(status, 201, "{answer}");
    answer["artifact"].clone()
}

/// One field of every row of a list.
fn each(rows: &Value, key: &str) -> Vec<Value> {
    let rows = rows.as_array().unwrap();
    rows.iter().map(|row| row[key].clone()).collect()
}

/// A part, a chapter and two sub-chapters in one file, each with audio of its own.
fn principles(session: &str, asset: &Value) -> Value {
    let mut book = publication(session, "principles", asset);
    book["payload"]["duration_ms"] = json!(400_000);
    book["payload"]["chapters"] = json!([
        {"title": "Part II: Life Principles", "start_ms": 0, "duration_ms": 3_000, "children": [
            {"title": "1. Embrace Reality", "start_ms": 3_000, "duration_ms": 125_000, "children": [
                {"title": "Principle 1.1", "start_ms": 128_000, "duration_ms": 192_000},
                {"title": "Principle 1.2", "start_ms": 320_000, "duration_ms": 38_000}
            ]}
        ]},
        {"title": "Part III", "start_ms": 358_000, "duration_ms": 42_000}
    ]);
    book
}

/// Scenes in files of their own, under an act that has none.
fn play(session: &str, tracks: &[Value]) -> Value {
    let part = |title: &str, at: usize| {
        json!({"title": title, "start_ms": 0, "duration_ms": 10_000,
            "url": tracks[at]["url"], "mime_type": "audio/mpeg"})
    };
    let mut play = publication(session, "play", &tracks[0]);
    play["payload"]["chapters"] = json!([
        {"title": "Act I", "children": [
            {"title": "Scene 1", "children": [part("Part 1", 0), part("Part 2", 1)]},
            part("Scene 2", 2)
        ]}
    ]);
    play
}

#[test]
fn chapters_of_three_layers_play_as_one_list_in_every_representation() {
    let place = Place::new("nested-chapters");
    let host = place.start_with_token(TOKEN);
    let contract = &host.get("/server-info")["contract"];
    assert_eq!(contract["features"]["nested_audio_chapters"], 316);
    let author = host.new_agent("Audiobook publisher");
    let file = track(&host, &author, "principles.mp3");
    let book = made(&host, &principles(&author, &file));
    let chapters = &book["chapters"];
    assert_eq!(json!(each(chapters, "index")), json!([0, 1, 2, 3, 4]));
    assert_eq!(json!(each(chapters, "level")), json!([0, 1, 2, 2, 0]));
    assert_eq!(
        json!(each(chapters, "parent_index")),
        json!([null, 0, 1, 1, null])
    );
    assert_eq!(
        chapters[2],
        json!({"index": 2, "level": 2, "parent_index": 1, "title": "Principle 1.1",
            "start_ms": 128_000, "duration_ms": 192_000})
    );
    assert!(book.get("chapter_sections").is_none());

    // The same in the form of a list, and as it is read back.
    let mut listed = principles(&author, &file);
    listed["artifact_id"] = json!("listed");
    listed["payload"]["chapters"] = json!([
        {"title": "Part II: Life Principles", "start_ms": 0, "duration_ms": 3_000, "level": 0},
        {"title": "1. Embrace Reality", "start_ms": 3_000, "duration_ms": 125_000, "level": 1, "parent_index": 0},
        {"title": "Principle 1.1", "start_ms": 128_000, "duration_ms": 192_000, "level": 2},
        {"title": "Principle 1.2", "start_ms": 320_000, "duration_ms": 38_000, "level": 2, "parent_index": 1},
        {"title": "Part III", "start_ms": 358_000, "duration_ms": 42_000}
    ]);
    assert_eq!(&made(&host, &listed)["chapters"], chapters);
    listed["artifact_id"] = json!("read-back");
    listed["payload"] = book["payload"].clone();
    assert_eq!(&made(&host, &listed)["chapters"], chapters);

    let tracks = ["a.mp3", "b.mp3", "c.mp3"].map(|name| track(&host, &author, name));
    let play = made(&host, &play(&author, &tracks));
    // Whatever plays has its file: a client that knows no layers plays the three in order.
    assert_eq!(
        each(&play["chapters"], "url"),
        [&tracks[0]["url"], &tracks[1]["url"], &tracks[2]["url"]].map(Value::clone)
    );
    assert_eq!(play["duration_ms"], 30_000, "headings add nothing");
    assert_eq!(
        json!(each(&play["chapters"], "parent_section_index")),
        json!([1, 1, 0])
    );
    assert_eq!(
        play["chapter_sections"],
        json!([
            {"index": 0, "title": "Act I", "level": 0, "first_chapter_index": 0,
             "chapter_count": 3, "duration_ms": 30_000},
            {"index": 1, "title": "Scene 1", "level": 1, "parent_section_index": 0,
             "first_chapter_index": 0, "chapter_count": 2, "duration_ms": 20_000}
        ])
    );
    for path in [
        "/artifacts",
        "/artifacts?representation=flat-v1",
        "/artifacts?representation=summary-v1",
    ] {
        let list = host.get(path);
        let row = list["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["artifact_id"] == "play")
            .unwrap();
        assert_eq!(row["chapters"], play["chapters"], "{path}");
        assert_eq!(row["chapter_sections"], play["chapter_sections"], "{path}");
    }

    let leaf = json!({"title": "A", "start_ms": 0});
    let under = |child: &Value| json!({"title": "A", "start_ms": 0, "children": [child]});
    let mut bad = publication(&author, "bad", &file);
    for (chapters, says) in [
        (json!([under(&under(&under(&leaf)))]), "at most 3 layers"),
        (
            json!([{"title": "A", "start_ms": 0, "level": 3}]),
            "at most 3 layers",
        ),
        (
            json!([leaf, {"title": "B", "start_ms": 1, "level": 2}]),
            "no level 1",
        ),
        (
            json!([leaf, {"title": "B", "start_ms": 1, "level": 1, "parent_index": 7}]),
            "parent_index",
        ),
        (
            json!([{"title": "Act I", "is_section": true}]),
            "no chapter under it",
        ),
    ] {
        bad["payload"]["chapters"] = chapters;
        let (status, answer) = host.ask("POST", "/artifacts", Some(&bad));
        assert_eq!(status, 400, "{answer}");
        assert!(
            answer["error"].as_str().unwrap().contains(says),
            "{answer} does not say {says}"
        );
    }
}

#[test]
fn a_place_and_a_history_name_the_sub_chapter_that_played() {
    let place = Place::new("nested-chapters-heard");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Audiobook publisher");
    let file = track(&host, &author, "principles.mp3");
    made(&host, &principles(&author, &file));
    let tracks = ["a.mp3", "b.mp3", "c.mp3"].map(|name| track(&host, &author, name));
    made(&host, &play(&author, &tracks));

    let at = json!({"position_sec": 330, "duration_sec": 400, "chapter_index": 3});
    let progress = "/artifacts/principles/playback-progress";
    let (status, answer) = host.ask("PUT", progress, Some(&at));
    assert_eq!(status, 200, "{answer}");
    let row = &host.get("/artifacts/principles")["artifact"];
    let index = row["playback_progress"]["chapter_index"].as_u64().unwrap();
    assert_eq!(
        row["chapters"][usize::try_from(index).unwrap()]["title"],
        "Principle 1.2"
    );

    let report = |artifact: &str, chapter: Option<u32>, from: i64, to: i64| {
        let stretch = json!({"sessions": [{"session_id": format!("{artifact}-{from}-{to}-{chapter:?}")
                .replace(['(', ')'], ""),
            "chapter_index": chapter, "started_at_ms": NOON, "ended_at_ms": NOON + (to - from),
            "position_start_ms": from, "position_end_ms": to, "listened_ms": to - from}]});
        let path = format!("/artifacts/{artifact}/playback-history");
        let (status, answer) = host.ask("PUT", &path, Some(&stretch));
        assert_eq!(status, 200, "{answer}");
        host.get(&format!(
            "/artifacts/playback-history?artifact_id={artifact}"
        ))
    };
    // The Host finds the innermost chapter where the device does not name one.
    let heard = report("principles", None, 128_000, 320_000);
    assert_eq!(heard["sessions"][0]["chapter_index"], 2);
    assert_eq!(heard["sessions"][0]["chapter_title"], "Principle 1.1");
    let coverage = &heard["coverage"][0];
    assert_eq!(coverage["duration_ms"], 400_000);
    assert_eq!(coverage["heard_percent"], 48.0);
    assert_eq!(coverage["chapter_count"], 5);
    assert_eq!(coverage["chapters_completed"], 1);

    report("play", Some(0), 0, 10_000);
    report("play", Some(1), 0, 10_000);
    let heard = report("play", Some(2), 0, 10_000);
    let coverage = &heard["coverage"][0];
    assert_eq!(coverage["chapter_count"], 3, "a heading is not listened to");
    assert_eq!(coverage["completed"], true);
    assert_eq!(coverage["heard_percent"], 100.0);

    // Headings put into a book leave the user where they are.
    let grouped = json!({"payload": {"chapters": [{"title": "Life", "children": [
        {"title": "Opening", "start_ms": 0, "duration_ms": 3_000},
        {"title": "1. Embrace Reality", "start_ms": 3_000, "duration_ms": 125_000},
        {"title": "Principle 1.1", "start_ms": 128_000, "duration_ms": 192_000},
        {"title": "Principle 1.2", "start_ms": 320_000, "duration_ms": 38_000},
        {"title": "Part III", "start_ms": 358_000, "duration_ms": 42_000}
    ]}]}});
    let (status, answer) = host.ask("PATCH", "/artifacts/principles", Some(&grouped));
    assert_eq!(status, 200, "{answer}");
    let row = &answer["artifact"];
    assert_eq!(row["chapter_sections"][0]["title"], "Life");
    assert_eq!(row["playback_progress"]["chapter_index"], 3);
    assert_eq!(row["chapters"][3]["title"], "Principle 1.2");
}

#[test]
fn the_user_and_the_maker_regroup_a_book_and_nobody_else() {
    let place = Place::new("nested-chapters-edit");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Audiobook publisher");
    let other = host.new_agent("Someone else");
    for session in [&author, &other] {
        host.send(session, "hello", &format!("first-{session}"));
        wait_for("the first turn", || host.state(session) == "done");
    }
    let tracks = ["a.mp3", "b.mp3", "c.mp3"].map(|name| track(&host, &author, name));
    let first = made(&host, &play(&author, &tracks));
    let path = "/artifacts/play";
    let scene = |title: &str, at: usize, level: u64| json!({"title": title, "start_ms": 0, "duration_ms": 10_000, "level": level, "url": tracks[at]["url"]});
    let patch = |chapters: Value| json!({"payload": {"chapters": chapters}});

    // The user, from the device in their hand: a part that plays, with one under it.
    let (phone, _) = pair(&host, "Phone", "full");
    let regrouped = patch(json!([
        scene("One", 0, 0),
        scene("Two", 1, 1),
        scene("Three", 2, 0)
    ]));
    let checked = format!("{path}?validate_only=1");
    let (status, answer) = host.ask_as(&phone, "PATCH", &checked, Some(&regrouped));
    assert_eq!((status, &answer), (200, &json!({"valid": true})));
    assert_eq!(
        host.get(path)["artifact"]["chapters"],
        first["chapters"],
        "only checked"
    );
    let (status, answer) = host.ask_as(&phone, "PATCH", path, Some(&regrouped));
    assert_eq!(status, 200, "{answer}");
    let row = &answer["artifact"];
    assert_eq!(json!(each(&row["chapters"], "level")), json!([0, 1, 0]));
    assert_eq!(row["chapters"][1]["parent_index"], 0);
    assert!(
        row.get("chapter_sections").is_none(),
        "gone with the old chapters"
    );
    assert_eq!(row["url"], first["url"]);
    assert_eq!(row["duration_ms"], 30_000);

    // The agent that made it, in its turn; the kept form reads back as itself.
    let as_agent = |session: &str, body: &Value| {
        let turn =
            bound_privacy::first_turn_token(&place, &bound_privacy::agent_id(&host, session));
        let headers = [
            ("Content-Type", "application/json"),
            ("X-Clarp-Turn", turn.as_str()),
        ];
        let body = body.to_string();
        fetch(&host, TOKEN, "PATCH", path, &headers, body.as_bytes()).status
    };
    let kept = json!({"payload_patch": {
        "chapters": first["chapters"], "chapter_sections": first["chapter_sections"]
    }});
    assert_eq!(as_agent(&author, &kept), 200);
    let row = host.get(path)["artifact"].clone();
    assert_eq!(row["chapters"], first["chapters"]);
    assert_eq!(row["chapter_sections"], first["chapter_sections"]);
    assert_eq!(as_agent(&other, &regrouped), 403);
    let (guest, _) = pair(&host, "Guest", "limited");
    for token in [guest, clarp_host::tool_token(TOKEN)] {
        let (status, answer) = host.ask_as(&token, "PATCH", path, Some(&regrouped));
        assert_eq!(status, 403, "{answer}");
    }

    // What was published stays: its files, and a file for every chapter that had one.
    let foreign = track(&host, &other, "foreign.mp3");
    let mut lost = scene("One", 0, 0);
    lost.as_object_mut().unwrap().remove("url");
    let mut taken = scene("One", 0, 0);
    taken["url"] = foreign["url"].clone();
    for bad in [
        json!({"payload": {"url": tracks[1]["url"]}}),
        json!({"payload": {"mime_type": "audio/aac"}}),
        json!({"chapters": []}),
        patch(json!([lost, scene("Two", 1, 0)])),
        patch(json!([taken])),
        patch(json!([scene("One", 0, 0), scene("Two", 1, 2)])),
        // The headings of the old chapters do not stand at new ones by themselves.
        patch(json!([scene("One", 0, 1)])),
    ] {
        let (status, answer) = host.ask("PATCH", path, Some(&bad));
        assert_eq!(status, 400, "{bad}: {answer}");
    }
    assert_eq!(host.get(path)["artifact"]["chapters"], first["chapters"]);
    let (status, _) = host.ask("PATCH", "/artifacts/nowhere", Some(&regrouped));
    assert_eq!(status, 404);

    // From a file, as an agent does it with its tool.
    let file = place.root.join("chapters.json");
    let tree = json!([{"title": "Act I", "children": [scene("One", 0, 1), scene("Two", 1, 1), scene("Three", 2, 1)]}]);
    std::fs::write(&file, tree.to_string()).unwrap();
    let run = |id: &str| {
        let argv = ["pod-agent-artifacts", "chapters", id, "chapters.json"];
        tool(&host, &place.root, None, &argv)
    };
    let (exit, out, err) = run("play");
    assert_eq!(exit, 0, "{out} {err}");
    let shown: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(shown["chapter_sections"][0]["chapter_count"], 3);
    std::fs::write(&file, shown["payload"].to_string()).unwrap();
    let (exit, out, err) = run("play");
    assert_eq!(exit, 0, "{out} {err}");
    let again: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(again["chapters"], shown["chapters"]);
    assert_eq!(again["chapter_sections"], shown["chapter_sections"]);
    assert_ne!(run("nowhere").0, 0);
}

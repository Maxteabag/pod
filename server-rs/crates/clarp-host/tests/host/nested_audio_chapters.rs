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

    // An agent, in its turn; the kept form reads back as itself.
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
    // Another agent may change it in its own name; no agent without the proof of its turn.
    assert_eq!(as_agent(&other, &kept), 200);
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

fn picture(host: &Host, session: &str, name: &str) -> Value {
    let bytes = [b"\x89PNG\r\n\x1a\n".as_slice(), name.as_bytes()].concat();
    upload(host, session, name, "image/png", &bytes)["url"].clone()
}

const FAR: &str = "https://example.org/pictures/far.png";

/// Two packs in one file: a heading and a chapter under it with pictures, and one without.
fn packs(near: &Value) -> Value {
    json!([
        {"title": "Sleep", "thumbnail_url": near, "children": [
            {"title": "Deep rest", "start_ms": 0, "duration_ms": 1_000, "thumbnail_url": format!("  {FAR} ")},
            {"title": "Slow breath", "start_ms": 1_000, "duration_ms": 1_000, "thumbnail_url": null}
        ]},
        {"title": "Focus", "thumbnail_url": FAR, "children": [
            {"title": "Clear desk", "start_ms": 2_000, "duration_ms": 1_000, "thumbnail_url": near},
            {"title": "One thing", "start_ms": 3_000, "duration_ms": 1_000, "thumbnail_url": " "}
        ]}
    ])
}

#[test]
fn chapters_and_headings_keep_pictures_of_their_own_in_every_form() {
    let place = Place::new("chapter-pictures");
    let host = place.start_with_token(TOKEN);
    let contract = &host.get("/server-info")["contract"];
    assert_eq!(contract["features"]["audio_chapter_thumbnails"], 317);
    let author = host.new_agent("Visualization publisher");
    let file = track(&host, &author, "packs.mp3");
    let near = picture(&host, &author, "near.png");
    let publish = |id: &str, payload: Value| {
        let mut book = publication(&author, id, &file);
        for (key, value) in payload.as_object().unwrap() {
            book["payload"][key] = value.clone();
        }
        made(&host, &book)
    };

    let tree = publish("tree", json!({"chapters": packs(&near)}));
    assert_eq!(
        json!(each(&tree["chapters"], "thumbnail_url")),
        json!([FAR, null, near, null])
    );
    assert_eq!(
        json!(each(&tree["chapter_sections"], "thumbnail_url")),
        json!([near, FAR])
    );
    for without in [1, 3] {
        assert!(tree["chapters"][without].get("thumbnail_url").is_none());
    }

    let mut rows = Vec::new();
    for pack in packs(&near).as_array().unwrap() {
        let mut heading = pack.clone();
        let children = heading.as_object_mut().unwrap().remove("children").unwrap();
        heading["is_section"] = json!(true);
        rows.push(heading);
        for child in children.as_array().unwrap() {
            let mut child = child.clone();
            child["level"] = json!(1);
            rows.push(child);
        }
    }
    let listed = publish("listed", json!({"chapters": rows}));
    let kept = publish(
        "kept",
        json!({"chapters": tree["chapters"], "chapter_sections": tree["chapter_sections"]}),
    );
    for book in [&tree, &listed, &kept] {
        for key in ["chapters", "chapter_sections"] {
            assert_eq!(book[key], tree[key]);
            assert_eq!(book["payload"][key], tree[key]);
        }
    }
    for path in [
        "/artifacts",
        "/artifacts?representation=flat-v1",
        "/artifacts?representation=summary-v1",
    ] {
        let list = host.get(path);
        let mut found = list["artifacts"].as_array().unwrap().iter();
        let row = found.find(|row| row["artifact_id"] == "tree").unwrap();
        for key in ["chapters", "chapter_sections"] {
            assert_eq!(row[key], tree[key], "{path}");
        }
    }

    // A part with audio of its own is a chapter, and a book without layers has pictures too.
    let mut flat = principles(&author, &file);
    flat["payload"]["chapters"][0]["thumbnail_url"] = near.clone();
    let part = made(&host, &flat);
    assert_eq!(part["chapters"][0]["thumbnail_url"], near);
    assert!(part.get("chapter_sections").is_none());
    let plain = json!([{"title": "One", "start_ms": 0, "thumbnail_url": near}]);
    let plain = publish("plain", json!({"chapters": plain}));
    assert_eq!(
        plain["chapters"],
        json!([{"index": 0, "title": "One", "start_ms": 0, "thumbnail_url": near}])
    );
}

#[test]
fn a_picture_of_a_chapter_or_a_heading_is_changed_and_taken_away() {
    let place = Place::new("chapter-pictures-edit");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Visualization publisher");
    let file = track(&host, &author, "packs.mp3");
    let near = picture(&host, &author, "near.png");
    let other = picture(&host, &author, "other.png");
    let mut book = publication(&author, "packs", &file);
    book["payload"]["chapters"] = packs(&near);
    let first = made(&host, &book);

    let path = "/artifacts/packs";
    let change = |chapters: &Value, sections: &Value| {
        let body = json!({"payload": {"chapters": chapters, "chapter_sections": sections}});
        let (status, answer) = host.ask("PATCH", path, Some(&body));
        assert_eq!(status, 200, "{answer}");
        let row = host.get(path)["artifact"].clone();
        assert_eq!(answer["artifact"]["chapters"], row["chapters"]);
        assert_eq!(answer["artifact"]["payload"], row["payload"]);
        row
    };
    let (mut chapters, mut sections) =
        (first["chapters"].clone(), first["chapter_sections"].clone());
    chapters[1]["thumbnail_url"] = other.clone();
    sections[0]["thumbnail_url"] = other.clone();
    let row = change(&chapters, &sections);
    assert_eq!(row["chapters"], chapters);
    assert_eq!(row["chapter_sections"], sections);

    // A change of something else leaves them.
    let author_only = json!({"payload": {"author": "Peter"}});
    let (status, answer) = host.ask("PATCH", path, Some(&author_only));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["artifact"]["chapters"], chapters);
    assert_eq!(answer["artifact"]["chapter_sections"], sections);

    chapters[0]["thumbnail_url"] = json!(null);
    chapters[1].as_object_mut().unwrap().remove("thumbnail_url");
    sections[0]["thumbnail_url"] = json!("");
    let row = change(&chapters, &sections);
    for cleared in [
        &row["chapters"][0],
        &row["chapters"][1],
        &row["chapter_sections"][0],
    ] {
        assert!(cleared.get("thumbnail_url").is_none(), "{cleared}");
    }
    assert_eq!(row["chapters"][2]["thumbnail_url"], near);
    assert_eq!(row["chapter_sections"][1]["thumbnail_url"], FAR);

    // The agent's tool takes them from a file.
    std::fs::write(place.root.join("chapters.json"), packs(&other).to_string()).unwrap();
    let argv = ["pod-agent-artifacts", "chapters", "packs", "chapters.json"];
    let (exit, out, err) = tool(&host, &place.root, None, &argv);
    assert_eq!(exit, 0, "{out} {err}");
    let shown: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(shown["chapter_sections"][0]["thumbnail_url"], other);
    assert_eq!(shown["chapters"][2]["thumbnail_url"], other);
}

#[test]
fn a_picture_that_is_not_safe_or_not_published_is_refused_by_its_row() {
    let place = Place::new("chapter-pictures-refused");
    let host = place.start_with_token(TOKEN);
    let author = host.new_agent("Visualization publisher");
    let stranger = host.new_agent("Someone else");
    let file = track(&host, &author, "packs.mp3");
    let near = picture(&host, &author, "near.png");
    let foreign = picture(&host, &stranger, "foreign.png");
    let mut book = publication(&author, "packs", &file);
    book["payload"]["chapters"] = packs(&near);
    let first = made(&host, &book);

    for bad in [
        json!("javascript:alert(1)"),
        json!("http://example.org/a.png"),
        json!("//example.org/a.png"),
        json!("https://name:word@example.org/a.png"),
        json!("data:image/png;base64,AAAA"),
        json!("/media/asset_missing"),
        json!("/media/../secret"),
        json!("/server-info"),
        json!(12),
        json!({"url": near}),
        file["url"].clone(),
        foreign,
    ] {
        let mut on_heading = packs(&near);
        on_heading[1]["thumbnail_url"] = bad.clone();
        let mut on_child = packs(&near);
        on_child[1]["children"][0]["thumbnail_url"] = bad.clone();
        let mut chapters = first["chapters"].clone();
        chapters[2]["thumbnail_url"] = bad.clone();
        let mut sections = first["chapter_sections"].clone();
        sections[1]["thumbnail_url"] = bad.clone();
        for (payload, row) in [
            (json!({"chapters": on_heading}), "chapters[1]"),
            (json!({"chapters": on_child}), "chapters[1].children[0]"),
            (
                json!({"chapters": chapters, "chapter_sections": first["chapter_sections"]}),
                "chapters[2]",
            ),
            (
                json!({"chapters": first["chapters"], "chapter_sections": sections}),
                "chapter_sections[1]",
            ),
        ] {
            let mut anew = publication(&author, "refused", &file);
            for (key, value) in payload.as_object().unwrap() {
                anew["payload"][key] = value.clone();
            }
            let patch = json!({"payload": payload});
            for (method, path, body) in [
                ("POST", "/artifacts", &anew),
                ("PATCH", "/artifacts/packs", &patch),
            ] {
                let (status, answer) = host.ask(method, path, Some(body));
                assert_eq!(status, 400, "{method} {bad}: {answer}");
                let says = format!("payload {row}.thumbnail_url must ");
                let error = answer["error"].as_str().unwrap();
                assert!(error.starts_with(&says), "{error:?} is not of {row}");
            }
        }
    }
    let row = host.get("/artifacts/packs")["artifact"].clone();
    assert_eq!(row["payload"], first["payload"]);
}

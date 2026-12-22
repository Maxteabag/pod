use super::*;

pub(super) const TOKEN: &str = "chapter-test";

pub(super) fn upload(host: &Host, session: &str, name: &str, mime: &str, bytes: &[u8]) -> Value {
    let response = fetch(
        host,
        TOKEN,
        "POST",
        "/media",
        &[
            ("X-Session", session),
            ("Content-Type", mime),
            ("X-File-Name", name),
        ],
        bytes,
    );
    assert_eq!(response.status, 200, "{}", response.text());
    serde_json::from_slice(&response.body).unwrap()
}

pub(super) fn publication(session: &str, id: &str, asset: &Value) -> Value {
    json!({
        "session": session, "artifact_id": id, "type": "audio", "title": "Test audiobook",
        "payload": {"url": asset["url"], "mime_type": asset["mime_type"], "file_name": asset["file_name"]}
    })
}

#[test]
fn artifact_audio_chapters_are_normalized_owned_and_projected() {
    let place = Place::new("audio-artifacts");
    let host = place.start_with_token(TOKEN);
    let contract = &host.get("/server-info")["contract"];
    assert_eq!(contract["host"], clarp_host::edge::HOST_CONTRACT);
    assert_eq!(contract["features"]["audio_chapters"], 269);
    let author = host.new_agent("Audiobook publisher");
    let other = host.new_agent("Other publisher");
    let first = upload(&host, &author, "first.mp3", "audio/mpeg", b"ID3first-track");
    let second = upload(
        &host,
        &author,
        "second.mp3",
        "audio/mpeg",
        b"ID3second-track",
    );
    let foreign = upload(
        &host,
        &other,
        "foreign.mp3",
        "audio/mpeg",
        b"ID3foreign-track",
    );
    let text = upload(&host, &author, "note.txt", "text/plain", b"Hello");
    let mut single = publication(&author, "single-audio", &first);
    single["payload"]["duration_ms"] = json!(10_500);
    single["payload"]["author"] = json!("Roger Love");
    single["payload"]["thumbnail_url"] = json!("/media/cover");
    single["payload"]["chapters"] = json!([
        {"index": 44, "title": "  Intro  ", "start_ms": 0, "end_ms": 500},
        {"title": "Lesson", "start_ms": 500, "duration_ms": 10_000}
    ]);
    let (status, answer) = host.ask("POST", "/artifacts", Some(&single));
    assert_eq!(status, 201, "{answer}");
    let single_row = &answer["artifact"];
    assert_eq!(single_row["author"], "Roger Love");
    assert_eq!(single_row["thumbnail_url"], "/media/cover");
    assert_eq!(single_row["chapters"], single_row["payload"]["chapters"]);
    assert_eq!(
        single_row["chapters"][0],
        json!({
            "index": 0, "title": "Intro", "start_ms": 0, "end_ms": 500, "duration_ms": 500
        })
    );
    assert_eq!(single_row["chapters"][1]["index"], 1);

    let mut multi = publication(&author, "multi-audio", &first);
    multi["payload"]["chapters"] = json!([
        {"title": "Intro", "start_ms": 0, "end_ms": 500, "url": first["url"]},
        {"title": "Lesson", "start_ms": 100, "end_ms": 2100, "url": second["url"],
         "mime_type": second["mime_type"], "file_name": second["file_name"]}
    ]);
    let (status, answer) = host.ask("POST", "/artifacts", Some(&multi));
    assert_eq!(status, 201, "{answer}");
    let multi_row = &answer["artifact"];
    assert_eq!(multi_row["duration_ms"], 2500);
    assert_eq!(multi_row["chapters"][1]["duration_ms"], 2000);
    assert_eq!(multi_row["chapters"][1]["url"], second["url"]);
    assert_eq!(multi_row["chapters"], multi_row["payload"]["chapters"]);
    assert!(multi_row.get("author").is_none());

    for endpoint in ["/artifacts", "/artifacts?representation=summary-v1"] {
        let list = host.get(endpoint);
        let rows = list["artifacts"].as_array().unwrap();
        for expected in [single_row, multi_row] {
            let row = rows
                .iter()
                .find(|row| row["artifact_id"] == expected["artifact_id"])
                .unwrap();
            assert_eq!(row["chapters"], expected["chapters"]);
            assert_eq!(row["author"], expected["author"]);
            if endpoint == "/artifacts" {
                assert_eq!(row["payload"]["chapters"], expected["chapters"]);
            }
        }
    }
    let opened = host.get("/artifacts/multi-audio");
    assert_eq!(opened["artifact"]["chapters"], multi_row["chapters"]);

    let mut invalid = publication(&author, "bad-audio", &first);
    invalid["payload"]["duration_ms"] = json!(100);
    for bad in [
        json!(null),
        json!({}),
        json!([{}]),
        json!([{"title": " ", "start_ms": 0}]),
        json!([{"title": "x".repeat(241), "start_ms": 0}]),
        json!([{"title": "A", "start_ms": -1}]),
        json!([{"title": "A", "start_ms": 1.0}]),
        json!([{"title": "A", "start_ms": 9_007_199_254_740_992_i64}]),
        json!([{"title": "A", "start_ms": 10, "end_ms": 9}]),
        json!([{"title": "A", "start_ms": 0, "duration_ms": -1}]),
        json!([{"title": "A", "start_ms": 0, "url": 12}]),
        json!([{"title": "A", "start_ms": 0, "mime_type": "video/mp4"}]),
        json!([{"title": "A", "start_ms": 0, "file_name": "x".repeat(261)}]),
        json!([{"title": "A", "start_ms": 0, "url": "https://example.invalid/track.mp3"}]),
        json!([{"title": "A", "start_ms": 0, "url": "/media/../secret"}]),
        json!([{"title": "A", "start_ms": 0, "url": foreign["url"]}]),
        json!([{"title": "A", "start_ms": 0, "url": text["url"]}]),
        json!([{"title": "A", "start_ms": 0, "url": first["url"], "mime_type": "audio/aac"}]),
        json!(vec![json!({"title": "A", "start_ms": 0}); 501]),
    ] {
        invalid["payload"]["chapters"] = bad;
        let (status, answer) = host.ask("POST", "/artifacts", Some(&invalid));
        assert_eq!(status, 400, "{invalid}: {answer}");
    }
    let bad_patch = json!({"payload_patch": {"chapters": [{"title": "A", "start_ms": 0, "url": foreign["url"]}]}});
    assert_eq!(
        host.ask("POST", "/artifacts/multi-audio", Some(&bad_patch))
            .0,
        400
    );
    assert_eq!(
        host.get("/artifacts/multi-audio")["artifact"]["chapters"],
        multi_row["chapters"]
    );

    let mut large = publication(&author, "large-audio", &first);
    large["payload"]["chapters"] = json!(vec![
        json!({"title": "x".repeat(240), "start_ms": 0, "duration_ms": 10, "url": first["url"]});
        500
    ]);
    let (status, answer) = host.ask("POST", "/artifacts", Some(&large));
    assert_eq!(status, 201);
    assert_eq!(answer["artifact"]["chapters"][499]["index"], 499);
    assert_eq!(answer["artifact"]["duration_ms"], 5000);

    let changed = host.post(
        "/artifacts/multi-audio",
        json!({
            "payload_patch": {"chapters": [], "author": ""}
        }),
    );
    assert!(changed["artifact"].get("chapters").is_none());
    assert!(changed["artifact"].get("author").is_none());
    assert_eq!(changed["artifact"]["payload"]["chapters"], json!([]));
}

#[test]
fn artifact_audio_extracts_embedded_m4b_chapters_when_omitted() {
    let place = Place::new("audio-artifact-probe");
    for program in ["ffmpeg", "ffprobe"] {
        if clarp_sealed::command(program, sealed::sealed(&[], &place.root, &[]))
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("Skipping embedded chapter fixture: {program} unavailable");
            return;
        }
    }
    let metadata = place.root.join("chapters.ffmeta");
    std::fs::write(
        &metadata,
        concat!(
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=Welcome\n",
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=Listening\n"
        ),
    )
    .unwrap();
    let audio = place.root.join("audiobook.m4b");
    let encoded = clarp_sealed::command("ffmpeg", sealed::sealed(&[], &place.root, &[]))
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-i",
        ])
        .arg(&metadata)
        .args(["-map_chapters", "1", "-c:a", "aac", "-f", "mp4"])
        .arg(&audio)
        .output()
        .unwrap();
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    let bytes = std::fs::read(audio).unwrap();
    let host = place.start_with_token(TOKEN);
    let session = host.new_agent("M4B publisher");
    let asset = upload(&host, &session, "audiobook.m4b", "audio/x-m4b", &bytes);
    assert_eq!(asset["mime_type"], "audio/mp4");
    let generic = upload(
        &host,
        &session,
        "generic.m4b",
        "application/octet-stream",
        &bytes,
    );
    assert_eq!(generic["mime_type"], "audio/mp4");

    let (status, answer) = host.ask(
        "POST",
        "/artifacts",
        Some(&publication(&session, "embedded-audio", &asset)),
    );
    assert_eq!(status, 201, "{answer}");
    let row = &answer["artifact"];
    assert_eq!(
        row["chapters"],
        json!([
            {"index": 0, "title": "Welcome", "start_ms": 0, "end_ms": 500, "duration_ms": 500},
            {"index": 1, "title": "Listening", "start_ms": 500, "end_ms": 1000, "duration_ms": 500}
        ]),
        "{row}"
    );
    assert_eq!(row["chapters"], row["payload"]["chapters"]);
    let mut explicit = publication(&session, "explicit-audio", &asset);
    explicit["payload"]["chapters"] = json!([]);
    let (status, answer) = host.ask("POST", "/artifacts", Some(&explicit));
    assert_eq!(status, 201, "{answer}");
    assert!(answer["artifact"].get("chapters").is_none());
    assert_eq!(answer["artifact"]["payload"]["chapters"], json!([]));
}

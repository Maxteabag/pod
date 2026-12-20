use super::*;

const OWNER: &str = "recordings-owner";

#[test]
fn recordings_round_trip_through_agent_and_module_toggle() {
    let place = Place::new("recordings-round-trip");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["recordings"], 277);
    assert!(
        info["modules"]
            .as_array()
            .unwrap()
            .contains(&json!("recordings"))
    );
    assert_eq!(host.ask_as("", "GET", "/recordings", None).0, 401);
    let token = clarp_host::tool_token(OWNER);
    let h = [
        ("Content-Type", "audio/mp4"),
        ("X-Filename", "sample.m4a"),
        ("X-Recording-Title", "Warm%20up"),
        ("X-Recording-Tags", "voice,singing"),
        ("X-Recording-Duration-Ms", "1234"),
        ("X-Recording-Device", "Phone"),
        ("X-Upload-Id", "unique"),
    ];
    let upload = || fetch(&host, OWNER, "POST", "/recordings", &h, b"0123456789");
    let first = upload();
    assert_eq!(first.status, 201, "{}", first.text());
    let r: Value = serde_json::from_slice(&first.body).unwrap();
    let id = r["id"].as_str().unwrap();
    let path = r["file_path"].as_str().unwrap();
    let item = format!("/recordings/{id}");
    let audio = format!("{item}/audio");

    assert_eq!(r["title"], "Warm up");
    assert_audio_only(&r);
    assert_eq!(info["contract"]["features"]["recordings_audio_only"], 278);
    assert_eq!(host.ask("GET", &format!("{item}/transcript"), None).0, 404);
    assert_eq!(host.ask("POST", &format!("{item}/transcribe"), None).0, 404);
    assert_eq!(r["duration_ms"], 1234);
    assert_eq!(std::fs::read(path).unwrap(), b"0123456789");
    let retry = upload();
    assert_eq!(retry.status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&retry.body).unwrap()["id"],
        id
    );
    for q in ["warm", "SING", "sample.m4a", id] {
        let (status, page) = host.ask_as(
            &token,
            "GET",
            &format!("/recordings?q={q}&tag=singing&limit=1"),
            None,
        );
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["total"], 1, "{q} {page}");
        assert_eq!(page["recordings"][0]["id"], id);
    }
    assert_eq!(host.get("/recordings?offset=1")["recordings"], json!([]));
    let partial = fetch(&host, &token, "GET", &audio, &[("Range", "bytes=2-5")], &[]);
    assert_eq!(partial.status, 206, "{}", partial.text());
    assert_eq!(partial.header("accept-ranges"), "bytes");
    assert_eq!(partial.header("content-range"), "bytes 2-5/10");
    assert_eq!(partial.header("content-type"), "audio/mp4");
    assert_eq!(partial.body, b"2345");
    assert_eq!(
        fetch(&host, OWNER, "GET", &audio, &[("Range", "bytes=-2")], &[]).body,
        b"89"
    );
    assert_eq!(
        fetch(&host, OWNER, "GET", &audio, &[("Range", "bytes=20-")], &[]).status,
        416
    );
    let bin = place.root.join("bin");
    let tools = place.root.join("tools");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_clarp-host"), bin.join("clarp-host")).unwrap();
    let wrapper = tools.join("pod-recordings");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/pod-recordings"),
        &wrapper,
    )
    .unwrap();
    let run = |args: &[&str]| {
        place
            .command(&wrapper)
            .env("POD_TOOL_TOKEN", &token)
            .env("POD_HOST_ADDR", &host.address)
            .args(args)
            .ended()
    };
    let cli = |args: &[&str]| {
        let out = run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    assert_eq!(cli(&["latest", "--path"]), path);
    assert_eq!(cli(&["path", id]), path);
    for args in [vec!["latest", "--json"], vec!["get", id, "--json"]] {
        assert_eq!(serde_json::from_str::<Value>(&cli(&args)).unwrap(), r);
    }
    assert!(!cli(&["--help"]).contains("transcri"));
    for args in [
        ["latest", "--transcript"],
        ["transcript", id],
        ["transcribe", id],
    ] {
        assert!(!run(&args).status.success(), "{args:?}");
    }
    cli(&["rename", id, "Take two"]);
    cli(&["notes", id, "rehearsal"]);
    cli(&["tag", id, "studio,live"]);
    assert_eq!(host.get(&item)["title"], "Take two");
    let results: Value = serde_json::from_str(&cli(&[
        "list",
        "--limit",
        "1",
        "--search",
        "rehearsal",
        "--tag",
        "live",
        "--json",
    ]))
    .unwrap();
    assert_eq!(results["recordings"][0]["id"], id);
    assert_eq!(results["recordings"][0]["notes"], "rehearsal");
    assert_eq!(results["recordings"][0]["tags"], json!(["studio", "live"]));
    assert_audio_only(&results["recordings"][0]);
    cli(&["delete", id]);
    assert!(!std::path::Path::new(path).exists());
    assert_eq!(host.ask("GET", &item, None).0, 404);
    assert_eq!(host.get("/recordings")["total"], 0);
    host.post("/modules/recordings/disable", json!({}));
    host.kill();
    let host = place.start_with_token(OWNER);
    assert_eq!(host.ask("GET", "/recordings", None).0, 404);
    assert!(host.get("/server-info")["contract"]["features"]["recordings"].is_null());
    assert!(host.get("/server-info")["contract"]["features"]["recordings_audio_only"].is_null());
    assert_ne!(
        tool(&host, &place.root, None, &["pod-recordings", "list"]).0,
        0
    );
    host.post("/modules/recordings/enable", json!({}));
    host.kill();
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/recordings")["total"], 0);
}

#[test]
fn recordings_import_completed_uploads_and_preserve_them_across_restart() {
    let place = Place::new("recordings-import");
    let host = place.start_with_token(OWNER);
    let uploaded = fetch(
        &host,
        OWNER,
        "POST",
        "/upload",
        &[
            ("X-File-Name", "sound.wav"),
            ("X-Upload-Id", "receipt"),
            ("Content-Type", "audio/wav"),
        ],
        b"audio",
    );
    assert_eq!(uploaded.status, 200, "{}", uploaded.text());
    let upload: Value = serde_json::from_slice(&uploaded.body).unwrap();
    let data = json!({"upload_id":"receipt","notes":"recorded","tags":["tag"]});
    let (code, r) = host.ask("POST", "/recordings", Some(&data));
    assert_eq!(code, 201, "{r}");
    assert_eq!(r["size_bytes"], 5);
    assert_ne!(r["file_path"], upload["path"]);
    assert_eq!(host.ask("POST", "/recordings", Some(&data)).0, 200);
    let by_path = json!({"path":upload["path"],"client_id":"by-path"});
    assert_eq!(host.ask("POST", "/recordings", Some(&by_path)).0, 201);
    assert_eq!(host.ask("POST", "/recordings", Some(&by_path)).0, 200);
    assert_eq!(
        host.ask("POST", "/recordings", Some(&json!({"path":r["file_path"]})))
            .0,
        400
    );
    host.kill();
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/recordings")["total"], 2);
    assert_eq!(
        host.ask("POST", "/recordings", Some(&data)).1["id"],
        r["id"]
    );
    let url = r["audio_url"].as_str().unwrap();
    assert_eq!(fetch(&host, OWNER, "GET", url, &[], &[]).body, b"audio");
    let item = url.strip_suffix("/audio").unwrap();
    assert_eq!(
        host.ask("PATCH", item, Some(&json!({"notes":"edited"}))).1["notes"],
        "edited"
    );
    assert_eq!(host.ask("DELETE", item, None).0, 200);
    assert!(std::path::Path::new(upload["path"].as_str().unwrap()).exists());
}

#[test]
fn recordings_stream_over_fifty_mib_and_broadcast_changes() {
    let place = Place::new("recordings-stream");
    let host = place.start();
    let events = host.listen();
    wait_for("events connected", || !events.lock().unwrap().is_empty());
    let mut socket = TcpStream::connect(&host.address).unwrap();
    let size = 65 * 1024 * 1024;
    write!(socket,"POST /recordings HTTP/1.1\r\nHost: test\r\nConnection: close\r\nContent-Type: audio/wav\r\nContent-Length: {size}\r\n\r\n").unwrap();
    for _ in 0..size / 65536 {
        socket.write_all(&[42; 65536]).unwrap();
    }
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");
    let r: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(r["size_bytes"], size);
    let item = format!("/recordings/{}", r["id"].as_str().unwrap());
    assert_eq!(
        host.ask("PATCH", &item, Some(&json!({"title":"Long"}))).0,
        200
    );
    assert_eq!(host.ask("DELETE", &item, None).0, 200);
    wait_for("recording events", || {
        let events = events.lock().unwrap();
        [
            "recording.created",
            "recording.updated",
            "recording.deleted",
        ]
        .iter()
        .all(|kind| {
            events
                .iter()
                .any(|e| e["type"] == *kind && e["id"] == r["id"])
        })
    });
    for event in events.lock().unwrap().iter().filter(|e| e["id"] == r["id"]) {
        assert_audio_only(event);
        assert_ne!(event["type"], "recording.transcribed");
    }
}

#[test]
fn recordings_concurrent_chunk_receipt_replay_is_one_file() {
    let place = Place::new("recordings-chunks");
    let host = place.start_with_token(OWNER);
    let (code, started)=host.ask("POST","/upload/chunked/start",Some(&json!({
        "filename":"voice.ogg","upload_id":"chunked-recording","total_size":6,"content_type":"audio/ogg"
    })));
    assert_eq!(code, 201, "{started}");
    let chunk = format!(
        "/upload/chunked/{}",
        started["chunk_upload_id"].as_str().unwrap()
    );
    for (offset, part) in [("0", b"abc"), ("3", b"def")] {
        let sent = fetch(
            &host,
            OWNER,
            "PUT",
            &chunk,
            &[("X-Chunk-Offset", offset)],
            part,
        );
        assert_eq!(sent.status, 200, "{}", sent.text());
    }
    let upload = host.post(&format!("{chunk}/finish"), json!({}));
    let body = json!({"path":upload["path"],"upload_id":"chunked-recording"});
    let import = || host.ask("POST", "/recordings", Some(&body));
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(import);
        let b = import();
        (a.join().unwrap(), b)
    });
    assert!(matches!((a.0, b.0), (200, 201) | (201, 200)), "{a:?} {b:?}");
    assert_eq!(a.1, b.1);
    assert_eq!(
        std::fs::read(a.1["file_path"].as_str().unwrap()).unwrap(),
        b"abcdef"
    );
    assert_eq!(files_under(&place.root.join("data/recordings")), 1);
}

fn assert_audio_only(value: &Value) {
    for key in value.as_object().unwrap().keys() {
        assert!(!key.starts_with("transcript_"), "{value}");
    }
}

#[test]
fn recordings_upgrade_reindexes_legacy_rows_without_resuming_jobs() {
    let place = Place::new("recordings-upgrade");
    let host = place.start_with_token(OWNER);
    let headers = [
        ("Content-Type", "audio/wav"),
        ("X-Filename", "Song.wav"),
        ("X-Upload-Id", "old"),
        ("X-Recording-Auto-Transcribe", "true"),
    ];
    let uploaded = fetch(&host, OWNER, "POST", "/recordings", &headers, b"music");
    assert_eq!(uploaded.status, 201);
    let original: Value = serde_json::from_slice(&uploaded.body).unwrap();
    host.kill();
    let path = place.root.join("data/recordings.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "ALTER TABLE recordings ADD COLUMN full_bearer INTEGER NOT NULL DEFAULT 0;
         CREATE INDEX jobs ON recordings(json_extract(body,'$.transcript_status'));
         UPDATE recordings SET searchable = searchable || ' hiddenwords',
             body = json_set(body, '$.transcript_text','hiddenwords',
                 '$.transcript_status','running', '$.transcript_language','en',
                 '$.transcript_error','');",
    )
    .unwrap();
    drop(db);
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/recordings?q=hiddenwords")["total"], 0);
    assert_eq!(host.get("/recordings?q=song")["recordings"][0], original);
    let retry = fetch(&host, OWNER, "POST", "/recordings", &headers, b"music");
    assert_eq!(retry.status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&retry.body).unwrap(),
        original
    );
    let url = original["audio_url"].as_str().unwrap();
    assert_eq!(fetch(&host, OWNER, "GET", url, &[], &[]).body, b"music");
    let db = rusqlite::Connection::open(path).unwrap();
    let body: String = db
        .query_row("SELECT body FROM recordings", [], |row| row.get(0))
        .unwrap();
    assert_audio_only(&serde_json::from_str(&body).unwrap());
    let jobs: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='jobs'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(jobs, 0);
    assert_eq!(
        fetch(&host, OWNER, "POST", "/recordings", &headers[..2], b"new").status,
        201
    );
}

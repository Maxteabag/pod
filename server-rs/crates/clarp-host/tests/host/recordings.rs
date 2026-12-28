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
    assert_eq!(info["contract"]["features"]["recordings_audio_only"], 280);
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
    assert!(host.get("/server-info")["contract"]["features"]["recordings_chunked"].is_null());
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

fn make_tiny_m4a(dir: &std::path::Path, name: &str, freq_hz: u32) -> Vec<u8> {
    let out = dir.join(name);
    let status = clarp_sealed::command("ffmpeg", sealed::sealed(&[], dir, &[]))
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency={freq_hz}:sample_rate=44100:duration=0.25"),
            "-c:a",
            "aac",
            "-b:a",
            "64k",
        ])
        .arg(&out)
        .status()
        .expect("ffmpeg must be installed to generate synthetic m4a test chunks");
    assert!(status.success(), "ffmpeg failed generating {name}");
    std::fs::read(&out).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

#[test]
fn recordings_chunked_sessions_upload_stitch_and_recover() {
    let place = Place::new("recordings-chunked");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["recordings_chunked"], 283);

    let tmp = place.root.join("synth");
    std::fs::create_dir_all(&tmp).unwrap();
    let seg0 = make_tiny_m4a(&tmp, "seg0.m4a", 440);
    let seg1 = make_tiny_m4a(&tmp, "seg1.m4a", 554);
    let seg2 = make_tiny_m4a(&tmp, "seg2.m4a", 659);

    // 1. Idempotent session creation
    let create_body = json!({
        "client_id": "flight-rec-001",
        "title": "Board Meeting",
        "mime": "audio/mp4"
    });
    let (code, s1) = host.ask("POST", "/recordings/sessions", Some(&create_body));
    assert_eq!(code, 201, "{s1}");
    let sid = s1["id"].as_str().unwrap().to_string();
    assert!(sid.starts_with("rec_"), "{s1}");
    assert_eq!(s1["client_id"], "flight-rec-001");
    assert_eq!(s1["status"], "recording");
    assert_eq!(s1["received_seqs"], json!([]));
    assert_eq!(s1["total_duration_ms"], 0);
    assert_eq!(s1["total_bytes"], 0);

    // 2. Out-of-order upload (seq 2 first, then seq 0) with SHA-256 verification
    let sha2 = sha256_hex(&seg2);
    let put2 = fetch(
        &host,
        OWNER,
        "PUT",
        &format!("/recordings/sessions/{sid}/chunks/2"),
        &[("X-Chunk-Sha256", &sha2), ("X-Chunk-Duration-Ms", "30000")],
        &seg2,
    );
    assert_eq!(put2.status, 200, "{}", put2.text());
    let r2: Value = serde_json::from_slice(&put2.body).unwrap();
    assert_eq!(r2["id"], sid);
    assert_eq!(r2["seq"], 2);
    assert_eq!(r2["sha256"], sha2);
    assert_eq!(r2["bytes"], seg2.len());
    assert_eq!(r2["received_seqs"], json!([2]));
    assert_eq!(r2["total_duration_ms"], 30000);
    assert_eq!(r2["total_bytes"], seg2.len());

    // Idempotent session create retry returns existing session with received_seqs
    let (code, s1_retry) = host.ask("POST", "/recordings/sessions", Some(&create_body));
    assert_eq!(code, 200, "{s1_retry}");
    assert_eq!(s1_retry["id"], sid);
    assert_eq!(s1_retry["received_seqs"], json!([2]));

    // 3. SHA-256 mismatch returns 400 and does not record the chunk
    let bad_sha = "0".repeat(64);
    let bad_put = fetch(
        &host,
        OWNER,
        "PUT",
        &format!("/recordings/sessions/{sid}/chunks/1"),
        &[("X-Chunk-Sha256", &bad_sha)],
        &seg1,
    );
    assert_eq!(bad_put.status, 400, "{}", bad_put.text());

    // Upload seq 0
    let sha0 = sha256_hex(&seg0);
    let put0 = fetch(
        &host,
        OWNER,
        "PUT",
        &format!("/recordings/sessions/{sid}/chunks/0"),
        &[("X-Chunk-Sha256", &sha0), ("X-Chunk-Duration-Ms", "30000")],
        &seg0,
    );
    assert_eq!(put0.status, 200, "{}", put0.text());
    let r0: Value = serde_json::from_slice(&put0.body).unwrap();
    assert_eq!(r0["received_seqs"], json!([0, 2]));

    // Idempotent re-upload of seq 0 with matching sha256 returns 200 OK
    let put0_again = fetch(
        &host,
        OWNER,
        "PUT",
        &format!("/recordings/sessions/{sid}/chunks/0"),
        &[("X-Chunk-Sha256", &sha0), ("X-Chunk-Duration-Ms", "30000")],
        &seg0,
    );
    assert_eq!(put0_again.status, 200, "{}", put0_again.text());

    // 4. Finalize with missing seq 1 returns 409 Conflict with missing_seqs: [1]
    let (code, conflict) = host.ask(
        "POST",
        &format!("/recordings/sessions/{sid}/finalize"),
        Some(&json!({"total_chunks": 3, "title": "Board Meeting Final"})),
    );
    assert_eq!(code, 409, "{conflict}");
    assert_eq!(conflict["missing_seqs"], json!([1]));

    // Upload missing seq 1
    let sha1 = sha256_hex(&seg1);
    let put1 = fetch(
        &host,
        OWNER,
        "PUT",
        &format!("/recordings/sessions/{sid}/chunks/1"),
        &[("X-Chunk-Sha256", &sha1), ("X-Chunk-Duration-Ms", "15000")],
        &seg1,
    );
    assert_eq!(put1.status, 200, "{}", put1.text());
    let r1: Value = serde_json::from_slice(&put1.body).unwrap();
    assert_eq!(r1["received_seqs"], json!([0, 1, 2]));
    assert_eq!(r1["total_duration_ms"], 75000);

    // 5. Finalize stitches all 3 chunks losslessly via ffmpeg
    let staging_dir = place.root.join("data/recordings/chunks").join(&sid);
    assert!(staging_dir.exists());
    let (code, rec) = host.ask(
        "POST",
        &format!("/recordings/sessions/{sid}/finalize"),
        Some(&json!({"total_chunks": 3, "title": "Board Meeting Final"})),
    );
    assert_eq!(code, 200, "{rec}");
    assert_eq!(rec["id"], sid);
    assert_eq!(rec["title"], "Board Meeting Final");
    assert_eq!(rec["duration_ms"], 75000);
    assert_eq!(rec["mime_type"], "audio/mp4");
    assert_eq!(rec["audio_url"], format!("/recordings/{sid}/audio"));
    assert!(
        !staging_dir.exists(),
        "staging dir should be removed after finalize"
    );

    // Verify stitched audio is playable and decodable by ffmpeg
    let audio_resp = fetch(
        &host,
        OWNER,
        "GET",
        &format!("/recordings/{sid}/audio"),
        &[],
        &[],
    );
    assert_eq!(audio_resp.status, 200);
    assert!(audio_resp.body.len() > seg0.len());
    let stitched_path = rec["file_path"].as_str().unwrap();
    let decode_status = clarp_sealed::command("ffmpeg", sealed::sealed(&[], &place.root, &[]))
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            stitched_path,
            "-f",
            "null",
            "-",
        ])
        .status()
        .unwrap();
    assert!(decode_status.success(), "stitched m4a failed ffmpeg decode");

    // 6. Idempotent double-finalize returns identical SavedRecording
    let (code, rec2) = host.ask(
        "POST",
        &format!("/recordings/sessions/{sid}/finalize"),
        Some(&json!({"total_chunks": 3})),
    );
    assert_eq!(code, 200, "{rec2}");
    assert_eq!(rec2, rec);

    // GET /recordings/sessions/{id} shows finalized status and embedded recording
    let (code, s_final) = host.ask("GET", &format!("/recordings/sessions/{sid}"), None);
    assert_eq!(code, 200, "{s_final}");
    assert_eq!(s_final["status"], "finalized");
    assert_eq!(s_final["recording"], rec);

    // 7. Abandoned-phone recovery flow (survives Host restart + recover: true)
    let (code, lost) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": "stolen-phone-rec", "title": "Field Interview"})),
    );
    assert_eq!(code, 201, "{lost}");
    let lost_id = lost["id"].as_str().unwrap().to_string();
    assert_eq!(
        fetch(
            &host,
            OWNER,
            "PUT",
            &format!("/recordings/sessions/{lost_id}/chunks/0"),
            &[("X-Chunk-Duration-Ms", "30000")],
            &seg0,
        )
        .status,
        200
    );
    assert_eq!(
        fetch(
            &host,
            OWNER,
            "PUT",
            &format!("/recordings/sessions/{lost_id}/chunks/2"),
            &[("X-Chunk-Duration-Ms", "20000")],
            &seg2,
        )
        .status,
        200
    );

    // Restart Host to verify session + chunks survive a Host crash/restart
    host.kill();
    let host = place.start_with_token(OWNER);

    // Active unfinalized session appears in GET /recordings/sessions
    let (code, active) = host.ask("GET", "/recordings/sessions", None);
    assert_eq!(code, 200, "{active}");
    assert_eq!(active["total"], 1);
    assert_eq!(active["sessions"][0]["id"], lost_id);
    assert_eq!(active["sessions"][0]["received_seqs"], json!([0, 2]));
    assert_eq!(active["sessions"][0]["total_duration_ms"], 50000);

    // Another device taps Recover -> POST /finalize with {"recover": true}
    let (code, recovered) = host.ask(
        "POST",
        &format!("/recordings/sessions/{lost_id}/finalize"),
        Some(&json!({"recover": true})),
    );
    assert_eq!(code, 200, "{recovered}");
    assert_eq!(recovered["id"], lost_id);
    assert_eq!(recovered["title"], "Field Interview");
    assert_eq!(recovered["duration_ms"], 50000);
    assert!(
        !place
            .root
            .join("data/recordings/chunks")
            .join(&lost_id)
            .exists()
    );

    // No active unfinalized sessions remain
    let (code, active_after) = host.ask("GET", "/recordings/sessions", None);
    assert_eq!(code, 200, "{active_after}");
    assert_eq!(active_after["total"], 0);

    // 8. Single-chunk finalize works cleanly without needing ffmpeg concat
    let (code, single) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": "short-clip", "title": "Quick Note"})),
    );
    assert_eq!(code, 201, "{single}");
    let single_id = single["id"].as_str().unwrap().to_string();
    assert_eq!(
        fetch(
            &host,
            OWNER,
            "PUT",
            &format!("/recordings/sessions/{single_id}/chunks/0"),
            &[("X-Chunk-Duration-Ms", "4200")],
            &seg0,
        )
        .status,
        200
    );
    let (code, single_rec) = host.ask(
        "POST",
        &format!("/recordings/sessions/{single_id}/finalize"),
        Some(&json!({"total_chunks": 1})),
    );
    assert_eq!(code, 200, "{single_rec}");
    assert_eq!(single_rec["size_bytes"], seg0.len());
    assert_eq!(
        fetch(
            &host,
            OWNER,
            "GET",
            &format!("/recordings/{single_id}/audio"),
            &[],
            &[]
        )
        .body,
        seg0
    );
}

/// A phone that dies mid-segment leaves an MP4 without its index. ffmpeg ends a concat there,
/// drops everything after it and still exits 0, and both copies used to be deleted afterwards.
#[test]
fn an_unreadable_chunk_costs_neither_the_later_ones_nor_its_own_bytes() {
    let place = Place::new("recordings-unreadable-chunk");
    let host = place.start_with_token(OWNER);
    let tmp = place.root.join("synth");
    std::fs::create_dir_all(&tmp).unwrap();
    let whole = make_tiny_m4a(&tmp, "whole.m4a", 440);
    let index = whole.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    let cut = &whole[..index];
    let (code, session) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": "died-mid-segment"})),
    );
    assert_eq!(code, 201, "{session}");
    let id = session["id"].as_str().unwrap();
    for (seq, bytes) in [(0, &whole[..]), (1, cut), (2, &whole[..]), (3, &whole[..])] {
        let path = format!("/recordings/sessions/{id}/chunks/{seq}");
        let put = fetch(
            &host,
            OWNER,
            "PUT",
            &path,
            &[("X-Chunk-Duration-Ms", "250")],
            bytes,
        );
        assert_eq!(put.status, 200, "{}", put.text());
    }
    // The device believes there are three; the fourth must not vanish either.
    let (code, saved) = host.ask(
        "POST",
        &format!("/recordings/sessions/{id}/finalize"),
        Some(&json!({"total_chunks": 3, "duration_ms": 750})),
    );
    assert_eq!(code, 200, "{saved}");
    assert_eq!(saved["duration_ms"], 500);

    let probe = clarp_sealed::command("ffprobe", sealed::sealed(&[], &place.root, &[]))
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(saved["file_path"].as_str().unwrap())
        .output()
        .unwrap();
    let seconds: f64 = String::from_utf8_lossy(&probe.stdout)
        .trim()
        .parse()
        .unwrap();
    assert!(
        seconds > 0.45,
        "chunk 2 is missing from {seconds}s of audio"
    );

    let recordings = place.root.join("data/recordings");
    let aside = recordings.join("leftover").join(id);
    assert_eq!(std::fs::read(aside.join("seg_00001.m4a")).unwrap(), cut);
    assert_eq!(std::fs::read(aside.join("seg_00003.m4a")).unwrap(), whole);
    assert!(!recordings.join("chunks").join(id).exists());
    assert_eq!(
        host.ask("DELETE", &format!("/recordings/{id}"), None).0,
        200
    );
    assert!(
        !aside.exists(),
        "a deleted recording leaves no audio behind"
    );
}

#[test]
fn capture_ready_arms_on_committed_notes_attachments_and_both_recording_paths() {
    let place = Place::new("capture-ready");
    let host = place.start_with_token(OWNER);
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["janitor_capture_ready"],
        321
    );
    let agent = host.post("/agents", json!({"name":"Inbox","backend":"claude"}));
    let worker = agent["session"].as_str().unwrap();
    let path = format!("/janitors/{worker}");
    host.post("/janitors", json!({
        "session":worker,"template_id":"scheduled-prompt","options":{"instructions":"Review captures."},
        "attachments":[{"trigger_id":"capture-ready","config":{"coalesce_seconds":300}}]
    }));
    let armed = || host.get(&path)["janitor"]["attachments"][0]["next_run_at"].is_i64();
    let enable = |enabled| {
        let revision = host.get(&path)["janitor"]["revision"].clone();
        host.post(
            &format!("{path}/enabled"),
            json!({"enabled":enabled,"expected_revision":revision}),
        );
    };
    // Disarm between writes to check each one independently without wall-clock sleeps.
    let reset = || {
        assert!(armed());
        enable(false);
        enable(true);
        assert!(!armed());
    };
    enable(true);
    assert!(!armed());
    let (code, note) = host.ask(
        "POST",
        "/lockdown/notes",
        Some(&json!({"text":"Synthetic note"})),
    );
    assert_eq!(code, 201, "{note}");
    reset();
    let item = format!("/lockdown/notes/{}", note["note"]["id"].as_str().unwrap());
    let photo = json!({"upload_id":"first","filename":"first.jpg","url":""});
    host.post(&format!("{item}/attachments"), photo.clone());
    reset();
    host.post(&format!("{item}/attachments"), photo);
    assert_eq!(
        host.ask("PATCH", &item, Some(&json!({"processed":true}))).0,
        200
    );
    assert!(!armed());
    assert_eq!(
        host.ask(
            "PATCH",
            &item,
            Some(&json!({"attachments":[{"upload_id":"second","filename":"second.jpg","url":""}]}))
        )
        .0,
        200
    );
    reset();

    let audio = make_tiny_m4a(&place.root, "tone.m4a", 440);
    let upload = || {
        fetch(
            &host,
            OWNER,
            "POST",
            "/recordings",
            &[
                ("Content-Type", "audio/mp4"),
                ("X-Filename", "tone.m4a"),
                ("X-Upload-Id", "once"),
                ("X-Recording-Duration-Ms", "250"),
            ],
            &audio,
        )
    };
    let saved = upload();
    assert_eq!(saved.status, 201);
    reset();
    assert_eq!(upload().status, 200);
    let r: Value = serde_json::from_slice(&saved.body).unwrap();
    let url = format!("/recordings/{}", r["id"].as_str().unwrap());
    assert_eq!(
        host.ask("PATCH", &url, Some(&json!({"title":"Reviewed"})))
            .0,
        200
    );
    assert!(!armed());

    let (code, session) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id":"take"})),
    );
    assert_eq!(code, 201, "{session}");
    let url = format!("/recordings/sessions/{}", session["id"].as_str().unwrap());
    assert_eq!(
        fetch(
            &host,
            OWNER,
            "PUT",
            &format!("{url}/chunks/0"),
            &[("X-Chunk-Duration-Ms", "250")],
            &audio
        )
        .status,
        200
    );
    assert!(!armed());
    let save = || host.post(&format!("{url}/finalize"), json!({"total_chunks":1}));
    save();
    reset();
    save();
    assert!(!armed());
    assert_eq!(host.get(&format!("{path}/runs"))["runs"], json!([]));
}

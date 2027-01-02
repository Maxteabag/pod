use super::bound_privacy::{
    CODEX, agent_id, bound_agent, first_turn_token, heard_as, own_home, read_as, tool_as,
};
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

    // The audio of a call wakes nobody until the user keeps it, and then once.
    let id = saved_call(&host, "call", &audio);
    assert!(!armed());
    let url = format!("/recordings/{id}");
    let settled = json!({"turns_settled": true});
    assert_eq!(host.ask("PATCH", &url, Some(&settled)).0, 200);
    assert!(!armed());
    host.post(&format!("{url}/keep"), json!({}));
    reset();
    host.post(&format!("{url}/keep"), json!({}));
    host.post(
        &format!("/recordings/sessions/{id}/finalize"),
        json!({"total_chunks": 1}),
    );
    assert!(!armed());
    assert_eq!(host.get(&format!("{path}/runs"))["runs"], json!([]));
}

fn open_call(host: &Host, client_id: &str) -> String {
    let (code, session) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": client_id, "kind": "call", "call": about_call()})),
    );
    assert_eq!(code, 201, "{session}");
    session["id"].as_str().unwrap().to_string()
}

fn about_call() -> Value {
    json!({"call_id": "call-1", "call_epoch": 3, "agent_ids": ["ada", "ben"], "style": "fluid"})
}

fn saved_call(host: &Host, client_id: &str, audio: &[u8]) -> String {
    let id = open_call(host, client_id);
    let path = format!("/recordings/sessions/{id}");
    let put = fetch(host, OWNER, "PUT", &format!("{path}/chunks/0"), &[], audio);
    assert_eq!(put.status, 200, "{}", put.text());
    host.post(&format!("{path}/finalize"), json!({"total_chunks": 1}));
    id
}

fn ids(page: &Value, of: &str) -> Vec<String> {
    let rows = page[of].as_array().unwrap();
    assert_eq!(page["total"], rows.len(), "{page}");
    rows.iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn call_audio_is_listed_only_when_asked_for_until_it_is_kept() {
    let place = Place::new("recordings-calls");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["call_audio_backup"], 337);
    let (code, recording) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": "take"})),
    );
    assert_eq!(code, 201, "{recording}");
    assert_eq!(recording["kind"], "recording");
    let take = recording["id"].as_str().unwrap().to_owned();

    // A create or a chunk sent again is the same call and the same file.
    let id = open_call(&host, "call");
    let again = json!({"client_id": "call", "kind": "call", "call": {"call_id": "other"}});
    let (code, session) = host.ask("POST", "/recordings/sessions", Some(&again));
    assert_eq!((code, &session["id"]), (200, &json!(id)), "{session}");
    assert_eq!(session["kind"], "call");
    assert_eq!(session["call"], about_call());
    let chunk = format!("/recordings/sessions/{id}/chunks/0");
    for _ in 0..2 {
        let put = fetch(&host, OWNER, "PUT", &chunk, &[], b"spoken words");
        assert_eq!(put.status, 200, "{}", put.text());
    }
    let sessions = |query: &str| {
        ids(
            &host.get(&format!("/recordings/sessions{query}")),
            "sessions",
        )
    };
    assert_eq!(sessions(""), [take.as_str()]);
    assert_eq!(sessions("?kind=call"), [id.as_str()]);
    assert_eq!(sessions("?kind=all").len(), 2);

    let one = json!({"total_chunks": 1});
    let finalize = format!("/recordings/sessions/{id}/finalize");
    let saved = host.post(&finalize, one.clone());
    assert_eq!(saved["kind"], "call");
    assert_eq!(saved["call"], about_call());
    assert_eq!(host.post(&finalize, one)["id"], id);
    let file = std::path::PathBuf::from(saved["file_path"].as_str().unwrap());
    assert_eq!(files_under(file.parent().unwrap()), 1);

    let listed = |query: &str| ids(&host.get(&format!("/recordings{query}")), "recordings");
    let none: [String; 0] = [];
    assert_eq!(listed(""), none);
    assert_eq!(listed(&format!("?q={id}")), none);
    assert_eq!(listed("?kind=call"), [id.as_str()]);
    assert_eq!(listed("?kind=all"), [id.as_str()]);
    assert_eq!(host.ask("GET", "/recordings?kind=song", None).0, 400);
    let said = |args: &[&str]| {
        let args = [&["pod-recordings"], args].concat();
        let (code, out, err) = tool(&host, &place.root, None, &args);
        assert_eq!(code, 0, "{err}");
        out
    };
    assert_eq!(said(&["list"]).trim(), "");
    assert!(said(&["list", "--calls"]).contains(&id));
    assert_ne!(
        tool(&host, &place.root, None, &["pod-recordings", "latest"]).0,
        0
    );
    let audio = format!("/recordings/{id}/audio");
    assert_eq!(
        fetch(&host, OWNER, "GET", &audio, &[], &[]).body,
        b"spoken words"
    );

    // Kept, it is a recording like any other, also after a restart.
    let keep = format!("/recordings/{id}/keep");
    let kept = host.post(&keep, json!({}));
    assert_eq!(kept["kind"], "recording");
    assert_eq!(kept["call"], about_call());
    assert_eq!(host.post(&keep, json!({})), kept);
    assert_eq!(listed(""), [id.as_str()]);
    assert_eq!(listed("?kind=call"), none);
    let session = host.get(&format!("/recordings/sessions/{id}"));
    assert_eq!(session["kind"], "recording");
    host.kill();
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/recordings")["recordings"], json!([kept]));
    assert_eq!(std::fs::read(file).unwrap(), b"spoken words");
    let unknown = host.ask("POST", "/recordings/rec_unknown/keep", Some(&json!({})));
    assert_eq!(unknown.0, 404);
}

#[test]
fn settled_turns_are_kept_with_the_call_and_never_delete_it() {
    let place = Place::new("recordings-settled");
    let host = place.start_with_token(OWNER);
    let id = saved_call(&host, "call", b"spoken words");
    let url = format!("/recordings/{id}");
    let settled = json!({"turns_settled": true});
    let (code, answer) = host.ask("PATCH", &url, Some(&settled));
    assert_eq!(code, 200, "{answer}");
    let mut call = about_call();
    call["turns_settled"] = json!(true);
    assert_eq!(answer["call"], call);
    host.kill();
    let host = place.start_with_token(OWNER);
    let kept = host.get(&url);
    assert_eq!((&kept["kind"], &kept["call"]), (&json!("call"), &call));
    let audio = fetch(&host, OWNER, "GET", &format!("{url}/audio"), &[], &[]);
    assert_eq!(audio.body, b"spoken words");

    // A recording has no turns, and what is said of a call is not taken for one.
    let headers = [("Content-Type", "audio/wav")];
    let made = fetch(&host, OWNER, "POST", "/recordings", &headers, b"music");
    let made: Value = serde_json::from_slice(&made.body).unwrap();
    let url = format!("/recordings/{}", made["id"].as_str().unwrap());
    assert_eq!(host.ask("PATCH", &url, Some(&settled)).0, 400);
    assert_eq!(host.get(&url), made);
    let unnamed = json!({"client_id": "unnamed", "call": about_call()});
    let (code, _) = host.ask("POST", "/recordings/sessions", Some(&unnamed));
    assert_eq!(code, 400);
}

#[test]
fn a_call_has_no_live_agent() {
    let place = Place::new("recordings-call-live-agent");
    let host = place.start_with_token(OWNER);
    let id = open_call(&host, "call");
    let (code, why) = host.ask(
        "PUT",
        &format!("/recordings/sessions/{id}/live-agent"),
        Some(&json!({"enabled": true, "device_id": "phone"})),
    );
    assert_eq!(code, 409, "{why}");
}

#[test]
fn a_library_from_before_calls_opens_with_every_row_a_recording() {
    let place = Place::new("recordings-before-calls");
    let host = place.start_with_token(OWNER);
    let headers = [("Content-Type", "audio/wav"), ("X-Filename", "Song.wav")];
    let made = fetch(&host, OWNER, "POST", "/recordings", &headers, b"music");
    assert_eq!(made.status, 201, "{}", made.text());
    let made: Value = serde_json::from_slice(&made.body).unwrap();
    let (code, session) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": "unfinished"})),
    );
    assert_eq!(code, 201, "{session}");
    host.kill();
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    db.execute_batch(
        "ALTER TABLE recordings DROP COLUMN kind;
         ALTER TABLE recordings DROP COLUMN context_json;
         ALTER TABLE recording_sessions DROP COLUMN kind;
         ALTER TABLE recording_sessions DROP COLUMN context_json;
         UPDATE recordings SET body = json_remove(body, '$.kind');",
    )
    .unwrap();
    drop(db);
    // Twice: the second start finds the columns there.
    for _ in 0..2 {
        let host = place.start_with_token(OWNER);
        assert_eq!(host.get("/recordings")["recordings"], json!([made]));
        assert_eq!(
            host.get("/recordings/sessions")["sessions"],
            json!([session])
        );
        assert_eq!(host.get("/recordings?kind=call")["total"], 0);
        host.kill();
    }
    let host = place.start_with_token(OWNER);
    let id = saved_call(&host, "call", b"spoken words");
    assert_eq!(host.get("/recordings")["recordings"], json!([made]));
    assert_eq!(host.get("/recordings?kind=call")["recordings"][0]["id"], id);
}

/// Whoever is refused the recordings is refused the calls, on every route.
#[test]
fn call_audio_is_guarded_as_recordings_are() {
    let place = Place::new("recordings-call-guard");
    let host = place.start_with_token(OWNER);
    let id = saved_call(&host, "call", b"spoken words");
    let agent = clarp_host::tool_token(OWNER);
    let (limited, _) = pair(&host, "Watch", "limited");
    let (full, _) = pair(&host, "Phone", "full");
    let url = format!("/recordings/{id}");
    let (keep, audio) = (format!("{url}/keep"), format!("{url}/audio"));
    let settled = json!({"turns_settled": true});
    let create = json!({"client_id": "call", "kind": "call"});
    let empty = json!({});
    for (token, status) in [
        ("", 401),
        ("guessed", 401),
        (limited.as_str(), 403),
        (agent.as_str(), 200),
        (full.as_str(), 200),
    ] {
        for (method, path, body) in [
            ("GET", "/recordings", None),
            ("GET", "/recordings?kind=call", None),
            ("GET", "/recordings/sessions?kind=call", None),
            ("GET", url.as_str(), None),
            ("POST", "/recordings/sessions", Some(&create)),
            ("PATCH", url.as_str(), Some(&settled)),
            ("POST", keep.as_str(), Some(&empty)),
        ] {
            let (code, answer) = host.ask_as(token, method, path, body);
            assert_eq!(code, status, "{method} {path} as {token:?}: {answer}");
        }
        let heard = fetch(&host, token, "GET", &audio, &[], &[]);
        assert_eq!(heard.status, status, "audio as {token:?}");
        if status != 200 {
            assert_eq!(host.get(&url)["kind"], "call", "as {token:?}");
        }
    }
}

/// Ada is a private agent, Tia is bound as she is, and Ben may read neither.
#[test]
fn the_audio_of_a_call_with_a_private_agent_is_withheld_from_who_may_not_read_her() {
    let place = Place::new("recordings-private-call");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let host = place.start_in(
        OWNER,
        &["--launcher", "direct"],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let home = own_home(&place, "private-home");
    let (ada, tia) = (
        bound_agent(&host, "Ada", &home),
        bound_agent(&host, "Tia", &home),
    );
    let ben = host.new_agent("Ben");
    for who in [&ada, &tia, &ben] {
        host.send(who, "hello", who);
    }
    for who in [&ada, &tia, &ben] {
        wait_for("each first turn", || host.state(who) == "done");
    }
    let turn = |who: &str| first_turn_token(&place, &agent_id(&host, who));
    let (ada_turn, tia_turn, ben_turn) = (turn(&ada), turn(&tia), turn(&ben));
    let as_ben = [("X-Clarp-Turn", ben_turn.as_str())];

    let open = |name: &str, about: Value| {
        let (code, made) = host.ask(
            "POST",
            "/recordings/sessions",
            Some(&json!({"client_id": name, "title": name, "kind": "call", "call": about})),
        );
        assert_eq!(code, 201, "{made}");
        let id = made["id"].as_str().unwrap().to_owned();
        let chunk = format!("/recordings/sessions/{id}/chunks/0");
        assert_eq!(
            fetch(&host, OWNER, "PUT", &chunk, &[], b"spoken words").status,
            200
        );
        id
    };
    let save = |id: &str| {
        host.post(
            &format!("/recordings/sessions/{id}/finalize"),
            json!({"total_chunks": 1}),
        )
    };
    let bens = open("bens", json!({"agent_ids": [agent_id(&host, &ben)]}));
    save(&bens);
    // An app may name an agent by its id or by its session.
    let private = open(
        "private",
        json!({"agent_ids": [ben, agent_id(&host, &ada)]}),
    );
    let heard = heard_as(&host, &as_ben, || {
        save(&private);
    });
    let unsaid = open("unsaid", json!({"call_id": "call-1"}));
    save(&unsaid);
    let running = open("running", json!({"agent_ids": [ada]}));

    // An event tells Ben that there is something, and nothing of whose it is or what it is called.
    let created: Vec<Value> = heard
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data:")?).ok())
        .filter(|event| event["id"] == private)
        .collect();
    assert!(!created.is_empty(), "{heard}");
    for event in created {
        let mut told: Vec<&str> = event
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        told.sort_unstable();
        let nothing_of_it = [
            "event_id",
            "id",
            "kind",
            "recording_id",
            "type",
            "updated_at_ms",
        ];
        assert_eq!(told, nothing_of_it, "{event}");
    }

    let url = |id: &str| format!("/recordings/{id}");
    let session = |id: &str| format!("/recordings/sessions/{id}");
    let everyone_else = [
        &as_ben[..],
        &[("X-Clarp-Turn", "guessed")],
        &[("X-Clarp-Peer", "elsewhere")],
    ];
    let listed = |headers: &[(&str, &str)], path: &str, of: &str| {
        let (code, page) = read_as(&host, headers, path);
        assert_eq!(code, 200, "{page}");
        let mut found = ids(&page, of);
        found.sort();
        found
    };
    let sorted = |ids: &[&String]| {
        let mut ids: Vec<String> = ids.iter().map(|id| (*id).clone()).collect();
        ids.sort();
        ids
    };
    let none: [String; 0] = [];
    let before = host.get(&url(&private));
    for headers in everyone_else {
        for query in ["?kind=call", "?kind=all", "?kind=call&limit=1"] {
            let path = format!("/recordings{query}");
            assert_eq!(listed(headers, &path, "recordings"), [bens.as_str()]);
        }
        let path = "/recordings/sessions?kind=call";
        assert_eq!(listed(headers, path, "sessions"), none);
        for path in [
            url(&private),
            format!("{}/audio", url(&private)),
            url(&unsaid),
            session(&private),
            session(&running),
        ] {
            let (code, why) = read_as(&host, headers, &path);
            assert_eq!(code, 403, "{path}: {why}");
            assert_eq!(why["error"], "bound_conversation", "{why}");
        }
        let json_of = |value: Value| serde_json::to_vec(&value).unwrap();
        for (method, path, body) in [
            ("PATCH", url(&private), json!({"title": "Mine"})),
            ("PATCH", url(&private), json!({"turns_settled": true})),
            ("POST", format!("{}/keep", url(&private)), json!({})),
            ("DELETE", url(&private), json!({})),
            // A create sent again answers what there is.
            ("POST", session(""), json!({"client_id": "private"})),
            ("POST", url(""), json!({"client_id": "private"})),
            ("PUT", format!("{}/chunks/0", session(&running)), json!({})),
            (
                "POST",
                format!("{}/finalize", session(&running)),
                json!({"recover": true}),
            ),
            (
                "POST",
                format!("{}/finalize", session(&private)),
                json!({"total_chunks": 1}),
            ),
            ("DELETE", session(&running), json!({})),
            ("DELETE", session("running"), json!({})),
        ] {
            let path = path.trim_end_matches('/');
            let body = json_of(body);
            let headers = [headers, &[("Content-Type", "application/json")]].concat();
            let answered = fetch(&host, OWNER, method, path, &headers, &body);
            assert_eq!(answered.status, 403, "{method} {path}: {}", answered.text());
        }
    }
    // The tools say the same, through either command.
    let (code, out, err) = tool_as(
        &host,
        &place.root,
        &ben_turn,
        &["pod-recordings", "list", "--calls"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains(&bens) && !out.contains(&private) && !out.contains(&unsaid),
        "{out}"
    );
    for (args, refused) in [
        (["pod-recordings", "path", private.as_str()].as_slice(), 77),
        (&["pod-recordings", "get", &private], 77),
        (&["pod-recordings", "notes", &private, "mine"], 77),
        (&["pod-recordings", "delete", &private], 77),
        (&["pod-admin", "recording", "delete", &private], 1),
    ] {
        let (code, out, err) = tool_as(&host, &place.root, &ben_turn, args);
        assert_eq!(code, refused, "{args:?}: {out} {err}");
        assert!(err.contains("bound_conversation"), "{args:?}: {err}");
    }
    assert_eq!(host.get(&url(&private)), before, "nothing was changed");
    assert_eq!(host.get(&session(&running))["received_seqs"], json!([0]));

    // The owner has them all. Ada and Tia have those that say whose they are.
    let calls = "/recordings?kind=call";
    let all = sorted(&[&bens, &private, &unsaid]);
    assert_eq!(listed(&[], calls, "recordings"), all);
    for turn in [&ada_turn, &tia_turn] {
        let headers = [("X-Clarp-Turn", turn.as_str())];
        let readable = listed(&headers, calls, "recordings");
        assert!(readable.contains(&private), "{readable:?}");
        let audio = format!("{}/audio", url(&private));
        let audio = fetch(&host, OWNER, "GET", &audio, &headers, &[]);
        assert_eq!((audio.status, &*audio.body), (200, &b"spoken words"[..]));
        let headers = [headers[0], ("Content-Type", "application/json")];
        let settled = br#"{"turns_settled": true}"#;
        let settled = fetch(&host, OWNER, "PATCH", &url(&private), &headers, settled);
        assert_eq!(settled.status, 200, "{}", settled.text());
    }

    // Kept, it is in the owner's library and still not Ben's to hear.
    host.post(&format!("{}/keep", url(&private)), json!({}));
    assert_eq!(listed(&[], "/recordings", "recordings"), [private.as_str()]);
    assert_eq!(listed(&as_ben, "/recordings", "recordings"), none);
    assert_eq!(read_as(&host, &as_ben, &url(&private)).0, 403);
    // The owner lets Ben read Ada.
    let let_in = ["pod-admin", "agent", "provider", "--session", &ada];
    let let_in = [&let_in[..], &["--reader", &ben]].concat();
    let (code, _, err) = tool_as(&host, &place.root, "", &let_in);
    assert_eq!(code, 0, "{err}");
    assert_eq!(read_as(&host, &as_ben, &url(&private)).0, 200);
}

const SETTINGS: &str = "/recordings/review-settings";
const JANITOR: &str = "/janitors/clarp-recording-review";

fn save_for_review(host: &Host, key: &str, skip: bool) -> String {
    let mut headers = vec![("Content-Type", "audio/mp4"), ("X-Client-Id", key)];
    if skip {
        headers.push(("X-Recording-Auto-Transcribe", "false"));
    }
    let response = fetch(
        host,
        OWNER,
        "POST",
        "/recordings",
        &headers,
        b"synthetic clip",
    );
    assert!(matches!(response.status, 200 | 201), "{}", response.text());
    let row: Value = serde_json::from_slice(&response.body).unwrap();
    format!("/recordings/{}/review", row["id"].as_str().unwrap())
}

#[test]
fn recording_review_outage_retry_opt_out_and_deletion() {
    let place = Place::new("review-no-speech");
    let (unselected, calls) = scribe_stand_in(r#"{"text":"must not receive this"}"#);
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "local"],
        &[
            ("ELEVEN_API_KEY", "test"),
            ("CLARP_SCRIBE_ENDPOINT", &unselected),
        ],
    );
    assert_eq!(host.get("/peers"), json!([]));
    assert_eq!(host.get(SETTINGS)["enabled"], true);
    assert_eq!(host.get(SETTINGS)["handoff"], "send_clear");
    assert!(host.get(SETTINGS)["upgrade_question"].is_null());
    let path = save_for_review(&host, "new", false);
    wait_for("waiting for speech", || {
        host.get(&path)["status"] == "waiting_transcription"
    });
    let waiting = host.get(&path);
    let janitor = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let log = format!("/log?session={janitor}&limit=100");
    assert!(waiting["retry_at_ms"].as_i64().unwrap() > 0);
    assert_eq!(save_for_review(&host, "new", false), path);
    let skipped = save_for_review(&host, "skip", true);
    assert_eq!(host.get(&skipped)["status"], "audio_only");
    let token = clarp_host::tool_token(OWNER);
    assert_eq!(
        host.ask_as(&token, "POST", &format!("{path}/retry"), None)
            .0,
        403
    );
    assert_eq!(host.ask("POST", &format!("{path}/retry"), None).0, 200);
    wait_for("second attempt", || {
        host.get(&path)["attempts"].as_i64().unwrap() >= 2
    });
    wait_for("one durable waiting notice", || {
        host.get(&log)
            .to_string()
            .contains("Waiting for transcription")
    });
    assert_eq!(
        host.ask("DELETE", path.trim_end_matches("/review"), None).0,
        200
    );
    assert_eq!(host.ask("GET", &path, None).0, 404);
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn recording_review_instructions_survive_settings_changes_and_restore_independently() {
    let place = Place::new("review-instructions");
    let host = place.start_with_token(OWNER);
    let old = host.get(JANITOR)["janitor"].clone();
    assert_eq!(old["template_id"], "recording-review");
    let change = |options: Value| {
        let rev = host.get(JANITOR)["janitor"]["revision"].clone();
        host.post(
            &format!("{JANITOR}/configure"),
            json!({"expected_revision":rev,"options":options}),
        )["janitor"]
            .clone()
    };
    let ours = change(json!({"instructions":"Keep all repetitions."}));
    assert_eq!(ours["instructions_customized"], true);
    assert_eq!(ours["new_default_available"], false);
    assert_eq!(ours["options"]["instructions"], "Keep all repetitions.");
    let set = change(json!({"handoff":"always_ask"}));
    assert_eq!(set["options"]["instructions"], "Keep all repetitions.");
    let reset = change(json!({"instructions":old["options"]["instructions"]}));
    assert_eq!(
        reset["options"]["instructions"],
        old["options"]["instructions"]
    );
    assert_eq!(reset["options"]["handoff"], "always_ask");
    assert_eq!(reset["instructions_customized"], false);
    assert!(
        !reset["configured_option_keys"]
            .as_array()
            .unwrap()
            .contains(&json!("instructions"))
    );
}

#[test]
fn recording_review_selected_local_hands_off_once_in_both_modes() {
    let place = Place::new("review-delivery");
    let (failed, first) = scribe_stand_in(r#"{"error":"outage"}"#);
    let (heard, next) = scribe_stand_in(r#"{"text":"wrong cloud"}"#);
    let worker = place.root.join("local.sh");
    std::fs::write(
        &worker,
        WHISPER_STAND_IN.replace("Open the log of $bytes bytes.", "count boats"),
    )
    .unwrap();
    // The frozen plan is private to the Host. Observe restart and receipt invariants
    // on this disposable library independently of the text-only app response.
    let ledger = |path: &str| -> Value {
        let db = rusqlite::Connection::open_with_flags(
            place.root.join("data/recordings.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let id = path.split('/').nth(2).unwrap();
        let body: String = db
            .query_row("SELECT body FROM recording_reviews WHERE id=?", [id], |r| {
                r.get(0)
            })
            .unwrap();
        serde_json::from_str(&body).unwrap()
    };
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
clip=json.loads(sys.stdin.read().split("INPUT:\n",1)[1])
if "answer" in clip:
    assert clip["answer"]=="Forget this request."
    answer={"action":"skip","agent_id":"","question":""}
else:
    assert clip["raw"]=="count boats"
    request={"agent_id":clip["agents"][0]["agent_id"],"text":"Count the boats.","excerpt":"count boats","clear":True,"owner_certain":True,"requires_approval":False}
    answer={"mended":"Count boats.","requests":[request,dict(request,text="Find the maps.",owner_certain=False),dict(request,text="Contact the marina.",requires_approval=True)]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[
            "--whisper-python",
            "sh",
            "--whisper-worker",
            worker.to_str().unwrap(),
            "--transcription-engine",
            "local",
        ],
        &[
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
            ("CLARP_OPENROUTER_STT_ENDPOINT", &failed),
            ("OPENROUTER_API_KEY", "test"),
            ("ELEVEN_API_KEY", "test"),
            ("CLARP_SCRIBE_ENDPOINT", &heard),
        ],
    );
    assert_eq!(host.get("/peers"), json!([]));
    let agent = host.get(JANITOR)["janitor"].clone();
    let session = agent["session"].as_str().unwrap();
    assert!(agent["is_janitor"] == true);
    assert!(
        !host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["session"] == session && a["is_janitor"] != true)
    );
    let target = host.new_agent("Harbor");
    host.send(&target, "sleep 30", "busy");
    assert_eq!(
        host.ask(
            "PATCH",
            "/janitors/defaults",
            Some(&json!({"deep":{"backend":"codex","model":"gpt-5.4"}}))
        )
        .0,
        200
    );
    for (n, mode) in ["send_clear", "always_ask"].iter().enumerate() {
        if n == 1 {
            host.post(
                &format!("{JANITOR}/configure"),
                json!({"expected_revision":agent["revision"],"options":{"handoff":mode}}),
            );
        }
        assert_eq!(host.get(SETTINGS)["handoff"], *mode);
        let path = save_for_review(&host, mode, false);
        wait_for("plan", || {
            ledger(&path)["requests"]
                .as_array()
                .is_some_and(|rows| rows.len() == 3)
        });
        let plan = ledger(&path);
        assert_eq!(plan["raw"], "count boats");
        assert_eq!(plan["mended"], "Count boats.");
        let shown = host.get(&path);
        assert_eq!(shown["raw"], "count boats");
        assert_eq!(shown["mended"], "Count boats.");
        for private in [
            "requests",
            "janitor_session",
            "live_session",
            "speakers",
            "announced",
        ] {
            assert!(shown.get(private).is_none(), "{private}");
        }
        assert_eq!(plan["requests"][1]["status"], "ask");
        assert_eq!(plan["requests"][2]["status"], "ask");

        let start = if n == 0 { 1 } else { 0 };
        wait_for("named decisions in Updates", || {
            ledger(&path)["requests"][start]["decision_id"].is_string()
        });
        let updated = ledger(&path);
        let decision = &updated["requests"][start]["decision_id"];
        let about = json!({"kind":"recording","id":shown["id"]});
        let cards = host.get(&format!(
            "/artifacts?session={session}&type=question&full=1"
        ));
        let card = cards["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["decision"]["decision_id"] == *decision)
            .unwrap_or_else(|| panic!("missing janitor card {decision}: {cards}"));
        assert_eq!(card["session"], session);
        assert_eq!(card["payload"]["about"], about);
        assert!(
            card["decision"]["context"]
                .as_str()
                .unwrap()
                .contains("count boats")
        );
        let source = host.get(path.trim_end_matches("/review"));
        assert!(
            card["decision"]["question"]
                .as_str()
                .unwrap()
                .contains(source["title"].as_str().unwrap())
        );
        if host.get("/server-info")["contract"]["features"]["janitor_decisions"].is_number() {
            let inbox = host.get("/attention?decision_format=2");
            let item = inbox["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["decision_id"] == *decision)
                .unwrap();
            assert_eq!(item["about"], about);
            assert_eq!(item["session"], session);
        }
        let resolve = format!("/decisions/{}/resolve", decision.as_str().unwrap());
        let answer =
            json!({"expected_revision":1,"answer":{"option_id":if n==1{"send"}else{"skip"}}});
        assert_eq!(
            host.ask_as(
                &clarp_host::tool_token(OWNER),
                "POST",
                &resolve,
                Some(&answer)
            )
            .0,
            403
        );
        host.post(&resolve, answer.clone());
        host.post(&resolve, answer);
        wait_for("settled decision", || {
            ledger(&path)["requests"][start]["status"] == if n == 1 { "sent" } else { "dismissed" }
        });
        wait_for("mailbox receipt", || {
            ledger(&path)["requests"][0]["status"] == "sent"
        });
        assert_eq!(
            host.get(&format!("/turn-queue?session={target}"))["items"]
                .as_array()
                .unwrap()
                .len(),
            n + 1
        );
    }
    // A route change asks the owner for the intended agent, then sends the
    // actual typed answer to the reader. A withdrawal there forwards nothing.
    let path = save_for_review(&host, "always_ask", false);
    wait_for("third request card", || {
        ledger(&path)["requests"][2]["decision_id"].is_string()
    });
    let ask = ledger(&path)["requests"][2]["decision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.post(
        &format!("/decisions/{ask}/resolve"),
        json!({"expected_revision":1,"answer":{"option_id":"another"}}),
    );
    wait_for("another agent question", || {
        ledger(&path)["requests"][2]["decision_id"]
            .as_str()
            .is_some_and(|next| next != ask)
    });
    let follow = ledger(&path)["requests"][2]["decision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.post(
        &format!("/decisions/{follow}/resolve"),
        json!({"expected_revision":1,"answer":{"text":"Forget this request."}}),
    );
    wait_for("custom reply interpreted", || {
        ledger(&path)["requests"][2]["status"] == "dismissed"
    });
    assert!(first.lock().unwrap().is_empty());
    assert!(next.lock().unwrap().is_empty());
    wait_for("delivery in the janitor's activity log", || {
        host.get(&format!("/log?session={session}&limit=100"))
            .to_string()
            .contains("Sent to")
    });
    // Crash window after journal acceptance and before the review receipt.
    // Restore just that unfinished outbox row while the Host is down.
    let path = save_for_review(&host, "always_ask", false);
    let plan = ledger(&path);
    host.kill();
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    assert_eq!(db.execute("UPDATE recording_reviews SET due=0,body=json_set(body,'$.requests[0].status','pending','$.requests[0].sent_at_ms',null) WHERE id=?",[plan["id"].as_str().unwrap()]).unwrap(),1);
    drop(db);
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get(SETTINGS)["handoff"], "always_ask");
    wait_for("recovery of the lost receipt", || {
        ledger(&path)["requests"][0]["status"] == "sent"
    });
    assert_eq!(
        ledger(&path)["requests"][0]["id"],
        plan["requests"][0]["id"]
    );
    assert_eq!(
        host.get(&format!("/turn-queue?session={target}"))["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn recording_review_restarts_between_the_final_receipt_and_the_activity_note() {
    let place = Place::new("review-note");
    let host = place.start_with_token(OWNER);
    let path = save_for_review(&host, "saved", true);
    let id = path.split('/').nth(2).unwrap();
    host.kill();
    // No remaining question or delivery can wake this review. Simulate a stop
    // after reading a finished plan, before the activity note was committed.
    let body = json!({
        "id":id, "status":"ready", "attempts":0, "raw":"Waves.",
        "speakers":"speakers not told apart", "mended":"Waves.",
        "requests":[], "announced":false
    });
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    db.execute(
        "INSERT INTO recording_reviews(id,due,body) VALUES(?,NULL,?)",
        [id, &body.to_string()],
    )
    .unwrap();
    drop(db);
    let host = place.start_with_token(OWNER);
    let worker = host.get(JANITOR)["janitor"].clone();
    let log = format!(
        "/log?session={}&limit=100",
        worker["session"].as_str().unwrap()
    );
    wait_for("activity note after restart", || {
        host.get(&log).to_string().contains("No requests found")
    });
    assert_eq!(host.get(&path)["mended"], "Waves.");
}

#[test]
fn recording_review_upgrades_ask_once_never_replay_and_respect_live_ownership() {
    let place = Place::new("review-upgrade");
    let old_place = Place::new("old-audio-only");
    let previous = old_place.start_with_token(OWNER);
    let old = save_for_review(&previous, "old", true);
    previous.kill();
    std::fs::create_dir_all(place.root.join("data")).unwrap();
    let source = rusqlite::Connection::open(old_place.root.join("data/recordings.sqlite")).unwrap();
    source
        .execute(
            "VACUUM INTO ?",
            [place.root.join("data/recordings.sqlite").to_str().unwrap()],
        )
        .unwrap();
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    db.execute_batch("DROP TABLE recording_review_upgrade; DROP TABLE recording_reviews;")
        .unwrap();
    drop(db);
    let host = place.start_with_token(OWNER);
    let question = host.get(SETTINGS);
    assert_eq!(question["enabled"], Value::Null);
    assert_eq!(question["handoff"], "send_clear");
    let before = save_for_review(&host, "before", false);
    let answer = |enable| json!({"enabled":enable,"revision":question["revision"]});
    assert_eq!(host.ask("PATCH", SETTINGS, Some(&answer(false))).0, 200);
    assert_eq!(host.ask("PATCH", SETTINGS, Some(&answer(true))).0, 409);
    host.kill();
    let host = place.start_with_token(OWNER);
    let declined = host.get(SETTINGS);
    assert_eq!(declined["enabled"], false);
    host.post(
        &format!("{JANITOR}/enabled"),
        json!({"expected_revision":declined["revision"],"enabled":true}),
    );
    assert_eq!(host.get(SETTINGS)["enabled"], true);
    assert!(host.get(SETTINGS)["upgrade_question"].is_null());
    for path in [before, old] {
        assert_eq!(host.get(&path)["status"], "audio_only");
    }
    let (_, session) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id":"live"})),
    );
    let id = session["id"].as_str().unwrap();
    let path = format!("/recordings/sessions/{id}");
    for enabled in [true, false] {
        assert_eq!(
            host.ask(
                "PUT",
                &format!("{path}/live-agent"),
                Some(&json!({"enabled":enabled,"device_id":"test-phone"}))
            )
            .0,
            200
        );
    }
    let put = fetch(
        &host,
        OWNER,
        "PUT",
        &format!("{path}/chunks/0"),
        &[],
        b"sample",
    );
    assert_eq!(put.status, 200);
    host.post(&format!("{path}/finalize"), json!({"total_chunks":1}));
    let db = rusqlite::Connection::open_with_flags(
        place.root.join("data/recordings.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let owner: String = db
        .query_row(
            "SELECT json_extract(body,'$.live_session') FROM recording_reviews WHERE id=?",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owner, id);
}

#[test]
fn recording_review_preserves_speakers_and_times_across_a_long_pause_when_deep_is_unavailable() {
    let place = Place::new("review-speakers");
    // A real forty-minute M4A with tones only at either end. The provider is
    // a stand-in, so this tests transport and evidence retention, not accuracy.
    let file = place.root.join("long.m4a");
    let made = clarp_sealed::command("ffmpeg", sealed::sealed(&[], &place.root, &[]))
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            concat!(
                "sine=frequency=510:sample_rate=16000:duration=1,apad=pad_dur=2398[a];",
                "sine=frequency=310:sample_rate=16000:duration=1[b];[a][b]concat=n=2:v=0:a=1"
            ),
            "-threads",
            "1",
            "-c:a",
            "aac",
            "-y",
        ])
        .arg(&file)
        .status()
        .unwrap();
    assert!(made.success());
    let clip = std::fs::read(file).unwrap();
    let (url, requests) = scribe_stand_in(
        r#"{"text":"Hello. Hi.","words":[{"speaker_id":"speaker_0","text":"Hello.","start":0.25,"end":0.75},{"speaker_id":"speaker_1","text":"Hi.","start":2399.5,"end":2400.0}]}"#,
    );
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("ELEVEN_API_KEY", "fixture"),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
        ],
    );
    let answer = fetch(
        &host,
        OWNER,
        "POST",
        "/recordings",
        &[
            ("Content-Type", "audio/mp4"),
            ("X-Client-Id", "two"),
            ("X-Recording-Duration-Ms", "2400000"),
        ],
        &clip,
    );
    assert_eq!(answer.status, 201);
    let row: Value = serde_json::from_slice(&answer.body).unwrap();
    let path = format!("/recordings/{}/review", row["id"].as_str().unwrap());
    // Debug builds decode forty minutes of AAC locally before the first model run.
    wait_within(
        "long recording reached the reader",
        Duration::from_secs(180),
        || host.get(&path)["status"] == "waiting_model",
    );
    let job = host.get(&path);
    assert_eq!(job["raw"], "Hello. Hi.");
    assert_eq!(job["speaker_segments"], json!([[1, "Hello."], [2, "Hi."]]));
    assert_eq!(
        job["timed_segments"],
        json!([[0.25, 0.75, "Hello."], [2399.5, 2400.0, "Hi."]])
    );
    assert_eq!(host.ask("POST", &format!("{path}/retry"), None).0, 200);
    wait_for("retry model", || host.get(&path)["attempts"] == 2);
    let uploads = requests.lock().unwrap();
    assert_eq!(uploads.len(), 1);
    assert!(uploads[0].contains(String::from_utf8_lossy(&clip).as_ref()));
}

#[test]
fn recording_review_preflight_keeps_failed_segments_and_wakes_only_after_save() {
    let place = Place::new("recording-tool-outage");
    let bin = place.root.join("media-tools");
    std::fs::create_dir(&bin).unwrap();
    // A broken installation is as unavailable as a missing one. Restrict the test
    // Host's search path so the build machine's installed tools cannot rescue it.
    let ffmpeg = bin.join("ffmpeg");
    let probe = bin.join("ffprobe");
    program(&ffmpeg, "#!/bin/sh\nexit 1\n");
    program(&probe, "#!/bin/sh\nexit 1\n");
    let host = place.start_in(OWNER, &[], &[("PATH", bin.to_str().unwrap())]);
    assert_eq!(host.get("/peers"), json!([]));
    let check = || host.get("/recordings/upload-options");
    let unavailable = check();
    assert_eq!(unavailable["preferred"], "single_file");
    assert_eq!(unavailable["ffmpeg"], false);
    assert_eq!(unavailable["ffprobe"], false);

    let agent = host.post("/agents", json!({"name":"Inbox","backend":"claude"}));
    let session = agent["session"].as_str().unwrap();
    host.post("/janitors",json!({
        "session":session,"template_id":"scheduled-prompt","options":{"instructions":"Check saves."},
        "attachments":[{"trigger_id":"capture-ready","config":{"coalesce_seconds":300}}]
    }));
    let path = format!("/janitors/{session}");
    let enable = |enabled| {
        let rev = host.get(&path)["janitor"]["revision"].clone();
        host.post(
            &format!("{path}/enabled"),
            json!({"enabled":enabled,"expected_revision":rev}),
        );
    };
    let armed = || host.get(&path)["janitor"]["attachments"][0]["next_run_at"].is_i64();
    enable(true);
    let (_, created) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id":"interrupted"})),
    );
    let id = created["id"].as_str().unwrap();
    let item = format!("/recordings/sessions/{id}");
    for n in 0..2 {
        assert_eq!(
            fetch(
                &host,
                OWNER,
                "PUT",
                &format!("{item}/chunks/{n}"),
                &[],
                b"sample"
            )
            .status,
            200
        );
    }
    let recover = || {
        host.ask(
            "POST",
            &format!("{item}/finalize"),
            Some(&json!({"recover":true})),
        )
    };
    // A missing probe must not turn every segment into a damaged recording.
    program(
        &ffmpeg,
        "#!/bin/sh\nif [ \"$1\" = -version ]; then exit 0; fi\nexit 1\n",
    );
    std::fs::remove_file(&probe).unwrap();
    let advice = check();
    assert_eq!(advice["ffmpeg"], true);
    assert_eq!(advice["ffprobe"], false);
    assert_eq!(advice["preferred"], "single_file");
    let (status, why) = recover();
    assert_eq!(status, 503, "{why}");
    assert_eq!(why["tool"], "ffprobe");
    assert_eq!(host.get(&item)["received_seqs"], json!([0, 1]));
    assert_eq!(host.get("/recordings")["total"], 0);
    assert!(!armed());
    let direct = save_for_review(&host, "direct", false);
    assert!(armed());
    assert_ne!(host.get(&direct)["status"], "audio_only");
    enable(false);
    enable(true);
    assert_eq!(save_for_review(&host, "direct", false), direct);
    assert!(!armed());

    // A successful tool retry uses the original session without uploading again.
    program(&probe, "#!/bin/sh\nexit 0\n");
    program(
        &ffmpeg,
        "#!/bin/sh\nif [ \"$1\" = -version ]; then exit 0; fi\nfor out in \"$@\"; do :; done\nprintf 'joined' > \"$out\"\n",
    );
    assert_eq!(check()["preferred"], "rolling");
    let (status, row) = recover();
    assert_eq!(status, 200, "{row}");
    assert_eq!(row["id"], id);
    assert!(armed());
    enable(false);
    enable(true);
    assert_eq!(recover().0, 200);
    assert!(!armed());
}

/// An app cannot disable answer delivery by sending a field reserved for Host workers.
#[test]
fn recording_review_host_delivery_is_not_settable_in_a_request_body() {
    let place = Place::new("decision-delivery-boundary");
    let host = place.start_with_token(OWNER);
    let session = host.new_agent("Tides");
    let ask = json!({
        "session": session, "title": "Tides", "question": "Look up high tide?",
        "reference_id": "recording-request:example:0", "host_managed_answer":true,
        "by_host":true, "payload":{"host_managed_answer":true}
    });
    let (status, created) = host.ask("POST", "/decisions", Some(&ask));
    assert_eq!(status, 201, "{created}");
    let decision = &created["artifact"]["decision"];
    let id = decision["decision_id"].as_str().unwrap();
    host.post(
        &format!("/decisions/{id}/resolve"),
        json!({"choice":"accepted","expected_revision":decision["revision"]}),
    );
    wait_for("ordinary answer to reach the agent", || {
        host.conversation(&session)
            .iter()
            .any(|(_, text)| text.contains(id) && text.contains("Look up high tide?"))
    });
}

#[test]
fn recording_review_borrows_the_janitors_speech_policy_without_a_second_cloud_attempt() {
    let place = Place::new("review-janitor-hearing");
    let (primary, first) = scribe_stand_in(r#"{"error":"outage"}"#);
    let (secondary, second) = scribe_stand_in(r#"{"text":"not authorized as a fallback"}"#);
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("CLARP_OPENROUTER_STT_ENDPOINT", &primary),
            ("OPENROUTER_API_KEY", "test"),
            ("CLARP_SCRIBE_ENDPOINT", &secondary),
            ("ELEVEN_API_KEY", "test"),
        ],
    );
    assert_eq!(host.get("/peers"), json!([]));
    let agent = host.get(JANITOR)["janitor"].clone();
    let session = agent["session"].as_str().unwrap();
    let (code, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "transcription",
            "agent",
            "--session",
            session,
            "--engines",
            "openrouter:microsoft/mai-transcribe-2.5,elevenlabs:scribe_v3",
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    let path = save_for_review(&host, "shared-hearing", false);
    wait_for("chosen service failed", || {
        host.get(&path)["status"] == "waiting_transcription"
    });
    assert_eq!(first.lock().unwrap().len(), 1);
    let response = fetch(
        &host,
        OWNER,
        "POST",
        "/transcribe",
        &[
            ("Content-Type", "audio/mp4"),
            ("X-Transcription-Session", session),
        ],
        b"synthetic clip",
    );
    assert!(response.status >= 400, "{}", response.text());
    assert_eq!(first.lock().unwrap().len(), 2);
    assert!(second.lock().unwrap().is_empty());
    assert!(!host.get("/voice-events").to_string().contains(session));
    assert_eq!(
        std::fs::read_dir(place.root.join("data/heard"))
            .map(|rows| rows.count())
            .unwrap_or_default(),
        0
    );
}

#[test]
fn recording_review_rechecks_backup_after_restart_and_preserves_unverifiable_requests() {
    let place = Place::new("review-second-hearing");
    let (outage, first) = speech_reply_stand_in("503 Unavailable", "{}");
    let (recovered, second) =
        scribe_stand_in(r#"{"text":"Count goats. Check the map.","words":[]}"#);
    let worker = place.root.join("local.sh");
    std::fs::write(
        &worker,
        WHISPER_STAND_IN.replace(
            "Open the log of $bytes bytes.",
            "Count boats. Check the map. Delete the map.",
        ),
    )
    .unwrap();
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
clip=json.loads(sys.stdin.read().split("INPUT:\n",1)[1])
target=clip["agents"][0]["agent_id"]
def row(text, **fields):
    return dict(agent_id=target, text=text, excerpt=text, clear=True, owner_certain=True, requires_approval=False, **fields)
if "earlier" in clip:
    prior=clip["earlier"]
    assert prior["raw"]=="Count boats. Check the map. Delete the map."
    assert clip["raw"]=="Count goats. Check the map."
    sent,held,deleted=prior["requests"]
    assert [sent["status"],held["status"],deleted["status"]]==["sent","verify","verify"]
    answer=dict(mended=clip["raw"],requests=[row("Check the map.",previous_id=held["id"])],
        settled=[dict(id=sent["id"],correction="It was goats, not boats."),dict(id=deleted["id"],correction="")])
else:
    assert clip["backup"]["chosen"]=="elevenlabs:scribe_v3"
    remove=row("Delete the map.",reliable=True)
    remove["requires_approval"]=True
    answer=dict(mended=clip["raw"],requests=[row("Count boats.",reliable=True),row("Check the map.",reliable=False),remove])
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let start = |endpoint: &str| {
        place.start_in(
            OWNER,
            &[
                "--whisper-python",
                "sh",
                "--whisper-worker",
                worker.to_str().unwrap(),
                "--transcription-engine",
                "elevenlabs:scribe_v3",
            ],
            &[
                ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
                ("ELEVEN_API_KEY", "test"),
                ("CLARP_SCRIBE_ENDPOINT", endpoint),
            ],
        )
    };
    let host = start(&outage);
    let target = host.new_agent("Harbor");
    host.send(&target, "sleep 60", "busy");
    assert_eq!(
        host.ask(
            "PATCH",
            "/janitors/defaults",
            Some(&json!({"deep":{"backend":"codex","model":"gpt-5.4"}}))
        )
        .0,
        200
    );
    let path = save_for_review(&host, "provisional", false);
    let missing = save_for_review(&host, "missing", false);
    let ledger = |path: &str| -> Value {
        let db = rusqlite::Connection::open_with_flags(
            place.root.join("data/recordings.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let body: String = db
            .query_row(
                "SELECT body FROM recording_reviews WHERE id=?",
                [path.split('/').nth(2).unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        serde_json::from_str(&body).unwrap()
    };
    for clip in [&path, &missing] {
        wait_for("provisional receipt and a durable retry", || {
            ledger(clip)["announced"] == true
        });
        let job = ledger(clip);
        assert_eq!(job["requests"][0]["status"], "sent");
        for n in [1, 2] {
            assert_eq!(job["requests"][n]["status"], "verify");
            assert!(job["requests"][n]["decision_id"].is_null());
        }
        let view = host.get(clip);
        assert_eq!(view["backup"]["phase"], "waiting");
        assert_eq!(view["backup"]["engine"], view["engine"]);
        assert!(view["backup"].get("requests").is_none());
        assert!(view["retry_at_ms"].is_number());
    }
    let file = host.get(missing.trim_end_matches("/review"))["file_path"]
        .as_str()
        .unwrap()
        .to_owned();
    let sent = ledger(&path)["requests"][0]["id"].clone();
    assert_eq!(first.lock().unwrap().len(), 2);
    let worker = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let callback = fetch(
        &host,
        OWNER,
        "POST",
        "/transcribe",
        &[
            ("Content-Type", "audio/mp4"),
            ("X-Transcription-Session", worker.as_str()),
        ],
        b"synthetic clip",
    );
    assert_eq!(callback.status, 200);
    let heard: Value = serde_json::from_slice(&callback.body).unwrap();
    assert_eq!(heard["stt"]["backup_for"], "elevenlabs:scribe_v3");
    assert_eq!(heard["stt"]["effective_engine"], host.get(&path)["engine"]);
    // While the service is down a recheck must not call the backup again.
    assert_eq!(host.ask("POST", &format!("{path}/retry"), None).0, 200);
    wait_for("failed recheck leaves the same plan deferred", || {
        ledger(&path)["attempts"] == 1
    });
    assert_eq!(ledger(&path)["requests"][1]["status"], "verify");
    assert_eq!(ledger(&path)["requests"][0]["id"], sent);
    assert_eq!(first.lock().unwrap().len(), 4);
    host.kill();
    std::fs::remove_file(file).unwrap();
    let host = start(&recovered);
    for clip in [&path, &missing] {
        assert_eq!(host.ask("POST", &format!("{clip}/retry"), None).0, 200);
    }
    wait_for("backup requests reconciled", || {
        let checked = ledger(&path);
        checked["backup"]["phase"] == "checked"
            && checked["announced"] == true
            && ledger(&missing)["requests"][2]["decision_id"].is_string()
    });
    let checked = ledger(&path);
    assert_eq!(checked["backup"]["requests"][0]["id"], sent);
    let deliveries = checked["requests"].as_array().unwrap();
    assert_eq!(deliveries.len(), 2);
    assert!(deliveries.iter().all(|r| r["status"] == "sent"));
    assert!(deliveries.iter().any(|r| r["corrects"] == sent));
    assert!(deliveries.iter().any(|r| r["text"] == "Check the map."));
    let view = host.get(&path);
    assert_eq!(view["raw"], "Count goats. Check the map.");
    assert_eq!(
        view["backup"]["raw"],
        "Count boats. Check the map. Delete the map."
    );
    assert_eq!(view["engine"], "elevenlabs:scribe_v3");
    assert_eq!(host.get(&missing)["backup"]["phase"], "missing");
    assert_eq!(second.lock().unwrap().len(), 1);
    assert_eq!(host.ask("POST", &format!("{path}/retry"), None).0, 409);
    assert_eq!(
        host.get(&format!("/turn-queue?session={target}"))["items"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let removed = ledger(&missing);
    let id = removed["id"].as_str().unwrap();
    assert_eq!(
        host.ask("DELETE", missing.trim_end_matches("/review"), None)
            .0,
        200
    );
    let db = rusqlite::Connection::open_with_flags(
        place.root.join("data/recordings.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let status = |i: usize| {
        db.query_row(
            "SELECT status FROM recording_request_ledger WHERE recording_id=? AND request_id=?",
            rusqlite::params![id, removed["requests"][i]["id"].as_str().unwrap()],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(status(0), "sent");
    assert_eq!(status(1), "recording deleted");
    assert_eq!(status(2), "recording deleted");
    assert!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM recording_reviews WHERE id=?)",
            [id],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    assert_eq!(
        host.get(&format!("/turn-queue?session={target}"))["items"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn recording_review_language_refusal_stops_retries_and_releases_questions_to_the_owner() {
    let place = Place::new("review-language");
    let worker = place.root.join("whisper.sh");
    std::fs::write(
        &worker,
        WHISPER_STAND_IN.replace("Open the log of $bytes bytes.", "Find a map."),
    )
    .unwrap();
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
clip=json.loads(sys.stdin.read().split("INPUT:\n",1)[1])
assert clip["backup"]["chosen"]=="deepgram:nova-3"
r=dict(agent_id=clip["agents"][0]["agent_id"],text="Find a map.",excerpt="Find a map.",clear=False,owner_certain=True,requires_approval=False,reliable=False)
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(dict(mended=clip["raw"],requests=[r]))}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let (nova, sent) = scribe_stand_in("{}");
    let (scribe, other) = scribe_stand_in(r#"{"text":"unexpected"}"#);
    let host = place.start_in(
        OWNER,
        &[
            "--whisper-python",
            "sh",
            "--whisper-worker",
            worker.to_str().unwrap(),
            "--whisper-model",
            "small",
        ],
        &[
            ("CLARP_NOVA_ENDPOINT", &nova),
            ("DEEPGRAM_API_KEY", "test"),
            ("CLARP_SCRIBE_ENDPOINT", &scribe),
            ("ELEVEN_API_KEY", "test"),
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
        ],
    );
    let _target = host.new_agent("Scout");
    let who = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    host.post(
        "/transcription-providers",
        json!({"engine":"elevenlabs:scribe_v3",
               "agent_languages":{(who.as_str()):"no,en"},
               "agent_engines":{(who.as_str()):"deepgram:nova-3"}}),
    );
    assert_eq!(
        host.ask(
            "PATCH",
            "/janitors/defaults",
            Some(&json!({"deep":{"backend":"codex","model":"gpt-5.4"}}))
        )
        .0,
        200
    );
    wait_for("local language fallback", || {
        let reply = fetch(
            &host,
            OWNER,
            "POST",
            "/transcribe",
            &[("X-Transcription-Session", who.as_str())],
            b"synthetic clip",
        );
        if reply.status == 503 {
            return false;
        }
        let result: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(reply.status, 200, "{result}");
        assert_eq!(result["stt"]["backup_for"], "deepgram:nova-3");
        assert_eq!(result["engine_fallback"]["reason"], "language_set");
        assert_eq!(
            result["engine_fallback"]["to"],
            result["stt"]["effective_engine"]
        );
        true
    });
    let path = save_for_review(&host, "language", false);
    wait_for("local transcript scheduled for verification", || {
        let review = host.get(&path);
        review["status"] == "waiting_primary" && review["retry_at_ms"].is_number()
    });
    assert_eq!(host.ask("POST", &format!("{path}/retry"), None).0, 200);
    wait_for("permanent refusal explained", || {
        host.get(&format!("/log?session={who}&limit=100"))
            .to_string()
            .contains("language combination")
    });
    let review = host.get(&path);
    assert_eq!(review["backup"]["phase"], "unsupported");
    assert_eq!(review["raw"], "Find a map.");
    assert!(review["retry_at_ms"].is_null());
    assert_eq!(host.ask("POST", &format!("{path}/retry"), None).0, 409);
    let cards = host.get(&format!("/artifacts?session={who}&type=question&full=1"));
    assert_eq!(cards["artifacts"].as_array().unwrap().len(), 1);
    assert!(sent.lock().unwrap().is_empty() && other.lock().unwrap().is_empty());
}

#[test]
fn recording_review_without_a_compatible_engine_wakes_on_changed_languages() {
    let place = Place::new("language-wake");
    let (nova, calls) = scribe_stand_in(
        r#"{"results":{"channels":[{"alternatives":[{"transcript":"Saved note."}]}]}}"#,
    );
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "deepgram:nova-3"],
        &[
            ("CLARP_NOVA_ENDPOINT", &nova),
            ("DEEPGRAM_API_KEY", "test"),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
        ],
    );
    let who = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let set = |language: &str| {
        host.post(
            "/transcription-providers",
            json!({"agent_languages":{(who.as_str()):language}}),
        )
    };
    set("no,en");
    let response = fetch(
        &host,
        OWNER,
        "POST",
        "/transcribe",
        &[("X-Transcription-Session", who.as_str())],
        b"made-up speech",
    );
    assert_eq!(response.status, 422);
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["error"], "language_set_unsupported");
    let path = save_for_review(&host, "not-supported", false);
    wait_for("owner receives setup notice", || {
        host.get(&format!("/log?session={who}&limit=100"))
            .to_string()
            .contains("language combination")
    });
    let pending = host.get(&path);
    assert_eq!(pending["status"], "language_set_unsupported");
    assert!(pending["retry_at_ms"].is_null() && calls.lock().unwrap().is_empty());
    set("en");
    wait_for("new language setting applied to retained audio", || {
        host.get(&path)["raw"] == "Saved note."
    });
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[test]
fn recording_review_waits_for_a_late_batch_response_without_resending() {
    let place = Place::new("late-recording");
    let (url, requests) = scripted_speech(
        vec![("200 OK", r#"{"text":"Arrived.","words":[]}"#)],
        Duration::from_millis(310),
    );
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("ELEVEN_API_KEY", "fixture"),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
        ],
    );
    let path = save_for_review(&host, "slow", false);
    wait_within(
        "reply after the service accepts the entire clip",
        Duration::from_secs(60),
        || host.get(&path)["raw"] == "Arrived.",
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
}

fn seam_fixture() -> Vec<u8> {
    let pcm: Vec<_> = (0..(36 * 16_000))
        .flat_map(|i| {
            let amp = if (18 * 16_000..20 * 16_000).contains(&i) {
                0_i16
            } else if i % 32 < 16 {
                2500
            } else {
                -2500
            };
            amp.to_le_bytes()
        })
        .collect();
    clarp_speech::gemini_transcribe::wav_16k_mono(&pcm)
}

#[test]
fn recording_review_splits_only_on_size_or_provider_timeout_and_keeps_piece_speakers_separate() {
    for rejection in ["413 Payload Too Large", "504 Gateway Timeout"] {
        let place = Place::new("recording-rejected");
        let (url, requests) = scripted_speech(
            vec![
                (rejection, r#"{"error":"retry smaller"}"#),
                (
                    "200 OK",
                    r#"{"text":"Scout, find","words":[{"speaker_id":"a","text":"Scout,","start":16.5,"end":16.8},{"speaker_id":"a","text":"find","start":17.0,"end":17.3}]}"#,
                ),
                (
                    "200 OK",
                    r#"{"text":"a map.","words":[{"speaker_id":"a","text":"a","start":2.0,"end":2.1},{"speaker_id":"a","text":"map.","start":2.2,"end":2.5}]}"#,
                ),
            ],
            Duration::ZERO,
        );
        let host = place.start_in(
            OWNER,
            &["--transcription-engine", "elevenlabs:scribe_v3"],
            &[
                ("ELEVEN_API_KEY", "fixture"),
                ("CLARP_SCRIBE_ENDPOINT", &url),
                ("CLARP_CODEX_PROGRAM", "/bin/false"),
            ],
        );
        let wave = seam_fixture();
        let saved = fetch(
            &host,
            OWNER,
            "POST",
            "/recordings",
            &[("Content-Type", "audio/wav")],
            &wave,
        );
        let row: Value = serde_json::from_slice(&saved.body).unwrap();
        let path = format!("/recordings/{}/review", row["id"].as_str().unwrap());
        wait_for("joined pieces after whole-file refusal", || {
            host.get(&path)["status"] == "waiting_model"
        });
        let review = host.get(&path);
        assert_eq!(review["raw"], "Scout, find\na map.");
        assert_eq!(review["speaker_segments"], json!([]));
        let retries = || {
            host.heard
                .lock()
                .unwrap()
                .lines()
                .filter(|line| *line == "clarp-host: speech_upload_retry cause=timeout")
                .count()
        };
        if rejection.starts_with("504") {
            wait_for("one journal marker for the timed-out upload", || {
                retries() == 1
            });
        }
        assert_eq!(retries(), usize::from(rejection.starts_with("504")));
        let uploads = requests.lock().unwrap();
        assert_eq!(uploads.len(), 3);
        assert!(uploads[0].contains("name=\"diarize\"\r\n\r\ntrue\r\n"));
        assert!(
            uploads[1..]
                .iter()
                .all(|part| !part.contains("name=\"diarize\""))
        );
        assert!(uploads[0].contains(String::from_utf8_lossy(&wave).as_ref()));
    }
}

#[test]
fn recording_review_one_request_spans_a_cut_and_only_the_incomplete_piece_is_repeated() {
    let place = Place::new("recording-pause");
    let wav = seam_fixture();
    let (url, requests) = speech_replies(
        "200 OK",
        vec![
            r#"{"text":"Scout, find a map.","words":[{"speaker_id":"first","text":"Scout,","start":16.5,"end":16.8},{"speaker_id":"first","text":"find","start":17.0,"end":17.3},{"speaker_id":"second","text":"a","start":20.5,"end":20.6},{"speaker_id":"second","text":"map.","start":20.7,"end":21.0}]}"#,
            r#"{"text":"a map.","words":[{"speaker_id":"first","text":"a","start":2.0,"end":2.1},{"speaker_id":"first","text":"map.","start":2.2,"end":2.5}]}"#,
        ],
    );
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
clip=json.loads(sys.stdin.read().split("INPUT:\n",1)[1])
assert clip["raw"].split()==["Scout,","find","a","map."],clip["raw"]
assert clip["speaker_segments"][0]==[1,"Scout,"]
if clip["pieces"][1]["repeated"]:
    assert clip["speaker_segments"]==[[1,"Scout,"],[1,"find"],[0,"a map."]]
else:
    assert clip["speaker_segments"][2]==[2,"a"]
assert len(clip["pieces"])==2
assert not clip["pieces"][0]["repeated"]
row=dict(agent_id=clip["agents"][0]["agent_id"],text="Find a map.",excerpt=clip["raw"],clear=True,owner_certain=True,requires_approval=False)
answer=dict(mended="Scout, find a map.",requests=[row],unheard=[1])
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("ELEVEN_API_KEY", "fixture"),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
        ],
    );
    let target = host.new_agent("Scout");
    host.send(&target, "sleep 30", "busy");
    assert_eq!(
        host.ask(
            "PATCH",
            "/janitors/defaults",
            Some(&json!({"deep":{"backend":"codex","model":"gpt-5.4"}}))
        )
        .0,
        200
    );
    let saved = fetch(
        &host,
        OWNER,
        "POST",
        "/recordings",
        &[("Content-Type", "audio/wav"), ("X-Client-Id", "seam")],
        &wav,
    );
    assert_eq!(saved.status, 201);
    let row: Value = serde_json::from_slice(&saved.body).unwrap();
    let path = format!("/recordings/{}/review", row["id"].as_str().unwrap());
    let queue = format!("/turn-queue?session={target}");
    wait_for("one joined handoff after verification", || {
        host.get(&queue)["items"]
            .as_array()
            .is_some_and(|rows| rows.len() == 1)
    });
    let review = host.get(&path);
    assert_eq!(review["raw"], "Scout, find\na map.");
    assert_eq!(review["mended"], "Scout, find a map.");
    assert_eq!(review["unheard_ms"].as_array().unwrap().len(), 1);
    let received = requests.lock().unwrap();
    assert_eq!(
        review["speaker_segments"],
        json!([[1, "Scout,"], [1, "find"], [0, "a map."]])
    );
    assert_eq!(received.len(), 2);
    assert!(received[0].contains("name=\"diarize\"\r\n\r\ntrue\r\n"));
    assert!(!received[1].contains("name=\"diarize\""));
    assert!(received[0].contains(String::from_utf8_lossy(&wav).as_ref()));
    let payload = |idx: usize| {
        received[idx]
            .split_once("RIFF")
            .unwrap()
            .1
            .split("\r\n------clarp")
            .next()
            .unwrap()
    };
    assert_ne!(payload(0), payload(1));
    assert!(payload(1).len() < payload(0).len());
    assert_eq!(host.get(&queue)["items"].as_array().unwrap().len(), 1);
}

#[test]
fn recording_review_restart_reuses_a_whole_receipt_and_resends_unconfirmed_audio() {
    let place = Place::new("review-receipts");
    let (endpoint, calls) = scribe_stand_in(r#"{"text":"Kept.","words":[]}"#);
    let start = || {
        place.start_in(
            OWNER,
            &["--transcription-engine", "elevenlabs:scribe_v3"],
            &[
                ("ELEVEN_API_KEY", "fixture"),
                ("CLARP_SCRIBE_ENDPOINT", &endpoint),
                ("CLARP_CODEX_PROGRAM", "/bin/false"),
            ],
        )
    };
    let host = start();
    let kept = save_for_review(&host, "receipt", false);
    wait_for("durable transcript before the reader", || {
        host.get(&kept)["status"] == "waiting_model"
    });
    let uncertain = save_for_review(&host, "interrupted", true);
    host.kill();
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    let known = kept.split('/').nth(2).unwrap();
    let unknown = uncertain.split('/').nth(2).unwrap();
    // Simulate a crash immediately after capturing the response, and a
    // different one immediately before the response was committed.
    db.execute(
        "UPDATE recording_reviews SET due=0,body=json_set(body,'$.raw',null,'$.status','queued',
        '$.retry_at_ms',null,'$.waiting_notice',json('false')) WHERE id=?",
        [known],
    )
    .unwrap();
    db.execute("INSERT INTO recording_reviews(id,due,body) SELECT ?,0,json_set(body,'$.id',?,'$.source','started') FROM recording_reviews WHERE id=?",[unknown,unknown,known]).unwrap();
    drop(db);
    let host = start();
    wait_for("receipt recovered without another upload", || {
        host.get(&kept)["raw"] == "Kept."
    });
    wait_for("interrupted recording resubmitted automatically", || {
        host.get(&uncertain)["raw"] == "Kept."
    });
    let worker = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let log = format!("/log?session={worker}&limit=100");
    wait_for("second upload logged", || {
        host.get(&log)
            .to_string()
            .contains("sent the recording again")
    });
    assert_eq!(calls.lock().unwrap().len(), 2);
    host.kill();
    let host = start();
    assert_eq!(host.get(&uncertain)["raw"], "Kept.");
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn recording_review_requests_anonymous_labels_only_for_a_whole_saved_upload() {
    let place = Place::new("review-diarization");
    let (url, requests) = scribe_stand_in(
        r#"{"text":"One. Unknown. Two. Back.","words":[{"speaker_id":"speaker_4","text":"One."},{"text":"Unknown."},{"speaker_id":"speaker_7","text":"Two."},{"speaker_id":"speaker_4","text":"Back."}]}"#,
    );
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("ELEVEN_API_KEY", "fixture"),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
        ],
    );
    let session = host.new_agent("Bystander");
    let worker = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    for name in [&session, &worker] {
        let reply = fetch(
            &host,
            OWNER,
            "POST",
            "/transcribe",
            &[("X-Transcription-Session", name.as_str())],
            b"voice message",
        );
        assert_eq!(reply.status, 200);
    }
    let path = save_for_review(&host, "anonymous", false);
    wait_for("provider labels", || host.get(&path)["raw"].is_string());
    let review = host.get(&path);
    assert_eq!(
        review["speaker_segments"],
        json!([[1, "One."], [0, "Unknown."], [2, "Two."], [1, "Back."]])
    );
    let uploads = requests.lock().unwrap();
    assert_eq!(uploads.len(), 3);
    assert!(
        uploads[..2]
            .iter()
            .all(|body| !body.contains("name=\"diarize\""))
    );
    assert!(uploads[2].contains("name=\"diarize\"\r\n\r\ntrue\r\n"));
    for option in [
        "infer_speaker_names",
        "detect_speaker_roles",
        "use_speaker_library",
        "num_speakers",
    ] {
        assert!(!uploads[2].contains(option));
    }
}

#[test]
fn recording_review_resumes_the_interrupted_part_or_gap_without_repeating_the_other_audio() {
    let place = Place::new("partial-receipts");
    let (endpoint, uploads) = scripted_speech(
        vec![
            ("413 Payload Too Large", "{}"),
            ("200 OK", r#"{"text":"First."}"#),
            ("200 OK", r#"{"text":"Second."}"#),
        ],
        Duration::ZERO,
    );
    let start = || {
        place.start_in(
            OWNER,
            &["--transcription-engine", "elevenlabs:scribe_v3"],
            &[
                ("ELEVEN_API_KEY", "fixture"),
                ("CLARP_SCRIBE_ENDPOINT", &endpoint),
                ("CLARP_CODEX_PROGRAM", "/bin/false"),
            ],
        )
    };
    let host = start();
    let saved = fetch(
        &host,
        OWNER,
        "POST",
        "/recordings",
        &[("Content-Type", "audio/wav")],
        &seam_fixture(),
    );
    let row: Value = serde_json::from_slice(&saved.body).unwrap();
    let id = row["id"].as_str().unwrap();
    let path = format!("/recordings/{id}/review");
    wait_for("first two pieces", || {
        host.get(&path)["status"] == "waiting_model"
    });
    assert_eq!(uploads.lock().unwrap().len(), 3);
    host.kill();
    for (n, retry) in [false, true].into_iter().enumerate() {
        let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
        // Crash after submitting the second part, with or without a first
        // reading that the model asked to repair. The first part has a receipt.
        db.execute(
            "UPDATE recording_reviews SET due=0, body=json_set(body,
            '$.raw',null,'$.status','queued','$.retry_at_ms',null,'$.attempts',0,
            '$.pieces[1].uploading',json('true'),'$.pieces[1].retry',json(?),
            '$.pieces[1].raw',?) WHERE id=?",
            rusqlite::params![
                if retry { "true" } else { "false" },
                if retry { "Partial." } else { "" },
                id
            ],
        )
        .unwrap();
        drop(db);
        let host = start();
        wait_for("only the unacknowledged piece was heard", || {
            host.get(&path)["raw"] == "First.\nSecond."
        });
        assert_eq!(uploads.lock().unwrap().len(), 4 + n);
        let worker = host.get(JANITOR)["janitor"]["session"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            host.get(&format!("/log?session={worker}&limit=100"))
                .to_string()
                .contains("sent part 2 of the recording again")
        );
        host.kill();
    }
}

#[test]
fn recording_review_approval_targets_new_session_and_retries_after_lockdown() {
    let place = Place::new("recording-approved-retry");
    let (url, _) = scribe_stand_in(r#"{"text":"Find the ferry.","words":[]}"#);
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
clip=json.loads(sys.stdin.read().split("INPUT:\n",1)[1])
row=dict(agent_id=clip["agents"][0]["agent_id"],text="Find the ferry.",excerpt=clip["raw"],clear=True,owner_certain=False,requires_approval=False)
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(dict(mended=clip["raw"],requests=[row]))}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("ELEVEN_API_KEY", "fixture"),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
        ],
    );
    let target = host.new_agent("Moss");
    host.send(&target, "First chat", "original");
    wait_for("initial conversation saved", || {
        host.state(&target) == "done"
    });
    assert_eq!(
        host.ask(
            "PATCH",
            "/janitors/defaults",
            Some(&json!({"deep":{"backend":"codex","model":"gpt-5.4"}}))
        )
        .0,
        200
    );
    let db = rusqlite::Connection::open_with_flags(
        place.root.join("data/recordings.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let worker = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    for key in ["rotated", "blocked"] {
        let path = save_for_review(&host, key, false);
        let row = || -> Value {
            let body: String = db
                .query_row(
                    "SELECT body FROM recording_reviews WHERE id=?",
                    [path.split('/').nth(2).unwrap()],
                    |r| r.get(0),
                )
                .unwrap();
            serde_json::from_str::<Value>(&body).unwrap()["requests"][0].clone()
        };
        wait_for("request card", || row()["decision_id"].is_string());
        let initial = row();
        let card = initial["decision_id"].as_str().unwrap();
        let visible = host.get(&format!("/artifacts?session={worker}&type=question&full=1"));
        assert!(
            visible
                .to_string()
                .contains("This may not have been said by you."),
            "{visible}"
        );
        let mut dest = initial["conversation_id"].clone();
        if key == "rotated" {
            dest = host.post(
                &format!("/agents/{target}/sessions/new"),
                json!({"mode":"fresh"}),
            )["conversation_id"]
                .clone();
            assert_ne!(dest, initial["conversation_id"]);
        } else {
            host.post(
                "/lockdown/start",
                json!({"duration_seconds":5,"label":"temporary"}),
            );
        }
        host.post(
            &format!("/decisions/{card}/resolve"),
            json!({"expected_revision":1,"answer":{"option_id":"send"}}),
        );
        if key == "blocked" {
            wait_for("refusal leaves an open retry card", || {
                row()["decision_id"].as_str().is_some_and(|d| d != card)
            });
            let inbox = host.get(&format!("/artifacts?session={worker}&type=question&full=1"));
            assert!(inbox.to_string().contains("Lockdown"), "{inbox}");
            assert_eq!(row()["confirmed"], true);
        }
        wait_for("approved work admitted", || row()["status"] == "sent");
        let sent = row();
        assert_eq!(sent["id"], initial["id"]);
        assert_eq!(sent["conversation_id"], dest);
        assert_eq!(sent["confirmed"], true);
        wait_for("request reaches the intended session exactly once", || {
            host.conversation(&target)
                .iter()
                .filter(|(role, text)| role == "user" && text.contains("Find the ferry."))
                .count()
                == if key == "rotated" { 1 } else { 2 }
        });
    }
}

#[test]
fn recording_review_uses_the_signed_in_default_then_explains_missing_setup() {
    let place = Place::new("review-login-choice");
    let claude = place.root.join("claude");
    let codex = place.root.join("codex");
    for dir in [&claude, &codex] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let probe = place.root.join("claude-cli");
    program(
        &probe,
        r#"#!/bin/sh
if [ "$1 $2" = "auth status" ]; then
  echo called >> "$(dirname "$0")/auth-checks"
  echo '{"loggedIn":false}'
fi
exit 1
"#,
    );
    let alternate = place.root.join("alternate");
    program(
        &alternate,
        r#"#!/bin/sh
if [ "$1" = exec ]; then touch "$(dirname "$0")/resent"; fi
exit 1
"#,
    );
    let auth = codex.join("auth.json");
    std::fs::write(&auth, r#"{"tokens":{"access_token":"synthetic-session"}}"#).unwrap();
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("CLAUDE_CONFIG_DIR", claude.to_str().unwrap()),
            ("CODEX_HOME", codex.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", probe.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", alternate.to_str().unwrap()),
        ],
    );
    assert_eq!(
        host.get("/janitors/defaults")["readiness"]["deep_reader"]["selected"]["backend"],
        "codex"
    );
    host.ask(
        "PATCH",
        "/janitors/defaults",
        Some(&json!({"deep":{"backend":"claude","model":"claude-opus-5-6"}})),
    );
    assert_eq!(host.get("/janitors/defaults")["deep"]["backend"], "claude");
    let path = save_for_review(&host, "setup", false);
    let session = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let log = format!("/log?session={session}&limit=100");
    wait_for("explain missing speech service", || {
        host.get(&log)
            .to_string()
            .contains("Settings → Transcription")
    });
    assert_eq!(host.get(&path)["status"], "waiting_transcription");
    // The selected tool needs its own sign-in, even while Codex is available.
    let (url, _) = scribe_stand_in(r#"{"text":"Test."}"#);
    host.kill();
    // What looks renewable on disk may have been revoked at the provider.
    std::fs::write(
        claude.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"old","expiresAt":1,"refreshToken":"revoked"}}"#,
    )
    .unwrap();
    let checks = place.root.join("auth-checks");
    std::fs::write(&checks, "").unwrap();
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("CLAUDE_CONFIG_DIR", claude.to_str().unwrap()),
            ("CODEX_HOME", codex.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", probe.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", alternate.to_str().unwrap()),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("ELEVEN_API_KEY", "fixture"),
        ],
    );
    host.post(&format!("{path}/retry"), json!({}));
    wait_for("sign-in failure", || {
        host.get(&log).to_string().contains("Sign in to Claude")
    });
    assert_eq!(std::fs::read_to_string(checks).unwrap(), "called\n");
    assert!(
        !place.root.join("resent").exists(),
        "a failed private read must not be sent to the alternate"
    );
}

#[test]
fn recording_review_without_a_default_sign_in_offers_a_choice() {
    let place = Place::new("no-default-reader");
    let probe = place.root.join("signed-out");
    program(
        &probe,
        r#"#!/bin/sh
echo '{"loggedIn":false}'
exit 1
"#,
    );
    let (url, _) = scribe_stand_in(r#"{"text":"Keep this private."}"#);
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("CLARP_CLAUDE_PROGRAM", probe.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
            ("CLARP_AGY_PROGRAM", "/bin/false"),
            ("CLARP_SCRIBE_ENDPOINT", &url),
            ("ELEVEN_API_KEY", "fixture"),
        ],
    );
    let path = save_for_review(&host, "no-sign-in", false);
    let who = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for("model sign-in choices", || {
        let log = host
            .get(&format!("/log?session={who}&limit=100"))
            .to_string();
        log.contains("Claude, Codex or Antigravity")
            && log.contains("Settings")
            && log.contains("Janitors")
    });
    assert_eq!(host.get(&path)["status"], "waiting_model");
    assert_eq!(host.get(&path)["raw"], "Keep this private.");
}

#[test]
fn recording_review_stale_backup_turns_into_a_warning_and_owner_question_after_restart() {
    check_question_after_recovery("same");
}

#[test]
fn recording_review_revises_in_place_and_rejects_stale_consent() {
    check_question_after_recovery("changed");
    check_question_after_recovery("during");
}

#[test]
fn recording_review_refusal_prevents_automatic_rephrased_work() {
    check_question_after_recovery("refused");
}

#[test]
fn recording_review_blocked_retry_cannot_outrun_the_chosen_service() {
    check_question_after_recovery("delayed");
}

#[test]
fn recording_review_reopens_an_answer_when_the_better_hearing_lacks_the_request() {
    check_question_after_recovery("gone");
}

#[test]
fn recording_review_approved_retry_does_not_wait_for_transcription() {
    check_question_after_recovery("approved");
}

fn check_question_after_recovery(case: &str) {
    let place = Place::new(&format!("review-expired-{case}"));
    let host = place.start_with_token(OWNER);
    let path = save_for_review(&host, "unconfirmed", true);
    let target = host.new_agent("Moss");
    let agents = host.get("/agents/snapshot");
    let agent = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["session"] == target)
        .unwrap();
    let id = path.split('/').nth(2).unwrap();
    let text = "Send the itinerary.";
    let mut job = json!({
        "id":id,"status":"waiting_primary","attempts":4,"raw":text,"speakers":"speakers not told apart",
        "mended":text,"announced":true,"verification_deadline_ms":1,
        "backup":{"phase":"waiting","chosen":"elevenlabs:scribe_v3","engine":"local","raw":text,
            "speaker_segments":[],"mended":text,"requests":[]},
        "requests":[{"id":"review-synthetic","agent_id":agent["agent_id"],"conversation_id":"old",
             "session":target,"text":text,"excerpt":text,"status":"verify","confirmed":false,
             "requires_approval":true,"owner_certain":false}]
    });
    if case == "delayed" {
        job["announced"] = json!(false);
        job["retry_at_ms"] = json!(4_000_000_000_000i64);
        let row = &mut job["requests"][0];
        row["status"] = json!("ask");
        row["conversation_id"] =
            host.get(&format!("/log?session={target}"))["conversation_id"].clone();
        row["requires_approval"] = json!(false);
        row["owner_certain"] = json!(true);
        row["delivery_issue"] = json!("Lockdown");
        row["deliver_after"] = json!(1);
    }
    assert_eq!(
        host.ask(
            "PATCH",
            "/janitors/defaults",
            Some(&json!({"deep":{"backend":"codex","model":"gpt-5.4"}}))
        )
        .0,
        200
    );
    let model = place.root.join("comparison");
    std::fs::write(place.root.join("scenario"), case).unwrap();
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
clip=json.loads(sys.stdin.read().split("INPUT:\n",1)[1])
row,=clip["earlier"]["requests"]
from pathlib import Path
import time
root=Path(__file__).parent
case=(root/"scenario").read_text()
if case in ("during","gone"):
    (root/"started").touch()
    for i in range(500):
        if (root/"resume").exists(): break
        time.sleep(.02)
refused=case=="refused"
assert row["status"]==("dismissed" if refused else "ask")
if refused: assert row["owner_answer"]["option_id"]=="skip"
updated=dict(previous_id="" if refused else row["id"],agent_id=row["agent_id"],text=clip["raw"],excerpt=clip["raw"],
             clear=True,owner_certain=case!="same",requires_approval=case=="same")
answer=dict(mended=clip["raw"],requests=[updated],settled=[dict(id=row["id"],correction="")] if refused else [])
if case in ("delayed","gone"):
    if case=="delayed": assert row["delivery_issue"]=="Lockdown"
    answer=dict(mended=clip["raw"],requests=[],settled=[dict(id=row["id"],correction="")])
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let (url, calls) = if case == "delayed" {
        scribe_stand_in(r#"{"text":"Only the wind."}"#)
    } else {
        scripted_speech(
            vec![
                ("503 Service Unavailable", "{}"),
                (
                    "200 OK",
                    if case == "gone" {
                        r#"{"text":"Only the wind."}"#
                    } else if case == "same" {
                        r#"{"text":"Send the itinerary."}"#
                    } else {
                        r#"{"text":"Send the itinerary tomorrow."}"#
                    },
                ),
            ],
            Duration::ZERO,
        )
    };
    host.kill();
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    db.execute(
        "INSERT INTO recording_reviews VALUES(?,0,?)",
        rusqlite::params![id, job.to_string()],
    )
    .unwrap();
    drop(db);
    let host = place.start_in(
        OWNER,
        &["--transcription-engine", "elevenlabs:scribe_v3"],
        &[
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
            ("ELEVEN_API_KEY", "test"),
            ("CLARP_SCRIBE_ENDPOINT", &url),
        ],
    );
    let who = host.get(JANITOR)["janitor"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let cards = format!("/artifacts?session={who}&type=question&full=1");
    if case == "delayed" {
        wait_for("delivery blocked while the waiting card is present", || {
            host.get(&cards).to_string().contains("Lockdown")
        });
        host.post(&format!("{path}/retry"), json!({}));
        wait_for(
            "the better hearing withdraws the unsupported handoff",
            || {
                host.get(&path)["backup"]["phase"] == "checked"
                    && host.get(&cards)["artifacts"][0]["decision"]["status"] == "cancelled"
            },
        );
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(host.conversation(&target).is_empty());
        return;
    }
    wait_for("question about the overdue hearing", || {
        host.get(&cards).to_string().contains("couldn’t verify")
    });
    let visible = host.get(&cards);
    let question = &visible["artifacts"][0]["decision"];
    assert_eq!(question["status"], "pending");
    assert!(
        question["context"]
            .as_str()
            .unwrap()
            .contains("This may not have been said by you.")
    );
    assert!(
        question["context"]
            .as_str()
            .unwrap()
            .contains("ask separately")
    );
    assert_eq!(host.get(&path)["backup"]["phase"], "overdue");
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "try before asking after a sleep"
    );
    assert!(host.get(&path)["retry_at_ms"].is_number());
    let card = question["decision_id"].as_str().unwrap();
    let resolve = |rev: i64, option: &str| {
        host.ask(
            "POST",
            &format!("/decisions/{card}/resolve"),
            Some(&json!({"expected_revision":rev,"answer":{"option_id":option}})),
        )
        .0
    };
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    let current = || {
        let body: String = db
            .query_row("SELECT body FROM recording_reviews WHERE id=?", [id], |r| {
                r.get(0)
            })
            .unwrap();
        serde_json::from_str::<Value>(&body).unwrap()["requests"][0].clone()
    };
    if case == "approved" {
        host.post(
            "/lockdown/start",
            json!({"duration_seconds":5,"label":"temporary"}),
        );
        assert_eq!(resolve(1, "send"), 200);
        wait_for(
            "approved retry is visible while the chosen service is unavailable",
            || {
                let row = current();
                row["confirmed"] == true
                    && row["deliver_after"].is_number()
                    && row["delivery_issue"]
                        .as_str()
                        .is_some_and(|s| s.contains("Lockdown"))
            },
        );
        wait_for("approval retries immediately after Lockdown", || {
            current()["status"] == "sent"
        });
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(host.get(&path)["backup"]["phase"], "overdue");
        return;
    }
    if case == "refused" {
        assert_eq!(resolve(1, "skip"), 200);
        wait_for("refused request recorded", || {
            current()["status"] == "dismissed"
        });
    }
    host.post(&format!("{path}/retry"), json!({}));
    if matches!(case, "during" | "gone") {
        wait_for("comparison in flight", || {
            place.root.join("started").exists()
        });
        assert_eq!(resolve(1, "send"), 200);
        std::fs::write(place.root.join("resume"), "").unwrap();
    }
    wait_for("chosen service returns with an existing request", || {
        host.get(&path)["backup"]["phase"] == "checked"
    });
    assert_eq!(calls.lock().unwrap().len(), 2);
    if case == "refused" {
        wait_for("new work alongside a refusal needs the owner", || {
            current()["decision_id"].is_string()
        });
        assert_eq!(current()["status"], "ask");
        assert_ne!(current()["decision_id"], card);
    } else {
        let revised = || host.get(&cards)["artifacts"][0]["decision"].clone();
        if case != "same" {
            wait_for("revised card under the same ID", || {
                let card = revised();
                if case == "gone" {
                    card["question"]
                        .as_str()
                        .is_some_and(|s| s.contains("didn’t hear this request"))
                } else {
                    card["context"]
                        .as_str()
                        .is_some_and(|s| s.contains("tomorrow"))
                }
            });
            assert_ne!(resolve(1, "send"), 200);
        }
        let seen = revised();
        assert_eq!(seen["decision_id"], card);
        assert_eq!(seen["status"], "pending");
        assert_eq!(current()["id"], "review-synthetic");
        let revision = seen["revision"].as_i64().unwrap();
        assert_eq!(
            revision,
            match case {
                "same" => 1,
                "during" | "gone" => 3,
                _ => 2,
            }
        );
        assert_eq!(resolve(revision, "skip"), 200);
        wait_for("owner’s answer applies to only this version", || {
            current()["status"] == "dismissed"
        });
    }
    assert!(host.conversation(&target).is_empty());
}

#[test]
fn recording_review_always_ask_after_a_refusal_uses_a_fresh_card() {
    let place = Place::new("review-after-refusal");
    let host = place.start_with_token(OWNER);
    let path = save_for_review(&host, "refused", true);
    let target = host.new_agent("Moss");
    let id = path.split('/').nth(2).unwrap();
    let janitor = host.get(JANITOR)["janitor"].clone();
    host.post(
        &format!("{JANITOR}/configure"),
        json!({"expected_revision":janitor["revision"],"options":{"handoff":"always_ask"}}),
    );
    let job = json!({
        "id":id,"status":"ready","attempts":0,"raw":"Check the map","speakers":"","mended":"Check the map",
        "requests":[{"id":"review-retry","agent_id":agent_id(&host,&target),"conversation_id":"old",
             "session":target,"text":"Check the map","excerpt":"Check the map","status":"ask","confirmed":false,
             "requires_approval":false,"round":1,"deliver_after":1,"delivery_issue":"Temporary refusal"}]
    });
    host.kill();
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    db.execute(
        "INSERT INTO recording_reviews VALUES(?,0,?)",
        rusqlite::params![id, job.to_string()],
    )
    .unwrap();
    let host = place.start_with_token(OWNER);
    let cards = format!(
        "/artifacts?session={}&type=question&full=1",
        janitor["session"].as_str().unwrap()
    );
    wait_for("fresh consent after the retry card was withdrawn", || {
        host.get(&cards)["artifacts"]
            .as_array()
            .is_some_and(|items| {
                items.iter().any(|a| {
                    a["decision"]["status"] == "pending"
                        && a["decision"]["question"]
                            .as_str()
                            .is_some_and(|q| q.contains("Who should handle"))
                })
            })
    });
    let body: String = db
        .query_row("SELECT body FROM recording_reviews WHERE id=?", [id], |r| {
            r.get(0)
        })
        .unwrap();
    let row = &serde_json::from_str::<Value>(&body).unwrap()["requests"][0];
    assert_eq!(row["round"], 2);
    assert_eq!(row["status"], "ask");
    assert!(host.conversation(&target).is_empty());
}

#[test]
fn recording_review_renewable_and_keychain_logins_keep_the_deep_choice() {
    let place = Place::new("review-local-login");
    let claude = place.root.join("claude-home");
    let codex = place.root.join("codex-home");
    for dir in [&claude, &codex] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(
        codex.join("auth.json"),
        r#"{"tokens":{"access_token":"fixture"}}"#,
    )
    .unwrap();
    let file = claude.join(".credentials.json");
    std::fs::write(
        &file,
        r#"{"claudeAiOauth":{"accessToken":"old","expiresAt":1,"refreshToken":"renewable"}}"#,
    )
    .unwrap();
    let probe = place.root.join("claude-cli");
    program(
        &probe,
        r#"#!/bin/sh
[ "$1 $2" = "auth status" ] || exit 1
dir=$(dirname "$0")/claude-home
if [ -f "$dir/.credentials.json" ]; then
  echo '{"loggedIn":false}'
  exit 1
fi
echo called >> "$dir/checks"
echo '{"loggedIn":true}'
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("CLAUDE_CONFIG_DIR", claude.to_str().unwrap()),
            ("CODEX_HOME", codex.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", probe.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
        ],
    );
    let check = |expected: &str| {
        let defaults = host.get("/janitors/defaults");
        assert_eq!(defaults["deep"]["backend"], "claude");
        for kind in ["deep", "deep_reader", "proactive"] {
            assert_eq!(
                defaults["readiness"][kind]["selected"]["backend"], expected,
                "{kind}: {defaults}"
            );
        }
    };
    check("claude");
    // When renewal also expired and the tool confirms sign-out, allow
    // the ready alternative. The stored preference remains unchanged.
    std::fs::write(&file,r#"{"claudeAiOauth":{"accessToken":"old","expiresAt":1,"refreshToken":"old","refreshTokenExpiresAt":1}}"#).unwrap();
    check("codex");
    std::fs::remove_file(file).unwrap();
    check("claude");
    check("claude");
    assert_eq!(
        std::fs::read_to_string(claude.join("checks")).unwrap(),
        "called\n"
    );
}

use super::*;
use sha2::{Digest, Sha256};

const MIB: usize = 1024 * 1024;
const SIZE: usize = 65 * MIB;
const START: &str = "/upload/chunked/start";

fn block(n: usize) -> [u8; 65536] {
    let mut bytes = [n as u8; 65536];
    bytes[..8].copy_from_slice(&(n as u64).to_le_bytes());
    bytes
}

// Generate the input one block at a time. The test driver never holds a file.
fn send(host: &Host, token: &str, route: &str, offset: usize, length: usize) -> Value {
    let mut socket = TcpStream::connect(&host.address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let method = if route == "/upload" { "POST" } else { "PUT" };
    write!(socket,"{method} {route} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\nX-Chunk-Offset: {offset}\r\nX-Session: alpha\r\nX-File-Name: large.bin\r\nX-Upload-ID: direct\r\n\r\n").unwrap();
    for n in offset / 65536..(offset + length) / 65536 {
        socket.write_all(&block(n)).unwrap();
    }
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn verify(response: &Value) {
    assert_eq!(response["size"], SIZE);
    assert_eq!(response["name"], "large.bin");
    assert_eq!(response["session"], "alpha");
    let mut file = std::fs::File::open(response["path"].as_str().unwrap()).unwrap();
    let mut bytes = [0; 65536];
    for n in 0..SIZE / 65536 {
        file.read_exact(&mut bytes).unwrap();
        assert!(bytes == block(n), "block {n}");
    }
    assert_eq!(file.read(&mut bytes).unwrap(), 0);
}

fn peak_kib(host: &Host) -> Option<usize> {
    let status = std::fs::read_to_string(format!("/proc/{}/status", host.process.id())).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn check_memory(host: &Host, before: Option<usize>, transport: &str) {
    if let (Some(before), Some(after)) = (before, peak_kib(host)) {
        let growth = after.saturating_sub(before);
        eprintln!("{transport} 65 MiB Host peak {before} -> {after} KiB (+{growth} KiB)");
        assert!(
            growth < SIZE / 2048,
            "Host peak grew by at least half the file size"
        );
    }
}

#[test]
fn streaming_upload_over_sixty_mib() {
    let place = Place::new("large-upload");
    let host = place.start_with_token("large-token");
    assert_eq!(host.ask("GET", "/status", None).0, 200);
    let before = peak_kib(&host);
    let response = send(&host, &host.token, "/upload", 0, SIZE);
    verify(&response);
    assert_eq!(send(&host, &host.token, "/upload", 0, SIZE), response);
    check_memory(&host, before, "single + replay");
    assert_eq!(files_under(&place.root.join("data/uploads/alpha")), 1);
}

#[test]
fn chunked_upload_over_sixty_mib() {
    let place = Place::new("large-chunks");
    let host = place.start_with_token("large-token");
    let (token, _) = pair(&host, "watch", "limited");
    let start = json!({"session":"alpha","filename":"large.bin","upload_id":"pieces","total_size":SIZE,"content_type":"application/octet-stream"});
    assert_eq!(host.ask_as("", "POST", START, Some(&start)).0, 401);
    let (status, body) = host.ask_as(&token, "POST", START, Some(&start));
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["chunk_size_bytes"], 8 * MIB);
    let id = body["chunk_upload_id"].as_str().unwrap();
    let path = format!("/upload/chunked/{id}");
    let finish = |sha: &str| {
        host.ask_as(
            &token,
            "POST",
            &format!("{path}/finish"),
            Some(&json!({"sha256":sha})),
        )
    };
    assert_eq!(finish("bad").0, 409);
    let before = peak_kib(&host);
    let mut offset = 0;
    for length in [32 * MIB, 8 * MIB, 8 * MIB, 8 * MIB, 8 * MIB, MIB] {
        let answer = send(&host, &token, &path, offset, length);
        assert_eq!(answer["received_bytes"], offset + length);
        if offset == 32 * MIB {
            assert_eq!(send(&host, &token, &path, offset, length), answer);
            assert_eq!(
                fetch(
                    &host,
                    &token,
                    "PUT",
                    &path,
                    &[("X-Chunk-Offset", "0")],
                    b"changed"
                )
                .status,
                409
            );
        }
        offset += length;
    }
    assert_eq!(finish(&"0".repeat(64)).0, 409);
    let mut hash = Sha256::new();
    for n in 0..SIZE / 65536 {
        hash.update(block(n));
    }
    let (status, response) = finish(&format!("{:x}", hash.finalize()));
    assert_eq!(status, 200, "{response}");
    check_memory(&host, before, "chunked + retry");
    verify(&response);
    assert!(
        !place
            .root
            .join("data/uploads/.upload-chunks")
            .join(id)
            .exists()
    );
    assert_eq!(
        files_under(&place.root.join("data/uploads/.upload-records")),
        1
    );
}

#[test]
fn chunked_upload_validation_abort_and_shared_id() {
    let place = Place::new("chunk-abort");
    let host = place.start_with_token("large-token");
    let (limited, _) = pair(&host, "watch", "limited");
    let start =
        |session: &str| {
            host.ask_as(&limited,"POST",START,Some(&json!({
        "filename":"x.txt","session":session,"upload_id":"same","content_type":"text/plain"
    })))
        };
    assert_eq!(start("../outside").0, 400);
    for abort in [true, false] {
        let (_, body) = start("alpha");
        let path = format!(
            "/upload/chunked/{}",
            body["chunk_upload_id"].as_str().unwrap()
        );
        let put = |offset: &str| {
            fetch(
                &host,
                &limited,
                "PUT",
                &path,
                &[("X-Chunk-Offset", offset)],
                b"hi",
            )
            .status
        };
        assert_eq!(put("1"), 409);
        assert_eq!(put("0"), 200);
        if abort {
            assert_eq!(host.ask_as(&limited, "DELETE", &path, None).0, 200);
        } else {
            let (status, result) = host.ask_as(
                &limited,
                "POST",
                &format!("{path}/finish"),
                Some(&json!({})),
            );
            assert_eq!(status, 200);
            let direct = fetch(
                &host,
                &limited,
                "POST",
                "/upload",
                &[
                    ("X-File-Name", "x.txt"),
                    ("X-Session", "alpha"),
                    ("Content-Type", "text/plain"),
                    ("X-Upload-ID", "same"),
                ],
                b"hi",
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&direct.body).unwrap(),
                result
            );
        }
        assert_eq!(put("0"), 404);
    }
}

fn put_chunk(host: &Host, path: &str, offset: &str, bytes: &[u8]) -> (u16, Value) {
    let reply = fetch(
        host,
        &host.token,
        "PUT",
        path,
        &[("X-Chunk-Offset", offset)],
        bytes,
    );
    (reply.status, serde_json::from_slice(&reply.body).unwrap())
}

#[test]
fn chunked_upload_resumes_after_host_restart_and_repairs_disk_length() {
    let place = Place::new("resume-chunks");
    let host = place.start_with_token("resume-token");
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["chunked_upload_resume"],
        278
    );
    let request =
        json!({"session":"alpha","filename":"memo.m4a","upload_id":"memo","total_size":10});
    let (status, fresh) = host.ask("POST", START, Some(&request));
    assert_eq!(status, 201);
    assert_eq!(fresh["received_bytes"], 0);
    assert_eq!(fresh["resumed"], false);
    let token = fresh["chunk_upload_id"].as_str().unwrap();
    let path = format!("/upload/chunked/{token}");
    assert_eq!(put_chunk(&host, &path, "0", b"abcdef").0, 200);
    host.kill();

    // A PUT wrote part of its body but never committed the new checkpoint.
    let data = place
        .root
        .join("data/uploads/.upload-chunks")
        .join(token)
        .join("data");
    std::fs::OpenOptions::new()
        .append(true)
        .open(&data)
        .unwrap()
        .write_all(b"xx")
        .unwrap();
    let host = place.start_with_token("resume-token");
    let resume = |received: u64| {
        assert_eq!(
            host.ask("POST", START, Some(&request)),
            (
                201,
                json!({
                    "chunk_upload_id":token,"chunk_size_bytes":8*MIB,"received_bytes":received,"resumed":true
                })
            )
        );
    };
    resume(6);
    assert_eq!(std::fs::read(&data).unwrap(), b"abcdef");
    // Never extend a short data file with zeros to reach the old offset.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&data)
        .unwrap()
        .set_len(4)
        .unwrap();
    resume(4);
    assert_eq!(put_chunk(&host, &path, "4", b"efghij").0, 200);
    resume(10);
    let (status, result) = host.ask("POST", &format!("{path}/finish"), Some(&json!({})));
    assert_eq!(status, 200, "{result}");
    assert_eq!(
        std::fs::read(result["path"].as_str().unwrap()).unwrap(),
        b"abcdefghij"
    );
    assert!(!data.exists());
}

#[test]
fn chunked_upload_retries_report_the_committed_offset() {
    let place = Place::new("retry-chunks");
    let host = place.start_with_token("retry-token");
    let start = json!({"session":"alpha","filename":"memo.bin","upload_id":"memo","total_size":10});
    let begin = || host.ask("POST", START, Some(&start));
    let ((first, fresh), (second, other)) = std::thread::scope(|scope| {
        let pending = scope.spawn(begin);
        let result = begin();
        (pending.join().unwrap(), result)
    });
    assert_eq!((first, second), (201, 201));
    assert_eq!(fresh["chunk_upload_id"], other["chunk_upload_id"]);
    assert_ne!(fresh["resumed"], other["resumed"]);
    let token = fresh["chunk_upload_id"].as_str().unwrap();
    let path = format!("/upload/chunked/{token}");
    assert_eq!(put_chunk(&host, &path, "0", b"abc").0, 200);
    assert_eq!(put_chunk(&host, &path, "3", b"def").0, 200);
    let receipt = json!({"chunk_upload_id":token,"received_bytes":6});
    assert_eq!(put_chunk(&host, &path, "3", b"def"), (200, receipt.clone()));
    assert_eq!(put_chunk(&host, &path, "0", b"abc"), (200, receipt));
    for (offset, bytes) in [("7", "gap"), ("4", "efg"), ("0", "bad")] {
        assert_eq!(
            put_chunk(&host, &path, offset, bytes.as_bytes()),
            (
                409,
                json!({
                    "error":"chunk offset mismatch","chunk_upload_id":token,"received_bytes":6
                })
            )
        );
    }
    assert_eq!(put_chunk(&host, &path, "0", b"abcdef").0, 200);
}

#[test]
fn chunked_upload_requires_matching_identity_and_regular_staging_files() {
    let place = Place::new("isolated-chunks");
    let host = place.start_with_token("isolated-token");
    let request =
        json!({"session":"alpha","filename":"memo.bin","upload_id":"memo","total_size":10});
    let start = |body: &Value| {
        let (status, result) = host.ask("POST", START, Some(body));
        assert_eq!(status, 201, "{result}");
        assert_eq!(result["received_bytes"], 0);
        assert_eq!(result["resumed"], false);
        result["chunk_upload_id"].as_str().unwrap().to_owned()
    };
    let token = start(&request);
    for (key, value) in [
        ("session", json!("beta")),
        ("filename", json!("other.bin")),
        ("upload_id", json!("other")),
        ("total_size", json!(12)),
    ] {
        let mut other = request.clone();
        other[key] = value;
        assert_ne!(start(&other), token);
    }
    let anonymous = json!({"session":"alpha","filename":"memo.bin","total_size":10});
    assert_ne!(start(&anonymous), start(&anonymous));

    let data = place
        .root
        .join("data/uploads/.upload-chunks")
        .join(&token)
        .join("data");
    let active = std::fs::File::open(&data).unwrap();
    active.try_lock().unwrap();
    assert_eq!(host.ask("POST", START, Some(&request)).0, 409);
    drop(active);
    assert_eq!(
        host.ask("POST", START, Some(&request)).1["chunk_upload_id"],
        token
    );
    let outside = place.root.join("outside");
    std::fs::write(&outside, b"untouched").unwrap();
    std::fs::remove_file(&data).unwrap();
    std::os::unix::fs::symlink(&outside, &data).unwrap();
    let path = format!("/upload/chunked/{token}");
    assert_eq!(put_chunk(&host, &path, "0", b"x").0, 404);
    assert_eq!(
        host.ask("POST", &format!("{path}/finish"), Some(&json!({})))
            .0,
        404
    );
    assert_ne!(start(&request), token);
    assert_eq!(std::fs::read(outside).unwrap(), b"untouched");
}

fn attach(host: &Host, session: &str, key: &str) -> Value {
    let answer = fetch(
        host,
        &host.token,
        "POST",
        "/upload",
        &[
            ("X-Session", session),
            ("X-File-Name", "Notes.pdf"),
            ("X-Upload-Source", "desktop"),
            ("X-Idempotency-Key", key),
        ],
        b"abcdefghij",
    );
    assert_eq!(answer.status, 200, "{}", answer.text());
    serde_json::from_slice(&answer.body).unwrap()
}

#[test]
fn library_receipts_filters_ranges_and_delete() {
    let place = Place::new("upload-library");
    let host = place.start_with_token("library-owner");
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["uploads_library"],
        281
    );
    let session = host.new_agent("Wittgenstein");
    let saved = attach(&host, &session, "once");
    let record = &saved["upload"];
    assert!(record["id"].as_str().unwrap().starts_with("upl-"));
    assert_eq!(record["agent_name"], "Wittgenstein");
    assert_eq!(record["source"], "desktop");
    assert_eq!(record["filename"], "Notes.pdf");
    assert_eq!(record["mime_type"], "application/pdf");
    assert_eq!(record["kind"], "document");
    assert_eq!(
        record["sha256"],
        format!("{:x}", Sha256::digest(b"abcdefghij"))
    );
    assert_eq!(record["path"], saved["path"]);
    let path = format!("/uploads/{}", record["id"].as_str().unwrap());
    assert_eq!(host.get(&path), *record);
    let other = attach(&host, "beta", "once");
    assert_ne!(other["upload"]["id"], record["id"]);
    let page = host.get("/uploads?limit=1&offset=1");
    assert_eq!(page["total"], 2);
    assert_eq!(page["total_bytes"], 20);
    assert_eq!(page["uploads"].as_array().unwrap().len(), 1);
    assert_eq!(page["sessions"].as_array().unwrap().len(), 2);
    let filtered = host.get(&format!(
        "/uploads?session={session}&kind=document&q=WITTGEN"
    ));
    assert_eq!(filtered["uploads"], json!([record]));
    assert_eq!(
        filtered["sessions"],
        json!([{"session":session,"agent_name":"Wittgenstein","count":1,"total_bytes":10}])
    );
    assert_eq!(host.get("/uploads?kind=audio")["total"], 0);
    assert_eq!(host.get("/uploads?q=NOTES")["total"], 2);
    assert_eq!(host.get("/uploads?q=application%2FPDF")["total"], 2);
    assert_eq!(host.get("/uploads?q=BETA")["total"], 1);
    let by_name = format!(
        "/upload-file/{session}/{}",
        record["stored_name"].as_str().unwrap()
    );
    for url in [record["url"].as_str().unwrap(), &by_name] {
        let read = |range: &str| fetch(&host, &host.token, "GET", url, &[("Range", range)], b"");
        let part = read("bytes=2-4");
        assert_eq!(part.status, 206);
        assert_eq!(part.body, b"cde");
        assert_eq!(part.header("content-range"), "bytes 2-4/10");
        assert_eq!(part.header("accept-ranges"), "bytes");
        assert_eq!(part.header("content-type"), "application/pdf");
        assert_eq!(
            part.header("content-disposition"),
            "inline; filename=\"Notes.pdf\""
        );
        assert_eq!(part.header("x-upload-size"), "10");
        assert_eq!(part.header("x-upload-id"), record["id"].as_str().unwrap());
        assert_eq!(read("bytes=-2").body, b"ij");
        assert_eq!(read("bytes=6-").body, b"ghij");
        let multi = read("bytes=0-1,8-9");
        assert_eq!(multi.status, 206);
        assert!(multi.text().contains("\r\nab\r\n") && multi.text().contains("\r\nij\r\n"));
        let invalid = read("bytes=10-");
        assert_eq!(invalid.status, 416);
        assert_eq!(invalid.header("content-range"), "bytes */10");
    }
    let (status, answer) = host.ask("DELETE", &path, None);
    assert_eq!(status, 200);
    assert_eq!(
        answer,
        json!({"ok":true,"id":record["id"],"freed_bytes":10})
    );
    assert!(!std::path::Path::new(saved["path"].as_str().unwrap()).exists());
    assert_eq!(host.ask("GET", &path, None).0, 404);
    let db = rusqlite::Connection::open(place.root.join("data/uploads.db")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM uploads", [], |r| r.get::<_, u64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    std::fs::remove_file(other["path"].as_str().unwrap()).unwrap();
    assert_eq!(host.get("/uploads")["total"], 0);
}

#[test]
fn library_legacy_backfill_and_containment() {
    let place = Place::new("legacy-uploads");
    let root = place.root.join("data/uploads");
    let dir = root.join("alpha");
    std::fs::create_dir_all(&dir).unwrap();
    let name = "u-638d78d8cc7451c6f717d200-New_Recording_4.m4a";
    let outside = place.root.join("outside");
    std::fs::write(&outside, b"private").unwrap();
    std::fs::write(dir.join(name), b"sound").unwrap();
    std::fs::write(dir.join("u-abc-temp.tmp"), b"temp").unwrap();
    std::fs::write(dir.join(".upload.123"), b"temp").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("u-abc-link")).unwrap();
    std::os::unix::fs::symlink(&dir, root.join("alias")).unwrap();
    let host = place.start_with_token("legacy-owner");
    let list = host.get("/uploads");
    assert_eq!(list["total"], 1, "{list}");
    let item = &list["uploads"][0];
    assert_eq!(item["filename"], "New_Recording_4.m4a");
    assert_eq!(item["source"], "legacy");
    assert_eq!(item["mime_type"], "audio/mp4");
    assert_eq!(item["kind"], "audio");
    assert_eq!(item["size_bytes"], 5);
    let id = item["id"].as_str().unwrap();
    let path = format!("/uploads/{id}");
    wait_for("legacy digest", || {
        host.get(&path)["sha256"] == format!("{:x}", Sha256::digest(b"sound"))
    });
    host.kill();
    let host = place.start_with_token("legacy-owner");
    assert_eq!(host.get("/uploads")["uploads"][0]["id"], id);
    for url in [
        "/upload-file/alpha/u-abc-link",
        "/upload-file/alpha/..%2Foutside",
        "/upload-file/%2E%2E/u-abc-test",
        &format!("/upload-file/alias/{name}"),
        "/uploads/..%2Foutside/content",
    ] {
        assert_eq!(
            fetch(&host, &host.token, "GET", url, &[], b"").status,
            404,
            "{url}"
        );
    }
    std::fs::remove_file(dir.join(name)).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join(name)).unwrap();
    assert_eq!(host.ask("GET", &format!("{path}/content"), None).0, 404);
    assert_eq!(host.ask("DELETE", &path, None).0, 404);
    assert_eq!(std::fs::read(outside).unwrap(), b"private");
}

#[test]
fn library_concurrent_retries_chunked_and_multipart() {
    let place = Place::new("library-retries");
    let host = place.start_with_token("library-owner");
    let responses = std::thread::scope(|scope| {
        let calls: Vec<_> = (0..6)
            .map(|_| scope.spawn(|| attach(&host, "alpha", "same")))
            .collect();
        calls
            .into_iter()
            .map(|c| c.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(responses.iter().all(|v| v == &responses[0]));
    let dir = place.root.join("data/uploads/alpha");
    assert_eq!(files_under(&dir), 1);
    let request = json!({"session":"alpha","filename":"movie.mp4","total_size":3,"source":"share_extension","idempotency_key":"movie"});
    let (status, start) = host.ask("POST", START, Some(&request));
    assert_eq!(status, 201);
    let path = format!(
        "/upload/chunked/{}",
        start["chunk_upload_id"].as_str().unwrap()
    );
    assert_eq!(put_chunk(&host, &path, "0", b"abc").0, 200);
    let (status, saved) = host.ask("POST", &format!("{path}/finish"), Some(&json!({})));
    assert_eq!(status, 200);
    assert_eq!(saved["upload"]["kind"], "video");
    assert_eq!(saved["upload"]["source"], "share_extension");
    assert_eq!(
        host.ask("POST", START, Some(&request)),
        (200, saved.clone())
    );
    assert_eq!(attach(&host, "alpha", "movie"), saved);
    let form=b"--xyz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"note.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--xyz\r\nContent-Disposition: form-data; name=\"session\"\r\n\r\nalpha\r\n--xyz\r\nContent-Disposition: form-data; name=\"idempotency_key\"\r\n\r\nform\r\n--xyz--\r\n";
    let answer = fetch(
        &host,
        &host.token,
        "POST",
        "/upload?source=desktop",
        &[("Content-Type", "multipart/form-data; boundary=xyz")],
        form,
    );
    assert_eq!(answer.status, 200, "{}", answer.text());
    let form: Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(form["upload"]["source"], "desktop");
    assert_eq!(form["size"], 5);
    assert_eq!(attach(&host, "alpha", "form"), form);
    assert_eq!(files_under(&dir), 3);
    host.kill();
    let host = place.start_with_token("library-owner");
    assert_eq!(attach(&host, "alpha", "same"), responses[0]);
    std::fs::remove_file(responses[0]["path"].as_str().unwrap()).unwrap();
    assert_ne!(attach(&host, "alpha", "same"), responses[0]);
    assert_eq!(files_under(&dir), 3);
}

#[test]
fn library_bound_privacy_scopes_files_summaries_and_replays() {
    use crate::bound_privacy::{CODEX, agent_id, bound_agent, first_turn_token, own_home};
    let place = Place::new("library-privacy");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let host = place.start_in(
        "library-owner",
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let private = bound_agent(&host, "Private", &own_home(&place, "private-home"));
    let other = host.new_agent("Other");
    host.send(&other, "begin", "first");
    wait_for("first turn", || host.state(&other) == "done");
    let turn = first_turn_token(&place, &agent_id(&host, &other));
    let tools = clarp_host::tool_token(&host.token);
    let hidden = attach(&host, &private, "private");
    let visible = attach(&host, &other, "visible");
    let ask = |method: &str, path: &str| {
        fetch(&host, &tools, method, path, &[("X-Clarp-Turn", &turn)], b"")
    };
    let list = ask("GET", "/uploads");
    assert_eq!(list.status, 200, "{}", list.text());
    let answer: Value = serde_json::from_slice(&list.body).unwrap();
    assert_eq!(answer["uploads"], json!([visible["upload"]]));
    assert_eq!(answer["total"], 1);
    assert_eq!(answer["total_bytes"], 10);
    assert!(!list.text().contains(&private));
    assert_eq!(
        ask("GET", visible["upload"]["url"].as_str().unwrap()).body,
        b"abcdefghij"
    );
    let item = &hidden["upload"];
    let path = format!("/uploads/{}", item["id"].as_str().unwrap());
    for url in [
        &path,
        &format!("{path}/content"),
        &format!(
            "/upload-file/{private}/{}",
            item["stored_name"].as_str().unwrap()
        ),
    ] {
        assert_eq!(ask("GET", url).status, 404);
    }
    assert_eq!(ask("DELETE", &path).status, 404);
    assert_eq!(
        fetch(
            &host,
            &tools,
            "POST",
            "/upload",
            &[
                ("X-Clarp-Turn", &turn),
                ("X-Session", &private),
                ("X-Idempotency-Key", "private")
            ],
            b"x"
        )
        .status,
        404
    );
    assert_eq!(host.ask_as(&tools, "GET", "/uploads", None).0, 404);
    assert_eq!(host.ask_as("", "GET", "/uploads", None).0, 401);
    let (limited, _) = pair(&host, "watch", "limited");
    assert_eq!(host.ask_as(&limited, "GET", "/uploads", None).0, 403);
    let (full, _) = pair(&host, "phone", "full");
    assert_eq!(host.ask_as(&full, "GET", &path, None), (200, item.clone()));
    let staged = host
        .ask(
            "POST",
            START,
            Some(&json!({"session":private,"filename":"private.bin"})),
        )
        .1;
    let chunk = format!(
        "/upload/chunked/{}",
        staged["chunk_upload_id"].as_str().unwrap()
    );
    assert_eq!(ask("DELETE", &chunk).status, 404);
    assert_eq!(host.ask("DELETE", &chunk, None).0, 200);
    assert_eq!(host.get(&path), *item);
}

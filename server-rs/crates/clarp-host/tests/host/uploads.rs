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

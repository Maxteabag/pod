//! `PUT /uploads/{id}/original`: the full-resolution original of an image takes the place of
//! the small copy that was uploaded first.
use super::*;
use sha2::{Digest, Sha256};

const MIB: usize = 1024 * 1024;

/// The bytes of a JPEG as far as its frame header, then `length` bytes of one value.
fn jpeg(width: u16, height: u16, fill: u8, length: usize) -> Vec<u8> {
    let mut bytes = b"\xff\xd8\xff\xc0\x00\x11\x08".to_vec();
    bytes.extend(height.to_be_bytes());
    bytes.extend(width.to_be_bytes());
    bytes.extend(b"\x03\x01\x22\x00\x02\x11\x01\x03\x11\x01");
    bytes.extend(std::iter::repeat_n(fill, length));
    bytes
}

fn png() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    bytes.extend([0, 0, 0, 9, 0, 0, 0, 9]);
    bytes.extend([1; 64]);
    bytes
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read(answer: &Fetched) -> Value {
    serde_json::from_slice(&answer.body).unwrap()
}

/// Uploads a file as an app sends a picture to a chat.
fn attach(host: &Host, session: &str, id: &str, mime: &str, bytes: &[u8]) -> Value {
    let headers = [
        ("X-Session", session),
        ("X-File-Name", "photo.jpg"),
        ("X-Upload-ID", id),
        ("Content-Type", mime),
    ];
    let answer = fetch(host, &host.token, "POST", "/upload", &headers, bytes);
    assert_eq!(answer.status, 200, "{}", answer.text());
    read(&answer)
}

fn place_of(saved: &Value) -> String {
    format!(
        "/uploads/{}/original",
        saved["upload"]["id"].as_str().unwrap()
    )
}

fn upgrade(host: &Host, route: &str, sha256: &str, bytes: &[u8]) -> Fetched {
    let headers = [("Content-Type", "image/jpeg"), ("X-Upload-Sha256", sha256)];
    fetch(host, &host.token, "PUT", route, &headers, bytes)
}

fn on_disk(saved: &Value) -> Vec<u8> {
    std::fs::read(saved["path"].as_str().unwrap()).unwrap()
}

#[test]
fn an_original_takes_the_place_of_the_copy_on_disk_and_at_every_url() {
    let place = Place::new("original-upgrade");
    let host = place.start_with_token("original-owner");
    let features = &host.get("/server-info")["contract"]["features"];
    assert_eq!(features["upload_original_upgrade"], 341);
    let session = host.new_agent("Photographer");
    let copy = jpeg(2048, 1536, 1, 4000);
    // Larger than any JSON body the Host takes.
    let original = jpeg(8064, 6048, 2, 17 * MIB);
    let saved = attach(&host, &session, "photo-1", "image/jpeg", &copy);
    assert_eq!(saved["upload"]["upgraded_to_original"], false);
    let stored = saved["upload"]["stored_name"].as_str().unwrap();
    let urls = [
        saved["upload"]["url"].as_str().unwrap().to_owned(),
        format!("/upload-file/{session}/{stored}"),
        format!("/upload-image/{session}/{stored}"),
    ];
    let get = |url: &str, headers: &[(&str, &str)]| {
        let answer = fetch(&host, &host.token, "GET", url, headers, b"");
        assert!(matches!(answer.status, 200 | 206), "{url}");
        answer
    };
    let before: Vec<String> = urls
        .iter()
        .map(|url| {
            let answer = get(url, &[]);
            assert!(answer.body == copy, "{url}");
            answer.header("etag").to_owned()
        })
        .collect();

    // A reader that is in the middle of the copy when the original comes.
    let mut reader = std::fs::File::open(saved["path"].as_str().unwrap()).unwrap();
    let mut seen = vec![0; 100];
    reader.read_exact(&mut seen).unwrap();

    let answer = upgrade(&host, &place_of(&saved), &sha(&original), &original);
    assert_eq!(answer.status, 200, "{}", answer.text());
    let upgraded = read(&answer);
    let mut expected = saved.clone();
    expected["size"] = json!(original.len());
    expected["upload"]["size_bytes"] = json!(original.len());
    expected["upload"]["sha256"] = json!(sha(&original));
    expected["upload"]["upgraded_to_original"] = json!(true);
    assert_eq!(upgraded, expected);

    reader.read_to_end(&mut seen).unwrap();
    assert!(seen == copy, "the open reader lost the copy");
    assert!(on_disk(&saved) == original);
    for (url, old) in urls.iter().zip(&before) {
        let now = get(url, &[]);
        assert!(now.body == original, "{url}");
        assert_eq!(now.header("content-length"), original.len().to_string());
        assert_ne!(now.header("etag"), old, "{url}");
    }
    // A download of the copy that is resumed now starts over instead of mixing the two.
    let resume = |etag: &str| {
        let headers = [("Range", "bytes=100-199"), ("If-Range", etag)];
        get(&urls[0], &headers)
    };
    assert_eq!(resume(&before[0]).status, 200);
    let current = get(&urls[0], &[]).header("etag").to_owned();
    let part = resume(&current);
    assert_eq!(part.status, 206);
    assert!(part.body == original[100..200]);

    // The copy and one original were staged; nothing of either is left beside the file.
    let directory = place.root.join("data/uploads").join(&session);
    assert_eq!(files_under(&directory), 1);
}

#[test]
fn an_upgrade_and_the_first_upload_can_both_be_retried() {
    let place = Place::new("original-retry");
    let host = place.start_with_token("original-owner");
    let (copy, original) = (jpeg(20, 10, 1, 100), jpeg(200, 100, 2, 1000));
    let saved = attach(&host, "alpha", "photo-1", "image/jpeg", &copy);
    let route = place_of(&saved);
    let first = upgrade(&host, &route, &sha(&original), &original);
    assert_eq!(first.status, 200, "{}", first.text());
    let again = upgrade(&host, &route, &sha(&original), &original);
    assert_eq!((again.status, read(&again)), (200, read(&first)));
    // Without the header the Host tells the same original by its bytes.
    let plain = fetch(&host, &host.token, "PUT", &route, &[], &original);
    assert_eq!((plain.status, read(&plain)), (200, read(&first)));

    host.kill();
    let host = place.start_with_token("original-owner");
    // The app never heard that its copy arrived, and sends it again.
    let retried = attach(&host, "alpha", "photo-1", "image/jpeg", &copy);
    assert_eq!(retried, read(&first));
    assert!(on_disk(&saved) == original);

    let other = jpeg(300, 100, 3, 1000);
    assert_eq!(upgrade(&host, &route, &sha(&other), &other).status, 409);
    assert!(on_disk(&saved) == original);
    let path = route.trim_end_matches("/original");
    let (status, deleted) = host.ask("DELETE", path, None);
    assert_eq!(
        (status, &deleted["freed_bytes"]),
        (200, &json!(original.len()))
    );
    let gone = upgrade(&host, &route, &sha(&original), &original);
    assert_eq!(gone.status, 404);
}

#[test]
fn a_refused_upgrade_leaves_the_copy_as_it_was() {
    let place = Place::new("original-refused");
    let host = place.start_with_token("original-owner");
    let (copy, original) = (jpeg(20, 10, 1, 100), jpeg(200, 100, 2, 1000));
    let saved = attach(&host, "alpha", "photo-1", "image/jpeg", &copy);
    let route = place_of(&saved);
    let digest = sha(&original);
    let put = |token: &str, route: &str, headers: &[(&str, &str)], body: &[u8]| {
        fetch(&host, token, "PUT", route, headers, body).status
    };
    let owner = host.token.as_str();
    let wrong = sha(b"something else");
    assert_eq!(upgrade(&host, &route, &wrong, &original).status, 409);
    assert_eq!(
        upgrade(&host, &route, "not-a-digest", &original).status,
        400
    );
    let by_query = format!("{route}?sha256={wrong}");
    assert_eq!(put(owner, &by_query, &[], &original), 409);
    assert_eq!(put(owner, &route, &[], b""), 400);
    // Another kind of image, by its declared type and by its bytes, and no image at all.
    let heic = [("Content-Type", "image/heic")];
    assert_eq!(put(owner, &route, &heic, &original), 415);
    assert_eq!(put(owner, &route, &[], &png()), 415);
    assert_eq!(put(owner, &route, &[], b"<html></html>"), 415);
    assert_eq!(put(owner, &route, &[], b"\xff\xd8\xff"), 415);

    for unknown in [
        "/uploads/upl-000000000000000000000000/original",
        "/uploads/..%2F..%2Foutside/original",
        "/uploads/..%2Falpha/original",
    ] {
        assert_eq!(
            upgrade(&host, unknown, &digest, &original).status,
            404,
            "{unknown}"
        );
    }
    assert_eq!(put("", &route, &[], &original), 401);
    assert_eq!(put("wrong-token", &route, &[], &original), 401);
    let (limited, _) = pair(&host, "watch", "limited");
    assert_eq!(put(&limited, &route, &[], &original), 403);

    let notes = attach(&host, "alpha", "notes", "text/plain", b"only words");
    assert_eq!(
        upgrade(&host, &place_of(&notes), &digest, &original).status,
        415
    );

    // The length alone refuses a body no transcript could show; none of it is sent here.
    let mut socket = TcpStream::connect(&host.address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        socket,
        "PUT {route} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nAuthorization: Bearer {owner}\r\nContent-Length: {}\r\n\r\n",
        50 * MIB + 1
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");

    let path = route.trim_end_matches("/original");
    assert_eq!(host.get(path), saved["upload"]);
    assert!(on_disk(&saved) == copy);
    assert_eq!(files_under(&place.root.join("data/uploads/alpha")), 2);
    let (full, _) = pair(&host, "phone", "full");
    assert_eq!(put(&full, &route, &[], &original), 200);
    assert!(on_disk(&saved) == original);
}

#[test]
fn an_agent_upgrades_only_the_uploads_of_its_own_chat() {
    use crate::bound_privacy::{CODEX, agent_id, bound_agent, first_turn_token, own_home};
    let place = Place::new("original-privacy");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let host = place.start_in(
        "original-owner",
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let private = bound_agent(&host, "Private", &own_home(&place, "private-home"));
    let other = host.new_agent("Other");
    host.send(&other, "begin", "first");
    wait_for("first turn", || host.state(&other) == "done");
    let turn = first_turn_token(&place, &agent_id(&host, &other));
    let tools = clarp_host::tool_token(&host.token);
    let (copy, original) = (jpeg(20, 10, 1, 100), jpeg(200, 100, 2, 1000));
    let hidden = attach(&host, &private, "hidden", "image/jpeg", &copy);
    let own = attach(&host, &other, "own", "image/jpeg", &copy);
    let put = |saved: &Value, headers: &[(&str, &str)]| {
        let route = place_of(saved);
        fetch(&host, &tools, "PUT", &route, headers, &original).status
    };
    assert_eq!(put(&hidden, &[("X-Clarp-Turn", &turn)]), 404);
    assert_eq!(put(&own, &[]), 404);
    assert!(on_disk(&hidden) == copy && on_disk(&own) == copy);
    assert_eq!(put(&own, &[("X-Clarp-Turn", &turn)]), 200);
    assert!(on_disk(&own) == original);
}

#[test]
fn uploads_recorded_by_an_older_host_can_be_upgraded() {
    let place = Place::new("original-older");
    let host = place.start_with_token("original-owner");
    let (copy, original) = (jpeg(20, 10, 1, 100), jpeg(200, 100, 2, 1000));
    let saved = attach(&host, "alpha", "photo-1", "image/jpeg", &copy);
    host.kill();
    rusqlite::Connection::open(place.root.join("data/uploads.db"))
        .unwrap()
        .execute_batch("ALTER TABLE uploads DROP COLUMN upgraded_to_original")
        .unwrap();
    let host = place.start_with_token("original-owner");
    let route = place_of(&saved);
    assert_eq!(
        host.get(route.trim_end_matches("/original")),
        saved["upload"]
    );
    let answer = upgrade(&host, &route, &sha(&original), &original);
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(on_disk(&saved) == original);
}

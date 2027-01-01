//! What the server holds for those who stand still, over connections as in real life. It is
//! measured of this whole process, so there is one test here.
#![cfg(target_os = "linux")]
use org_server::{build_app, standing};
use people::Org;
use serde_json::json;
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

#[path = "people/memory.rs"]
mod memory;
#[path = "people/org.rs"]
mod people;

const MIB: usize = 1024 * 1024;
/// Two of them, each with what the kernel has for it, and who reads.
const MOST: usize = 20 * MIB;
const MANY: usize = 30;

/// Somebody who has sent this, and takes little of the answer at a time.
async fn say(to: SocketAddr, request: &[u8]) -> TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let mut stream = socket.connect(to).await.unwrap();
    stream.write_all(request).await.unwrap();
    stream
}

/// The rest of an answer, as far as it comes.
async fn rest(stream: &mut TcpStream) -> Vec<u8> {
    let mut answer = Vec::new();
    // Whoever is let go may lose what is on its way.
    let _ = stream.read_to_end(&mut answer).await;
    answer
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn however_many_stand_still_little_is_held_for_them() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let made = json!({"title":"Plan","scope":"org","payload":{"text":"x".repeat(MIB / 2)}});
    org.post("/v1/artifacts", &alice, made).await.is(201);
    org.sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 70)
         INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                owner_user_id, created_at, payload_json)
         SELECT 'art_' || i, title, summary, content_type, content, sha256, scope, owner_user_id,
                created_at, payload_json FROM artifacts, n",
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = listener.local_addr().unwrap();
    let (app, never) = (build_app(org.state.clone()), std::future::pending());
    tokio::spawn(standing::serve(listener, app, MOST, never));
    let head = |what: &str, more: &str| {
        let token = &alice.token;
        format!("{what} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n{more}\r\n")
    };
    let most_for_them = MOST + 56 * MIB;

    // A page is as long as it may be, and nobody reads it. Beside them somebody reads all there is,
    // one piece after the other.
    let page = head("GET /v1/artifacts?limit=100", "").into_bytes();
    let whole_page = rest(&mut say(to, &page).await).await.len();
    assert!(whole_page > 4 * MIB, "{whole_page}");
    let mut reader = say(to, head("GET /v1/artifacts", "").as_bytes()).await;
    let mut piece = vec![0; MIB];
    let mut standing = Vec::new();
    memory::most();
    let before = memory::most();
    for _ in 0..MANY {
        let mut one = say(to, &page).await;
        one.read_exact(&mut piece[..16]).await.unwrap();
        standing.push(one);
        reader.read_exact(&mut piece).await.unwrap();
    }
    let taken = memory::most() - before;
    assert!(taken < most_for_them, "{} MiB for answers", taken / MIB);
    let end = rest(&mut reader).await;
    assert!(end.ends_with(b"]}\r\n0\r\n\r\n"), "{} bytes", end.len());
    // Who came last may take their time, and who came first is gone.
    let last = rest(standing.last_mut().unwrap()).await;
    assert_eq!(last.len() + 16, whole_page);
    let first = rest(&mut standing[0]).await;
    assert!(first.len() + 16 < whole_page);
    drop(standing);

    // The same for requests that lack their end.
    let mut body = json!({"title":"Plan","content":"Text","scope":"org"}).to_string();
    body.push_str(&" ".repeat(3 * MIB));
    let length = format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    let whole = head("POST /v1/artifacts", &length) + &body;
    let (begun, end) = whole.as_bytes().split_at(whole.len() - 1);
    let mut parts = whole.as_bytes().chunks(whole.len() / MANY + 1);
    let mut writer = say(to, parts.next().unwrap()).await;
    let mut standing = Vec::new();
    memory::most();
    let before = memory::most();
    for part in parts {
        standing.push(say(to, begun).await);
        writer.write_all(part).await.unwrap();
    }
    let made = b"HTTP/1.1 201";
    let answer = rest(&mut writer).await;
    let said = String::from_utf8_lossy(&answer);
    assert!(answer.starts_with(made), "{said}");
    let taken = memory::most() - before;
    assert!(taken < most_for_them, "{} MiB for requests", taken / MIB);
    let last = standing.last_mut().unwrap();
    last.write_all(end).await.unwrap();
    assert!(rest(last).await.starts_with(made));
    let first = &mut standing[0];
    let _ = first.write_all(end).await;
    assert!(!rest(first).await.starts_with(made));
}

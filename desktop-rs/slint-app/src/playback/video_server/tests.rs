use super::*;
use clarp_net::ApiClient;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn single_ranges_cover_safari_probes_suffixes_and_open_ended_seeks() {
    assert_eq!(span("bytes=0-1", 1000), Some((0, 1)));
    assert_eq!(span("bytes=500-", 1000), Some((500, 999)));
    assert_eq!(span("bytes=500-1001", 1000), Some((500, 999)));
    assert_eq!(span("bytes=-31", 1000), Some((969, 999)));
    assert_eq!(span("bytes=-2000", 1000), Some((0, 999)));
    for invalid in [
        "bytes=2-1",
        "bytes=1000-",
        "bytes=-0",
        "bytes=+0-1",
        "bytes=0-1,3-4",
        "time=0-1",
    ] {
        assert_eq!(span(invalid, 1000), None, "{invalid}");
    }
    assert_eq!(span("bytes=0-1", 0), None);
}

async fn raw_request(authority: &str, request: &str) -> Vec<u8> {
    let mut socket = TcpStream::connect(authority).await.unwrap();
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    socket.read_to_end(&mut response).await.unwrap();
    response
}

fn split(response: &[u8]) -> (&str, &[u8]) {
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    (
        std::str::from_utf8(&response[..split]).unwrap(),
        &response[split + 4..],
    )
}

#[test]
fn loopback_serves_a_scoped_video_and_revokes_it_on_close() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let handle = runtime.handle();
    runtime.block_on(async {
        let host = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!("http://{}/", host.local_addr().unwrap())).unwrap();
        let data: Arc<Vec<u8>> = Arc::new((0..CHUNK as usize + 17).map(|i| (i % 251) as u8).collect());
        let fetched = Arc::new(AtomicUsize::new(0));
        let host_task = handle.spawn({
            let data = data.clone();
            let fetched = fetched.clone();
            async move {
                while let Ok((socket, _)) = host.accept().await {
                    let mut socket = BufReader::new(socket);
                    let mut line = String::new();
                    let mut headers = String::new();
                    loop {
                        line.clear();
                        socket.read_line(&mut line).await.unwrap();
                        if line == "\r\n" { break; }
                        assert!(!line.is_empty());
                        headers.push_str(&line.to_ascii_lowercase());
                    }
                    assert!(headers.starts_with("get /media/clip "));
                    assert!(headers.contains("authorization: bearer test-secret\r\n"));
                    let range = headers.lines().find_map(|l| l.strip_prefix("range: ")).unwrap();
                    let (start, end) = span(range, data.len() as u64).unwrap();
                    fetched.fetch_add(1, Ordering::Relaxed);
                    let body = &data[start as usize..=end as usize];
                    let header = format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nContent-Type: video/mp4\r\nETag: \"clip\"\r\nConnection: close\r\n\r\n", data.len(), body.len());
                    socket.get_mut().write_all(header.as_bytes()).await.unwrap();
                    socket.get_mut().write_all(body).await.unwrap();
                }
            }
        });
        let api = ApiClient::new(handle.clone(), |_| {});
        api.set_endpoint(url.clone(), "test-secret");
        let source = Arc::new(VideoSource::new(api.clone(), "/media/clip".into(), "clip".into()));
        let server = Server::start(handle, source).unwrap();
        let path = server.page.strip_prefix("http://").unwrap();
        let (authority, player) = path.split_once('/').unwrap();
        let media = player.replacen("player/", "media/", 1);
        let req = |method: &str, path: &str, headers: &str| {
            format!("{method} /{path} HTTP/1.1\r\nHost: {authority}\r\n{headers}\r\n")
        };
        let response = raw_request(authority, &req("GET", player, "")).await;
        let (_, page) = split(&response);
        let page = std::str::from_utf8(page).unwrap();
        assert!(page.contains(&format!("src=\"/{media}\"")));
        assert!(!page.contains(url.as_str()) && !page.contains("test-secret"));
        for denied in [
            req("GET", "media/unsigned", ""),
            req("GET", &format!("player/../{media}"), ""),
            req("GET", &format!("media/%2e%2e/{player}"), ""),
            req("GET", &media, "Origin: https://other.invalid\r\n"),
            format!("GET /{media} HTTP/1.1\r\nHost: other.invalid\r\n\r\n"),
        ] {
            assert!(raw_request(authority, &denied).await.is_empty());
        }
        assert_eq!(fetched.load(Ordering::Relaxed), 0);
        let response = raw_request(authority, &req("GET", &media, "Range: bytes=0-1\r\n")).await;
        let (headers, body) = split(&response);
        assert!(headers.starts_with("HTTP/1.1 206"));
        assert!(headers.contains(&format!("Content-Range: bytes 0-1/{}", data.len())));
        assert!(headers.contains("Content-Type: video/mp4") && headers.contains("Accept-Ranges: bytes"));
        assert_eq!(body, &data[..2]);
        let response = raw_request(authority, &req("HEAD", &media, "")).await;
        let (headers, body) = split(&response);
        assert!(headers.contains(&format!("Content-Length: {}", data.len())) && body.is_empty());
        let response = raw_request(authority, &req("GET", &media, "Range: bytes=-20\r\n")).await;
        assert_eq!(split(&response).1, &data[data.len() - 20..]);
        let response = raw_request(authority, &req("GET", &media, "Range: bytes=9999999-\r\n")).await;
        assert!(split(&response).0.starts_with("HTTP/1.1 416"));
        assert!(split(&response).0.contains(&format!("Content-Range: bytes */{}", data.len())));
        let response = raw_request(authority, &req("GET", &media, "")).await;
        assert!(split(&response).0.starts_with("HTTP/1.1 200"));
        assert_eq!(split(&response).1, data.as_slice());
        api.retire_media();
        let response = raw_request(authority, &req("GET", &media, "")).await;
        assert!(split(&response).0.starts_with("HTTP/1.1 410"));
        let authority = authority.to_owned();
        let task = server.task.abort_handle();
        drop(server);
        tokio::time::timeout(Duration::from_secs(1), async {
            while !task.is_finished() { tokio::task::yield_now().await; }
        }).await.unwrap();
        assert!(TcpStream::connect(authority).await.is_err());
        host_task.abort();
    });
}

#[cfg(feature = "embedded-webview")]
#[test]
fn audiobook_page_and_tracks_are_scoped_to_the_canvas_visit() {
    use clarp_presenter::artifact_panel::MediaKind;

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let handle = runtime.handle();
    let folder = tempfile::tempdir().unwrap();
    let source = |name: &str, bytes: &[u8]| {
        let file = folder.path().join(name);
        std::fs::write(&file, bytes).unwrap();
        Arc::new(VideoSource::local(folder.path().to_owned(), file, name.to_owned()))
    };
    let first = source("book.mp3", b"ID3A");
    let separate = source("track.mp3", b"ID3XYZ");
    let artwork = source("artwork.png", b"\x89PNG\r\n\x1a\n");
    let server = Server::start_canvas(handle, first, CanvasPage {
        kind: MediaKind::Audio,
        caption: String::new(),
        error: "Could not play".into(),
        poster: Some(artwork),
        audiobook: Some(Audiobook {
            artifact_id: "book-id".into(),
            title: "</script><b>Still a title</b>".into(),
            author: "The author".into(),
            chapters: vec![
                Chapter { title: "Intro".into(), start_ms: 0, end_ms: Some(25_000), duration_ms: Some(25_000), source: None },
                Chapter { title: "Separate track".into(), start_ms: 0, end_ms: None, duration_ms: None, source: Some(separate) },
            ],
            resume: Some(Resume { chapter_index: 1, position: 30.5, saved_at_ms: 7, own_file: false }),
        }),
        start: None,
    }).unwrap();
    let (authority, player) = server.page.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let media = player.replacen("player/", "media/", 1);
    let poster = player.replacen("player/", "poster/", 1);
    let req = |path: &str, extra: &str| {
        format!("GET /{path} HTTP/1.1\r\nHost: {authority}\r\n{extra}\r\n")
    };
    runtime.block_on(async {
        let response = raw_request(authority, &req(player, "")).await;
        let page = std::str::from_utf8(split(&response).1).unwrap();
        assert!(!page.contains("<b>Still a title</b>"));
        assert!(page.contains("The author"));
        assert!(page.contains(&format!(r#""path":"/{media}/1""#)));
        assert!(page.contains(&format!(r#""path":"/{media}""#)));
        assert!(page.contains(&format!(r#""poster":"/{poster}""#)));
        assert!(page.contains(r#""resume":{"chapterIndex":1,"position":30.5}"#));
        assert!(page.contains("Previous chapter"));
        assert!(page.contains("localStorage.setItem"));
        let track = format!("{media}/1");
        let response = raw_request(authority, &req(&track, "Range: bytes=3-5\r\n")).await;
        let (headers, data) = split(&response);
        assert!(headers.starts_with("HTTP/1.1 206"));
        assert!(headers.contains("Content-Type: audio/mpeg"));
        assert_eq!(data, b"XYZ");

        let cover = raw_request(authority, &req(&poster, "")).await;
        assert!(split(&cover).0.contains("Content-Type: image/png"));
        for denied in [
            req(&format!("{media}/0"), ""),
            req(&format!("{media}/2"), ""),
            req(&format!("{media}/01"), ""),
            req(&format!("{media}/1/../1"), ""),
            req("media/wrong/1", ""),
            req(&track, "Origin: https://other.invalid\r\n"),
        ] {
            assert!(raw_request(authority, &denied).await.is_empty(), "{denied}");
        }
    });
    let authority = authority.to_owned();
    let task = server.task.abort_handle();
    drop(server);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(1), async {
            while !task.is_finished() { tokio::task::yield_now().await; }
        }).await.unwrap();
        assert!(TcpStream::connect(authority).await.is_err());
    });
}

/// An organization that sends parts of its files to somebody who is signed
/// in there. Answers with its address, and with what was asked for so far.
#[cfg(feature = "embedded-webview")]
async fn organization(files: Vec<(&'static str, &'static str, Vec<u8>)>) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let mut socket = BufReader::new(socket);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert!(socket.read_line(&mut request).await.unwrap() > 0, "{request}");
            }
            let request = request.to_ascii_lowercase();
            assert!(request.contains("authorization: bearer access-alpha-1\r\n"), "{request}");
            let range = request.lines().find_map(|line| line.strip_prefix("range: ")).unwrap();
            let id = request.split_whitespace().nth(1).unwrap().strip_prefix("/v1/media/").unwrap();
            let at = files.iter().position(|(file, ..)| *file == id).unwrap();
            let (_, mime, bytes) = &files[at];
            let (start, end) = span(range, bytes.len() as u64).unwrap();
            seen.lock().unwrap().push(format!("{id} {start}-{end}"));
            let part = &bytes[start as usize..=end as usize];
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\n\
                 Content-Type: {mime}\r\nETag: \"{at:064x}\"\r\nConnection: close\r\n\r\n",
                bytes.len(), part.len(),
            );
            socket.get_mut().write_all(head.as_bytes()).await.unwrap();
            socket.get_mut().write_all(part).await.unwrap();
        }
    });
    (address, asked)
}

#[cfg(feature = "embedded-webview")]
fn files_of(address: &str) -> clarp_net::KeptFiles {
    use clarp_core::org_client::OrgAbilities;

    let abilities = OrgAbilities { artifact_refs: true, ..OrgAbilities::default() };
    clarp_net::KeptFiles::new(clarp_net::org::OrgHttpClient::new(address, "access-alpha-1"), &abilities, || {})
}

#[cfg(feature = "embedded-webview")]
#[test]
fn a_recording_that_an_organization_keeps_has_its_own_chapters_and_its_own_cover() {
    use clarp_presenter::artifact_panel::MediaKind;

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let mut whole = b"ID3 the whole morning".to_vec();
        whole.extend((0..CHUNK as usize + 17).map(|at| (at % 251) as u8));
        let second = b"ID3 only the second chapter".to_vec();
        let cover = b"\x89PNG\r\n\x1a\n the cover".to_vec();
        let (address, asked) = organization(vec![
            ("med_1", "audio/mpeg", whole.clone()), ("med_2", "audio/mpeg", second.clone()), ("med_3", "image/png", cover.clone()),
        ]).await;
        let files = files_of(&address);
        let source = |id: &str| Arc::new(VideoSource::new(files.clone(), format!("/v1/media/{id}"), String::new()));
        let chapter = |title: &str, source| Chapter { title: title.into(), start_ms: 0, end_ms: None, duration_ms: None, source };
        let server = Server::start_canvas(&tokio::runtime::Handle::current(), source("med_1"), CanvasPage {
            kind: MediaKind::Audio,
            caption: String::new(),
            error: "Could not play".into(),
            poster: Some(source("med_3")),
            audiobook: Some(Audiobook {
                artifact_id: "shared:1".into(),
                title: "Morning round".into(),
                author: String::new(),
                chapters: vec![chapter("By the lake", None), chapter("On the shore", Some(source("med_2")))],
                resume: None,
            }),
            start: None,
        }).unwrap();
        let (authority, player) = server.page.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let get = |path: &str, more: &str| format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\n{more}\r\n");

        let response = raw_request(authority, &get(&format!("/{player}"), "")).await;
        let page = std::str::from_utf8(split(&response).1).unwrap();
        for private in [address.as_str(), "access-alpha-1", "med_1", "med_2", "med_3"] {
            assert!(!page.contains(private), "the page tells {private}");
        }
        assert_eq!(*asked.lock().unwrap(), [""; 0], "nothing is fetched before somebody plays");
        let media = format!("/{}", player.replacen("player/", "media/", 1));
        let poster = format!("/{}", player.replacen("player/", "poster/", 1));
        for listed in ["By the lake", "On the shore", &format!(r#""path":"{media}""#), &format!(r#""path":"{media}/1""#), &format!(r#""poster":"{poster}""#)] {
            assert!(page.contains(listed), "{listed}");
        }

        let response = raw_request(authority, &get(&format!("{media}/1"), "")).await;
        assert_eq!(split(&response).1, second, "the second chapter has a file of its own");
        let response = raw_request(authority, &get(&poster, "")).await;
        assert!(split(&response).0.contains("Content-Type: image/png"));
        assert_eq!(split(&response).1, cover);

        // Somebody goes to a later place. Only what is played there is fetched.
        let from = whole.len() - 9;
        let response = raw_request(authority, &get(&media, &format!("Range: bytes={from}-\r\n"))).await;
        let (head, bytes) = split(&response);
        assert!(head.starts_with("HTTP/1.1 206") && head.contains("Content-Type: audio/mpeg"), "{head}");
        assert_eq!(bytes, &whole[from..]);
        let last = asked.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last, format!("med_1 {from}-{}", whole.len() - 1));

        files.retire();
        let before = asked.lock().unwrap().len();
        for path in [&media, &poster, &format!("{media}/1"), &format!("/{player}")] {
            let response = raw_request(authority, &get(path, "")).await;
            assert!(split(&response).0.starts_with("HTTP/1.1 410"), "{path} after access ended");
        }
        assert_eq!(asked.lock().unwrap().len(), before);
    });
}

/// Somebody else's page can hear of a player's address in many ways. What a
/// browser says of whoever asks keeps it out.
#[cfg(feature = "embedded-webview")]
#[test]
fn a_page_that_knows_the_address_of_another_player_gets_nothing() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (address, asked) = organization(vec![("med_1", "video/mp4", b"....ftypisom the film".to_vec())]).await;
        let film = Arc::new(VideoSource::new(files_of(&address), "/v1/media/med_1".into(), String::new()));
        let server = Server::start(&tokio::runtime::Handle::current(), film).unwrap();
        let (authority, player) = server.page.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let paths = [format!("/{player}"), format!("/{}", player.replacen("player/", "media/", 1))];
        let get = |path: &str, more: &str| format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\n{more}\r\n");
        for path in &paths {
            for asks in [
                // A frame without an origin, as a shared page stands in.
                "Origin: null\r\n",
                "Sec-Fetch-Site: cross-site\r\n",
                // A page of this app on another port of this computer.
                "Sec-Fetch-Site: same-site\r\n",
                "Origin: http://127.0.0.1:1\r\n",
                "Origin: null\r\nSec-Fetch-Site: same-origin\r\n",
            ] {
                assert!(raw_request(authority, &get(path, asks)).await.is_empty(), "{path} {asks}");
            }
        }
        assert_eq!(*asked.lock().unwrap(), [""; 0]);
        let own = raw_request(authority, &get(&paths[1], "Sec-Fetch-Site: same-origin\r\n")).await;
        assert!(split(&own).1.ends_with(b"the film"));
    });
}

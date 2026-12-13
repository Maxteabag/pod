use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn remount_only_shares_a_read_while_another_consumer_still_owns_it() {
    // The current-thread runtime does not poll the HTTP tasks during
    // this synchronous sequence of mounts and removals.
    let client = ApiClient::new(Handle::current(), |_| {});
    client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
    let path = "/media/one";
    let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
    client.get_bytes("first", path);
    client.get_bytes("split", path);
    let old = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
    client.abandon_bytes("first");
    assert!(!old.load(Ordering::Relaxed));
    assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["split"]);
    client.abandon_bytes("split");
    assert!(old.load(Ordering::Relaxed));
    client.get_bytes("replacement", path);
    let reads = client.in_flight_bytes.lock().unwrap();
    assert_eq!(reads[&key].waiters, ["replacement"]);
    assert!(!Arc::ptr_eq(&reads[&key].abandoned, &old));
}

#[tokio::test]
async fn the_inline_limit_cannot_cancel_a_shared_file_or_a_replacement() {
    let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
    let client = ApiClient::new(Handle::current(), move |reply| { let _ = sent.send(reply); });
    client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
    let path = "/media/large";
    let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
    client.get_bytes("transcript-image:inline:large", path);
    client.get_bytes("file", path);
    let old = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
    assert!(client.detach_oversized_pictures(key.0, &key.1, &old, MAX_INLINE_MEDIA_BYTES + 1));
    assert!(matches!(replies.try_recv(), Ok(ApiReply::Failed { tag, status: 413, .. })
        if tag == "transcript-image:inline:large"));
    assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["file"]);
    client.abandon_bytes("file");
    client.get_bytes("transcript-image:inline:new", path);
    assert!(!client.detach_oversized_pictures(key.0, &key.1, &old, MAX_INLINE_MEDIA_BYTES + 1));
    assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["transcript-image:inline:new"]);
    assert!(replies.try_recv().is_err());
}

fn rejected_picture(reply: ApiReply) -> String {
    let ApiReply::Failed { tag, status: 413, .. } = reply else { panic!("expected a size rejection") };
    tag
}

#[tokio::test]
async fn a_late_picture_cannot_keep_an_oversized_file_read_alive() {
    let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
    let client = ApiClient::new(Handle::current(), move |reply| sent.send(reply).unwrap());
    client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
    let path = "/media/shared";
    let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
    let length = MAX_INLINE_MEDIA_BYTES.max(MAX_PORTRAIT_BYTES) + 1;
    for tags in [["avatar:old", "transcript-image:inline:one"], ["transcript-image:inline:one", "avatar:old"]] {
        for tag in tags {
            client.get_bytes(tag, path);
        }
        client.get_bytes("file", path);
        let read = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
        client.abandon_bytes("avatar:old");
        assert!(client.detach_oversized_pictures(key.0, &key.1, &read, length));
        assert_eq!(rejected_picture(replies.try_recv().unwrap()), "transcript-image:inline:one");
        for tag in ["avatar:late", "transcript-image:inline:late"] {
            client.get_bytes(tag, path);
            assert_eq!(rejected_picture(replies.try_recv().unwrap()), tag);
        }
        assert_eq!(client.in_flight_bytes.lock().unwrap()[&key].waiters, ["file"]);
        client.abandon_bytes("file");
        assert!(read.load(Ordering::Relaxed));
        assert!(client.in_flight_bytes.lock().unwrap().is_empty());
        assert!(replies.try_recv().is_err());
    }
}

#[tokio::test]
async fn a_size_rejection_can_release_the_last_file_from_the_sink() {
    for late in [false, true] {
        let client = Arc::new_cyclic(|weak: &std::sync::Weak<ApiClient>| {
            let weak = weak.clone();
            ApiClient::new(Handle::current(), move |reply| {
                let client = weak.upgrade().unwrap();
                assert_eq!(rejected_picture(reply), "avatar:one");
                assert!(client.endpoint.try_write().is_ok());
                assert!(client.in_flight_bytes.try_lock().is_ok());
                client.abandon_bytes("file");
            })
        });
        client.set_endpoint(Url::parse("https://same.invalid").unwrap(), "token");
        let path = "/media/shared";
        let key = (client.media_generation(), client.resolve(path).unwrap().to_string());
        client.get_bytes("file", path);
        if !late {
            client.get_bytes("avatar:one", path);
        }
        let read = client.in_flight_bytes.lock().unwrap()[&key].abandoned.clone();
        assert_eq!(client.detach_oversized_pictures(key.0, &key.1, &read, MAX_PORTRAIT_BYTES + 1), late);
        if late {
            client.get_bytes("avatar:one", path);
        }
        assert!(read.load(Ordering::Relaxed));
        assert!(client.in_flight_bytes.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn final_fanout_moves_the_body_only_to_eligible_waiters_in_either_order() {
    let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
    let client = ApiClient::new(Handle::current(), move |reply| sent.send(reply).unwrap());
    let generation = client.media_generation();
    let inline = "transcript-image:inline:one";
    let avatar = "avatar:one";
    let file = "transcript-image:full";
    for (tag, limit) in [(inline, MAX_INLINE_MEDIA_BYTES), (avatar, MAX_PORTRAIT_BYTES)] {
        assert!(!picture_too_large(tag, limit));
        assert!(picture_too_large(tag, limit + 1));
    }
    for tags in [[file, avatar, inline], [inline, avatar, file]] {
        let waiters = || tags.into_iter().map(str::to_owned).collect();
        client.deliver_all(generation, waiters(), ApiReply::Bytes {
            tag: String::new(), bytes: vec![42], content_type: "image/png".into(),
        });
        for expected in tags {
            assert!(matches!(replies.try_recv(), Ok(ApiReply::Bytes { tag, bytes, .. })
                if tag == expected && bytes == [42]));
        }
        let bytes = vec![0; MAX_INLINE_MEDIA_BYTES.max(MAX_PORTRAIT_BYTES) + 1];
        let original = bytes.as_ptr();
        client.deliver_all(generation, waiters(), ApiReply::Bytes {
            tag: String::new(), bytes, content_type: "image/png".into(),
        });
        for tag in tags {
            let reply = replies.try_recv().unwrap();
            if tag == file {
                let ApiReply::Bytes { tag, bytes, .. } = reply else { panic!("missing file") };
                assert_eq!(tag, file);
                assert_eq!(bytes.as_ptr(), original, "no spare copy for a rejected waiter");
            } else {
                assert_eq!(rejected_picture(reply), tag);
            }
        }
        assert!(replies.try_recv().is_err());
    }
}

#[tokio::test]
async fn oversized_mixed_pictures_settle_before_eof_and_only_a_file_keeps_streaming() {
    for with_file in [false, true] {
        tokio::time::timeout(Duration::from_secs(10), async {
            let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
            let client = ApiClient::new(Handle::current(), move |reply| sent.send(reply).unwrap());
            client.set_endpoint(Url::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap(), "token");
            let path = "/media/large";
            let mut tags = ["avatar:one", "transcript-image:inline:one"];
            if with_file {
                tags.reverse();
            }
            for tag in tags {
                client.get_bytes(tag, path);
            }
            if with_file {
                client.get_bytes("file", path);
            }
            let (mut stream, _) = server.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            // Withhold the tail until the two bounded waiters have settled.
            let length = MAX_INLINE_MEDIA_BYTES.max(MAX_PORTRAIT_BYTES) + 1;
            let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", length + 4);
            stream.write_all(header.as_bytes()).await.unwrap();
            let block = vec![42; 64 * 1024];
            for offset in (0..length).step_by(block.len()) {
                stream.write_all(&block[..block.len().min(length - offset)]).await.unwrap();
            }
            let mut failed = [rejected_picture(replies.recv().await.unwrap()), rejected_picture(replies.recv().await.unwrap())];
            failed.sort();
            tags.sort();
            assert_eq!(failed, tags);
            if with_file {
                client.get_bytes("avatar:late", path);
                assert_eq!(rejected_picture(replies.try_recv().unwrap()), "avatar:late");
                stream.write_all(b"tail").await.unwrap();
                let ApiReply::Bytes { tag, bytes, .. } = replies.recv().await.unwrap() else { panic!("missing file") };
                assert_eq!(tag, "file");
                assert_eq!(bytes.len(), length + 4);
                assert!(bytes[..length].iter().all(|&b| b == 42));
                assert_eq!(&bytes[length..], b"tail");
            } else {
                assert!(matches!(stream.read(&mut [0u8; 1]).await, Ok(0) | Err(_)));
            }
            assert!(client.in_flight_bytes.lock().unwrap().is_empty());
            assert!(replies.try_recv().is_err());
        }).await.expect("picture waiters settled before the tail");
    }
}

#[tokio::test]
async fn last_waiter_interrupts_an_active_body_read() {
    tokio::time::timeout(Duration::from_secs(3), async {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        let (sent, mut replies) = tokio::sync::mpsc::unbounded_channel();
        let client = ApiClient::new(Handle::current(), move |reply| { let _ = sent.send(reply); });
        client.set_endpoint(base, "token");
        client.get_bytes("transcript-image:inline:one", "/media/photo");
        client.get_bytes("poster", "/media/photo");
        let (mut stream, _) = server.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\npartial").await.unwrap();
        client.abandon_bytes("transcript-image:inline:one");
        assert_eq!(client.in_flight_bytes.lock().unwrap().len(), 1);
        client.abandon_bytes("poster");
        // A mere delivery filter leaves this socket hanging until the
        // server finishes the body or the media timeout expires.
        assert!(matches!(stream.read(&mut [0u8; 1]).await, Ok(0) | Err(_)));
        assert!(replies.try_recv().is_err());
    }).await.expect("last consumer closed the stream");
}

#[tokio::test]
async fn a_retired_download_cannot_seed_the_new_pairings_conditional_image_cache() {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/media/photo", server.local_addr().unwrap())).unwrap();
    let client = ApiClient::new(Handle::current(), |_| {});
    client.set_endpoint(url.clone(), "first");
    let generation = client.media_generation();
    let (_, auth) = client.snapshot();
    let abandoned = AtomicBool::new(false);
    let fetch = client.execute_get_bytes(url.clone(), auth, url.as_str(), None, generation, &abandoned);
    let respond = async {
        let (mut stream, _) = server.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        client.set_endpoint(url.clone(), "second");
        stream.write_all(b"HTTP/1.1 200 OK\r\nETag: \"same\"\r\nContent-Length: 3\r\n\r\nold").await.unwrap();
    };
    let (reply, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(fetch, respond)
    }).await.expect("image exchange");
    assert!(matches!(reply, ApiReply::Bytes { bytes, .. } if bytes.as_slice() == b"old"));
    assert!(client.bytes_etag.lock().unwrap().etag(url.as_str()).is_none());
}

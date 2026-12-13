use super::*;
use futures_util::StreamExt;

fn setup() -> (Arc<Hub>, CachedAssetMeta, Arc<AtomicUsize>, Bytes) {
    with_chunks(24)
}

fn with_chunks(chunks: usize) -> (Arc<Hub>, CachedAssetMeta, Arc<AtomicUsize>, Bytes) {
    let hub = Arc::new(Hub::new(0));
    let inner = MemBlobs::new()
        .open(std::path::Path::new("seek-probe"))
        .unwrap();
    let payload = Bytes::from(
        (0..CHUNK * chunks)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>(),
    );
    let sha256 = hex_lower(&Sha256::digest(&payload));
    let blob = format!("{sha256}.mp4");
    inner.put(&blob, &payload).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let blobs = Arc::new(CountingBlobs {
        inner,
        reads: reads.clone(),
    });
    let tombstones = crate::gallery::Tombstones::default();
    let meta = CachedAssetMeta {
        hub: Arc::downgrade(&hub),
        blob,
        response: AssetHeaders::new("video/mp4", sha256, payload.len() as u64),
        total: payload.len() as u64,
        blobs,
        generation: tombstones.generation(),
        tombstones,
        delete_epoch: MEDIA_DELETE_EPOCH.load(Ordering::Acquire),
        disk_path: None,
        last_used: 0,
    };
    (hub, meta, reads, payload)
}

async fn open(
    hub: &Arc<Hub>,
    meta: &CachedAssetMeta,
    first: usize,
    length: usize,
) -> axum::body::Body {
    let range = if first + length == meta.total as usize {
        format!("bytes=-{length}")
    } else {
        format!("bytes={first}-{}", first + length - 1)
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_str(&range).unwrap());
    let response = serve_media_meta(
        hub,
        Method::GET,
        "asset_probe".into(),
        meta.clone(),
        &headers,
    )
    .await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers()[header::CONTENT_LENGTH],
        length.to_string()
    );
    assert_eq!(
        response.headers()[header::CONTENT_RANGE],
        format!("bytes {first}-{}/{}", first + length - 1, meta.total)
    );
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        meta.response.mime.as_ref().unwrap().to_str().unwrap()
    );
    response.into_body()
}

#[tokio::test]
async fn repeated_and_nested_seeks_share_bytes_only_within_the_same_host() {
    let (hub, meta, reads, payload) = setup();
    let start = 6 * CHUNK + 71;
    for (offset, length) in [
        (0, CHUNK * 6),
        (CHUNK - 7, 93),
        (3 * CHUNK, CHUNK + 19),
        (0, CHUNK * 6),
    ] {
        let first = start + offset;
        let bytes = axum::body::to_bytes(open(&hub, &meta, first, length).await, length)
            .await
            .unwrap();
        assert_eq!(bytes, payload.slice(first..first + length));
        assert_eq!(reads.load(Ordering::SeqCst), 6);
    }
    let mut cache = media_cache().lock().unwrap_or_else(PoisonError::into_inner);
    assert!(
        cache
            .get_range(
                &Arc::new(Hub::new(0)),
                &meta.blob,
                meta.total,
                start as u64,
                2,
                || true
            )
            .is_none()
    );
    assert!(
        cache
            .get_range(&hub, &meta.blob, meta.total + 1, start as u64, 2, || true)
            .is_none()
    );
    assert!(
        cache
            .get_range(&hub, &meta.blob, meta.total, u64::MAX, 1, || true)
            .is_none()
    );
    assert!(cache.slab_bytes <= SLAB_CACHE_MAX_BYTES);
}

#[tokio::test]
async fn partial_read_never_warms_and_warm_replay_checks_removal_between_chunks() {
    let (hub, meta, _, payload) = setup();
    let start = CHUNK * 7;
    let len = CHUNK * 4;
    let mut cancelled = open(&hub, &meta, start, len).await.into_data_stream();
    assert_eq!(
        cancelled.next().await.unwrap().unwrap(),
        payload.slice(start..start + CHUNK)
    );
    drop(cancelled);
    assert!(
        media_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_range(
                &hub,
                &meta.blob,
                meta.total,
                start as u64,
                len as u64,
                || true
            )
            .is_none()
    );
    let warm = axum::body::to_bytes(open(&hub, &meta, start, len).await, len)
        .await
        .unwrap();
    assert_eq!(warm, payload.slice(start..start + len));
    let mut replay = open(&hub, &meta, start, len).await.into_data_stream();
    assert!(replay.next().await.unwrap().is_ok());
    meta.tombstones.mark("asset_probe");
    assert!(replay.next().await.unwrap().is_err());
}

#[tokio::test]
async fn cached_probe_headers_keep_byte_ranges_conditionals_and_policy_on_head() {
    let (hub, meta, reads, _) = setup();
    for (raw, first, length) in [
        (&b"bytes=0-1"[..], 0, 2),
        (&b"\x85bytes=0-1\xa0"[..], 0, 2),
        (&b" bytes=1-1,9-10 "[..], 1, 1),
        (&b"bytes=-2"[..], meta.total - 2, 2),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_bytes(raw).unwrap());
        let response = serve_media_meta(
            &hub,
            Method::HEAD,
            "asset_probe".into(),
            meta.clone(),
            &headers,
        )
        .await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        let last = first + length - 1;
        assert_eq!(
            response.headers()[header::CONTENT_RANGE],
            format!("bytes {first}-{last}/{}", meta.total)
        );
        assert_eq!(
            response.headers()[header::CONTENT_LENGTH],
            length.to_string()
        );
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(response.headers()[header::CACHE_CONTROL], IMMUTABLE_CACHE);
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        let tag = response.headers()[header::ETAG].clone();
        assert_eq!(tag, format!("\"{}\"", meta.response.sha256));
        assert!(
            axum::body::to_bytes(response.into_body(), 0)
                .await
                .unwrap()
                .is_empty()
        );
        headers.insert(header::IF_NONE_MATCH, tag.clone());
        let cached = serve_media_meta(
            &hub,
            Method::HEAD,
            "asset_probe".into(),
            meta.clone(),
            &headers,
        )
        .await;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(cached.headers()[header::ETAG], tag);
        assert!(!cached.headers().contains_key(header::CONTENT_RANGE));
    }
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn small_audio_range_returns_exact_bytes_and_missing_blob_is_never_cached() {
    let (hub, mut meta, reads, payload) = setup();
    meta.response = AssetHeaders::new("audio/mp4", meta.response.sha256.clone(), meta.total);
    let first = CHUNK * 10 + 17;
    for _ in 0..2 {
        let bytes = axum::body::to_bytes(open(&hub, &meta, first, 32768).await, 32768)
            .await
            .unwrap();
        assert_eq!(bytes, payload.slice(first..first + 32768));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }
    meta.blob = "missing.mp4".to_owned();
    for _ in 0..2 {
        assert!(
            axum::body::to_bytes(open(&hub, &meta, first, 32768).await, 32768)
                .await
                .is_err()
        );
    }
    assert_eq!(reads.load(Ordering::SeqCst), 3);
}

async fn read_range(hub: &Arc<Hub>, meta: &CachedAssetMeta, first: usize, len: usize) -> Bytes {
    axum::body::to_bytes(open(hub, meta, first, len).await, len)
        .await
        .unwrap()
}

#[tokio::test]
async fn complete_windows_answer_nested_head_and_suffix_before_loading_slabs() {
    let (hub, meta, reads, payload) = setup();
    let total = payload.len();
    let len = CHUNK * 6;
    for (first, length, count) in [
        (0, len, 6),
        (0, 2, 6),
        (CHUNK - 1, CHUNK + 3, 6),
        (total - len, len, 12),
        (total - 31, 31, 12),
        (total - CHUNK - 1, CHUNK + 1, 12),
    ] {
        assert_eq!(
            read_range(&hub, &meta, first, length).await,
            payload.slice(first..first + length)
        );
        assert_eq!(reads.load(Ordering::SeqCst), count);
    }

    // The same bytes under another ID still use that ID's removal gate.
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-524287"));
    let mut replay = serve_media_meta(&hub, Method::GET, "second".into(), meta.clone(), &headers)
        .await
        .into_body()
        .into_data_stream();
    assert_eq!(
        replay.next().await.unwrap().unwrap(),
        payload.slice(..CHUNK)
    );
    meta.tombstones.mark("second");
    assert!(replay.next().await.unwrap().is_err());
    assert_eq!(read_range(&hub, &meta, 0, 2).await, payload.slice(..2));
    assert_eq!(reads.load(Ordering::SeqCst), 12);
}

#[tokio::test]
async fn a_partial_overlap_still_grows_the_slab_on_a_real_miss() {
    let (hub, meta, reads, payload) = setup();
    // The first byte of the requested probe is missing from the window.
    assert_eq!(
        read_range(&hub, &meta, 1, CHUNK * 4).await,
        payload.slice(1..1 + CHUNK * 4)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 4);
    for _ in 0..2 {
        assert_eq!(read_range(&hub, &meta, 0, 2).await, payload.slice(..2));
        assert_eq!(reads.load(Ordering::SeqCst), 6);
    }
}

#[tokio::test]
async fn a_full_block_then_short_data_and_eof_never_admit_even_the_prefix() {
    let (hub, mut meta, reads, payload) = setup();
    let first = 8 * CHUNK;
    let end = first + CHUNK + 17;
    meta.blob = "truncated.mp4".into();
    meta.blobs.put(&meta.blob, &payload[..end]).unwrap();
    for count in [3, 6] {
        let mut body = open(&hub, &meta, first, 2 * CHUNK).await.into_data_stream();
        assert_eq!(
            body.next().await.unwrap().unwrap(),
            payload.slice(first..first + CHUNK)
        );
        assert_eq!(
            body.next().await.unwrap().unwrap(),
            payload.slice(first + CHUNK..end)
        );
        assert!(body.next().await.unwrap().is_err());
        assert!(body.next().await.is_none());
        assert_eq!(reads.load(Ordering::SeqCst), count);
    }
    assert_eq!(
        read_range(&hub, &meta, first, CHUNK).await,
        payload.slice(first..first + CHUNK)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 7);
}

#[tokio::test]
async fn seek_pressure_protects_starts_and_an_outstanding_replay() {
    use std::sync::{LazyLock, Mutex};
    static CACHE: LazyLock<Mutex<MediaReadCache>> = LazyLock::new(Mutex::default);
    cache::TEST_CACHE.scope(&CACHE, pressure()).await;
    *CACHE.lock().unwrap() = MediaReadCache::default();
}

async fn pressure() {
    let (hub, meta, reads, payload) = with_chunks(36);
    let len = CHUNK * 6;
    let first = HEAD_SLAB_BYTES;
    let start = |i: usize| first + i * len;
    let seek = |i| read_range(&hub, &meta, start(i), len);
    assert_eq!(seek(0).await, payload.slice(first..first + len));
    let held = open(&hub, &meta, first, len).await;
    for i in 1..=4 {
        assert_eq!(seek(i).await, payload.slice(start(i)..start(i) + len));
        assert_eq!(reads.load(Ordering::SeqCst), 6 * (i + 1));
        assert_eq!(
            media_cache().lock().unwrap().slab_bytes,
            (i + 1).min(4) * len
        );
    }
    assert_eq!(
        axum::body::to_bytes(held, len).await.unwrap(),
        payload.slice(first..first + len)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 30);
    assert_eq!(seek(0).await, payload.slice(first..first + len));
    assert_eq!(reads.load(Ordering::SeqCst), 36);

    // Twenty starts leave room for one window. The newest one survives.
    let total = payload.len();
    let tail = total - TAIL_SLAB_BYTES;
    for i in 0..20 {
        media_cache().lock().unwrap().put_slabs(
            &hub,
            format!("other{i}.mp4"),
            meta.total,
            Some(payload.slice(..first)),
            Some((tail as u64, payload.slice(tail..))),
        );
    }
    assert_eq!(media_cache().lock().unwrap().slab_bytes, 21 * len);
    assert_eq!(seek(0).await, payload.slice(first..first + len));
    assert_eq!(reads.load(Ordering::SeqCst), 36);

    // Another seek should replace the window, never the oldest start.
    for _ in 0..2 {
        assert_eq!(seek(1).await, payload.slice(start(1)..start(1) + len));
        assert_eq!(reads.load(Ordering::SeqCst), 42);
        assert_eq!(media_cache().lock().unwrap().slab_bytes, 21 * len);
    }

    // The 21st start takes precedence over all the seek windows.
    warm_published_slabs(&hub, meta.blob.clone(), &payload);
    assert_eq!(media_cache().lock().unwrap().slab_bytes, 21 * len);
    // A small seek fits exactly. Declining larger ones should preserve it.
    let small = CHUNK * 2;
    assert_eq!(
        read_range(&hub, &meta, first, small).await,
        payload.slice(first..first + small)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 44);
    for i in 0..5 {
        assert_eq!(seek(i).await, payload.slice(start(i)..start(i) + len));
        assert_eq!(
            media_cache().lock().unwrap().slab_bytes,
            SLAB_CACHE_MAX_BYTES
        );
        assert_eq!(reads.load(Ordering::SeqCst), 44 + 6 * (i + 1));
    }
    assert_eq!(
        read_range(&hub, &meta, first, small).await,
        payload.slice(first..first + small)
    );
    for i in 0..20 {
        let mut other = meta.clone();
        other.blob = format!("other{i}.mp4");
        assert_eq!(read_range(&hub, &other, 0, 2).await, payload.slice(..2));
        assert_eq!(
            read_range(&hub, &other, total - 2, 2).await,
            payload.slice(total - 2..)
        );
    }
    assert_eq!(reads.load(Ordering::SeqCst), 74);
}

#[tokio::test]
async fn a_seek_only_key_cannot_displace_a_start_at_the_entry_limit() {
    use std::sync::{LazyLock, Mutex};
    static CACHE: LazyLock<Mutex<MediaReadCache>> = LazyLock::new(Mutex::default);
    cache::TEST_CACHE
        .scope(&CACHE, async {
            let (hub, meta, reads, payload) = setup();
            for i in 0..SLAB_CACHE_MAX_ENTRIES {
                CACHE.lock().unwrap().put_slabs(
                    &hub,
                    format!("start{i}"),
                    1,
                    Some(Bytes::from_static(b"x")),
                    None,
                );
            }
            let first = 8 * CHUNK;
            for count in [1, 2] {
                assert_eq!(
                    read_range(&hub, &meta, first, 1).await,
                    payload.slice(first..first + 1)
                );
                assert_eq!(reads.load(Ordering::SeqCst), count);
                let mut cache = CACHE.lock().unwrap();
                assert_eq!(cache.slab_bytes, SLAB_CACHE_MAX_ENTRIES);
                assert_eq!(
                    cache.get_slice(&hub, "start0", 0, 1).unwrap().as_ref(),
                    b"x"
                );
            }
        })
        .await;
    *CACHE.lock().unwrap() = MediaReadCache::default();
}

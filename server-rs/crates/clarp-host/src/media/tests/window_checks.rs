use super::*;
use futures_util::StreamExt;

fn setup() -> (Arc<Hub>, CachedAssetMeta, Arc<AtomicUsize>, Bytes) {
    let hub = Arc::new(Hub::new(0));
    let inner = MemBlobs::new()
        .open(std::path::Path::new("seek-probe"))
        .unwrap();
    let payload = Bytes::from((0..CHUNK * 24).map(|i| (i % 251) as u8).collect::<Vec<_>>());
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
        mime_type: "video/mp4".to_owned(),
        sha256,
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
    let mut headers = HeaderMap::new();
    headers.insert(
        header::RANGE,
        HeaderValue::from_str(&format!("bytes={first}-{}", first + length - 1)).unwrap(),
    );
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
            .get_window(
                &Arc::new(Hub::new(0)),
                &meta.blob,
                meta.total,
                start as u64,
                2
            )
            .is_none()
    );
    assert!(
        cache
            .get_window(&hub, &meta.blob, meta.total + 1, start as u64, 2)
            .is_none()
    );
    assert!(
        cache
            .get_window(&hub, &meta.blob, meta.total, u64::MAX, 1)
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
            .get_window(&hub, &meta.blob, meta.total, start as u64, len as u64)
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
async fn small_audio_range_returns_exact_bytes_and_truncation_is_never_cached() {
    let (hub, mut meta, reads, payload) = setup();
    meta.mime_type = "audio/mp4".to_owned();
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

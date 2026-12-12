use super::*;
use clarp_ports::kv::KeyValueEngine;
use clarp_store_mem::MemKeyValue;

#[tokio::test]
async fn owned_import_replaces_named_mime_and_rejects_delayed_named_fills() {
    let hub = Arc::new(Hub::new(0));
    let path = std::path::Path::new("promotion");
    let blobs = MemBlobs::new().open(path).unwrap();
    let mut store =
        crate::gallery::Store::open(MemKeyValue::new().open(path).unwrap(), blobs).unwrap();
    let id = "asset_promoted";
    let bytes = Bytes::from_static(b"\0\0\0\x10ftypisom0000");
    let image = |session: &str, kind: &str, named_only| {
        let reading = read_upload(&bytes, "clip.mp4", kind).unwrap();
        Image::new(
            Asset {
                asset_id: id.into(),
                session: session.into(),
                source_name: reading.name,
                sha256: hex_lower(&Sha256::digest(&bytes)),
                extension: reading.extension,
                mime_type: reading.mime,
                bytes: bytes.len() as u64,
                width: None,
                height: None,
                caption: String::new(),
                created_by: "agent".into(),
                created_at: 1,
                named_only,
            },
            session.into(),
        )
    };
    store
        .publish(image("reference", "video/mp4", true), &bytes)
        .unwrap();
    let epoch = 42;
    let old = CachedAssetMeta::from_target(&hub, store.stream_target(id).unwrap(), epoch, None);
    let cache = || media_cache().lock().unwrap_or_else(PoisonError::into_inner);
    let cached = || cache().get_meta_at_epoch(&hub, id, epoch);
    // Dropping a failed import must allow fresh named-only lookups again.
    drop(cache::OwnedImport::begin(&hub, id));
    let before = {
        let mut state = cache();
        let before = state.import_epoch;
        state.cache_resolved(&hub, "other", &old, true, before);
        state.cache_resolved(&hub, id, &old, true, before);
        before
    };
    let named = serve_media_meta(
        &hub,
        Method::HEAD,
        id.into(),
        cached().unwrap(),
        &HeaderMap::new(),
    )
    .await;
    assert_eq!(named.status(), StatusCode::OK);
    assert_eq!(named.headers()[header::CONTENT_TYPE], "video/mp4");

    let import = cache::OwnedImport::begin(&hub, id);
    let overlapping = cache::OwnedImport::begin(&hub, id);
    drop(overlapping);
    assert!(cached().is_none());
    let during = cache().import_epoch;
    cache().cache_resolved(&hub, id, &old, true, during);
    assert!(cached().is_none());

    store
        .publish(image("owner", "audio/mp4", false), &bytes)
        .unwrap();
    drop(import);
    assert!(cache().get_meta_at_epoch(&hub, "other", epoch).is_some());
    let target = store.stream_target(id).unwrap();
    assert!(!target.image.asset.named_only);
    let owned = CachedAssetMeta::from_target(&hub, target, epoch, None);
    assert_eq!(old.blob, owned.blob);
    warm_published_slabs(&hub, owned.blob.clone(), &bytes);
    cache().cache_resolved(&hub, id, &owned, false, during);
    cache().cache_resolved(&hub, id, &old, true, before);
    cache().cache_resolved(&hub, id, &old, true, during);
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-1"));
    let response =
        serve_media_meta(&hub, Method::GET, id.into(), cached().unwrap(), &headers).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/mp4");
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 2).await.unwrap(),
        bytes.slice(..2)
    );
}

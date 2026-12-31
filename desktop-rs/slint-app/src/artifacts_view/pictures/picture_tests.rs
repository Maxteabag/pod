use super::*;

const HOST: &str = "https://same.invalid";
const SESSION: &str = "chat";

fn offline() -> Engine {
    Engine::new(clarp_engine::Config {
        base_url: HOST.into(),
        token: "fixture".into(),
        settings: clarp_core::settings::Settings::in_memory(),
        workspace_store: None,
        keyring: false,
        transcript_cache: None,
        form_events: None,
    }, || {}).unwrap()
}

fn shared(messages: &[clarp_core::protocol::Message]) -> Vec<Arc<clarp_core::presentation::PresentedRow>> {
    let rows = clarp_core::presentation::present(messages, &mut Default::default(), None).rows;
    rows.into_iter().map(Arc::new).collect()
}

fn key(engine: &Engine) -> PictureKey {
    PictureKey {
        host: engine.base_url().into(),
        path: "/media/screenshot-1?revision=7".into(),
        owner: Some((SESSION.into(), String::new())),
        pairing: engine.transcript_image_pairing(SESSION).unwrap(),
    }
}

fn want(sizes: u8) -> Wanted {
    Wanted { session: SESSION.into(), sizes, missing: sizes, rank: 0 }
}

#[test]
fn upload_image_capability_reprojects_cached_labels_and_thumbnails() {
    let host = offline();
    let upload = "/srv/data/uploads/chat/u-0123456789abcdef01234567-";
    let text = format!("{upload}one.png {upload}two.jpg");
    let messages = [
        serde_json::json!({"id":"files","role":"user","text":text}),
        serde_json::json!({"id":"plain","role":"user","text":"Plain text"}),
        serde_json::json!({"id":"published","role":"assistant","text":"![photo](/media/img-a)"}),
    ].map(|v| clarp_core::protocol::Message::from_json(v.as_object().unwrap()));
    let rows = shared(&messages);
    let mut cache = crate::view::RowCache::default();
    let mut ticket = None;
    for (uploads, count) in [(false, 3), (false, 3), (true, 4), (true, 4), (false, 5)] {
        let mut source = crate::view::ChatImages::new(&host, SESSION, HOST);
        source.uploads = uploads;
        let shown = cache.rows(&rows, false, &Default::default(), SESSION, Some(source), None);
        assert_eq!(cache.built, count, "only the upload row should be rebuilt");
        assert!(cache.has_uploads);
        let photo = shown[2].blocks.row_data(0).unwrap();
        assert_eq!(photo.kind, "images");
        assert_eq!(photo.image_ticket, *ticket.get_or_insert(photo.image_ticket));
        let blocks = &shown[0].blocks;
        if uploads {
            let block = blocks.row_data(0).unwrap();
            assert_eq!(blocks.row_count(), 1);
            assert!(block.gallery && block.kind == "images");
            assert_eq!(block.images.row_count(), 2);
            assert_eq!(block.image_paths.row_count(), 2);
        } else {
            assert_eq!(blocks.row_count(), 2);
            for (i, name) in ["one.png", "two.jpg"].iter().enumerate() {
                let block = blocks.row_data(i).unwrap();
                assert_eq!(block.kind, "attachment");
                assert_eq!(block.text, *name);
                assert_eq!(block.images.row_count(), 0);
                assert!(block.key.is_empty());
            }
        }
        assert_eq!(messages[0].text, text);
    }
}

#[test]
fn same_url_replacement_invalidates_both_the_picture_and_the_parsed_row() {
    let old = offline();
    let new = offline();
    let before = key(&old);
    let after = key(&new);
    assert!(before != after);
    let bytes = Arc::new(png(1200, 600));
    store_picture(before.clone(), bytes.clone(), render(&bytes, &AtomicU8::new(INLINE_SIZE)).unwrap());
    PICTURES.with_borrow_mut(|cache| {
        assert!(cache.contains_key(&before));
        assert!(!cache.contains_key(&after));
        let mut edited = before.clone();
        edited.path = "/media/screenshot-1?revision=8".into();
        assert!(!cache.contains_key(&edited));
        cache.clear();
    });

    let message = clarp_core::protocol::Message::from_json(serde_json::json!({
        "id":"same", "role":"assistant", "text":"![photo](/media/screenshot-1?revision=7)"
    }).as_object().unwrap());
    let rows = shared(&[message]);
    let mut cache = crate::view::RowCache::default();
    let build = |cache: &mut crate::view::RowCache, engine: &Engine, session: &str| {
        let source = Some(crate::view::ChatImages::new(engine, session, engine.base_url()));
        cache.rows(&rows, false, &Default::default(), session, source, None)[0]
            .blocks.row_data(0).unwrap().images
    };
    let previous = build(&mut cache, &old, SESSION);
    let mut item = previous.row_data(0).unwrap();
    item.loaded = true;
    previous.set_row_data(0, item);
    assert!(build(&mut cache, &old, SESSION).row_data(0).unwrap().loaded);
    let revision = cache.image_revision;
    assert!(!cache.images_current(&new, SESSION));
    assert!(!build(&mut cache, &new, SESSION).row_data(0).unwrap().loaded);
    assert_ne!(cache.image_revision, revision);
    assert!(!cache.images_current(&new, "other"));
    build(&mut cache, &new, "other");
    assert_eq!(cache.built, 3);
}

#[test]
fn a_tap_promotes_one_pending_request_and_abandonment_cannot_steal_its_replacement() {
    let mut engine = offline();
    let key = key(&engine);
    queue_picture(&mut engine, key.clone(), want(TILE_SIZE), |_, _, _| panic!("cold"));
    let ticket = PENDING.with_borrow(|jobs| jobs[&key].sizes.clone());
    queue_picture(&mut engine, key.clone(), want(TILE_SIZE | FULL_SIZE), |_, _, _| panic!("already fetching"));
    PENDING.with_borrow(|jobs| {
        assert_eq!(jobs.len(), 1);
        assert!(Arc::ptr_eq(&jobs[&key].sizes, &ticket));
        assert_eq!(ticket.load(Ordering::Relaxed), TILE_SIZE | FULL_SIZE);
        engine.abandon_transcript_image(jobs[&key].request.as_ref().unwrap());
    });
    settle_requests(&mut engine);
    assert!(PENDING.with_borrow(HashMap::is_empty));
    assert!(!PICTURES.with_borrow(|cache| cache.contains_key(&key)));
    queue_picture(&mut engine, key.clone(), want(INLINE_SIZE), |_, _, _| panic!("cold again"));
    assert!(!finish_job(&key, &ticket));
    let next = PENDING.with_borrow(|jobs| jobs[&key].sizes.clone());
    cancel_unmounted(&mut engine, &HashMap::new());
    assert_eq!(next.load(Ordering::Relaxed), 0);
    assert!(!finish_job(&key, &next));
}

#[test]
fn repeated_warm_taps_launch_one_upgrade_without_another_get_or_a_larger_tile() {
    let mut engine = offline();
    let key = key(&engine);
    let bytes = Arc::new(png(2400, 1200));
    let thumb = render(&bytes, &AtomicU8::new(TILE_SIZE)).unwrap();
    store_picture(key.clone(), bytes.clone(), thumb);
    let mut starts = Vec::new();
    for _ in 0..3 {
        queue_picture(&mut engine, key.clone(), want(FULL_SIZE), |_, original, sizes| {
            assert!(Arc::ptr_eq(&original, &bytes));
            starts.push(sizes);
        });
    }
    assert_eq!(starts.len(), 1);
    assert!(PENDING.with_borrow(|jobs| jobs[&key].request.is_none()));
    let sizes = starts.pop().unwrap();
    assert_eq!(sizes.load(Ordering::Relaxed), FULL_SIZE);
    let full = render(&bytes, &sizes).unwrap();
    assert!(finish_job(&key, &sizes));
    store_picture(key.clone(), bytes.clone(), full);
    let mut wanted = HashMap::new();
    for (size, width) in [(FULL_SIZE, PICTURE_SIDE), (TILE_SIZE, GALLERY_TILE_SIDE)] {
        let mut item = crate::MessageImage::default();
        resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, size);
        assert!(item.loaded && !item.failed);
        assert_eq!(item.image.size().width, width);
    }
    assert_eq!(wanted[&key].missing, 0);
    PICTURES.with_borrow_mut(|cache| {
        let picture = cache.remove(&key).unwrap();
        assert_eq!(picture.bytes(), bytes.capacity() + 4 * (400 * 200 + 2048 * 1024));
    });
}

#[test]
fn a_cold_gallery_and_viewer_share_one_native_frame_and_the_budget_includes_encoded_capacity() {
    let engine = offline();
    let key = key(&engine);
    let mut bytes = png(640, 320);
    bytes.reserve_exact(PICTURES_MAX_BYTES);
    let decoded = render(&bytes, &AtomicU8::new(TILE_SIZE | INLINE_SIZE | FULL_SIZE)).unwrap();
    assert_eq!(decoded.frames.len(), 2);
    store_picture(key.clone(), Arc::new(bytes), decoded);
    let Some(loaded) = PICTURES.with_borrow_mut(|cache| cache.remove(&key)) else { panic!("missing") };
    assert!(loaded.original.is_none());
    assert_eq!(loaded.bytes(), 4 * (400 * 200 + 640 * 320));
    assert!(loaded.frame(INLINE_PICTURE_SIDE) == loaded.frame(PICTURE_SIDE));
}

#[test]
fn inline_paths_keep_the_base_and_query_but_not_the_fragment() {
    let host = Some("https://same.invalid/pod");
    for reference in ["/media/a?x=1%202#left", "media/a?x=1%202#right", "https://same.invalid/pod/media/a?x=1%202"] {
        assert_eq!(media_path(reference, host).as_deref(), Some("/media/a?x=1%202"));
    }
    assert_eq!(media_path("pod-media://asset/asset_a#one", host), media_path("/media/asset_a", host));
    for reference in ["/media/", "/media/../outside", "media/%2e%2e/b", "https://same.invalid/media/a", "https://else.invalid/pod/media/a"] {
        assert!(media_path(reference, host).is_none(), "{reference}");
    }
}

/// What a teammate writes names nothing that one's own computer keeps.
#[test]
fn a_text_from_no_host_names_no_media() {
    for reference in ["pod-media://asset/asset_a", "clarp-media://asset/asset_a", "/media/a", "https://same.invalid/pod/media/a"] {
        assert!(media_path(reference, None).is_none(), "{reference}");
    }
}

#[test]
fn published_assets_share_across_chats_but_other_paths_revalidate() {
    let engine = offline();
    let pairing = engine.transcript_image_pairing(SESSION).unwrap();
    let make = |session, path: &str| PictureKey::new(&engine, session, HOST, &pairing, path.into());
    assert!(make("one", "/media/asset_abc") == make("two", "/media/asset_abc"));
    assert!(make("one", "/media/other") != make("two", "/media/other"));
    assert!(make("one", "/media/asset_abc?v=2") != make("two", "/media/asset_abc?v=2"));
}

#[test]
fn a_batch_of_refusals_outlives_pixel_eviction() {
    let engine = offline();
    let keys: Vec<_> = (0..=PICTURES_CAP).map(|i| PictureKey {
        path: format!("/media/gone?item={i}"), ..key(&engine)
    }).collect();
    for key in &keys {
        fail(key.clone(), Failure { epoch: Some(0), keep_thumbnail: false });
    }
    PICTURES.with_borrow_mut(LruCache::clear);
    let mut wanted = HashMap::new();
    for key in &keys {
        for size in [TILE_SIZE, FULL_SIZE] {
            let mut item = crate::MessageImage { loaded: true, ..Default::default() };
            resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, size);
            assert!(item.failed && !item.loaded);
            assert_eq!(wanted[key].missing, 0);
        }
    }
    FAILURES.with_borrow_mut(HashMap::clear);
}

#[test]
fn rapid_gallery_steps_bound_reads_and_prioritize_the_selected_slot() {
    let mut engine = offline();
    let keys: Vec<_> = (0..12).map(|i| PictureKey {
        path: format!("/media/thumb-{i}"), ..key(&engine)
    }).collect();
    let demand = |selected: usize| keys.iter().enumerate().map(|(i, key)| {
        let sizes = if i == selected { TILE_SIZE | FULL_SIZE } else { TILE_SIZE };
        (key.clone(), want(sizes))
    }).collect();
    schedule(&mut engine, demand(0), true);
    assert!(PENDING.with_borrow(|jobs| jobs.contains_key(&keys[0])));
    for (index, selected) in keys.iter().enumerate().skip(1) {
        schedule(&mut engine, demand(index), true);
        assert!(PENDING.with_borrow(HashMap::len) <= INLINE_JOBS + 1);
        assert!(PENDING.with_borrow(|jobs| jobs.contains_key(selected))
            || WAITING.with_borrow(|queue| queue.front().is_some_and(|(key, _)| key == selected)));
    }
    schedule(&mut engine, HashMap::new(), true);
    assert!(PENDING.with_borrow(HashMap::is_empty));
    assert!(WAITING.with_borrow(VecDeque::is_empty));
}

#[test]
fn cancelled_decodes_release_the_waiting_original_before_the_worker_is_free() {
    let mut engine = offline();
    let key = key(&engine);
    let sizes = Arc::new(AtomicU8::new(INLINE_SIZE));
    let original = Arc::new(vec![1, 2, 3]);
    PENDING.with_borrow_mut(|jobs| jobs.insert(key.clone(), Pending {
        request: None, epoch: Some(0), sizes: sizes.clone(),
    }));
    DECODING.set(true);
    start_decode(key, original.clone(), sizes);
    assert!(Arc::strong_count(&original) > 1);
    cancel_unmounted(&mut engine, &HashMap::new());
    assert_eq!(Arc::strong_count(&original), 1);
    assert!(DECODES.with_borrow(VecDeque::is_empty));
    DECODING.set(false);
}

#[test]
fn only_transport_errors_retry_on_a_later_live_epoch() {
    let engine = offline();
    let key = key(&engine);
    let mut item = crate::MessageImage::default();
    for (failed_at, retry) in [(None, false), (Some(0), false), (Some(1), true)] {
        fail(key.clone(), Failure {
            epoch: failed_at, keep_thumbnail: false,
        });
        let mut wanted = HashMap::new();
        resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, INLINE_SIZE);
        assert_eq!(wanted[&key].missing != 0, retry);
        assert_eq!(item.failed, !retry);
    }
}

#[test]
fn a_refusal_clears_even_an_already_displayed_thumbnail() {
    let engine = offline();
    let key = key(&engine);
    let mut item = crate::MessageImage {
        loaded: true,
        image: slint::Image::from_rgba8(picture_pixels(&png(120, 60)).unwrap()),
        ..Default::default()
    };
    for keep_thumbnail in [true, false] {
        fail(key.clone(), Failure {
            epoch: Some(0), keep_thumbnail,
        });
        let mut wanted = HashMap::new();
        resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, FULL_SIZE);
        assert_eq!(item.loaded, keep_thumbnail);
        assert_eq!(item.failed, !keep_thumbnail);
        assert_eq!(item.image.size().width, if keep_thumbnail { 120 } else { 0 });
        assert_eq!(wanted[&key].missing, 0);
    }
    PICTURES.with_borrow_mut(LruCache::clear);
}

#[test]
fn a_late_tap_joins_the_decoder_until_delivery_then_requests_only_missing_pixels() {
    let mut engine = offline();
    let key = key(&engine);
    let original = Arc::new(png(1200, 600));
    let sizes = Arc::new(AtomicU8::new(INLINE_SIZE));
    let thumb = render(&original, &sizes).unwrap();
    // The worker has already read its mask, but the UI event is pending.
    PENDING.with_borrow_mut(|jobs| jobs.insert(key.clone(), Pending {
        request: None, epoch: Some(0), sizes: sizes.clone(),
    }));
    queue_picture(&mut engine, key.clone(), want(INLINE_SIZE | FULL_SIZE), |_, _, _| panic!("still decoding"));
    assert_eq!(sizes.load(Ordering::Relaxed), INLINE_SIZE | FULL_SIZE);
    assert!(finish_job(&key, &sizes));
    store_picture(key.clone(), original.clone(), thumb);
    let mut wanted = HashMap::new();
    let mut item = crate::MessageImage::default();
    for size in [INLINE_SIZE, FULL_SIZE] {
        resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, size);
    }
    assert_eq!(wanted[&key].missing, FULL_SIZE);
    let mut starts = 0;
    queue_picture(&mut engine, key.clone(), wanted.remove(&key).unwrap(), |_, bytes, sizes| {
        assert!(Arc::ptr_eq(&original, &bytes));
        assert_eq!(sizes.load(Ordering::Relaxed), FULL_SIZE);
        starts += 1;
    });
    assert_eq!(starts, 1);
    cancel_unmounted(&mut engine, &HashMap::new());
    PICTURES.with_borrow_mut(LruCache::clear);
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbImage::new(width, height)
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .expect("encodes");
    bytes
}

#[test]
fn a_large_picture_is_kept_at_most_picture_side_and_a_small_one_whole() {
    let big = picture_pixels(&png(3840, 2160)).expect("decodes");
    assert_eq!((big.width(), big.height()), (PICTURE_SIDE, 1152));
    let small = picture_pixels(&png(400, 240)).expect("decodes");
    assert_eq!((small.width(), small.height()), (400, 240));
    assert!(picture_pixels(b"not an image").is_err());
}

#[test]
fn gallery_and_inline_caps_downsample_4k_to_display_pixels() {
    let bytes = png(3840, 2160);
    let (tile, downscaled) = super::picture_pixels_capped(&bytes, super::GALLERY_TILE_SIDE).expect("decodes");
    assert!(downscaled);
    assert_eq!((tile.width(), tile.height()), (super::GALLERY_TILE_SIDE, 225));
    let (inline, downscaled) = super::picture_pixels_capped(&bytes, super::INLINE_PICTURE_SIDE).expect("decodes");
    assert!(downscaled);
    assert_eq!((inline.width(), inline.height()), (super::INLINE_PICTURE_SIDE, 540));
    let (small, downscaled) = super::picture_pixels_capped(&png(320, 200), super::GALLERY_TILE_SIDE).expect("decodes");
    assert!(!downscaled);
    assert_eq!((small.width(), small.height()), (320, 200));
}

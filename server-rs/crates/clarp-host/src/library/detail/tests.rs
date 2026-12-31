use super::*;

fn report() -> Arc<Artifact> {
    let content = "<i>🫐</i>\n".repeat(2000);
    Arc::new(
        serde_json::from_value(json!({
            "artifact_id":"report", "agent_id":"one", "session":"maker", "type":"html_form",
            "title":"Rendered", "summary":"", "status":"ready", "reference_id":"",
            "payload":{"version":"1", "read_only":true, "connect_origins":["https://test.invalid"]},
            "created_at":1, "updated_at":2, "page": Page::of(&content)
        }))
        .unwrap(),
    )
}

fn encoded(n: usize) -> Encoded {
    Encoded {
        body: Bytes::from(vec![0; n]),
        policy: None,
        digest: None,
    }
}

#[test]
fn named_page_encoding_preserves_field_order_types_and_all_escapes() {
    let controls = (0_u8..=31).map(char::from).collect::<String>();
    let body = format!("{controls} 🎵 雪 \"\\ </script> \n").repeat(650);
    assert!(body.len() >= MIN_TEXT);
    for mut row in [
        json!({}),
        json!({"content":false,"payload":{"content":null,"note":1.23}}),
        json!({"payload":{"nested":{"content":"inner"},"payload":{"content":"raw"}},"content":true}),
        json!({"extra\"field": ["\\","\t",null], "payload":["content", true]}),
        json!({"payload":null,"other":{"content":1}}),
    ] {
        let encoded = encode_page(row.clone(), &body).unwrap();
        reports::with_page(&mut row, &body);
        let expected = serde_json::to_vec(&json!({"artifact":row})).unwrap();
        assert_eq!(encoded, expected);
    }
}

#[tokio::test]
async fn simultaneous_opens_share_only_the_requested_snapshot_and_format() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let snapshot = report();
    let mut cache = DetailCache::default();
    let first = cache.join(&snapshot, "one", Format::Flat);
    let second = cache.join(&snapshot, "one", Format::Flat);
    assert!(Arc::ptr_eq(&first, &second));
    for other in [
        cache.join(&snapshot, "two", Format::Flat),
        cache.join(&snapshot, "one", Format::Full),
        cache.join(&report(), "one", Format::Flat),
    ] {
        assert!(!Arc::ptr_eq(&first, &other));
    }
    let calls = AtomicUsize::new(0);
    let encode = || async {
        calls.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        encoded(64)
    };
    let (a, b) = tokio::join!(
        first.result.get_or_init(encode),
        second.result.get_or_init(encode)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(a.body.as_ptr(), b.body.as_ptr());
    drop(first);
    drop(second);
    assert!(
        cache
            .join(&snapshot, "one", Format::Flat)
            .result
            .get()
            .is_none()
    );
    assert_eq!(cache.pending.len(), 1);
}

#[tokio::test]
async fn simultaneous_formats_read_one_verified_page_but_do_not_keep_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let snapshot = report();
    let mut cache = DetailCache::default();
    let flat = cache.join(&snapshot, "Maker", Format::Flat);
    let html = cache.join(&snapshot, "Maker", Format::Html);
    let full = cache.join(&snapshot, "Maker", Format::Full);
    assert!(!Arc::ptr_eq(&flat, &html));
    assert!(!Arc::ptr_eq(&full, &html));
    for other in [
        cache.join(&snapshot, "Someone else", Format::Full),
        cache.join(&report(), "Maker", Format::Flat),
    ] {
        assert!(!Arc::ptr_eq(&flat.page, &other.page));
    }
    // A missing or damaged file is not a successful read.
    assert!(
        flat.page
            .get_or_try_init(|| async { Err(()) })
            .await
            .is_err()
    );
    let reads = AtomicUsize::new(0);
    let read = || async {
        reads.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        Arc::new(String::from("restored"))
    };
    let (a, b, c) = tokio::join!(
        flat.page.get_or_init(read),
        html.page.get_or_init(read),
        full.page.get_or_init(read)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert!(Arc::ptr_eq(a, b) && Arc::ptr_eq(b, c));
    let released = Arc::downgrade(a);
    drop((flat, html, full));
    assert!(released.upgrade().is_none());
    assert!(
        cache
            .join(&snapshot, "Maker", Format::Flat)
            .page
            .get()
            .is_none()
    );
}

#[tokio::test]
async fn a_cancelled_or_failed_leader_does_not_poison_a_waiting_reader() {
    let mut cache = DetailCache::default();
    let snapshot = report();
    let first = cache.join(&snapshot, "Maker", Format::Full);
    let waiting = cache.join(&snapshot, "Maker", Format::Full);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        first
            .result
            .get_or_init(|| async {
                let _ = tx.send(());
                std::future::pending::<Encoded>().await
            })
            .await;
    });
    rx.await.expect("leader began");
    task.abort();
    assert!(task.await.is_err());
    assert!(
        waiting
            .result
            .get_or_try_init(|| async { Err(()) })
            .await
            .is_err()
    );
    assert_eq!(
        waiting
            .result
            .get_or_init(|| async { encoded(32) })
            .await
            .body
            .len(),
        32
    );
}

#[test]
fn cache_hit_requires_same_publication_persona_and_representation() {
    let artifact = report();
    let mut cache = DetailCache::default();
    cache.remember(&artifact, "Maker", Format::Flat, encoded(8));
    assert!(cache.hit(&artifact, "Maker", Format::Full).is_none());
    assert!(cache.hit(&artifact, "Renamed", Format::Flat).is_none());
    let same_id_and_time = Arc::new(artifact.as_ref().clone());
    assert!(
        cache
            .hit(&same_id_and_time, "Maker", Format::Flat)
            .is_none()
    );
    assert!(cache.hit(&artifact, "Maker", Format::Flat).is_some());
    cache.remember(&artifact, "Maker", Format::Flat, encoded(9));
    assert_eq!(cache.kept.len(), 1);
    assert_eq!(
        cache
            .hit(&artifact, "Maker", Format::Flat)
            .unwrap()
            .body
            .len(),
        9
    );
    drop(artifact);
    cache.remember(&same_id_and_time, "Maker", Format::Full, encoded(1));
    assert_eq!(cache.kept.len(), 1);
}

#[test]
fn eviction_bounds_total_body_size_and_promotes_recent_reads() {
    let artifact = report();
    let mut cache = DetailCache::default();
    for i in 0..MAX_ENTRIES {
        cache.remember(&artifact, &i.to_string(), Format::Flat, encoded(32));
    }
    assert!(cache.hit(&artifact, "0", Format::Flat).is_some());
    cache.remember(&artifact, "next", Format::Flat, encoded(32));
    assert!(cache.hit(&artifact, "0", Format::Flat).is_some());
    assert!(cache.hit(&artifact, "1", Format::Flat).is_none());
    cache.remember(&artifact, "one", Format::Html, encoded(MAX_BYTES));
    cache.remember(&artifact, "oversize", Format::Flat, encoded(MAX_BYTES + 1));
    assert_eq!(cache.kept.len(), 1);
    assert!(cache.hit(&artifact, "one", Format::Html).is_some());
}

#[test]
fn native_layout_admission_follows_bound_rows_and_keeps_small_cards_inline() {
    let short = vec![json!([1]); MIN_NATIVE_ITEMS - 1];
    let long = vec![json!({"title":"Row"}); MIN_NATIVE_ITEMS];
    let cards = vec![json!({"type":"card","body":"Small"}); MIN_NATIVE_ITEMS];
    assert!(!large_native_layout(&json!({"blocks":cards})));
    assert!(!large_native_layout(
        &json!({"blocks":[{"type":"table","rows":short}]})
    ));
    assert!(!large_native_layout(
        &json!({"blocks":[{"type":"table","rows":"{{records}}"}]})
    ));
    assert!(large_native_layout(
        &json!({"blocks":[{"type":"list","items":long}]})
    ));
    assert!(large_native_layout(&json!({"sections":[{"blocks":[
        {"type":"split","items":[{"blocks":[{"type":"table","rows":vec![json!([1]); MIN_NATIVE_ITEMS]}]}]}
    ]}]})));
}

#[test]
fn native_detail_reuses_only_the_bound_revision_and_redacted_representation() {
    let snapshot = |revision: u64, body: &str| {
        let items = vec![json!({"title":"Wide"}); MIN_NATIVE_ITEMS];
        let row = json!({
            "artifact_id":"live", "agent_id":"one", "session":"maker", "type":"native_ui",
            "title":"Live", "summary":"", "status":"ready", "reference_id":"",
            "created_at":1, "updated_at":2,
            "payload":{"schema":"pod_ui_v1", "revision":revision,
                "definition":{"command":"hidden-hook","action_command":"hidden-action"},
                "spec":{"blocks":[{"type":"card","body":body}]},
                "desktop_layout":{"blocks":[{"type":"list","items":items}]},
                "data":{"label":body}}
        });
        Source {
            artifact: Arc::new(serde_json::from_value(row).unwrap()),
            apart: false,
            persona: "Maker".into(),
            library_name: "Maker".into(),
            books: Arc::default(),
        }
    };
    let mut cache = DetailCache::default();
    let first = snapshot(1, "Before");
    let next = snapshot(2, "After");
    for source in [&first, &next] {
        assert!(source.large_static_body());
        for format in [Format::Full, Format::Flat] {
            assert!(
                cache
                    .hit(&source.artifact, &source.persona, format)
                    .is_none()
            );
            let encoded = source.encode(format, None, 17, true).unwrap();
            let text = std::str::from_utf8(&encoded.body).unwrap();
            assert!(!text.contains("hidden-"));
            let mut expected = source.row(18);
            if format == Format::Flat {
                expected = pages::represented(expected, "flat-v1");
                assert!(expected.get("payload").is_none());
                assert!(expected.get("desktop_layout").is_some());
            }
            assert_eq!(
                encoded.body.as_ref(),
                serde_json::to_vec(&json!({"artifact":expected})).unwrap()
            );
            cache.remember(&source.artifact, &source.persona, format, encoded.clone());
            let hit = cache
                .hit(&source.artifact, &source.persona, format)
                .unwrap();
            assert_eq!(hit.body.as_ptr(), encoded.body.as_ptr());
            assert!(cache.hit(&source.artifact, "Other", format).is_none());
        }
    }
    let current = cache
        .hit(&next.artifact, &next.persona, Format::Flat)
        .unwrap();
    let response: Value = serde_json::from_slice(&current.body).unwrap();
    assert_eq!(response["artifact"]["revision"], 2);
    assert_eq!(response["artifact"]["spec"]["blocks"][0]["body"], "After");
    assert!(
        cache
            .hit(&next.artifact, &next.persona, Format::Html)
            .is_none()
    );
}

#[test]
fn exact_json_and_browser_policy_match_the_uncached_representation() {
    let source = Source {
        artifact: report(),
        apart: false,
        persona: "Maker".into(),
        library_name: "Maker".into(),
        books: Arc::default(),
    };
    assert!(source.large_static_body());
    let text = "<i>🫐</i>\n".repeat(2000);
    for format in [Format::Full, Format::Flat] {
        let mut expected = source.row(17);
        assert!(reports::named_page(&mut expected).is_some());
        if format == Format::Flat {
            expected = pages::represented(expected, "flat-v1");
        }
        reports::with_page(&mut expected, &text);
        let wire = source.encode(format, Some(&text), 17, true).unwrap();
        assert_eq!(
            wire.body.as_ref(),
            serde_json::to_vec(&json!({"artifact": expected})).unwrap()
        );
        assert!(
            wire.response(format)
                .extensions()
                .get::<DeferredDigest>()
                .is_some()
        );
    }
    let (expected, policy) = reports::rendered(&source.artifact.payload, &text);
    let browser = source.encode(Format::Html, Some(&text), 17, true).unwrap();
    assert_eq!(browser.body.as_ref(), expected.as_bytes());
    let response = browser.response(Format::Html);
    assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], policy);
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
    let fallback = source.encode(Format::Html, None, 17, false).unwrap();
    assert!(fallback.digest.is_none());
}

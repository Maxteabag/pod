//! A detail response belongs to one immutable publication. Resolve its current owner and
//! live record on every read, even on a hit. Only the expensive representation is shared.

use super::*;
use crate::packed::DeferredDigest;
use axum::body::Bytes;

const MAX_ENTRIES: usize = 32;
const MAX_BYTES: usize = 8 << 20;
const MIN_TEXT: usize = 16 << 10;
// Small cards are cheap to render inline. The additional synchronization
// consistently pays for itself on lists and tables of this size.
const MIN_NATIVE_ITEMS: usize = 128;

fn large_native_layout(layout: &Value) -> bool {
    let sections = layout
        .get("sections")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for group in std::iter::once(layout).chain(sections) {
        let Some(blocks) = group.get("blocks").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            let rows = match block.get("type").and_then(Value::as_str) {
                Some("table") => block.get("rows"),
                Some("list") => block.get("items"),
                Some("tabs" | "columns" | "split") => {
                    if block
                        .get("items")
                        .and_then(Value::as_array)
                        .is_some_and(|panes| panes.iter().any(large_native_layout))
                    {
                        return true;
                    }
                    continue;
                }
                _ => continue,
            };
            if rows
                .and_then(Value::as_array)
                .is_some_and(|v| v.len() >= MIN_NATIVE_ITEMS)
            {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Flat,
    Full,
    Html,
}

#[derive(Clone)]
struct Encoded {
    body: Bytes,
    policy: Option<HeaderValue>,
    digest: Option<DeferredDigest>,
}

impl Encoded {
    fn response(self, format: Format) -> Response {
        let mut response = if format == Format::Html {
            let mut response = (
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    (header::REFERRER_POLICY, "no-referrer"),
                ],
                self.body,
            )
                .into_response();
            if let Some(policy) = self.policy {
                response
                    .headers_mut()
                    .insert(header::CONTENT_SECURITY_POLICY, policy);
            }
            response
        } else {
            ([(header::CONTENT_TYPE, "application/json")], self.body).into_response()
        };
        if let Some(digest) = self.digest {
            response.extensions_mut().insert(digest);
        }
        response
    }
}

struct Entry {
    artifact: Weak<Artifact>,
    persona: String,
    format: Format,
    encoded: Encoded,
}

/// Concurrent cold readers of the same owner representation share both
/// the page read and the encoding. Only waiting requests own a strong
/// reference. A cancelled leader leaves a new reader free to take its place.
struct Fill {
    artifact: Weak<Artifact>,
    persona: String,
    format: Format,
    // Only overlapping reads share the verified source. Each representation
    // still has its own encoded body, response policy and compression key.
    page: Arc<tokio::sync::OnceCell<Arc<String>>>,
    result: tokio::sync::OnceCell<Encoded>,
}

#[derive(Default)]
pub(super) struct DetailCache {
    kept: VecDeque<Entry>,
    pending: Vec<Weak<Fill>>,
}

impl DetailCache {
    fn join(&mut self, artifact: &Arc<Artifact>, persona: &str, format: Format) -> Arc<Fill> {
        self.pending.retain(|fill| fill.strong_count() > 0);
        let mut page = None;
        for fill in self.pending.iter().filter_map(Weak::upgrade) {
            if weak_arc_eq(&fill.artifact, artifact) && fill.persona == persona {
                if fill.format == format {
                    return fill;
                }
                page = Some(Arc::clone(&fill.page));
            }
        }
        let fill = Arc::new(Fill {
            artifact: Arc::downgrade(artifact),
            persona: persona.to_owned(),
            format,
            page: page.unwrap_or_default(),
            result: tokio::sync::OnceCell::new(),
        });
        self.pending.push(Arc::downgrade(&fill));
        fill
    }

    fn hit(&mut self, artifact: &Arc<Artifact>, persona: &str, format: Format) -> Option<Encoded> {
        let index = self.kept.iter().position(|e| {
            e.format == format && weak_arc_eq(&e.artifact, artifact) && e.persona == persona
        })?;
        let entry = self.kept.remove(index)?;
        let hit = entry.encoded.clone();
        self.kept.push_back(entry);
        Some(hit)
    }

    fn remember(
        &mut self,
        artifact: &Arc<Artifact>,
        persona: &str,
        format: Format,
        encoded: Encoded,
    ) {
        let bytes = encoded.body.len();
        if bytes > MAX_BYTES {
            return;
        }
        self.kept.retain(|e| {
            e.artifact.strong_count() > 0
                && !(weak_arc_eq(&e.artifact, artifact)
                    && e.format == format
                    && e.persona == persona)
        });
        let mut total = self
            .kept
            .iter()
            .map(|e| e.encoded.body.len())
            .sum::<usize>();
        while self.kept.len() >= MAX_ENTRIES || total + bytes > MAX_BYTES {
            let Some(old) = self.kept.pop_front() else {
                break;
            };
            total -= old.encoded.body.len();
        }
        self.kept.push_back(Entry {
            artifact: Arc::downgrade(artifact),
            persona: persona.to_owned(),
            format,
            encoded,
        });
    }
}

/// Hold the same publication and goal book through lookup and rendering. A new revision,
/// submission, archive, pin or discard replaces the artifact even if its timestamp repeats.
pub(super) struct Source {
    pub(super) artifact: Arc<Artifact>,
    books: Arc<Books>,
    persona: String,
}

impl Source {
    pub(super) fn find(app: &App, id: &str) -> Option<Self> {
        app.fleet.directory().members.iter().find_map(|member| {
            let view = member.agent.view();
            let artifact = view.books.artifacts.shared(id)?;
            Some(Self {
                artifact: Arc::clone(artifact),
                books: Arc::clone(&view.books),
                persona: member.record.persona.clone(),
            })
        })
    }

    pub(super) fn row(&self, now: i64) -> Value {
        let mut row = self.artifact.public(&self.persona, &self.books.goals, now);
        if let Some(submission) = self.artifact.latest_html_submission() {
            row["latest_submission"] = submission.receipt(&self.artifact.artifact_id);
        }
        row
    }

    // Plans and decisions may change as time passes. Render specs depend on negotiation.
    pub(super) fn large_static_body(&self) -> bool {
        let art = &self.artifact;
        match art.kind.as_str() {
            // The Host binds a native layout on the write path. An edit
            // installs a new Arc, even with the same ID and timestamp.
            clarp_artifacts::native_ui::KIND => ["spec", "desktop_layout"]
                .iter()
                .any(|key| art.payload.get(*key).is_some_and(large_native_layout)),
            "html_form" => art
                .page
                .as_ref()
                .is_some_and(|page| page.bytes >= MIN_TEXT as u64),
            "document" | "research" | "code_change" => ["content", "diff"].iter().any(|key| {
                art.payload
                    .get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.len() >= MIN_TEXT)
            }),
            _ => false,
        }
    }

    pub(super) async fn open(
        self,
        app: &App,
        format: Format,
        cacheable: bool,
    ) -> Result<Response, ApiError> {
        if !cacheable {
            return self
                .prepare(app, format, None)
                .await
                .map(|body| body.response(format));
        }
        let fill = {
            let mut cache = app
                .library_cache
                .details
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(hit) = cache.hit(&self.artifact, &self.persona, format) {
                return Ok(hit.response(format));
            }
            cache.join(&self.artifact, &self.persona, format)
        };
        let body = fill
            .result
            .get_or_try_init(|| self.prepare(app, format, Some(&fill)))
            .await?;
        Ok(body.clone().response(format))
    }

    async fn prepare(
        self,
        app: &App,
        format: Format,
        fill: Option<&Fill>,
    ) -> Result<Encoded, ApiError> {
        let page = match (self.artifact.page.as_ref(), fill) {
            (Some(page), Some(fill)) => fill
                .page
                .get_or_try_init(|| async { pages::page_of_shared(app, page).await.ok_or(()) })
                .await
                .ok()
                .cloned(),
            (Some(page), None) => pages::page_of_shared(app, page).await,
            (None, _) => None,
        };
        // A missing file can reappear. Never retain the empty fallback in its place.
        let remember = fill.is_some() && (self.artifact.page.is_none() || page.is_some());
        if self.artifact.page.is_some() && page.is_none() && format != Format::Html {
            eprintln!("clarp-host: the page of a report is not where it is kept");
        }
        let now = app.clock.now_ms();
        let encode = move || {
            let result = self.encode(format, page.as_deref().map(String::as_str), now, remember);
            (self, result)
        };
        let (source, encoded) = if remember {
            crate::packed::run_heavy(encode)
                .await
                .ok_or_else(encoding_error)?
        } else {
            encode()
        };
        let encoded = encoded.ok_or_else(encoding_error)?;
        if remember {
            // An older request may finish after a newer revision has already
            // filled the cache. Return the original snapshot to its readers
            // without letting it displace that newer result.
            let mut cache = app
                .library_cache
                .details
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if Self::find(app, &source.artifact.artifact_id).is_some_and(|live| {
                Arc::ptr_eq(&live.artifact, &source.artifact) && live.persona == source.persona
            }) {
                cache.remember(&source.artifact, &source.persona, format, encoded.clone());
            }
        }
        Ok(encoded)
    }

    fn encode(
        &self,
        format: Format,
        page: Option<&str>,
        now: i64,
        remember: bool,
    ) -> Option<Encoded> {
        let (body, policy) = match format {
            Format::Html => {
                let (html, policy) =
                    reports::rendered(&self.artifact.payload, page.unwrap_or_default());
                (Bytes::from(html), HeaderValue::from_str(&policy).ok())
            }
            Format::Flat | Format::Full => {
                let mut row = self.row(now);
                let named = reports::named_page(&mut row);
                if format == Format::Flat {
                    row = pages::represented(row, "flat-v1");
                }
                let content = page.unwrap_or_default();
                let body = if named.is_some() && content.len() >= MIN_TEXT {
                    encode_page(row, content)?
                } else {
                    if named.is_some() {
                        reports::with_page(&mut row, content);
                    }
                    #[derive(Serialize)]
                    struct Envelope {
                        artifact: Value,
                    }
                    serde_json::to_vec(&Envelope { artifact: row }).ok()?
                };
                (Bytes::from(body.into_boxed_slice()), None)
            }
        };
        Some(Encoded {
            digest: remember.then(DeferredDigest::default),
            body,
            policy,
        })
    }
}

/// Serialize a named page in its normal field order without allocating
/// page-sized Strings for both content fields. The payload and top-level
/// body are identical, so the second occurrence reuses the escaped bytes.
fn encode_page(mut row: Value, page: &str) -> Option<Vec<u8>> {
    reports::with_page(&mut row, "");
    let fields = row.as_object()?;
    let copies = if row.get("payload").is_some_and(Value::is_object) {
        2
    } else {
        1
    };
    let mut bytes = Vec::with_capacity(page.len() * copies + 1024);
    bytes.extend_from_slice(br#"{"artifact":"#);
    write_fields(&mut bytes, fields, page, &mut None, true)?;
    bytes.push(b'}');
    Some(bytes)
}

fn write_fields(
    out: &mut Vec<u8>,
    fields: &Map<String, Value>,
    page: &str,
    quoted: &mut Option<std::ops::Range<usize>>,
    root: bool,
) -> Option<()> {
    out.push(b'{');
    for (i, (name, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut *out, name).ok()?;
        out.push(b':');
        if name == "content" {
            if let Some(range) = quoted {
                out.extend_from_within(range.clone());
            } else {
                let start = out.len();
                serde_json::to_writer(&mut *out, page).ok()?;
                *quoted = Some(start..out.len());
            }
        } else if root
            && name == "payload"
            && let Some(nested) = value.as_object()
        {
            write_fields(out, nested, page, quoted, false)?;
        } else {
            serde_json::to_writer(&mut *out, value).ok()?;
        }
    }
    out.push(b'}');
    Some(())
}

fn encoding_error() -> ApiError {
    refused(
        StatusCode::INTERNAL_SERVER_ERROR,
        "failed to serialize artifact",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn report() -> Arc<Artifact> {
        let content = "<i>🫐</i>\n".repeat(2000);
        Arc::new(serde_json::from_value(json!({
            "artifact_id":"report", "agent_id":"one", "session":"maker", "type":"html_form",
            "title":"Rendered", "summary":"", "status":"ready", "reference_id":"",
            "payload":{"version":"1", "read_only":true, "connect_origins":["https://test.invalid"]},
            "created_at":1, "updated_at":2, "page": Page::of(&content)
        })).unwrap())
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
                persona: "Maker".into(),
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
            persona: "Maker".into(),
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
}

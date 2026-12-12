//! A detail response belongs to one immutable publication. Resolve its current owner and
//! live record on every read, even on a hit. Only the expensive representation is shared.

use super::*;
use crate::tagged::{ExactDigest, body_exact_digest};
use axum::body::Bytes;

const MAX_ENTRIES: usize = 32;
const MAX_BYTES: usize = 8 << 20;
const MIN_TEXT: usize = 16 << 10;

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
    digest: Option<ExactDigest>,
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

#[derive(Default)]
pub(super) struct DetailCache(VecDeque<Entry>);

impl DetailCache {
    fn hit(&mut self, artifact: &Arc<Artifact>, persona: &str, format: Format) -> Option<Encoded> {
        let index = self.0.iter().position(|e| {
            e.format == format && weak_arc_eq(&e.artifact, artifact) && e.persona == persona
        })?;
        let entry = self.0.remove(index)?;
        let hit = entry.encoded.clone();
        self.0.push_back(entry);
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
        self.0.retain(|e| {
            e.artifact.strong_count() > 0
                && !(weak_arc_eq(&e.artifact, artifact)
                    && e.format == format
                    && e.persona == persona)
        });
        let mut total = self.0.iter().map(|e| e.encoded.body.len()).sum::<usize>();
        while self.0.len() >= MAX_ENTRIES || total + bytes > MAX_BYTES {
            let Some(old) = self.0.pop_front() else { break };
            total -= old.encoded.body.len();
        }
        self.0.push_back(Entry {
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
        let cache = || {
            app.library_cache
                .details
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if cacheable && let Some(hit) = cache().hit(&self.artifact, &self.persona, format) {
            return Ok(hit.response(format));
        }
        let page = match self.artifact.page.as_ref() {
            Some(page) => pages::page_of_shared(app, page).await,
            None => None,
        };
        // A missing file can reappear. Never retain the empty fallback in its place.
        let remember = cacheable && (self.artifact.page.is_none() || page.is_some());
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
            cache().remember(&source.artifact, &source.persona, format, encoded.clone());
        }
        Ok(encoded.response(format))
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
                if named.is_some() {
                    reports::with_page(&mut row, page.unwrap_or_default());
                }
                #[derive(Serialize)]
                struct Envelope {
                    artifact: Value,
                }
                let body = serde_json::to_vec(&Envelope { artifact: row }).ok()?;
                (Bytes::from(body.into_boxed_slice()), None)
            }
        };
        Some(Encoded {
            digest: remember.then(|| body_exact_digest(&body)),
            body,
            policy,
        })
    }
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
        assert_eq!(cache.0.len(), 1);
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
        assert_eq!(cache.0.len(), 1);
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
        assert_eq!(cache.0.len(), 1);
        assert!(cache.hit(&artifact, "one", Format::Html).is_some());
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
            assert_eq!(wire.digest, Some(body_exact_digest(&wire.body)));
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

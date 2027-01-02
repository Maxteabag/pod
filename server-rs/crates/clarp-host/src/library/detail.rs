//! A detail response belongs to one immutable publication. Resolve its current owner and
//! live record on every read, even on a hit. Only the expensive representation is shared.

use std::borrow::Cow;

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
    FlatMemberships,
    FullMemberships,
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
    /// It is not the artifact as it is kept: it was put together for this one read.
    apart: bool,
    books: Arc<Books>,
    persona: String,
    library_name: String,
}

impl Source {
    /// The artifact as this one may read it.
    pub(super) fn find(app: &App, id: &str, side: Side) -> Option<Self> {
        let directory = app.fleet.directory();
        directory.makers().find_map(|member| {
            let view = member.agent.view();
            let artifact = view.books.artifacts.shared(id)?;
            let (apart, artifact) = match artifact.for_side(side) {
                Cow::Owned(read) => (true, Arc::new(read)),
                Cow::Borrowed(_) => (false, Arc::clone(artifact)),
            };
            Some(Self {
                apart,
                books: Arc::clone(&view.books),
                persona: member.record.persona.clone(),
                library_name: libraries::name(
                    &directory,
                    &artifact.effective_library_id(),
                    &member.record.persona,
                ),
                artifact,
            })
        })
    }

    pub(super) fn row(&self, now: i64) -> Value {
        let mut row = self.artifact.public(&self.persona, &self.books.goals, now);
        row["library_name"] = json!(self.library_name);
        if let Some(submission) = self.artifact.latest_html_submission() {
            row["latest_submission"] = submission.receipt(&self.artifact.artifact_id);
        }
        row
    }

    // Include both display names in the representation identity. A library
    // rename can leave the underlying immutable artifact unchanged.
    fn names_key(&self) -> Cow<'_, str> {
        if self.artifact.in_custom_library() {
            format!(
                "{}:{}{}",
                self.persona.len(),
                self.persona,
                self.library_name
            )
            .into()
        } else {
            self.persona.as_str().into()
        }
    }

    // Plans and decisions may change as time passes. Render specs depend on negotiation.
    pub(super) fn large_static_body(&self) -> bool {
        // An encoding is kept for as long as the book holds the artifact it was made of.
        if self.apart {
            return false;
        }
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
            if let Some(hit) = cache.hit(&self.artifact, &self.names_key(), format) {
                return Ok(hit.response(format));
            }
            cache.join(&self.artifact, &self.names_key(), format)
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
        if self.artifact.page.is_some() && page.is_none() && format == Format::Html {
            let why = "the page of this report is not kept on this computer".to_owned();
            let current = self.artifact.revision.max(1);
            let code = history::REVISION_NOT_KEPT;
            return Err(versions::refused(code, Some(current), why));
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
            if Self::find(app, &source.artifact.artifact_id, Side::Agent).is_some_and(|live| {
                Arc::ptr_eq(&live.artifact, &source.artifact)
                    && live.names_key() == source.names_key()
            }) {
                cache.remember(
                    &source.artifact,
                    &source.names_key(),
                    format,
                    encoded.clone(),
                );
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
            Format::Flat | Format::Full | Format::FlatMemberships | Format::FullMemberships => {
                let mut row = self.row(now);
                let named = reports::named_page(&mut row);
                if matches!(format, Format::FlatMemberships | Format::FullMemberships) {
                    self.artifact.show_memberships(&mut row);
                }
                if matches!(format, Format::Flat | Format::FlatMemberships) {
                    row = pages::represented(row, "flat-v1");
                }
                let large = page.filter(|page| named.is_some() && page.len() >= MIN_TEXT);
                let body = if let Some(content) = large {
                    encode_page(row, content)?
                } else {
                    match (named, page) {
                        (Some(_), Some(content)) => reports::with_page(&mut row, content),
                        (Some(_), None) => pages::lost_page(&mut row),
                        (None, _) => {}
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
mod tests;

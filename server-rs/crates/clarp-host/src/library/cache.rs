//! Library selection and per-Host response caches.

use std::borrow::Cow;

use super::*;

type Listed<'a> = (&'a Arc<Member>, &'a Arc<View>, Cow<'a, Artifact>);

/// Share GET /artifacts visibility and ordering. In-process searches can
/// filter before taking a result limit without materializing HTTP pages.
/// `side`: for whom what others in an organization made is left out.
fn matching_artifacts<'a>(
    fleet: &'a Fleet,
    listing: &Listing,
    reader: &crate::bound_privacy::Reader,
    side: Side,
    catalog: Option<&libraries::Catalog>,
    matches: impl Fn(&Artifact) -> bool,
) -> Vec<Listed<'a>> {
    let matches = &matches;
    let needle_owned = listing.search.to_lowercase();
    let needle = needle_owned.as_str();
    let mut found: Vec<Listed<'a>> = fleet
        .0
        .iter()
        .flat_map(|(member, view)| {
            view.books
                .artifacts
                .artifacts()
                .map(move |artifact| {
                    let row = artifact.for_side(side);
                    match catalog {
                        Some(libs) => libraries::visible_placements(row, libs),
                        None => row,
                    }
                })
                .filter(move |artifact| {
                    artifact_is_listed(artifact)
                        && (if listing.memberships {
                            crate::bound_privacy::may_read(reader, &member.record)
                                && (member.record.archived_at_ms.is_none()
                                    || artifact.in_custom_library()
                                    || (!artifact.memberships.extras().is_empty()
                                        && !libraries::top_level(&listing.library_id)))
                        } else if artifact.in_custom_library() {
                            crate::bound_privacy::may_read(reader, &member.record)
                        } else {
                            member.record.archived_at_ms.is_none()
                        })
                        && listing.in_library(artifact)
                        && (listing.session.is_empty() || artifact.session == listing.session)
                        && (listing.agent_id.is_empty() || artifact.agent_id == listing.agent_id)
                        && listing.of_kind(artifact)
                        && (needle.is_empty()
                            || artifact.title.to_lowercase().contains(needle)
                            || artifact.summary.to_lowercase().contains(needle))
                        && listing
                            .created_from
                            .is_none_or(|from| artifact.created_at >= from)
                        && listing.created_to.is_none_or(|to| artifact.created_at < to)
                        && matches(artifact)
                })
                .map(move |artifact| (member, view, artifact))
        })
        .collect();
    let time = |artifact: &Artifact| {
        if listing.by_creation {
            artifact.created_at
        } else {
            artifact.updated_at
        }
    };
    found.sort_by(|(_, _, left), (_, _, right)| {
        time(right)
            .cmp(&time(left))
            .then_with(|| right.artifact_id.cmp(&left.artifact_id))
    });
    found
}

/// What a model or an agent's command looks through: never what others in an organization wrote,
/// and what came by a link only as its sender's words.
pub(crate) fn search_readable(
    app: &App,
    reader: &crate::bound_privacy::Reader,
    session: &str,
    limit: usize,
    matches: impl Fn(&Artifact) -> bool,
    project: impl Fn(&Artifact) -> Value,
) -> Vec<Value> {
    let (mut fleet, _) = Fleet::scoped_with_books(&app.fleet.directory(), session, "");
    fleet
        .0
        .retain(|(member, _)| crate::bound_privacy::may_read(reader, &member.record));
    let listing = Listing {
        session: session.into(),
        ..Listing::default()
    };
    matching_artifacts(&fleet, &listing, reader, Side::Agent, None, matches)
        .into_iter()
        .take(limit)
        .map(|(_, _, artifact)| crate::share_links::found(&artifact, project(&artifact)))
        .collect()
}

pub(super) fn select_artifacts(
    fleet: &Fleet,
    listing: &Listing,
    reader: &crate::bound_privacy::Reader,
    directory: &Directory,
) -> Result<Vec<PreparedArtifact>, ApiError> {
    let catalog = listing
        .memberships
        .then(|| libraries::catalog(directory))
        .transpose()?;
    let found = matching_artifacts(
        fleet,
        listing,
        reader,
        side_of(reader),
        catalog.as_ref(),
        |_| true,
    );
    let limit = usize::try_from(listing.limit.clamp(1, 500)).unwrap_or(1);
    let offset = usize::try_from(listing.offset.max(0)).unwrap_or(0);
    Ok(found
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(member, view, artifact)| PreparedArtifact {
            memberships: listing.memberships,
            ..PreparedArtifact::of(member, view, artifact)
        })
        .collect())
}

pub(super) fn select_pinned(
    fleet: &Fleet,
    limit: i64,
    reader: &crate::bound_privacy::Reader,
) -> Vec<PreparedArtifact> {
    pinned(
        fleet,
        usize::try_from(limit.clamp(1, 500)).unwrap_or(1),
        reader,
    )
}

pub(super) fn pinned(
    fleet: &Fleet,
    limit: usize,
    reader: &crate::bound_privacy::Reader,
) -> Vec<PreparedArtifact> {
    let mut found: Vec<(&Arc<Member>, &Arc<View>, &Artifact, i64)> = fleet
        .0
        .iter()
        .flat_map(|(member, view)| {
            view.books
                .artifacts
                .artifacts()
                .filter_map(move |artifact| {
                    let pinned_at = artifact.pinned_at.filter(|_| {
                        artifact_is_listed(artifact)
                            && (!artifact.in_custom_library()
                                || crate::bound_privacy::may_read(reader, &member.record))
                    })?;
                    Some((member, view, artifact, pinned_at))
                })
        })
        .collect();
    found.sort_by(|(_, _, left, left_pin), (_, _, right, right_pin)| {
        right_pin
            .cmp(left_pin)
            .then_with(|| right.artifact_id.cmp(&left.artifact_id))
    });
    found
        .into_iter()
        .take(limit)
        .map(|(member, view, artifact, _)| {
            PreparedArtifact::of(member, view, artifact.for_side(side_of(reader)))
        })
        .collect()
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ArtifactsCacheKey {
    pub(super) playback: u64,
    pub(super) limited: bool,
    pub(super) capable: render_spec::Access,
    pub(super) representation: String,
    pub(super) full: bool,
    pub(super) session: String,
    pub(super) agent_id: String,
    pub(super) library_id: String,
    pub(super) include_sublibraries: bool,
    pub(super) memberships: bool,
    pub(super) kind: String,
    pub(super) search: String,
    pub(super) created_from: Option<i64>,
    pub(super) created_to: Option<i64>,
    pub(super) limit: i64,
    pub(super) offset: i64,
    pub(super) by_creation: bool,
}

#[derive(Clone)]
pub(crate) enum BookWatch {
    All(Vec<Weak<Books>>),
    Scoped(Vec<(usize, bool, Weak<Books>)>),
}

impl BookWatch {
    pub(crate) fn matches(&self, directory: &Directory) -> bool {
        match self {
            Self::All(kept) => books_match(kept, directory),
            Self::Scoped(kept) => kept.iter().all(|(idx, is_janitor, weak)| {
                let member = if *is_janitor {
                    directory.janitors.get(*idx)
                } else if *idx == directory.members.len() {
                    directory.received()
                } else {
                    directory.members.get(*idx)
                };
                member.is_some_and(|member| weak_arc_eq(weak, &member.agent.view().books))
            }),
        }
    }
}

/// Metadata passed from non-owner `list_artifacts` through `bound_privacy::guard` so
/// post-privacy responses can be cached per `tagged::Caller` without re-walking `Books`.
#[derive(Clone)]
pub(crate) struct ArtifactsCacheHint {
    pub(crate) books: BookWatch,
    pub(crate) ttl_ms: i64,
    pub(crate) etag_ttl_ms: i64,
    pub(crate) directory: Arc<Directory>,
    pub(crate) cached_at_ms: i64,
}

pub(super) struct CachedArtifactsEntry {
    pub(super) key: ArtifactsCacheKey,
    pub(super) directory: Weak<Directory>,
    pub(super) books: BookWatch,
    pub(super) etag: String,
    pub(super) exact_digest: crate::tagged::ExactDigest,
    pub(super) body: axum::body::Bytes,
    pub(super) cached_at_ms: i64,
    pub(super) ttl_ms: i64,
    pub(super) etag_ttl_ms: i64,
}

pub(super) struct ScopedArtifactsEntry {
    pub(super) caller: crate::tagged::Caller,
    pub(super) key: ArtifactsCacheKey,
    pub(super) directory: Weak<Directory>,
    pub(super) books: BookWatch,
    pub(super) etag: String,
    pub(super) exact_digest: crate::tagged::ExactDigest,
    pub(super) body: axum::body::Bytes,
    pub(super) cached_at_ms: i64,
    pub(super) ttl_ms: i64,
    pub(super) etag_ttl_ms: i64,
}

#[derive(PartialEq, Eq)]
pub(super) struct InboxCacheKey {
    pub(super) plugin_notices: bool,
    pub(super) playback: u64,
    pub(super) limited: bool,
    pub(super) capable: render_spec::Access,
    pub(super) representation: String,
    pub(super) limit: i64,
    pub(super) cursor: String,
}

pub(super) struct CachedInboxEntry {
    pub(super) key: InboxCacheKey,
    pub(super) directory: Weak<Directory>,
    pub(super) books: Vec<Weak<Books>>,
    pub(super) etag: String,
    pub(super) exact_digest: crate::tagged::ExactDigest,
    pub(super) body: axum::body::Bytes,
    pub(super) cached_at_ms: i64,
    pub(super) ttl_ms: i64,
    pub(super) etag_ttl_ms: i64,
}

#[derive(PartialEq, Eq)]
pub(super) struct PinnedCacheKey {
    pub(super) playback: u64,
    pub(super) capable: render_spec::Access,
    pub(super) representation: String,
}

pub(super) struct CachedPinnedEntry {
    pub(super) key: PinnedCacheKey,
    pub(super) directory: Weak<Directory>,
    pub(super) books: Vec<Weak<Books>>,
    pub(super) exact_digest: crate::tagged::ExactDigest,
    pub(super) body: axum::body::Bytes,
    pub(super) cached_at_ms: i64,
    pub(super) ttl_ms: i64,
}

pub(super) fn weak_arc_eq<T>(kept: &Weak<T>, live: &Arc<T>) -> bool {
    std::ptr::eq(kept.as_ptr(), Arc::as_ptr(live))
}

pub(super) fn books_match(kept: &[Weak<Books>], directory: &Directory) -> bool {
    let holders = || directory.makers().chain(&directory.janitors);
    if kept.len() != holders().count() {
        return false;
    }
    kept.iter()
        .zip(holders())
        .all(|(weak, member)| weak_arc_eq(weak, &member.agent.view().books))
}

/// Per-Host cache of pre-serialized `/artifacts`, `/pinned-artifacts`, and `/attention/inbox`
/// responses, keyed by ABA-safe `Weak<Directory>`, per-agent CoW `Weak<Books>` handles, and
/// exact caller privacy scope (`tagged::Caller`) for non-owner readers.
#[derive(Default)]
pub struct LibraryCache {
    pub(super) sync: sync::Cache,
    pub(super) details: Mutex<detail::DetailCache>,
    pub(super) playback: playback::Places,
    pub(super) library_writes: Arc<tokio::sync::Mutex<()>>,
    pub(super) pending_ids: Mutex<HashMap<String, (String, usize)>>,
    pub(super) artifacts: Mutex<Vec<CachedArtifactsEntry>>,
    pub(super) scoped_artifacts: Mutex<Vec<ScopedArtifactsEntry>>,
    pub(super) inbox: Mutex<Vec<CachedInboxEntry>>,
    pub(super) pinned: Mutex<Vec<CachedPinnedEntry>>,
    pub(super) artifacts_fill: tokio::sync::Mutex<()>,
    pub(crate) scoped_artifacts_fill: tokio::sync::Mutex<()>,
}

pub(super) fn evict_bounded_vec<T>(
    entries: &mut Vec<T>,
    max_entries: usize,
    max_total_bytes: usize,
    incoming_bytes: usize,
    body_len: impl Fn(&T) -> usize,
) {
    let mut total_bytes: usize = entries.iter().map(&body_len).sum();
    while entries.len() >= max_entries
        || total_bytes.saturating_add(incoming_bytes) > max_total_bytes
    {
        if entries.is_empty() {
            break;
        }
        let evicted = entries.remove(0);
        total_bytes = total_bytes.saturating_sub(body_len(&evicted));
    }
}

pub(super) fn evict_library_vec<T>(
    entries: &mut Vec<T>,
    incoming_bytes: usize,
    body_len: impl Fn(&T) -> usize,
) {
    evict_bounded_vec(
        entries,
        LIBRARY_CACHE_MAX,
        LIBRARY_CACHE_TOTAL_MAX_BYTES,
        incoming_bytes,
        body_len,
    );
}

pub(crate) fn cached_library_response(
    etag: Option<&str>,
    exact_digest: crate::tagged::ExactDigest,
    body: axum::body::Bytes,
) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json");
    if etag.is_some() {
        builder = builder.header(header::CACHE_CONTROL, crate::tagged::KEEP);
    }
    let mut response = builder
        .body(axum::body::Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    if let Some(tag) = etag
        && let Some(value) = crate::tagged::weak_etag_header(tag)
    {
        response.headers_mut().insert(header::ETAG, value);
    }
    response.extensions_mut().insert(exact_digest);
    response
}

pub(super) fn lookup_owner_artifacts(
    app: &App,
    key: &ArtifactsCacheKey,
    directory: &Arc<Directory>,
    headers: &HeaderMap,
    now_ms: i64,
) -> Option<Response> {
    enum Hit {
        NotModified(String),
        Body(String, crate::tagged::ExactDigest, axum::body::Bytes),
    }
    let hit = {
        let entries = app
            .library_cache
            .artifacts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        entries.iter().find_map(|entry| {
            if entry.key != *key
                || !weak_arc_eq(&entry.directory, directory)
                || !entry.books.matches(directory)
                || now_ms < entry.cached_at_ms
                || now_ms - entry.cached_at_ms >= entry.etag_ttl_ms
            {
                return None;
            }
            if crate::edge::if_none_match_hits(headers, &entry.etag) {
                return Some(Hit::NotModified(entry.etag.clone()));
            }
            if now_ms - entry.cached_at_ms < entry.ttl_ms {
                return Some(Hit::Body(
                    entry.etag.clone(),
                    entry.exact_digest,
                    entry.body.clone(),
                ));
            }
            None
        })
    };
    match hit? {
        Hit::NotModified(etag) => Some(crate::tagged::not_modified(&etag)),
        Hit::Body(etag, exact_digest, body) => {
            Some(cached_library_response(Some(&etag), exact_digest, body))
        }
    }
}

pub(crate) fn parse_artifacts_cache_key(
    query_str: &str,
    app: &App,
    headers: &HeaderMap,
    limited: bool,
) -> Option<ArtifactsCacheKey> {
    let query: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(query_str.as_bytes())
            .into_owned()
            .collect();
    let repr = representation(&query).ok()?.to_owned();
    let full = query.get("full").is_some_and(|v| {
        let trimmed = v.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    });
    let text = |key: &str| query.get(key).map_or("", |value| value.trim()).to_string();
    let number = |key: &str, otherwise: Option<i64>| match query.get(key).map(String::as_str) {
        None | Some("") => Some(otherwise),
        Some(given) => given.trim().parse::<i64>().ok().map(Some),
    };
    let created_from = number("created_from", None)?;
    let created_to = number("created_to", None)?;
    let limit = number("limit", Some(100))?.unwrap_or(100);
    let offset = number("offset", Some(0))?.unwrap_or(0);
    Some(ArtifactsCacheKey {
        playback: app.library_cache.playback.revision(),
        limited,
        capable: render_spec::capable(app, headers),
        representation: repr,
        full,
        session: text("session"),
        agent_id: text("agent_id"),
        library_id: text("library_id"),
        // One that is not understood is refused where the list is made.
        memberships: libraries::memberships(&query).ok()?,
        include_sublibraries: libraries::include_sublibraries(&query).ok()?,
        kind: text("type"),
        search: text("search"),
        created_from,
        created_to,
        limit,
        offset,
        by_creation: text("order") == "created",
    })
}

pub(crate) fn lookup_scoped_artifacts(
    app: &App,
    caller: &crate::tagged::Caller,
    key: &ArtifactsCacheKey,
    directory: &Arc<Directory>,
    headers: &HeaderMap,
    now_ms: i64,
) -> Option<Response> {
    enum Hit {
        NotModified(String),
        Body(String, crate::tagged::ExactDigest, axum::body::Bytes),
    }
    let hit = {
        let entries = app
            .library_cache
            .scoped_artifacts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        entries.iter().find_map(|entry| {
            if entry.caller != *caller
                || entry.key != *key
                || !weak_arc_eq(&entry.directory, directory)
                || !entry.books.matches(directory)
                || now_ms < entry.cached_at_ms
                || now_ms - entry.cached_at_ms >= entry.etag_ttl_ms
            {
                return None;
            }
            if crate::edge::if_none_match_hits(headers, &entry.etag) {
                return Some(Hit::NotModified(entry.etag.clone()));
            }
            if now_ms - entry.cached_at_ms < entry.ttl_ms {
                return Some(Hit::Body(
                    entry.etag.clone(),
                    entry.exact_digest,
                    entry.body.clone(),
                ));
            }
            None
        })
    };
    match hit? {
        Hit::NotModified(etag) => Some(crate::tagged::not_modified(&etag)),
        Hit::Body(etag, exact_digest, body) => {
            Some(cached_library_response(Some(&etag), exact_digest, body))
        }
    }
}

pub(crate) fn store_scoped_artifacts(
    app: &App,
    caller: crate::tagged::Caller,
    key: ArtifactsCacheKey,
    hint: ArtifactsCacheHint,
    etag: String,
    exact_digest: crate::tagged::ExactDigest,
    body: axum::body::Bytes,
) {
    if hint.etag_ttl_ms <= 0
        || body.len() > SCOPED_LIBRARY_CACHE_TOTAL_MAX_BYTES
        || !Arc::ptr_eq(&app.fleet.directory(), &hint.directory)
        || !hint.books.matches(&hint.directory)
    {
        return;
    }
    let mut entries = app
        .library_cache
        .scoped_artifacts
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    entries.retain(|entry| !(entry.caller == caller && entry.key == key));
    evict_bounded_vec(
        &mut entries,
        SCOPED_LIBRARY_CACHE_MAX,
        SCOPED_LIBRARY_CACHE_TOTAL_MAX_BYTES,
        body.len(),
        |entry| entry.body.len(),
    );
    entries.push(ScopedArtifactsEntry {
        caller,
        key,
        directory: Arc::downgrade(&hint.directory),
        books: hint.books,
        etag,
        exact_digest,
        body,
        cached_at_ms: hint.cached_at_ms,
        ttl_ms: hint.ttl_ms,
        etag_ttl_ms: hint.etag_ttl_ms,
    });
}

//! HTTP routes and mutations for artifacts, reports, and interactive forms.

mod mutations;

pub(crate) use mutations::{change, create, posted, posted_with_library};
pub(super) use mutations::{create_artifact, post_artifact};

use super::*;

pub(super) type Params = Query<std::collections::HashMap<String, String>>;

pub(super) async fn list_artifacts(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Params,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let representation = representation(&query)?;
    let full = clarp_artifacts::projection::parse_full_flag(query.get("full").map(String::as_str));
    let text = |key: &str| query.get(key).map_or("", |value| value.trim()).to_string();
    let number = |key: &str, otherwise: Option<i64>| match query.get(key).map(String::as_str) {
        None | Some("") => Ok(otherwise),
        Some(given) => given
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| refused(StatusCode::BAD_REQUEST, "invalid limit")),
    };
    let below = libraries::include_sublibraries(&query)?;
    let mut listing = Listing {
        sublibraries: Default::default(),
        session: text("session"),
        agent_id: text("agent_id"),
        library_id: text("library_id"),
        kind: text("type"),
        search: text("search"),
        created_from: number("created_from", None)?,
        created_to: number("created_to", None)?,
        limit: number("limit", Some(100))?.unwrap_or(100),
        offset: number("offset", Some(0))?.unwrap_or(0),
        by_creation: text("order") == "created",
    };
    let capable = render_spec::capable(&app, &headers);
    let limited = matches!(
        principal,
        Principal::Device {
            scope: Scope::Limited,
            ..
        }
    );
    let owner_reader = crate::edge::is_owner_reader(&principal, &headers);
    let reader = crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
    if below {
        listing.sublibraries =
            library_tree::sublibraries(&app.fleet.directory(), &listing.library_id)?;
    }
    libraries::load_listed(&app, &reader, &listing).await?;
    let now_ms = app.clock.now_ms();
    if owner_reader {
        let key = ArtifactsCacheKey {
            playback: app.library_cache.playback.revision(),
            limited,
            capable,
            representation: representation.to_owned(),
            full,
            session: listing.session.clone(),
            agent_id: listing.agent_id.clone(),
            library_id: listing.library_id.clone(),
            include_sublibraries: below,
            kind: listing.kind.clone(),
            search: listing.search.clone(),
            created_from: listing.created_from,
            created_to: listing.created_to,
            limit: listing.limit,
            offset: listing.offset,
            by_creation: listing.by_creation,
        };
        let directory = app.fleet.directory();
        if let Some(response) = lookup_owner_artifacts(&app, &key, &directory, &headers, now_ms) {
            return Ok(response);
        }
        // Singleflight coalescing on miss: concurrent client refreshes share one build + serialize.
        let _fill = app.library_cache.artifacts_fill.lock().await;
        let now_ms = app.clock.now_ms();
        let directory = app.fleet.directory();
        if let Some(response) = lookup_owner_artifacts(&app, &key, &directory, &headers, now_ms) {
            return Ok(response);
        }
        // By the tree of the same directory the answer is kept under.
        if below {
            listing.sublibraries = library_tree::sublibraries(&directory, &listing.library_id)?;
        }
        let (fleet, books) =
            Fleet::scoped_with_books(&directory, &listing.session, &listing.agent_id);
        let selected = select_artifacts(&fleet, &listing, &reader);
        drop(fleet);
        let mut selected = load_pages_for_selected(&app, selected, representation, full).await;
        hydrate_plans_for_selected(&mut selected, now_ms, representation, full).await;
        let ttl = library_ttl_for_selected(&selected, now_ms);
        let estimated = estimate_selected_json_bytes(&selected, representation);
        let representation_owned = representation.to_owned();
        let built = crate::packed::run_heavy(move || {
            let envelope = WireArtifactsEnvelope {
                artifacts: WireArtifactSlice {
                    items: &selected,
                    now_ms,
                    representation: &representation_owned,
                    full,
                    capable,
                },
            };
            let mut serialized = Vec::with_capacity(estimated);
            serde_json::to_writer(&mut serialized, &envelope).ok()?;
            drop(selected);
            if serialized.capacity() > serialized.len() + serialized.len() / 8 {
                serialized.shrink_to_fit();
            }
            let caller = crate::tagged::Caller {
                reader: crate::bound_privacy::Reader::Owner,
                limited,
            };
            let (etag, exact_digest) =
                crate::tagged::tag_and_exact_ignoring_clock(&caller, &serialized);
            Some((axum::body::Bytes::from(serialized), etag, exact_digest))
        })
        .await
        .flatten();
        if let Some((bytes, etag, exact_digest)) = built {
            if ttl.etag_ms > 0
                && bytes.len() <= LIBRARY_CACHE_MAX_BYTES
                && Arc::ptr_eq(&app.fleet.directory(), &directory)
                && books.matches(&directory)
            {
                let mut entries = app
                    .library_cache
                    .artifacts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                entries.retain(|entry| entry.key != key);
                evict_library_vec(&mut entries, bytes.len(), |entry| entry.body.len());
                entries.push(CachedArtifactsEntry {
                    key,
                    directory: Arc::downgrade(&directory),
                    books,
                    etag: etag.clone(),
                    exact_digest,
                    body: bytes.clone(),
                    cached_at_ms: now_ms,
                    ttl_ms: ttl.body_ms,
                    etag_ttl_ms: ttl.etag_ms,
                });
            }
            if crate::edge::if_none_match_hits(&headers, &etag) {
                return Ok(crate::tagged::not_modified(&etag));
            }
            return Ok(cached_library_response(Some(&etag), exact_digest, bytes));
        }
        return Err(refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to serialize artifacts",
        ));
    }
    let directory = app.fleet.directory();
    if below {
        listing.sublibraries = library_tree::sublibraries(&directory, &listing.library_id)?;
    }
    let (fleet, books) = Fleet::scoped_with_books(&directory, &listing.session, &listing.agent_id);
    let selected = select_artifacts(&fleet, &listing, &reader);
    drop(fleet);
    let mut selected = load_pages_for_selected(&app, selected, representation, full).await;
    hydrate_plans_for_selected(&mut selected, now_ms, representation, full).await;
    let ttl = library_ttl_for_selected(&selected, now_ms);
    let estimated = estimate_selected_json_bytes(&selected, representation);
    let representation_owned = representation.to_owned();
    let bytes = crate::packed::run_heavy(move || {
        let envelope = WireArtifactsEnvelope {
            artifacts: WireArtifactSlice {
                items: &selected,
                now_ms,
                representation: &representation_owned,
                full,
                capable,
            },
        };
        let mut serialized = Vec::with_capacity(estimated);
        serde_json::to_writer(&mut serialized, &envelope).ok()?;
        drop(selected);
        if serialized.capacity() > serialized.len() + serialized.len() / 8 {
            serialized.shrink_to_fit();
        }
        Some(axum::body::Bytes::from(serialized))
    })
    .await
    .flatten()
    .ok_or_else(|| {
        refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to serialize artifacts",
        )
    })?;
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    response.extensions_mut().insert(ArtifactsCacheHint {
        books,
        ttl_ms: ttl.body_ms,
        etag_ttl_ms: ttl.etag_ms,
        directory,
        cached_at_ms: now_ms,
    });
    Ok(response)
}

pub(super) async fn pinned_artifacts(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Params,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let representation = representation(&query)?;
    let capable = render_spec::capable(&app, &headers);
    let reader = crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
    libraries::load_owners(&app, &reader, "").await?;
    let owner_reader = reader == crate::bound_privacy::Reader::Owner;
    let now_ms = app.clock.now_ms();
    let directory = app.fleet.directory();
    let key = PinnedCacheKey {
        playback: app.library_cache.playback.revision(),
        capable,
        representation: representation.to_owned(),
    };
    if owner_reader {
        let entries = app
            .library_cache
            .pinned
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = entries.iter().find(|entry| {
            entry.key == key
                && weak_arc_eq(&entry.directory, &directory)
                && books_match(&entry.books, &directory)
                && now_ms >= entry.cached_at_ms
                && now_ms - entry.cached_at_ms < entry.ttl_ms
        }) {
            return Ok(cached_library_response(
                None,
                hit.exact_digest,
                hit.body.clone(),
            ));
        }
    }
    let (fleet, miss_books) = Fleet::with_books(&directory);
    let selected = select_pinned(&fleet, 100, &reader);
    drop(fleet);
    let mut selected = load_pages_for_selected(&app, selected, representation, false).await;
    hydrate_plans_for_selected(&mut selected, now_ms, representation, false).await;
    let ttl_ms = library_ttl_for_selected(&selected, now_ms).body_ms;
    let estimated = estimate_selected_json_bytes(&selected, representation);
    let representation_owned = representation.to_owned();
    let built = crate::packed::run_heavy(move || {
        let envelope = WireArtifactsEnvelope {
            artifacts: WireArtifactSlice {
                items: &selected,
                now_ms,
                representation: &representation_owned,
                full: false,
                capable,
            },
        };
        let mut serialized = Vec::with_capacity(estimated);
        serde_json::to_writer(&mut serialized, &envelope).ok()?;
        drop(selected);
        if serialized.capacity() > serialized.len() + serialized.len() / 8 {
            serialized.shrink_to_fit();
        }
        let exact_digest = crate::tagged::body_exact_digest(&serialized);
        Some((axum::body::Bytes::from(serialized), exact_digest))
    })
    .await
    .flatten();
    if let Some((bytes, exact_digest)) = built {
        if owner_reader && ttl_ms > 0 && bytes.len() <= LIBRARY_CACHE_MAX_BYTES {
            let mut entries = app
                .library_cache
                .pinned
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            entries.retain(|entry| entry.key != key);
            evict_library_vec(&mut entries, bytes.len(), |entry| entry.body.len());
            entries.push(CachedPinnedEntry {
                key,
                directory: Arc::downgrade(&directory),
                books: miss_books,
                exact_digest,
                body: bytes.clone(),
                cached_at_ms: now_ms,
                ttl_ms,
            });
        }
        return Ok(cached_library_response(None, exact_digest, bytes));
    }
    Err(refused(
        StatusCode::INTERNAL_SERVER_ERROR,
        "failed to serialize pinned artifacts",
    ))
}

/// Rejects leading or duplicate slashes in `/artifacts/{*rest}` so the route handler
/// always evaluates the exact same path segment that `bound_privacy::guard` inspects.
pub(crate) fn artifact_rest_param(rest: &str) -> Option<&str> {
    if rest.starts_with('/') || rest.contains("//") {
        return None;
    }
    let trimmed = rest.trim_end_matches('/');
    (!trimmed.is_empty()).then_some(trimmed)
}

/// `GET /artifacts/<id>`, and what is read of a report beside it: `/html`, its page as a
/// browser is given it, and `/revisions`, what it was.
pub(super) async fn get_artifact(
    State(app): State<App>,
    Path(rest): Path<String>,
    Query(query): Params,
    Extension(principal): Extension<Principal>,
    Extension(presented): Extension<Presented>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Some(rest) = artifact_rest_param(&rest) else {
        return Err(refused(StatusCode::NOT_FOUND, "artifact not found"));
    };
    if let Some(id) = rest.strip_suffix("/events-config") {
        events::full(&principal)?;
        return Ok(Json(events::configure(&app, id, None).await?).into_response());
    }
    if let Some(id) = rest.strip_suffix("/events") {
        events::full(&principal)?;
        let integer = |key: &str| {
            query
                .get(key)
                .filter(|v| !v.is_empty())
                .map(|s| {
                    python::int(s).ok_or_else(|| {
                        refused(
                            StatusCode::BAD_REQUEST,
                            format!("invalid literal for int() with base 10: '{s}'"),
                        )
                    })
                })
                .transpose()
        };
        let page = events::page(
            &app,
            id,
            integer("after")?.unwrap_or(0),
            integer("limit")?.unwrap_or(100),
            integer("through")?,
        )
        .await?;
        return match query.get("format").map(String::as_str).unwrap_or("json") {
            "" | "json" => Ok(Json(page).into_response()),
            "jsonl" => Ok((
                [(header::CONTENT_TYPE, "application/x-ndjson")],
                events::jsonl(&page),
            )
                .into_response()),
            _ => Err(refused(StatusCode::BAD_REQUEST, "unsupported event format")),
        };
    }
    if let Some(artifact_id) = rest.strip_suffix("/html") {
        return page_for_a_browser(
            &app,
            artifact_id.trim_matches('/'),
            &principal,
            presented,
            &headers,
        )
        .await;
    }
    if let Some(artifact_id) = rest.strip_suffix(playback::PATH) {
        let answer = playback::read(&app, artifact_id, &principal, &headers).await?;
        return Ok(Json(answer).into_response());
    }
    if let Some(artifact_id) = rest.strip_suffix("/revisions") {
        return revisions(&app, artifact_id.trim_matches('/'), &query).await;
    }
    if let Some(artifact_id) = rest.strip_suffix("/export") {
        let id = artifact_id.trim_matches('/');
        let refusal = || refused(StatusCode::FORBIDDEN, "administrator only");
        let owner = principal == Principal::Administrator;
        let what = format!("export artifact {id}");
        crate::controls::owner_or_agent(&app, &principal, &headers, &what, owner, refusal).await?;
        return export(&app, id, presented);
    }
    // Only this one representation is known here; any other is the artifact as it is.
    let flat = query
        .get("representation")
        .is_some_and(|given| given == "flat-v1");
    if !rest.contains('/') && maker_of(&app, rest).is_none() {
        let reader = crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
        libraries::load_owners(&app, &reader, "").await?;
    }
    let mut row = match detail::Source::find(&app, rest) {
        Some(source)
            if source.large_static_body() && crate::edge::is_owner_reader(&principal, &headers) =>
        {
            let format = if flat {
                detail::Format::Flat
            } else {
                detail::Format::Full
            };
            return source.open(&app, format, true).await;
        }
        Some(source) => source.row(app.clock.now_ms()),
        None => {
            let mut found = find_janitor(&app, rest);
            if found.is_none() && !rest.contains('/') {
                // A notification can be the very first access to an archived card.
                // Do not load every dormant transcript to locate one artifact.
                let owners = app
                    .fleet
                    .decision_agents(crate::fleet::decision_index::Lookup::Artifact(
                        rest.to_owned(),
                    ))
                    .await?;
                if let [owner] = owners.as_slice() {
                    let reader =
                        crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
                    let directory = app.fleet.directory();
                    if let Some(member) = directory.by_id(owner)
                        && crate::bound_privacy::may_read(&reader, &member.record)
                    {
                        if member.agent.books_if_loaded().is_none() {
                            let _ = member.agent.queue().await?;
                        }
                        let current = app.fleet.directory();
                        if current
                            .by_id(owner)
                            .is_some_and(|m| crate::bound_privacy::may_read(&reader, &m.record))
                        {
                            found = find(&app, rest)
                                .filter(|row| row["agent_id"].as_str() == Some(owner.as_str()));
                        }
                    }
                }
            }
            found.ok_or_else(|| refused(StatusCode::NOT_FOUND, "artifact not found"))?
        }
    };
    libraries::name_row(&app.fleet.directory(), &mut row);
    hydrate_plan_row(&app, &mut row).await;
    // A render spec is read whole only by a client that can see it.
    if row["type"] == spec::KIND {
        let opened = match spec_of(&app, rest) {
            Some(artifact) if render_spec::capable(&app, &headers).allows(&artifact) => {
                render_spec::opened(row, &artifact)?
            }
            _ => row,
        };
        return Ok(Json(json!({ "artifact": opened })).into_response());
    }
    let row = shown(
        &app,
        row,
        if flat { "flat-v1" } else { "" },
        render_spec::Access::default(),
    )
    .await;
    Ok(Json(json!({ "artifact": row })).into_response())
}

/// `GET /artifacts/<id>/export` (R137, the Python Host's PR 474): what a move to another Host
/// needs of a render spec, whatever the caller's display negotiation, for the administrator
/// and for an agent in its own name: any device is refused, limited or full. `{kind: "render_spec", render_spec: {artifact,
/// stored, submission}}`: the row as it is listed, the payload as it is kept, and the answer
/// that was accepted with what became of it, or none (`render_spec_store.export`). Another kind
/// is refused in words, its kind beside them, so that a kind can be added later.
pub(super) fn export(
    app: &App,
    artifact_id: &str,
    presented: Presented,
) -> Result<Response, ApiError> {
    // The token from the Authorization header only: never one an address
    // carries, nor a browser's cookie, for a route that hands out a user's answers.
    let by_header = matches!(presented, Presented::Header | Presented::Nowhere);
    if !by_header {
        return Err(refused(StatusCode::FORBIDDEN, "administrator only"));
    }
    let Some(row) = find(app, artifact_id) else {
        return Err(refused(StatusCode::NOT_FOUND, "not found"));
    };
    let Some(artifact) = spec_of(app, artifact_id) else {
        let kind = row["type"].as_str().unwrap_or_default().to_string();
        let said = json!({ "error": format!("export is not available for {kind} artifacts"), "kind": kind });
        return Ok((StatusCode::CONFLICT, Json(said)).into_response());
    };
    // The first answer that was taken: a spec is answered once.
    let accepted = artifact
        .submissions
        .iter()
        .min_by(|a, b| (a.created_at, &a.submission_id).cmp(&(b.created_at, &b.submission_id)));
    let submission = accepted.map_or(Value::Null, |taken| {
        json!({
            "submission_id": taken.submission_id,
            "version": taken.version,
            "answers": taken.answers.clone().unwrap_or(Value::Null),
            "accepted_at": taken.created_at,
            "payload_hash": taken.payload_hash,
            "synthesize_audio": taken.synthesize_audio,
            "delivery_status": taken.status(),
            "delivered_at": taken.delivered_at,
        })
    });
    let body = json!({
        "kind": spec::KIND,
        "render_spec": { "artifact": row, "stored": artifact.payload, "submission": submission },
    });
    Ok(Json(body).into_response())
}

/// `GET /artifacts/<id>/html`: a report's page as a browser is given it, behind the policy
/// that keeps it from reaching anything the artifact does not name. The page's own scripts
/// can read the address it was fetched by, so a token in the address is refused; and a
/// device that may only read and send does not get pages that run.
pub(super) async fn page_for_a_browser(
    app: &App,
    artifact_id: &str,
    principal: &Principal,
    presented: Presented,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let limited = matches!(
        principal,
        Principal::Device {
            scope: Scope::Limited,
            ..
        }
    );
    if limited {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "full device access required",
        ));
    }
    // Where the token that let the request in was found, not which headers came with it.
    if presented == Presented::Address {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "send the credential in a header or cookie, not the URL",
        ));
    }
    let source = detail::Source::find(app, artifact_id)
        .filter(|s| s.artifact.kind == "html_form" && s.artifact.page.is_some())
        .ok_or_else(|| refused(StatusCode::NOT_FOUND, "HTML artifact not found"))?;
    let cacheable = source.large_static_body() && crate::edge::is_owner_reader(principal, headers);
    source.open(app, detail::Format::Html, cacheable).await
}

/// `GET /artifacts/<id>/revisions`: what a report was, version by version, or one version
/// of it with its page.
pub(super) async fn revisions(
    app: &App,
    artifact_id: &str,
    query: &std::collections::HashMap<String, String>,
) -> Result<Response, ApiError> {
    let not_found = |why: String| refused(StatusCode::NOT_FOUND, why);
    let number = |key: &str, otherwise: i64| match query.get(key) {
        None => Ok(otherwise),
        Some(given) => given
            .trim()
            .parse::<i64>()
            .map_err(|_| not_found(format!("invalid literal for int() with base 10: '{given}'"))),
    };
    let (limit, offset) = (number("limit", 50)?, number("offset", 0)?);
    let version = query.get("version").map(String::as_str);
    let answer = report_history(app, artifact_id, version, limit, offset).await?;
    Ok(Json(answer).into_response())
}

/// What a report was, as `GET /artifacts/<id>/revisions` answers it: its versions, or one
/// of them with its page.
pub(crate) async fn report_history(
    app: &App,
    artifact_id: &str,
    version: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Value, ApiError> {
    let not_found = |why: String| refused(StatusCode::NOT_FOUND, why);
    let asked = {
        let fleet = Fleet::of(app);
        let held = fleet.holder(artifact_id, false);
        held.map(|member| {
            let view = member.agent.view();
            view.books
                .artifacts
                .revisions(artifact_id, version, limit, offset)
        })
    };
    let asked = asked.unwrap_or_else(|| {
        Err(Refused {
            why: Why::Value,
            message: "read-only report not found".to_string(),
        })
    });
    match asked.map_err(|why| not_found(why.message))? {
        Revisions::Listed(listed) => Ok(json!({ "revisions": listed })),
        Revisions::One(mut one) => {
            // The page of that version, back in its payload.
            if let Some(page) = one.get_mut("payload").and_then(reports::named_page) {
                let content = page_of(app, &page).await.unwrap_or_default();
                one["payload"]["content"] = json!(content);
            }
            Ok(json!({ "revision": one }))
        }
    }
}

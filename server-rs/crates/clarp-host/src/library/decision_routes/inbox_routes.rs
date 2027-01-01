use super::*;

pub(in crate::library) async fn attention(
    State(app): State<App>,
    Query(query): Params,
) -> Json<Value> {
    let is = |key: &str, value: &str| query.get(key).is_some_and(|given| given == value);
    Json(inbox(
        &app,
        is("decision_format", "2"),
        is("include_archived", "1"),
    ))
}

/// `GET /attention/inbox?limit=&cursor=&representation=`: a page of Updates, what agents
/// made that their user may want to look at. A cursor of a list that has changed since is
/// answered 409: the client begins again.
pub(in crate::library) async fn updates_page(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Params,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let wrong = || refused(StatusCode::BAD_REQUEST, "invalid attention query");
    let limit = query
        .get("limit")
        .map_or(Ok(100), |given| given.trim().parse::<i64>());
    let limit = limit.map_err(|_| wrong())?;
    let cursor = query.get("cursor").map_or("", String::as_str);
    let representation = representation(&query).map_err(|_| wrong())?;
    let capable = render_spec::capable(&app, &headers);
    let limited = matches!(
        principal,
        Principal::Device {
            scope: Scope::Limited,
            ..
        }
    );
    let owner_reader = crate::edge::is_owner_reader(&principal, &headers);
    let plugin_notices =
        owner_reader && crate::features::plugins::owner(&app, &principal, &headers);
    let now_ms = app.clock.now_ms();
    let cache_state = if owner_reader {
        let directory = app.fleet.directory();
        let key = InboxCacheKey {
            plugin_notices,
            playback: app.library_cache.playback.revision(),
            limited,
            capable,
            representation: representation.to_owned(),
            limit,
            cursor: cursor.to_owned(),
        };
        Some((directory, key))
    } else {
        None
    };
    if let Some((directory, key)) = &cache_state {
        enum Hit {
            NotModified(String),
            Body(String, crate::tagged::ExactDigest, axum::body::Bytes),
        }
        let hit = {
            let entries = app
                .library_cache
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            entries.iter().find_map(|entry| {
                if entry.key != *key
                    || !weak_arc_eq(&entry.directory, directory)
                    || !books_match(&entry.books, directory)
                    || now_ms < entry.cached_at_ms
                    || now_ms - entry.cached_at_ms >= entry.etag_ttl_ms
                {
                    return None;
                }
                if crate::edge::if_none_match_hits(&headers, &entry.etag) {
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
        if let Some(hit) = hit {
            return match hit {
                Hit::NotModified(etag) => Ok(crate::tagged::not_modified(&etag)),
                Hit::Body(etag, exact_digest, body) => {
                    Ok(cached_library_response(Some(&etag), exact_digest, body))
                }
            };
        }
    }
    let (mut fleet, miss_books) = if let Some((directory, _)) = &cache_state {
        let (fleet, books) = Fleet::with_books(directory);
        (fleet, Some(books))
    } else {
        (Fleet::of(&app), None)
    };
    // Only include the janitor's precise release rows in Updates. Its
    // other private artifacts do not become part of the owner's general library.
    if plugin_notices {
        for member in &app.fleet.directory().janitors {
            if member.record.session.starts_with("plugin-")
                && !fleet
                    .0
                    .iter()
                    .any(|(m, _)| m.record.agent_id == member.record.agent_id)
            {
                fleet.0.push((member.clone(), member.agent.view()));
            }
        }
    }
    let side = if owner_reader {
        Side::Owner
    } else {
        Side::Agent
    };
    let page =
        select_inbox_page(&fleet, side, plugin_notices, limit, cursor, now_ms).map_err(|err| {
            match err {
                InboxCursorError::Stale => refused(StatusCode::CONFLICT, updates::STALE),
                InboxCursorError::Invalid => wrong(),
            }
        })?;
    drop(fleet);
    let selected = load_pages_for_selected(&app, page.items, representation, false).await;
    let ttl = library_ttl_for_selected(&selected, now_ms);
    let estimated = estimate_selected_json_bytes(&selected, representation);
    let representation_owned = representation.to_owned();
    let next_cursor = page.next_cursor;
    let snapshot_revision = page.snapshot_revision;
    let total = page.total;
    if let (Some((directory, key)), Some(books)) = (cache_state, miss_books) {
        let built = crate::packed::run_heavy(move || {
            let envelope = WireInboxEnvelope {
                artifacts: WireArtifactSlice {
                    items: &selected,
                    now_ms,
                    representation: &representation_owned,
                    full: false,
                    capable,
                },
                next_cursor: next_cursor.as_deref(),
                snapshot_revision: &snapshot_revision,
                total,
                index_version: updates::INDEX_VERSION,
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
            if ttl.etag_ms > 0 && bytes.len() <= LIBRARY_CACHE_MAX_BYTES {
                let mut entries = app
                    .library_cache
                    .inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                entries.retain(|entry| entry.key != key);
                evict_library_vec(&mut entries, bytes.len(), |entry| entry.body.len());
                entries.push(CachedInboxEntry {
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
            "failed to serialize attention inbox",
        ));
    }
    let bytes = crate::packed::run_heavy(move || {
        let envelope = WireInboxEnvelope {
            artifacts: WireArtifactSlice {
                items: &selected,
                now_ms,
                representation: &representation_owned,
                full: false,
                capable,
            },
            next_cursor: next_cursor.as_deref(),
            snapshot_revision: &snapshot_revision,
            total,
            index_version: updates::INDEX_VERSION,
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
            "failed to serialize attention inbox",
        )
    })?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

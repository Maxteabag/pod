//! One validator for all pages of an Updates section. The existing GET cursor
//! names an order, but playback can change on page four without moving any row.

use super::*;

#[derive(Default)]
pub(in crate::library) struct Cache {
    entries: Mutex<Vec<Entry>>,
    fills: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl Cache {
    // Only identical projections coalesce. A cold library read cannot hold up
    // a check for an open chat, or a request from another reader.
    fn fill(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut fills = self.fills.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = fills.get(key).and_then(Weak::upgrade) {
            return lock;
        }
        fills.retain(|_, lock| lock.strong_count() != 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        fills.insert(key.to_owned(), Arc::downgrade(&lock));
        lock
    }
}

struct Entry {
    key: String,
    directory: Weak<Directory>,
    books: Vec<Weak<Books>>,
    playback: u64,
    made: i64,
    until: i64,
    projection: Arc<Projection>,
}

struct Projection {
    tag: String,
    rows: Vec<Vec<u8>>,
    bytes: usize,
}

impl Projection {
    fn page(&self, name: &str, page: &PageRequest, limit: usize) -> Option<Value> {
        let start = match &page.cursor {
            None if page.validator.as_ref() == Some(&self.tag) => {
                return Some(json!({"status":"unchanged","validator":self.tag}));
            }
            None => 0,
            Some(cursor) => {
                let Some((tag, offset)) = cursor.split_once('.') else {
                    return Some(reset());
                };
                let Ok(offset) = offset.parse::<usize>() else {
                    return Some(reset());
                };
                if tag != self.tag
                    || offset == 0
                    || offset >= self.rows.len()
                    || !offset.is_multiple_of(limit)
                    || page.validator.is_some()
                {
                    return Some(reset());
                }
                offset
            }
        };
        let end = (start + limit).min(self.rows.len());
        let rows = self.rows[start..end]
            .iter()
            .map(|row| serde_json::from_slice::<Value>(row))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let next = (end < self.rows.len()).then(|| format!("{}.{end}", self.tag));
        let mut answer = json!({"status":"page","validator":self.tag, "limit":limit,
            "has_more":next.is_some(),"next_cursor":next});
        answer[if name == "libraries" {
            "libraries"
        } else {
            "artifacts"
        }] = Value::Array(rows);
        Some(answer)
    }
}

impl Read<'_> {
    pub(super) async fn lists(&self, request: &Request, fields: &mut Map<String, Value>) {
        let sections = request.sections();
        if sections.iter().all(|(_, page)| page.is_none()) {
            return;
        }
        let mut missing = if self.reader == Reader::Owner && !self.limited {
            self.app.fleet.left_out().unreadable_agents()
        } else {
            Vec::new()
        };
        let mut needed = Vec::new();
        for (name, page) in sections {
            let Some(page) = page else { continue };
            if name == "libraries" && self.limited {
                fields.insert(name.into(), json!({"status":"unavailable"}));
                continue;
            }
            let limit = match name {
                "inbox" => page.limit.unwrap_or(200).clamp(1, 200),
                "pins" => page.limit.unwrap_or(100).clamp(1, 500),
                _ => page.limit.unwrap_or(200).clamp(1, 500),
            };
            let key = format!(
                "{}:{name}:{limit}:{}",
                self.scope,
                page.include_agents.unwrap_or(true)
            );
            if missing.is_empty()
                && let Some(kept) = self.lookup(&key)
            {
                fields.insert(
                    name.into(),
                    kept.page(name, page, limit).unwrap_or_else(retry),
                );
            } else {
                needed.push((name, page, key, limit));
            }
        }
        if needed.is_empty() {
            return;
        }
        // Only catalogs require opening archived custom-library owners. Never
        // do this for a chat's known ids or when only the inbox was requested.
        let archived = if needed.iter().any(|(name, ..)| *name != "inbox") {
            libraries::archived_owners(&self.directory).ok()
        } else {
            Some(Default::default())
        };
        let mut fleet = Vec::new();
        let mut books = Vec::new();
        for member in self.directory.makers().chain(&self.directory.janitors) {
            let allowed = self.allowed(member);
            let needs_book = member.record.archived_at_ms.is_none()
                || archived
                    .as_ref()
                    .is_some_and(|ids| ids.contains(&member.record.agent_id));
            let mut view = member.agent.view();
            if allowed
                && needs_book
                && view.glanced
                && view.broken.is_none()
                && member.agent.is_dormant()
            {
                // Only the owners of requested shelves can need a cold read.
                // Other owners can contribute even if this one fails.
                if member.agent.queue().await.is_err() {
                    missing.push(member.record.agent_id.clone());
                    continue;
                }
                view = member.agent.view();
            }
            books.push(Arc::downgrade(&view.books));
            if !allowed {
                continue;
            }
            if view.broken.is_some() || (view.glanced && needs_book) {
                missing.push(member.record.agent_id.clone());
                continue;
            }
            if view.books.artifacts.artifacts().next().is_some() {
                fleet.push((member.clone(), view));
            }
        }
        let fleet = Fleet(fleet);
        let playback = self.app.library_cache.playback.revision();
        // A decision or countdown can enter or leave a page without a book write.
        let until = expiry(&fleet, self.now);
        for (name, page, key, limit) in needed {
            // A partial result is never eligible to validate an older list.
            let mut page = page.clone();
            if !missing.is_empty() {
                page.validator = None;
            }
            let page = &page;
            let key = if missing.is_empty() {
                key
            } else {
                self.digest(&key, &serde_json::to_vec(&missing).unwrap_or_default())
            };
            let section = if archived.is_none() && name != "inbox" {
                None
            } else if name == "recent" {
                self.recent(&fleet, page, &key).await
            } else {
                let lock = self.app.library_cache.sync.fill(&key);
                let _guard = lock.lock().await;
                if missing.is_empty()
                    && let Some(kept) = self.lookup(&key)
                {
                    fields.insert(
                        name.into(),
                        kept.page(name, page, limit).unwrap_or_else(retry),
                    );
                    continue;
                }
                self.projection(name, &key, &fleet, page)
                    .await
                    .and_then(|projection| {
                        let answer = projection.page(name, page, limit);
                        if missing.is_empty()
                            && until > self.now
                            && projection.bytes <= LIBRARY_CACHE_MAX_BYTES
                        {
                            let mut entries = self
                                .app
                                .library_cache
                                .sync
                                .entries
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            entries.retain(|entry| entry.key != key);
                            cache::evict_library_vec(&mut entries, projection.bytes, |entry| {
                                entry.projection.bytes
                            });
                            entries.push(Entry {
                                key,
                                projection: Arc::new(projection),
                                made: self.now,
                                until,
                                playback,
                                books: books.clone(),
                                directory: Arc::downgrade(&self.directory),
                            });
                        }
                        answer
                    })
            };
            let mut answer = section.unwrap_or_else(retry);
            if !missing.is_empty() && answer["status"] == "page" {
                answer["incomplete"] = json!(true);
                answer["retry_agent_ids"] = json!(missing);
            }
            fields.insert(name.into(), answer);
        }
    }

    async fn recent(&self, fleet: &Fleet, page: &PageRequest, key: &str) -> Option<Value> {
        let mut candidates = Vec::new();
        let catalog = if self.memberships {
            Some(libraries::catalog(&self.directory).ok()?)
        } else {
            None
        };
        for (member, view) in &fleet.0 {
            if member.record.is_janitor {
                continue;
            }
            for a in view.books.artifacts.artifacts() {
                if artifact_is_listed(a)
                    && (a.in_custom_library()
                        || member.record.archived_at_ms.is_none()
                        || catalog.as_ref().is_some_and(|libs| {
                            a.memberships
                                .extras()
                                .iter()
                                .any(|(id, at)| libraries::still_here(libs, id, *at))
                        }))
                {
                    candidates.push((a.updated_at, a.artifact_id.as_str(), (member, view, a)));
                }
            }
        }
        self.window(key, page, candidates.into_iter(), |(m, v, a)| {
            PreparedArtifact::of(m, v, a.for_side(side_of(&self.reader)))
        })
        .await
    }

    fn lookup(&self, key: &str) -> Option<Arc<Projection>> {
        let entries = self
            .app
            .library_cache
            .sync
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        entries
            .iter()
            .find(|entry| {
                entry.key == key
                    && self.now >= entry.made
                    && self.now < entry.until
                    && self.app.library_cache.playback.revision() == entry.playback
                    && weak_arc_eq(&entry.directory, &self.directory)
                    && books_match(&entry.books, &self.directory)
            })
            .map(|entry| entry.projection.clone())
    }

    async fn projection(
        &self,
        name: &str,
        key: &str,
        fleet: &Fleet,
        page: &PageRequest,
    ) -> Option<Projection> {
        let values = match name {
            "libraries" => libraries::listed_rows(
                &self.directory,
                fleet.0.iter().map(|(m, _)| m),
                &self.reader,
                page.include_agents.unwrap_or(true),
                false,
                self.memberships,
            )
            .ok()?,
            "pins" => {
                // Pins are published by the ordinary roster, not the janitors.
                let makers = Fleet(
                    fleet
                        .0
                        .iter()
                        .filter(|(m, _)| !m.record.is_janitor)
                        .cloned()
                        .collect(),
                );
                self.rows(cache::pinned(&makers, usize::MAX, &self.reader), false)
                    .await?
            }
            "inbox" => {
                let (ordered, _) =
                    inbox::ordered(fleet, side_of(&self.reader), self.plugin_notices, self.now);
                let items = ordered
                    .into_iter()
                    .map(|(member, view, artifact, bucket)| PreparedArtifact {
                        attention_bucket: Some(bucket),
                        ..PreparedArtifact::of(member, view, artifact)
                    })
                    .collect();
                self.rows(items, false).await?
            }
            _ => return None,
        };
        let (key, scope, library) = (key.to_owned(), self.scope.clone(), name == "libraries");
        crate::packed::run_heavy(move || {
            let mut ids = HashSet::new();
            let mut digest = Sha256::new();
            let mut rows = Vec::with_capacity(values.len());
            let mut bytes = 0;
            digest.update(scope.as_bytes());
            digest.update(key.as_bytes());
            let id_field = if library { "library_id" } else { "artifact_id" };
            for row in &values {
                if !ids.insert(row[id_field].as_str()?) {
                    return None;
                }
                let encoded = serde_json::to_vec(row).ok()?;
                let stable = stable_row(row, &encoded)?;
                digest.update((stable.len() as u64).to_be_bytes());
                digest.update(&stable);
                bytes += encoded.len();
                rows.push(encoded);
            }
            Some(Projection {
                tag: format!("{:x}", digest.finalize()),
                rows,
                bytes,
            })
        })
        .await?
    }
}

fn expiry(fleet: &Fleet, now: i64) -> i64 {
    let mut until = now.saturating_add(wire_rows::LIBRARY_TTL_QUIET_MS);
    for (_, view) in &fleet.0 {
        for artifact in view.books.artifacts.artifacts() {
            if artifact.kind == "countdown" {
                return now;
            }
            if let Some(decision) = &artifact.decision {
                for at in decision
                    .expires_at
                    .into_iter()
                    .chain(decision.active_snooze(now))
                {
                    if at > now {
                        until = until.min(at)
                    }
                }
            }
            if artifact.kind == "plan" {
                until = until.min(now.saturating_add(wire_rows::LIBRARY_TTL_ACTIVE_MS));
            }
        }
    }
    until
}

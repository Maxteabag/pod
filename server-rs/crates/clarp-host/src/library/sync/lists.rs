//! One validator for all pages of an Updates section. The existing GET cursor
//! names an order, but playback can change on page four without moving any row.

use super::*;

#[derive(Default)]
pub(in crate::library) struct Cache(Mutex<Vec<Entry>>);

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
            if let Some(kept) = self.lookup(&key) {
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
        let owners_ok = !needed.iter().any(|(name, ..)| *name != "inbox")
            || libraries::load_owners(self.app, &self.reader, "")
                .await
                .is_ok();
        let mut fleet = Vec::new();
        let mut books = Vec::new();
        let mut failed = false;
        for member in self.directory.makers().chain(&self.directory.janitors) {
            let view = member.agent.view();
            books.push(Arc::downgrade(&view.books));
            if !self.allowed(member) {
                continue;
            }
            if view.broken.is_some() || (view.glanced && member.record.archived_at_ms.is_none()) {
                failed = true;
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
            let section = if failed || (!owners_ok && name != "inbox") {
                None
            } else if name == "recent" {
                self.recent(&fleet, page).await
            } else {
                self.projection(name, &key, &fleet, page)
                    .await
                    .and_then(|projection| {
                        let answer = projection.page(name, page, limit);
                        if until > self.now && projection.bytes <= LIBRARY_CACHE_MAX_BYTES {
                            let mut entries = self
                                .app
                                .library_cache
                                .sync
                                .0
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
            fields.insert(name.into(), section.unwrap_or_else(retry));
        }
    }

    async fn recent(&self, fleet: &Fleet, page: &PageRequest) -> Option<Value> {
        let candidates = fleet
            .0
            .iter()
            .filter(|(m, _)| !m.record.is_janitor)
            .flat_map(|(member, view)| {
                view.books
                    .artifacts
                    .artifacts()
                    .filter(|a| {
                        artifact_is_listed(a)
                            && (a.in_custom_library() || member.record.archived_at_ms.is_none())
                    })
                    .map(move |a| (a.updated_at, a.artifact_id.as_str(), (member, view, a)))
            });
        self.window("recent", page, candidates, |(m, v, a)| {
            PreparedArtifact::of(m, v, a.for_side(side_of(&self.reader)))
        })
        .await
    }

    fn lookup(&self, key: &str) -> Option<Arc<Projection>> {
        let entries = self
            .app
            .library_cache
            .sync
            .0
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
            "libraries" => {
                let counts = libraries::count_members(fleet.0.iter().map(|(m, _)| m), &self.reader);
                libraries::listed_rows(
                    &self.directory,
                    &counts,
                    page.include_agents.unwrap_or(true),
                    false,
                )
                .ok()?
            }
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
                self.rows(cache::pinned(&makers, usize::MAX, &self.reader))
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
                self.rows(items).await?
            }
            _ => return None,
        };
        let mut ids = HashSet::new();
        let mut digest = Sha256::new();
        let mut rows = Vec::with_capacity(values.len());
        let mut bytes = 0;
        let id_field = if name == "libraries" {
            "library_id"
        } else {
            "artifact_id"
        };
        for row in &values {
            if !ids.insert(row[id_field].as_str()?) {
                return None;
            }
            let encoded = serde_json::to_vec(row).ok()?;
            let caller = crate::tagged::Caller {
                reader: self.reader.clone(),
                limited: self.limited,
            };
            let tag = crate::tagged::tag_and_exact_ignoring_clock(&caller, &encoded).0;
            digest.update(tag.as_bytes());
            bytes += encoded.len();
            rows.push(encoded);
        }
        Some(Projection {
            tag: self.digest(key, &digest.finalize()),
            rows,
            bytes,
        })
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

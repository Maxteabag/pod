use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

fn unavailable(id: &str) -> Value {
    json!({"artifact_id":id, "status":"unavailable"})
}

fn missing(chat: &Chat) -> Value {
    let known = chat
        .known
        .iter()
        .map(|k| unavailable(&k.artifact_id))
        .collect::<Vec<_>>();
    json!({"status":"unavailable", "known":known})
}

impl Read<'_> {
    pub(super) async fn chat(&self, chat: &Chat) -> Option<Value> {
        // Resolve the chat once. Never look in another agent's book, a media
        // store, or the global owner index to distinguish kinds of misses.
        let member = self
            .directory
            .member_by_id(&chat.agent_id)
            .or_else(|| self.directory.janitor(&chat.agent_id))
            .filter(|m| m.record.agent_id == chat.agent_id && m.record.session == chat.session)
            .filter(|m| self.allowed(m));
        let Some(member) = member else {
            if self
                .app
                .fleet
                .left_out()
                .is_left_out("agent", &chat.agent_id)
            {
                return None;
            }
            return Some(missing(chat));
        };
        let view = member.agent.view();
        if view.broken.is_some() || view.glanced {
            return None;
        }
        let book = &view.books.artifacts;
        let visible = |a: &Artifact| {
            a.agent_id == chat.agent_id
                && a.session == chat.session
                && artifact_is_listed(a)
                && (member.record.archived_at_ms.is_none() || a.in_custom_library())
        };
        let prepare =
            |a: &Artifact| PreparedArtifact::of(member, &view, a.for_side(side_of(&self.reader)));
        let selected = chat
            .known
            .iter()
            .filter_map(|asked| {
                book.get(&asked.artifact_id)
                    .filter(|a| visible(a))
                    .map(prepare)
            })
            .collect();
        let rows = self.rows(selected).await?;
        let mut found = HashMap::new();
        for row in rows {
            let id = row["artifact_id"].as_str()?.to_owned();
            if found.insert(id, row).is_some() {
                return None;
            }
        }
        let mut known = Vec::with_capacity(chat.known.len());
        for asked in &chat.known {
            let id = &asked.artifact_id;
            let Some(row) = found.remove(id) else {
                known.push(unavailable(id));
                continue;
            };
            let tag = self.row_tag(&row)?;
            known.push(if asked.validator.as_ref() == Some(&tag) {
                json!({"artifact_id":id,"status":"unchanged","validator":tag})
            } else {
                json!({"artifact_id":id,"status":"changed","validator":tag,"artifact":row})
            });
        }
        let mut answer = json!({"status":"ok","known":known});
        if let Some(page) = &chat.history {
            let key = format!("history:{}:{}", chat.agent_id, chat.session);
            answer["history"] = self
                .window(
                    &key,
                    page,
                    book.artifacts()
                        .filter(|a| visible(a))
                        .map(|a| (a.created_at, a.artifact_id.as_str(), a)),
                    prepare,
                )
                .await
                .unwrap_or_else(retry);
        }
        // A publication, read failure or move during hydration invalidates all
        // claims about this chat, even when the old book contained no rows.
        let latest = member.agent.books_if_loaded()?;
        Arc::ptr_eq(&view.books, &latest).then_some(answer)
    }

    /// Keyset paging. A new head or a deleted boundary does not shift older
    /// pages. No count of cached cards ever participates in continuation.
    pub(super) async fn window<'a, T: 'a>(
        &self,
        key: &str,
        page: &PageRequest,
        candidates: impl Iterator<Item = (i64, &'a str, T)>,
        prepare: impl Fn(T) -> PreparedArtifact,
    ) -> Option<Value> {
        let limit = page.limit.unwrap_or(200).clamp(1, MAX_KNOWN_IDS);
        let before = if let Some(cursor) = &page.cursor {
            let decoded = URL_SAFE_NO_PAD.decode(cursor).ok();
            let Some((tag, at, id)) = decoded
                .as_deref()
                .and_then(|b| serde_json::from_slice::<(String, i64, String)>(b).ok())
            else {
                return Some(reset());
            };
            if self.boundary(key, at, &id) != tag {
                return Some(reset());
            }
            Some((at, id))
        } else {
            None
        };
        let mut selected: Vec<_> = candidates
            .filter(|(at, id, _)| {
                before
                    .as_ref()
                    .is_none_or(|(t, i)| (*at, *id) < (*t, i.as_str()))
            })
            .collect();
        let more = selected.len() > limit;
        let compare = |a: &(i64, &str, T), b: &(i64, &str, T)| (b.0, b.1).cmp(&(a.0, a.1));
        if more {
            selected.select_nth_unstable_by(limit, compare);
            selected.truncate(limit);
        }
        selected.sort_unstable_by(compare);
        let next = if more {
            let (at, id, _) = selected.last()?;
            Some(
                URL_SAFE_NO_PAD
                    .encode(serde_json::to_vec(&(self.boundary(key, *at, id), at, id)).ok()?),
            )
        } else {
            None
        };
        let items = selected.into_iter().map(|(_, _, a)| prepare(a)).collect();
        let rows = self.rows(items).await?;
        let mut validators = Map::new();
        for row in &rows {
            let id = row["artifact_id"].as_str()?;
            if validators
                .insert(id.to_owned(), Value::String(self.row_tag(row)?))
                .is_some()
            {
                return None;
            }
        }
        let validator = self.digest(key, &serde_json::to_vec(&(&validators, limit, &next)).ok()?);
        if page.validator.as_ref() == Some(&validator) {
            return Some(json!({"status":"unchanged","validator":validator}));
        }
        Some(
            json!({"status":"page","artifacts":rows,"validators":validators,
            "validator":validator,"limit":limit,"has_more":more,"next_cursor":next}),
        )
    }

    fn boundary(&self, key: &str, at: i64, id: &str) -> String {
        self.digest(key, format!("{at}:{id}").as_bytes())
    }
}

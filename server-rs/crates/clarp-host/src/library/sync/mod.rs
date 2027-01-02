//! Read-only reconciliation for app cards. The POST body names ids a caller already
//! knows. Never send it through a global artifact resolver, even for missing ids.

use super::*;
use crate::bound_privacy::{Reader, may_read};
use serde::Deserialize;
use std::collections::HashSet;

mod chat;
mod lists;
pub(in crate::library) use lists::Cache;

pub(crate) const MAX_KNOWN_IDS: usize = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    memberships: bool,
    representation: Option<String>,
    chat: Option<Chat>,
    recent: Option<PageRequest>,
    inbox: Option<PageRequest>,
    pins: Option<PageRequest>,
    libraries: Option<PageRequest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    agent_id: String,
    session: String,
    #[serde(default)]
    known: Vec<Known>,
    history: Option<PageRequest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Known {
    artifact_id: String,
    validator: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageRequest {
    validator: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    include_agents: Option<bool>,
}

impl Request {
    fn sections(&self) -> [(&'static str, Option<&PageRequest>); 4] {
        [
            ("recent", self.recent.as_ref()),
            ("inbox", self.inbox.as_ref()),
            ("pins", self.pins.as_ref()),
            ("libraries", self.libraries.as_ref()),
        ]
    }

    fn retry(&self) -> Value {
        let mut fields = Map::new();
        for (name, requested) in self.sections() {
            if requested.is_some() {
                fields.insert(name.into(), retry());
            }
        }
        if self.chat.is_some() {
            fields.insert("chat".into(), retry());
        }
        Value::Object(fields)
    }

    fn valid(&self) -> bool {
        if let Some(chat) = &self.chat {
            let mut ids = HashSet::new();
            if chat.session.trim().is_empty()
                || chat.agent_id.trim().is_empty()
                || chat.known.len() > MAX_KNOWN_IDS
                || chat
                    .known
                    .iter()
                    .any(|k| k.artifact_id.trim().is_empty() || !ids.insert(&k.artifact_id))
            {
                return false;
            }
        }
        self.chat.is_some() || self.sections().iter().any(|(_, page)| page.is_some())
    }
}

fn retry() -> Value {
    json!({"status":"retry"})
}

fn reset() -> Value {
    json!({"status":"reset"})
}

struct Read<'a> {
    app: &'a App,
    directory: Arc<Directory>,
    reader: Reader,
    scope: String,
    memberships: bool,
    representation: &'static str,
    capable: render_spec::Access,
    limited: bool,
    plugin_notices: bool,
    now: i64,
}

impl Read<'_> {
    fn allowed(&self, member: &Member) -> bool {
        // This endpoint reads local chat cards, including the owner's own
        // work after leaving an organization. Remote content is a separate read.
        may_read(&self.reader, &member.record)
    }

    fn current(&self) -> bool {
        Arc::ptr_eq(&self.directory, &self.app.fleet.directory())
    }

    /// Make the same list rows as GET. Treat failed supporting reads as a failed
    /// section. In particular, missing playback is not evidence of a reset.
    async fn rows(&self, items: Vec<PreparedArtifact>, interactive: bool) -> Option<Vec<Value>> {
        if items.is_empty() {
            return Some(Vec::new());
        }
        let mut items = items;
        if self.memberships {
            let catalog = libraries::catalog(&self.directory).ok()?;
            for item in &mut items {
                item.memberships = true;
                let artifact = item.artifact()?;
                if let std::borrow::Cow::Owned(visible) =
                    libraries::visible_placements(std::borrow::Cow::Borrowed(artifact), &catalog)
                {
                    item.shown = Some(Box::new(visible));
                }
            }
        } else if items
            .iter()
            .any(|item| item.artifact().is_some_and(|a| a.in_custom_library()))
        {
            libraries::catalog(&self.directory).ok()?;
        }
        if items.iter().any(|item| {
            item.artifact()
                .is_some_and(|a| clarp_artifacts::playback::has_playback(&a.kind))
        }) {
            playback::ready(self.app).await.ok()?;
        }
        let mut items = load_pages_for_selected(self.app, items, self.representation, false).await;
        if items.iter().any(|item| item.page_lost) {
            return None;
        }
        hydrate_plans_for_selected(&mut items, self.now, self.representation, false).await;
        let withheld = crate::bound_privacy::withheld_of(self.app, &self.reader);
        let (now_ms, representation, capable) = (self.now, self.representation, self.capable);
        let render = move || {
            let mut value = serde_json::to_value(WireArtifactSlice {
                items: &items,
                now_ms,
                representation,
                full: false,
                capable,
            })
            .ok()?;
            if let Some(withheld) = withheld {
                withheld.walk(&mut value);
            }
            let Value::Array(rows) = value else {
                return None;
            };
            (rows.len() == items.len()).then_some(rows)
        };
        if interactive {
            crate::packed::run_quick(render).await?
        } else {
            crate::packed::run_heavy(render).await?
        }
    }

    fn digest(&self, key: &str, bytes: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(self.scope.as_bytes());
        hash.update(key.as_bytes());
        hash.update([0]);
        hash.update(bytes);
        format!("{:x}", hash.finalize())
    }

    fn row_tag(&self, row: &Value) -> Option<String> {
        let bytes = serde_json::to_vec(row).ok()?;
        Some(self.digest("card", &stable_row(row, &bytes)?))
    }
}

// Only the plan clock and its item timers tick without a write. Fields with
// those names inside the author's payload are ordinary, meaningful content.
fn stable_row<'a>(row: &Value, encoded: &'a [u8]) -> Option<std::borrow::Cow<'a, [u8]>> {
    if !row["plan"].is_object() {
        return Some(std::borrow::Cow::Borrowed(encoded));
    }
    let mut value = row.clone();
    let plan = value.get_mut("plan")?.as_object_mut()?;
    plan.remove("server_now");
    if let Some(items) = plan.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            let fields = item.as_object_mut()?;
            fields.remove("elapsed_ms");
            for sub in fields
                .get_mut("subtasks")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                sub.as_object_mut()?.remove("elapsed_ms");
            }
        }
    }
    serde_json::to_vec(&value).ok().map(std::borrow::Cow::Owned)
}

pub(in crate::library) async fn read(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let bad = || refused(StatusCode::BAD_REQUEST, "invalid artifact sync request");
    let request: Request = serde_json::from_slice(&body).map_err(|_| bad())?;
    if !request.valid() {
        return Err(bad());
    }
    let representation = clarp_artifacts::model::parse_representation(Some(
        request.representation.as_deref().unwrap_or("summary-v1"),
    ))
    .map_err(|_| bad())?
    .as_str();
    if app.start.stage() != crate::start::Stage::Started {
        return Ok(Json(request.retry()));
    }
    let directory = app.fleet.directory();
    let reader = crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
    let capable = render_spec::capable(&app, &headers);
    let limited = matches!(
        principal,
        Principal::Device {
            scope: Scope::Limited,
            ..
        }
    );
    let plugin_notices =
        reader == Reader::Owner && crate::features::plugins::owner(&app, &principal, &headers);
    let scope = wire_rows::sha256_hex(
        &serde_json::to_vec(&(
            app.hub.epoch(),
            principal.device_id(),
            &reader,
            limited,
            representation,
            format!("{capable:?}"),
            plugin_notices,
            request.memberships,
        ))
        .map_err(|_| bad())?,
    );
    let read = Read {
        app: &app,
        directory,
        reader,
        scope,
        memberships: request.memberships,
        representation,
        capable,
        limited,
        plugin_notices,
        now: app.clock.now_ms(),
    };
    let mut fields = Map::new();
    if let Some(chat) = &request.chat {
        fields.insert("chat".into(), read.chat(chat).await.unwrap_or_else(retry));
    }
    read.lists(&request, &mut fields).await;
    if !read.current() {
        return Ok(Json(request.retry()));
    }
    Ok(Json(Value::Object(fields)))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    // Isolate the field itself: an ordinary edit also advances history_revision
    // and updated_at, which would hide an over-broad clock exclusion.
    #[test]
    fn artifact_sync_hashes_the_authors_elapsed_ms() {
        let checked = |elapsed: i64| {
            let row = json!({"type":"document","payload":{"elapsed_ms":elapsed}});
            let encoded = serde_json::to_vec(&row).expect("fixture");
            stable_row(&row, &encoded).expect("card").into_owned()
        };
        assert_ne!(checked(1), checked(2));
    }
}

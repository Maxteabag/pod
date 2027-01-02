//! A tag exists for exactly as long as an agent carries it. There is no second index to
//! reconcile on a rename, archive, deletion or move.
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{AGENTS, Ask, Fleet, Member, Unavailable};
use crate::bound_privacy::{self, Reader};
use crate::edge::{ApiError, App, Principal};

fn bad(why: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, why)
}

fn tag(input: &str) -> Result<String, ApiError> {
    let text = input.trim();
    if text.is_empty() || text.contains(char::is_control) || text.contains(['\u{2028}', '\u{2029}'])
    {
        return Err(bad("expected a nonempty single-line tag"));
    }
    Ok(text.to_owned())
}

pub(crate) fn imported(input: Option<&Value>) -> Result<Vec<String>, ApiError> {
    let Some(value) = input else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .ok_or_else(|| bad("expected a list of tags"))?;
    let mut tags = BTreeSet::new();
    for item in list {
        tags.insert(tag(item
            .as_str()
            .ok_or_else(|| bad("expected tag text"))?)?);
    }
    Ok(tags.into_iter().collect())
}

#[derive(Deserialize)]
struct Filter {
    tag: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Add,
    Remove,
    Rename,
    Delete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    action: Action,
    tag: String,
    to: Option<String>,
    session: Option<String>,
    sessions: Option<HashSet<String>>,
    agent_id: Option<String>,
}

pub(super) struct Edit {
    reader: Reader,
    tag: String,
    replacement: Option<String>,
    targets: Option<HashSet<String>>,
    expected: Option<String>,
}

impl Change {
    pub(super) fn edit(self, reader: Reader) -> Result<Edit, ApiError> {
        let name = tag(&self.tag)?;
        let (targets, replacement) = match self.action {
            Action::Add | Action::Remove => {
                let sessions = match (self.session, self.sessions) {
                    (Some(one), None) => HashSet::from([one]),
                    (None, Some(many)) if !many.is_empty() => many,
                    _ => return Err(bad("give a session or a nonempty list of sessions")),
                };
                if sessions.iter().any(|s| s.trim().is_empty())
                    || self.to.is_some()
                    || (self.agent_id.is_some() && sessions.len() != 1)
                {
                    return Err(bad("invalid agent tag request"));
                }
                (
                    Some(sessions),
                    matches!(self.action, Action::Add).then(|| name.clone()),
                )
            }
            Action::Rename | Action::Delete => {
                if self.session.is_some() || self.sessions.is_some() || self.agent_id.is_some() {
                    return Err(bad("rename and delete apply to all agents"));
                }
                let to = match (self.action, self.to) {
                    (Action::Rename, Some(to)) => Some(tag(&to)?),
                    (Action::Delete, None) => None,
                    _ => return Err(bad("only rename needs a new name")),
                };
                (None, to)
            }
        };
        Ok(Edit {
            reader,
            tag: name,
            replacement,
            targets,
            expected: self.agent_id,
        })
    }
}

fn list(members: &[Arc<Member>], reader: &Reader, filter: Option<&str>) -> Value {
    let mut tags = BTreeSet::<&String>::new();
    let mut agents = Vec::new();
    for member in members {
        let agent = &member.record;
        if agent.tags.is_empty()
            || member.agent.accepting_work().is_err()
            || !bound_privacy::may_read(reader, agent)
            || member.agent.view().status.moved.is_some()
        {
            continue;
        }
        tags.extend(&agent.tags);
        if filter.is_none_or(|name| agent.tags.iter().any(|t| t == name)) {
            agents.push(json!({"session":agent.session, "agent_id":agent.agent_id,
                "name":agent.persona, "archived":agent.archived_at_ms.is_some(), "tags":agent.tags}));
        }
    }
    json!({"tags":tags, "agents":agents})
}

async fn read(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Query(query): Query<Filter>,
) -> Result<Json<Value>, ApiError> {
    let reader = bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
    let filter = query.tag.as_deref().map(tag).transpose()?;
    Ok(Json(list(
        &app.fleet.directory().members,
        &reader,
        filter.as_deref(),
    )))
}

async fn write(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Value>, ApiError> {
    let reader = bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
    if principal.is_agent_request(&headers) {
        eprintln!(
            "clarp-host: agent request: POST /agent-tags ({})",
            reader.agent_id().unwrap_or("unattributed")
        );
    }
    let edit = change.edit(reader)?;
    let result = app
        .fleet
        .ask(|answer| Ask::AgentTags { edit, answer })
        .await??;
    Ok(Json(result))
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/agent-tags", get(read).post(write))
}

impl Fleet {
    /// Resolve identities and memberships inside the sole writer. Never let a batch lose
    /// a concurrent edit or change only its first agents if a later target disappeared.
    pub(super) fn tag_agents(
        &mut self,
        mut edit: Edit,
    ) -> Result<Result<Value, ApiError>, Unavailable> {
        let mut changed = Vec::new();
        let mut writes = Vec::new();
        for (at, member) in self.members.iter().enumerate() {
            let before = &member.record;
            if before.is_janitor || before.is_hidden() {
                continue;
            }
            let targeted = if let Some(names) = &mut edit.targets {
                if !names.remove(&before.session) {
                    continue;
                }
                true
            } else {
                if !before.tags.contains(&edit.tag) {
                    continue;
                }
                false
            };
            if !bound_privacy::may_read(&edit.reader, before) {
                if targeted {
                    return Ok(Err(bound_privacy::words_refused(&before.persona)));
                }
                continue;
            }
            // A close that timed out already wrote a tombstone. Its live row is older.
            if let Err(why) = member.agent.accepting_work() {
                if targeted {
                    return Err(why);
                }
                continue;
            }
            if member.agent.view().status.moved.is_some() {
                if targeted {
                    return Ok(Err(ApiError::new(StatusCode::CONFLICT, "agent_moved")));
                }
                continue;
            }
            if edit
                .expected
                .as_ref()
                .is_some_and(|id| id != &before.agent_id)
            {
                return Ok(Err(ApiError::new(StatusCode::CONFLICT, "agent_changed")));
            }
            let mut record = before.clone();
            record.tags.retain(|name| name != &edit.tag);
            if let Some(to) = &edit.replacement
                && let Err(index) = record.tags.binary_search(to)
            {
                record.tags.insert(index, to.clone());
            }
            if record.tags != before.tags {
                let bytes =
                    serde_json::to_vec(&record).map_err(|e| Unavailable::new(e.to_string()))?;
                writes.push((AGENTS.into(), record.agent_id.clone(), Some(bytes)));
                changed.push((at, record));
            }
        }
        if edit.targets.is_some_and(|names| !names.is_empty()) {
            return Ok(Err(ApiError::new(StatusCode::NOT_FOUND, "no such agent")));
        }
        let count = changed.len();
        if count > 0 {
            self.store
                .put_together(&writes)
                .map_err(|e| Unavailable::new(e.to_string()))?;
            for (at, record) in changed {
                let agent = self.members[at].agent.clone();
                let (notice, _) = oneshot::channel();
                agent.amended(record.clone(), notice);
                self.members[at] = Arc::new(Member { agent, record });
            }
            self.publish();
            self.works.hub.publish(
                json!({"type":"agent-roster","kind":"agent-tags"}),
                self.now_ms(),
            );
        }
        Ok(Ok(json!({"ok":true, "changed":count})))
    }
}

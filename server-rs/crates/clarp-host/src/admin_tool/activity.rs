//! Recent actions taken in the user's name. Persist the actor and operation,
//! never command arguments, authorization material or message bodies.
use super::{App, ToolAnswer, ToolCall, shown};
use crate::bound_privacy::{self, Reader};
use serde::{Deserialize, Serialize};
use serde_json::json;

const LOG: &str = "personal-actions";
const KEY: &str = "recent";
pub(crate) const KEPT: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    LOG,
    crate::kept::Key::Plain,
    crate::kept::fits::<Vec<Entry>>,
)
.when_read()];

#[derive(Serialize, Deserialize)]
struct Entry {
    at_ms: i64,
    agent_id: Option<String>,
    session: String,
    action: String,
    target_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item_id: Option<String>,
}

async fn read(app: &App) -> Result<Vec<Entry>, crate::agent::Unavailable> {
    let bytes = app.fleet.kept_book(LOG, KEY.to_owned()).await?;
    Ok(bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default())
}

pub(crate) async fn note(app: &App, by: &Reader, action: &'static str, target: Option<&str>) {
    item(app, by, action, target, None).await;
}

pub(crate) async fn item(
    app: &App,
    by: &Reader,
    action: &'static str,
    target: Option<&str>,
    key: Option<&str>,
) {
    let (agent_id, session) = match by {
        Reader::Unknown => (None, clarp_kernel::conversation::SCRIPT_AUTHOR.to_owned()),
        Reader::Agent {
            agent_id,
            org_id: None,
            ..
        }
        | Reader::Agent {
            agent_id,
            reaches_owner: true,
            ..
        } => {
            let Some(name) = crate::coordination::session_of(app, agent_id) else {
                return;
            };
            (Some(agent_id.clone()), name)
        }
        _ => return,
    };
    let row = Entry {
        at_ms: app.clock.now_ms(),
        agent_id,
        session,
        action: action.to_owned(),
        target_agent_id: target.map(str::to_owned),
        item_id: key.map(str::to_owned),
    };
    let _guard = app.tool_calls.actions.lock().await;
    let result = match read(app).await {
        Err(err) => Err(err),
        Ok(mut rows) => {
            rows.push(row);
            // Match the existing organization activity history.
            rows.drain(..rows.len().saturating_sub(200));
            match serde_json::to_vec(&rows) {
                Ok(bytes) => app.fleet.keep(LOG, KEY.to_owned(), Some(bytes)).await,
                Err(_) => return app.fleet.unkept(LOG, "could not encode agent activity"),
            }
        }
    };
    if let Err(err) = result {
        app.fleet.unkept(LOG, &err.0);
    }
}

pub(super) async fn list(app: &App, call: &ToolCall, owner_token: bool) -> ToolAnswer {
    let by = match crate::controls::personal_call(app, call, owner_token).await {
        Ok(by) => by,
        Err(refused) => return refused,
    };
    let Ok(rows) = read(app).await else {
        return ToolAnswer::said(1, "Could not read agent activity");
    };
    let directory = app.fleet.directory();
    let visible = |id: &str| {
        by == Reader::Owner
            || directory
                .by_id(id)
                .is_some_and(|m| bound_privacy::may_read(&by, &m.record))
    };
    let entries = rows
        .into_iter()
        .rev()
        .filter(|r| {
            r.agent_id.as_deref().is_none_or(visible)
                && r.target_agent_id.as_deref().is_none_or(visible)
        })
        .collect::<Vec<_>>();
    shown(&json!({"actions":entries}))
}

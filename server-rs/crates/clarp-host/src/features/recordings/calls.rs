//! The audio of a call, saved the way a recording is but kept apart from the library.
//!
//! The words of a call reach its agents while the user talks. The audio is a backup of them: a
//! list that does not ask for calls has none, and none wakes a janitor. The Host never deletes
//! it by itself. It goes when the user deletes it, and joins the library when they keep it.
use super::*;
use crate::bound_privacy::{OTHER_ORG, REFUSED};
use rusqlite::{
    Connection, Row, ToSql, params,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, Type, ValueRef},
};
use serde_json::Map;

pub(super) const CAPABILITY: &str = "call_audio_backup";
const RECORDING: &str = "recording";
const CALL: &str = "call";
const SETTLED: &str = "turns_settled";

/// What the app says of a call: `call_id`, `call_epoch`, `agent_ids`, `style`. Kept as it came,
/// with `turns_settled` once the app says so.
pub(super) type Context = Map<String, Value>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    #[default]
    Recording,
    Call,
}

impl ToSql for Kind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(match self {
            Self::Recording => RECORDING,
            Self::Call => CALL,
        }))
    }
}
impl FromSql for Kind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            RECORDING => Ok(Self::Recording),
            CALL => Ok(Self::Call),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

/// `?kind=` of a list. An app that knows nothing of calls gets none.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Which {
    #[default]
    Recording,
    Call,
    All,
}
impl Which {
    /// The kind to list, or `None` for both.
    pub(super) fn only(self) -> Option<Kind> {
        match self {
            Self::Recording => Some(Kind::Recording),
            Self::Call => Some(Kind::Call),
            Self::All => None,
        }
    }
}

/// `context_json` of a row.
pub(super) fn context(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<Context>> {
    row.get::<_, Option<String>>(column)?
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(e)))
}
pub(super) fn context_json(call: Option<&Context>) -> Answer<Option<String>> {
    call.map(serde_json::to_string).transpose().map_err(disk)
}

/// Libraries from before contract 337 hold recordings only.
pub(super) fn add_columns(db: &mut Connection) -> Answer<()> {
    let tx = db.transaction()?;
    for table in ["recordings", "recording_sessions"] {
        for (column, declared) in [
            ("kind", "TEXT NOT NULL DEFAULT 'recording'"),
            ("context_json", "TEXT"),
        ] {
            let there: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?) WHERE name=?)",
                [table, column],
                |row| row.get(0),
            )?;
            if !there {
                tx.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {declared}"
                ))?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Whether this reader may have it. Owner recordings are kept from an organization's agents unless
/// `org_agents_reach_owner` is enabled. What is said in a call belongs to the chats of its agents:
/// where one of them is withheld from the reader, so is the audio, also once it is kept. One that
/// does not say whose it is goes the way of any row whose maker cannot be told.
fn reads(out: &LeftOut, kind: Kind, call: Option<&Context>) -> bool {
    if kind == Kind::Recording && call.is_none() {
        return !out.kept_from_owner();
    }
    if !out.anything() {
        return true;
    }
    let agents = call.and_then(|call| call.get("agent_ids")?.as_array());
    agents.is_some_and(|agents| {
        !agents.is_empty()
            && agents
                .iter()
                .all(|agent| agent.as_str().is_some_and(|agent| out.reads(agent)))
    })
}
pub(super) fn allow(out: &LeftOut, kind: Kind, call: Option<&Context>) -> Answer<()> {
    if reads(out, kind, call) {
        return Ok(());
    }
    if out.kept_from_owner() && kind == Kind::Recording && call.is_none() {
        let message = "Recordings are the owner's own. An agent that works for an organization \
                       may not reach them unless org_agents_reach_owner is enabled.";
        return Err(Error(
            StatusCode::FORBIDDEN,
            json!({"error": OTHER_ORG, "message": message}),
        ));
    }
    let message = "This is the audio of a call with a private agent, or of one that does not say \
                   which agents were in it. The owner can open it.";
    Err(Error(
        StatusCode::FORBIDDEN,
        json!({"error": REFUSED, "message": message}),
    ))
}
/// The ids of the recordings this reader may not have, as a JSON list.
pub(super) fn hidden(db: &Connection, out: &LeftOut) -> Answer<String> {
    let mut hidden: Vec<String> = Vec::new();
    if out.anything() || out.kept_from_owner() {
        let sql = if out.kept_from_owner() {
            "SELECT id, kind, context_json FROM recordings"
        } else {
            "SELECT id, kind, context_json FROM recordings
             WHERE kind<>'recording' OR context_json IS NOT NULL"
        };
        let mut stmt = db.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if !reads(out, row.get(1)?, context(row, 2)?.as_ref()) {
                hidden.push(row.get(0)?);
            }
        }
    }
    Ok(json!(hidden).to_string())
}

/// The app has every turn of the call confirmed as delivered, or finds that it has not.
pub(super) fn settle(r: &mut Recording, settled: bool) -> Answer<()> {
    if r.kind != Kind::Call && r.call.is_none() {
        return Err(bad("turns_settled is for the audio of a call"));
    }
    let call = r.call.get_or_insert_with(Context::new);
    call.insert(SETTLED.into(), json!(settled));
    Ok(())
}

/// `POST /recordings/{id}/keep`: the audio of a call becomes a recording like any other. For one
/// that is a recording already nothing changes, so a retry is harmless.
pub(super) async fn keep(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
) -> Answer<Json<Recording>> {
    let (kept, joined) = store::access(&app, move |app, db| {
        let mut r = store::readable(db, &id, &out)?;
        if r.kind == Kind::Recording {
            return Ok((r, false));
        }
        r.kind = Kind::Recording;
        r.updated_at_ms = app.clock.now_ms();
        let tx = db.unchecked_transaction()?;
        store::save(&tx, &r)?;
        tx.execute(
            "UPDATE recording_sessions SET kind=? WHERE recording_id=?",
            params![r.kind, r.id],
        )?;
        tx.commit()?;
        store::event(app, &r, "recording.updated");
        Ok((r, true))
    })
    .await?;
    if joined {
        crate::janitors::capture_ready(&app).await;
    }
    Ok(Json(kept))
}

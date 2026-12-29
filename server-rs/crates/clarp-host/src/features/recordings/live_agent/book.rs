//! What is kept of a live recording: its words, and what was done for the user while they spoke.
//!
//! It is kept beside the recording's session and under its id, which the finished recording has
//! too, and is deleted with either.
use super::super::{
    Answer, Error, StatusCode, calls, conflict, discard, discarded, disk, missing_session, sessions,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(in super::super) const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS live_agent(
        session_id TEXT PRIMARY KEY, enabled INTEGER NOT NULL, device_id TEXT NOT NULL,
        revision INTEGER NOT NULL, judged INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS live_segments(
        session_id TEXT NOT NULL, seq INTEGER NOT NULL, body TEXT NOT NULL,
        PRIMARY KEY (session_id, seq));
    CREATE TABLE IF NOT EXISTS live_actions(
        n INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL,
        session_id TEXT NOT NULL, body TEXT NOT NULL);
    CREATE INDEX IF NOT EXISTS live_actions_of ON live_actions(session_id, n);
    CREATE TABLE IF NOT EXISTS live_checks(
        n INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
        stage TEXT NOT NULL, body TEXT NOT NULL);
    CREATE INDEX IF NOT EXISTS live_checks_of ON live_checks(session_id, stage, n);";

/// How many checks of each model are kept for a recording: the newest. An app reads them all again
/// after every check, and one is made every few seconds. Each model has its own, so that the many
/// of the one that listens leave those of the one that acts.
const CHECKS_KEPT: u32 = 500;

/// How many characters of the newest words stand with a check, for the user to see which it was.
const EXCERPT: usize = 120;

/// A piece of the transcript that no longer changes by itself. One sent again under its number
/// takes the place of the one before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Segment {
    pub seq: u32,
    pub text: String,
    /// Where in the recording it begins and ends.
    #[serde(default)]
    pub start_ms: Option<u64>,
    #[serde(default)]
    pub end_ms: Option<u64>,
    /// Who the speech engine heard, where it tells speakers apart.
    #[serde(default)]
    pub speaker: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    /// Waits for the user's tap.
    Waiting,
    Doing,
    Applied,
    /// The phone has not answered yet.
    Queued,
    Failed,
    Dismissed,
    Undoing,
    Undone,
    /// The Host stopped while it was at it. It is not tried again.
    Unknown,
}

/// A command that takes an action back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Undo {
    #[serde(rename = "do")]
    pub what: String,
    pub params: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Action {
    pub id: String,
    #[serde(rename = "do")]
    pub what: String,
    pub params: Value,
    /// The segment it was asked for in; it stands after it in the timeline. `None` while the words
    /// that asked have not settled.
    pub segment: Option<u32>,
    pub because: String,
    pub chip: String,
    pub status: Status,
    /// Why it waits for a tap: `cannot_be_undone`, or `judged` where the model wants it asked.
    pub asks: Option<String>,
    pub undo: Option<Undo>,
    pub receipt: Value,
    pub error: Option<String>,
    pub decided_at_ms: i64,
    pub changed_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    /// The fast model, which hears every word.
    Listener,
    /// The careful one, which acts.
    Handler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    /// The listener let the words be.
    Quiet,
    /// The listener woke the other.
    Woke,
    Acted,
    /// The handler did nothing, for now or at all: its reason says which.
    Waited,
    /// The Live Agent was switched off while the handler read, and nothing it wanted was done.
    Skipped,
    /// The model gave no answer.
    Error,
}

/// One time a model was asked about the words, and what it made of them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Check {
    pub id: String,
    /// When its answer came, `latency_ms` after it was asked.
    pub at_ms: i64,
    pub latency_ms: u64,
    pub stage: Stage,
    pub outcome: Outcome,
    /// The model's own words, or the Host's where it was skipped or gave no answer.
    pub reason: String,
    /// The last segment it was shown.
    pub segment: Option<u32>,
    /// The end of the words it was shown, unsettled ones too.
    pub excerpt: Option<String>,
    pub action_ids: Vec<String>,
}

pub(super) struct Live {
    pub enabled: bool,
    pub device_id: String,
    /// Rises with every change of the words, and `judged` is where the model last read them.
    pub revision: i64,
    pub judged: i64,
    /// When the recording was saved, `None` while it runs.
    pub saved_at_ms: Option<i64>,
}

fn decode<T: serde::de::DeserializeOwned>(body: &str) -> Answer<T> {
    serde_json::from_str(body).map_err(disk)
}
fn encode(value: &impl Serialize) -> Answer<String> {
    serde_json::to_string(value).map_err(disk)
}

/// What the Host was doing when it stopped may have happened: it is said to be unknown, and is
/// never done a second time.
pub(in super::super) fn after_a_stop(db: &Connection) -> Answer<()> {
    db.execute(
        "UPDATE live_actions SET body=json_set(body, '$.status', 'unknown')
         WHERE json_extract(body, '$.status') IN ('doing', 'undoing')",
        [],
    )?;
    Ok(())
}

pub(in super::super) fn forget(db: &Connection, id: &str) -> rusqlite::Result<()> {
    for table in ["live_agent", "live_segments", "live_actions", "live_checks"] {
        db.execute(&format!("DELETE FROM {table} WHERE session_id=?"), [id])?;
    }
    Ok(())
}

pub(super) fn live(db: &Connection, id: &str) -> Answer<Live> {
    let session = sessions::load_session(db, id)?.ok_or_else(missing_session)?;
    if session.status == discard::STATUS {
        return Err(discarded());
    }
    db.query_row(
        "SELECT enabled, device_id, revision, judged FROM live_agent WHERE session_id=?",
        [id],
        |row| {
            Ok(Live {
                enabled: row.get(0)?,
                device_id: row.get(1)?,
                revision: row.get(2)?,
                judged: row.get(3)?,
                saved_at_ms: (session.status != "recording").then_some(session.updated_at_ms),
            })
        },
    )
    .optional()?
    .ok_or_else(|| {
        let why = json!({"error": "this recording has no Live Agent"});
        Error(StatusCode::NOT_FOUND, why)
    })
}

pub(super) fn switch(db: &Connection, id: &str, enabled: bool, device: &str) -> Answer<()> {
    let session = sessions::load_session(db, id)?.ok_or_else(missing_session)?;
    if session.open()?.kind == calls::Kind::Call {
        return Err(conflict(json!({"error": "a call has no Live Agent"})));
    }
    db.execute(
        "INSERT INTO live_agent VALUES(?, ?, ?, 0, 0)
         ON CONFLICT(session_id) DO UPDATE SET
            enabled=excluded.enabled, device_id=excluded.device_id",
        params![id, enabled, device],
    )?;
    Ok(())
}

/// Keeps the words of a pause. Words that came before, unchanged, change nothing.
pub(super) fn hear(db: &Connection, id: &str, heard: &[Segment]) -> Answer<Live> {
    let live = live(db, id)?;
    if !live.enabled {
        return Err(conflict(json!({"error": "the Live Agent is off"})));
    }
    let tx = db.unchecked_transaction()?;
    let last: Option<u32> = tx.query_row(
        "SELECT MAX(seq) FROM live_segments WHERE session_id=?",
        [id],
        |row| row.get(0),
    )?;
    let mut changed = false;
    for segment in heard {
        let body = encode(segment)?;
        changed |= tx.execute(
            "INSERT INTO live_segments VALUES(?, ?, ?)
             ON CONFLICT(session_id, seq) DO UPDATE SET body=excluded.body
             WHERE body<>excluded.body",
            params![id, segment.seq, body],
        )? > 0;
    }
    if changed {
        tx.execute(
            "UPDATE live_agent SET revision=revision+1 WHERE session_id=?",
            [id],
        )?;
        place(&tx, id, last)?;
    }
    tx.commit()?;
    self::live(db, id)
}

/// Gives the actions that were asked for in words that had not settled their segment: the first
/// that came after `last`, where the settled words ended when they were read.
fn place(db: &Connection, id: &str, last: Option<u32>) -> Answer<()> {
    db.execute(
        "UPDATE live_actions SET body=json_set(body, '$.segment', came.seq)
         FROM (SELECT MIN(seq) AS seq FROM live_segments WHERE session_id=?1 AND seq>?2) AS came
         WHERE session_id=?1 AND came.seq IS NOT NULL
            AND json_extract(body, '$.segment') IS NULL",
        params![id, last.map_or(-1, i64::from)],
    )?;
    Ok(())
}

pub(super) fn segments(db: &Connection, id: &str) -> Answer<Vec<Segment>> {
    db.prepare("SELECT body FROM live_segments WHERE session_id=? ORDER BY seq")?
        .query_map([id], |row| row.get::<_, String>(0))?
        .map(|body| decode(&body?))
        .collect()
}

pub(super) fn actions(db: &Connection, id: &str) -> Answer<Vec<Action>> {
    db.prepare("SELECT body FROM live_actions WHERE session_id=? ORDER BY n")?
        .query_map([id], |row| row.get::<_, String>(0))?
        .map(|body| decode(&body?))
        .collect()
}

/// Keeps what the model decided about the words up to `revision`, the last settled ones being
/// segment `last`, before any of it is done.
/// `false` where the user switched it off meanwhile: then nothing is done. Saving the recording
/// is not that: what they asked for just before still counts.
pub(super) fn decided(
    db: &Connection,
    id: &str,
    (revision, last): (i64, Option<u32>),
    actions: &[Action],
) -> Answer<bool> {
    let live = live(db, id)?;
    if !live.enabled {
        return Ok(false);
    }
    let tx = db.unchecked_transaction()?;
    for action in actions {
        tx.execute(
            "INSERT INTO live_actions(id, session_id, body) VALUES(?, ?, ?)",
            params![action.id, id, encode(action)?],
        )?;
    }
    // The words may have settled while they were read.
    place(&tx, id, last)?;
    tx.execute(
        "UPDATE live_agent SET judged=? WHERE session_id=?",
        params![revision, id],
    )?;
    tx.commit()?;
    Ok(true)
}

pub(super) fn action(db: &Connection, id: &str, action: &str) -> Answer<Action> {
    let body: Option<String> = db
        .query_row(
            "SELECT body FROM live_actions WHERE session_id=? AND id=?",
            [id, action],
            |row| row.get(0),
        )
        .optional()?;
    let missing = || Error(StatusCode::NOT_FOUND, json!({"error": "action not found"}));
    decode(&body.ok_or_else(missing)?)
}

/// Keeps a check, and lets go of the oldest beyond [`CHECKS_KEPT`]. One of a recording that was
/// thrown away meanwhile is not kept.
pub(super) fn note(db: &Connection, id: &str, check: &Check) -> Answer<()> {
    let stage = match check.stage {
        Stage::Listener => "listener",
        Stage::Handler => "handler",
    };
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO live_checks(session_id, stage, body)
         SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM live_agent WHERE session_id=?1)",
        params![id, stage, encode(check)?],
    )?;
    tx.execute(
        "DELETE FROM live_checks WHERE session_id=?1 AND stage=?2 AND n<=(
            SELECT n FROM live_checks WHERE session_id=?1 AND stage=?2
            ORDER BY n DESC LIMIT 1 OFFSET ?3)",
        params![id, stage, CHECKS_KEPT],
    )?;
    tx.commit()?;
    Ok(())
}

/// The checks of a recording, the oldest first.
pub(super) fn checks(db: &Connection, id: &str) -> Answer<Vec<Check>> {
    db.prepare("SELECT body FROM live_checks WHERE session_id=? ORDER BY n")?
        .query_map([id], |row| row.get::<_, String>(0))?
        .map(|body| decode(&body?))
        .collect()
}

/// The end of what was said, from a whole word on.
pub(super) fn excerpt(segments: &[Segment], unsettled: &str) -> Option<String> {
    let settled = segments.last().map_or("", |segment| segment.text.as_str());
    let words = one_line(&format!("{settled} {unsettled}"));
    let from = words.char_indices().rev().nth(EXCERPT).map(|(at, _)| at);
    match from {
        Some(at) => {
            let end = &words[at..];
            let end = end.split_once(' ').map_or(end, |(_, whole)| whole);
            Some(format!("…{end}"))
        }
        None => Some(words).filter(|words| !words.is_empty()),
    }
}

pub(super) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Writes an action as it is now, but for its segment, which [`place`] may have given it since it
/// was read. One whose recording was thrown away meanwhile stays gone.
pub(super) fn keep(db: &Connection, action: &Action) -> Answer<()> {
    db.execute(
        "UPDATE live_actions
         SET body=json_set(?, '$.segment', json_extract(body, '$.segment')) WHERE id=?",
        [encode(action)?, action.id.clone()],
    )?;
    Ok(())
}

/// The words in the order they were said, each action after the segment it was asked for in.
pub(super) fn timeline(segments: &[Segment], actions: &[Action]) -> Vec<Value> {
    let mut rows = Vec::with_capacity(segments.len() + actions.len());
    let entry = |kind: &str, mut row: Value| {
        row["kind"] = json!(kind);
        row
    };
    let mut left: Vec<&Action> = actions.iter().collect();
    for segment in segments {
        rows.push(entry("words", json!(segment)));
        left.retain(|action| {
            let here = action.segment == Some(segment.seq);
            if here {
                rows.push(entry("action", json!(action)));
            }
            !here
        });
    }
    rows.extend(
        left.into_iter()
            .map(|action| entry("action", json!(action))),
    );
    rows
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "book_tests.rs"]
mod tests;

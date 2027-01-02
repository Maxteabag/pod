//! What somebody wrote down of a call: an artifact of the direct message that the two and the agents
//! they let in read and search like any other. Whoever added it may correct it, and either of the two
//! deletes it with all of its versions.
use crate::recording::{span, CUT_OFF, LOST, NO_ROOM, PAUSED};
use crate::recording::{Gap, Recording};
use crate::rules::{Call, TranscriptState};
use crate::store::{self, Kept, Text};
use org_core::artifacts::TRANSCRIPT;
use org_core::events::{
    record_artifact, record_artifact_deleted, ARTIFACT_CREATED, ARTIFACT_UPDATED,
};
use org_core::people::Profile;
use org_core::{sha256_hex, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fmt::Write as _;

const SCHEMA: &str = "pod.call-transcript/1";

/// Something that one of the two said. The times count from the beginning of the recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Segment {
    speaker: String,
    start_ms: i64,
    end_ms: i64,
    language: Option<String>,
    text: String,
}

/// What somebody adds: a text as it is, or who said what and when.
#[derive(Deserialize)]
pub(crate) struct Added {
    text: Option<String>,
    segments: Option<Vec<Segment>>,
}

/// The same as it is kept, for whoever wants more than the page that people read.
#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Words {
    text: Option<String>,
    segments: Vec<Segment>,
}

impl Added {
    fn words(self, call: &Call) -> Result<Words, ApiError> {
        let invalid = |message| Err(ApiError::bad_request("invalid_transcript", message));
        let (start, end) = span(call);
        match (self.text, self.segments) {
            (Some(text), None) if !text.trim().is_empty() => Ok(Words {
                text: Some(text),
                segments: Vec::new(),
            }),
            (None, Some(mut segments)) => {
                // Whoever wrote it down may have heard the last word a little longer.
                let good = |said: &Segment| {
                    call.is_of(&said.speaker)
                        && (0..=end - start).contains(&said.start_ms)
                        && said.start_ms <= said.end_ms
                };
                if !segments.iter().all(good) {
                    return invalid(
                        "each segment has words that one of the two said during the call",
                    );
                }
                for said in &mut segments {
                    said.text = said.text.split_whitespace().collect::<Vec<_>>().join(" ");
                }
                segments.retain(|said| !said.text.is_empty());
                segments.sort_by_key(|said| (said.start_ms, said.end_ms));
                Ok(Words {
                    text: None,
                    segments,
                })
            }
            _ => invalid("a transcript has either a text or segments"),
        }
    }
}

/// The words as they were said. What means something in Markdown means nothing here.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for sign in text.chars() {
        if r"\`*_[]<>~".contains(sign) {
            plain.push('\\');
        }
        plain.push(sign);
    }
    plain
}

fn clock(ms: i64) -> String {
    let seconds = ms / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn long(ms: i64) -> String {
    let minutes = ms / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, 0) => format!("{} s", ms / 1000),
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// What a reader is told of a time of which there is no sound.
fn missing(gap: &Gap, named: &dyn Fn(&str) -> String) -> String {
    let (from, until) = (clock(gap.start_ms), clock(gap.end_ms));
    let span = if from == until {
        from
    } else {
        format!("{from}–{until}")
    };
    match (gap.reason.as_str(), &gap.speaker) {
        (PAUSED, _) => format!("_Recording paused {span}_"),
        (CUT_OFF, Some(who)) => format!("_{} was not heard {span}_", named(who)),
        (LOST, _) => format!("_What was said {span} is missing_"),
        (NO_ROOM, _) => format!("_Not recorded {span}, the server had no room_"),
        _ => format!("_The recording was interrupted {span}_"),
    }
}

/// The two of a call, by what they are called now.
struct Names([(String, String); 2]);

impl Names {
    fn of(conn: &Connection, call: &Call) -> Result<Self, ApiError> {
        let name = |user_id: &str| {
            let profile = Profile::load(conn, user_id)?;
            let name = profile.map_or_else(String::new, |profile| profile.display_name);
            Ok::<_, ApiError>((user_id.to_string(), name))
        };
        let [caller, callee] = &call.people;
        Ok(Self([name(&caller.user_id)?, name(&callee.user_id)?]))
    }

    fn get(&self, user_id: &str) -> &str {
        let found = self.0.iter().find(|(id, _)| id == user_id);
        found.map_or("", |(_, name)| name)
    }

    fn title(&self) -> String {
        let [(_, caller), (_, callee)] = &self.0;
        format!("Call between {caller} and {callee}")
    }

    fn described(&self) -> Value {
        let speakers = self.0.iter();
        speakers
            .map(|(id, name)| json!({"user_id": id, "display_name": name}))
            .collect()
    }
}

/// What people and agents read. Two spaces at the end keep each line a line of its own.
fn page(
    conn: &Connection,
    kept: &Kept,
    names: &Names,
    segments: &[Segment],
) -> Result<String, ApiError> {
    let (start, end) = span(&kept.call);
    let named = |who: &str| plain(names.get(who));
    let mut all: Vec<(i64, String)> = Vec::new();
    if segments.is_empty() {
        all.push((0, "_Nobody said anything._".to_string()));
    }
    for said in segments {
        let (name, at) = (named(&said.speaker), clock(said.start_ms));
        all.push((
            said.start_ms,
            format!("**{name}** {at}  {}", plain(&said.text)),
        ));
    }
    let gaps = kept.recording.iter().flat_map(|recording| &recording.gaps);
    all.extend(gaps.map(|gap| (gap.start_ms, missing(gap, &named))));
    all.sort_by_key(|(at, _)| *at);
    let day: String = conn.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M', ?1 / 1000, 'unixepoch')",
        [start],
        |row| row.get(0),
    )?;
    let (title, long) = (plain(&names.title()), long(end - start));
    let mut page = format!("# {title}\n{day} UTC · {long} · recorded with consent from both\n\n");
    for (_, line) in all {
        let _ = writeln!(page, "{line}  ");
    }
    Ok(page)
}

fn words(conn: &Connection, call_id: &str) -> Result<Option<Words>, ApiError> {
    let found: Option<String> = conn
        .prepare_cached("SELECT transcript_json FROM call_transcripts WHERE call_id = ?1")?
        .query_row([call_id], |row| row.get(0))
        .optional()?;
    let words = found.map(|words| serde_json::from_str(&words));
    words
        .transpose()
        .map_err(|_| ApiError::internal("a transcript cannot be read"))
}

/// Adds the text of a call, or corrects it. Says whether it is the first one.
pub(crate) fn add(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    who: &Principal,
    added: Added,
    now: i64,
) -> Result<bool, ApiError> {
    if kept.call.transcript.state == TranscriptState::Off {
        return Err(ApiError::conflict(
            "not_recorded",
            "this call was not recorded, so it gets no text",
        ));
    }
    if let Some(text) = kept
        .text
        .as_ref()
        .filter(|text| text.user_id != who.user_id)
    {
        let refusal = ApiError::conflict("transcript_exists", "this call has a text already");
        return Err(refusal.with("posted_by", text.posted_by()));
    }
    let new = added.words(&kept.call)?;
    if kept.text.is_some() && words(conn, &kept.call.id)?.as_ref() == Some(&new) {
        return Ok(false);
    }
    let names = Names::of(conn, &kept.call)?;
    let content = match &new.text {
        Some(text) => text.clone(),
        None => page(conn, kept, &names, &new.segments)?,
    };
    let sha256 = sha256_hex(content.as_bytes());
    let agent = who.by.as_ref().map(|by| by.name.as_str());
    let is_new = kept.text.is_none();
    let text = match &kept.text {
        Some(before) => Text {
            // The clock of the machine may have been set back in the meantime.
            updated_at: now.max(before.updated_at + 1),
            ..before.clone()
        },
        None => Text {
            artifact_id: format!("art_{}", uuid::Uuid::new_v4().simple()),
            user_id: who.user_id.clone(),
            agent: agent.map(str::to_string),
            updated_at: now,
        },
    };
    let call = &kept.call;
    if is_new {
        // It is as old as the call, so whoever does not see the one does not see the other.
        conn.execute(
            "INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                    owner_user_id, source_room_id, source_agent, created_at,
                                    revision, updated_at, updated_by, updated_by_agent,
                                    artifact_kind)
             VALUES (?1, ?2, '', 'text/markdown', ?3, ?4, 'room:' || ?5, ?6, ?5, ?7, ?8, 1, ?9, ?6,
                     ?7, ?10)",
            params![
                text.artifact_id,
                names.title(),
                content,
                sha256,
                call.room_id,
                text.user_id,
                agent,
                call.created_at,
                text.updated_at,
                TRANSCRIPT
            ],
        )?;
    } else {
        conn.execute(
            "UPDATE artifacts SET revision = revision + 1, content = ?2, sha256 = ?3,
                    updated_at = ?4, updated_by = owner_user_id, updated_by_agent = ?5
             WHERE id = ?1",
            params![text.artifact_id, content, sha256, text.updated_at, agent],
        )?;
    }
    let revision: i64 = conn.query_row(
        "INSERT INTO artifact_revisions (artifact_id, revision, title, summary, content_type,
                                         content, sha256, updated_at, updated_by,
                                         updated_by_agent, artifact_kind)
         SELECT id, revision, title, summary, content_type, content, sha256, updated_at, updated_by,
                updated_by_agent, artifact_kind
         FROM artifacts WHERE id = ?1 RETURNING revision",
        [&text.artifact_id],
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO call_transcripts (call_id, transcript_json) VALUES (?1, ?2)
         ON CONFLICT (call_id) DO UPDATE SET transcript_json = excluded.transcript_json",
        params![call.id, json!(new).to_string()],
    )?;
    tell(conn, state, call, &text, revision, agent)?;
    let said = json!({"room_id": call.room_id, "revision": revision});
    store::audit(
        conn,
        call,
        Some(&who.user_id),
        "call.transcript",
        &who.noting(said),
    )?;
    kept.text = Some(text);
    if is_new {
        kept.call.written_down(TranscriptState::Ready, now);
    }
    Ok(is_new)
}

/// As of anything that is made in a room, the log says neither what it is called nor a hash to know
/// it by.
fn tell(
    conn: &Connection,
    state: &AppState,
    call: &Call,
    text: &Text,
    revision: i64,
    agent: Option<&str>,
) -> Result<(), ApiError> {
    let event = json!({
        "artifact_id": text.artifact_id,
        "org_id": state.org_id,
        "revision": revision,
        "restored_from": null,
        "updated_at": text.updated_at,
        "updated_by": text.user_id,
        "updated_by_agent": agent,
        "title": null,
        "artifact_kind": null,
        "version_label": null,
        "content_type": null,
        "media_id": null,
        "sha256": null,
        "source_room_id": call.room_id,
    });
    let what = match revision {
        1 => ARTIFACT_CREATED,
        _ => ARTIFACT_UPDATED,
    };
    record_artifact(conn, what, &text.artifact_id, Some(&call.room_id), &event)
}

/// The text with all that is known of it, if there is one.
pub(crate) fn described(conn: &Connection, kept: &Kept) -> Result<Option<Value>, ApiError> {
    let call = &kept.call;
    let (Some(text), Some(words)) = (&kept.text, words(conn, &call.id)?) else {
        return Ok(None);
    };
    let posted_at: i64 = conn.query_row(
        "SELECT updated_at FROM artifact_revisions WHERE artifact_id = ?1 AND revision = 1",
        [&text.artifact_id],
        |row| row.get(0),
    )?;
    let names = Names::of(conn, call)?;
    let mut posted_by = text.posted_by();
    posted_by["display_name"] = json!(names.get(&text.user_id));
    let (start, end) = span(call);
    let gaps = kept.recording.as_ref();
    let gaps = gaps.map_or(&[][..], |Recording { gaps, .. }| gaps);
    Ok(Some(json!({
        "schema": SCHEMA,
        "call_id": call.id,
        "room_id": call.room_id,
        "artifact_id": text.artifact_id,
        "state": TranscriptState::Ready.as_str(),
        "posted_by": posted_by,
        "posted_at": posted_at,
        "updated_at": text.updated_at,
        "started_at": start,
        "duration_ms": end - start,
        "speakers": names.described(),
        "text": words.text,
        "segments": words.segments,
        "gaps": gaps,
    })))
}

/// Deletes it with its earlier versions. `None`: there is none.
pub(crate) fn delete(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    by: &Principal,
    now: i64,
) -> Result<Option<()>, ApiError> {
    let Some(text) = kept.text.take() else {
        return Ok(None);
    };
    let call = &mut kept.call;
    conn.execute("DELETE FROM artifacts WHERE id = ?1", [&text.artifact_id])?;
    conn.execute(
        "DELETE FROM call_transcripts WHERE call_id = ?1",
        [&call.id],
    )?;
    let said = json!({
        "org_id": state.org_id,
        "room_id": call.room_id,
        "artifact_id": text.artifact_id,
        "deleted_by": by.user_id,
        "ts_ms": now,
    });
    record_artifact_deleted(conn, &call.room_id, &said, call.created_at)?;
    let said = by.noting(json!({ "room_id": call.room_id }));
    store::audit(
        conn,
        call,
        Some(&by.user_id),
        "call.transcript_delete",
        &said,
    )?;
    call.written_down(TranscriptState::Deleted, now);
    Ok(Some(()))
}

//! What was said in a call, as text: an artifact of the direct message that the two and the agents
//! they let in read and search like any other, and beside it the same with its structure. Nobody
//! changes it, and either of the two deletes it with everything that it was made of.
use crate::rules::{Call, Detail, Pause, TranscriptState};
use crate::store::{self, Kept};
use org_core::events::{record_artifact, record_artifact_deleted, ARTIFACT_CREATED};
use org_core::people::Profile;
use org_core::{sha256_hex, ApiError, AppState};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::io::ErrorKind;

const KIND: &str = "call_transcript";
const SCHEMA: &str = "pod.call-transcript/1";

/// Something that somebody said. The times are those of this server's clock.
#[derive(Deserialize)]
struct Segment {
    speaker: String,
    start_ms: i64,
    end_ms: i64,
    language: Option<String>,
    text: String,
}

#[derive(Deserialize)]
struct Span {
    start_ms: i64,
    end_ms: i64,
}

/// What the transcriber hands in.
#[derive(Deserialize)]
pub(crate) struct Heard {
    segments: Vec<Segment>,
    /// The times of which there was a recording that could not be read.
    #[serde(default)]
    lost: Vec<Span>,
}

/// As a reader sees it, with times since the two were in the call.
#[derive(Serialize)]
struct Line<'a> {
    speaker: &'a str,
    start_ms: i64,
    end_ms: i64,
    language: Option<&'a str>,
    text: String,
}

/// A time of which nothing is known, and why.
#[derive(Serialize)]
struct Gap<'a> {
    start_ms: i64,
    end_ms: i64,
    reason: &'static str,
    /// Of whom, where it is not of both.
    speaker: Option<&'a str>,
}

impl Heard {
    /// Refuses what cannot have been heard: by somebody else, or while nothing was recorded.
    fn check(&self, call: &Call) -> Result<(), ApiError> {
        let recorded = |start: i64, end: i64| {
            call.windows.iter().any(|window| {
                let until = window.end.map_or(i64::MAX, |(end, _)| end);
                window.start_ms <= start && start <= end && end <= until
            })
        };
        let spoke = |who: &str| call.people.iter().any(|person| person.user_id == who);
        let good = |said: &Segment| {
            spoke(&said.speaker)
                && recorded(said.start_ms, said.end_ms)
                && !said.text.trim().is_empty()
        };
        if self.segments.iter().all(good)
            && self.lost.iter().all(|span| span.start_ms <= span.end_ms)
        {
            return Ok(());
        }
        Err(ApiError::bad_request(
            "invalid_transcript",
            "each segment has words that one of the two said while the call was recorded",
        ))
    }
}

/// The times that are missing, by when they begin.
fn gaps<'a>(call: &'a Call, lost: &[Span], (start, end): (i64, i64)) -> Vec<Gap<'a>> {
    let gap = |from: i64, until: i64, reason, speaker| Gap {
        start_ms: from.clamp(start, end) - start,
        end_ms: until.clamp(start, end) - start,
        reason,
        speaker,
    };
    let mut gaps = Vec::new();
    for (place, window) in call.windows.iter().enumerate() {
        let next = call
            .windows
            .get(place + 1)
            .map_or(end, |next| next.start_ms);
        if let Some((until, reason)) = window.end.filter(|(_, reason)| *reason != Pause::Ended) {
            gaps.push(gap(until, next, reason.as_str(), None));
        }
    }
    for away in &call.absences {
        let back = away.end_ms.unwrap_or(end);
        let recorded = call.windows.iter().any(|window| {
            let until = window.end.map_or(end, |(until, _)| until);
            window.start_ms < back && away.start_ms < until
        });
        if recorded {
            let who = Some(away.user_id.as_str());
            gaps.push(gap(away.start_ms, back, "connection_lost", who));
        }
    }
    gaps.extend(
        lost.iter()
            .map(|span| gap(span.start_ms, span.end_ms, "recording_lost", None)),
    );
    gaps.retain(|gap| gap.start_ms < gap.end_ms);
    gaps.sort_by_key(|gap| gap.start_ms);
    gaps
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

/// What people and agents read. Two spaces at the end keep each line a line of its own.
fn page(
    title: &str,
    day: &str,
    duration_ms: i64,
    lines: &[Line],
    gaps: &[Gap],
    named: &dyn Fn(&str) -> String,
) -> String {
    let mut all: Vec<(i64, String)> = Vec::new();
    if lines.is_empty() {
        all.push((0, "_Nobody said anything._".to_string()));
    }
    for Line {
        speaker,
        start_ms,
        text,
        ..
    } in lines
    {
        let (name, at) = (named(speaker), clock(*start_ms));
        all.push((*start_ms, format!("**{name}** {at}  {}", plain(text))));
    }
    for Gap {
        start_ms,
        end_ms,
        reason,
        speaker,
    } in gaps
    {
        let span = format!("{}–{}", clock(*start_ms), clock(*end_ms));
        all.push((
            *start_ms,
            match (*reason, speaker) {
                ("paused", _) => format!("_Transcription paused {span}_"),
                ("connection_lost", Some(who)) => format!("_{} was cut off {span}_", named(who)),
                ("recording_lost", _) => format!("_What was said {span} is missing_"),
                _ => format!("_Transcription was interrupted {span}_"),
            },
        ));
    }
    all.sort_by_key(|(at, _)| *at);
    let long = long(duration_ms);
    let mut page = format!(
        "# {}\n{day} UTC · {long} · transcribed with consent from both\n\n",
        plain(title)
    );
    for (_, line) in all {
        let _ = writeln!(page, "{line}  ");
    }
    page
}

/// Writes down what was said, in one go with everything that says that it is there.
pub(crate) fn publish(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    heard: Heard,
    now: i64,
) -> Result<(), ApiError> {
    let call = kept.call.clone();
    heard.check(&call)?;
    let start = call.active_at.unwrap_or(call.created_at);
    let end = call.ended_at.unwrap_or(now).max(start);
    let mut names = Vec::new();
    for person in &call.people {
        let profile = Profile::load(conn, &person.user_id)?;
        names.push(profile.map_or_else(String::new, |profile| profile.display_name));
    }
    let mut lines: Vec<Line> = heard
        .segments
        .iter()
        .map(|said| Line {
            speaker: &said.speaker,
            start_ms: said.start_ms - start,
            end_ms: said.end_ms - start,
            language: said.language.as_deref(),
            text: said.text.split_whitespace().collect::<Vec<_>>().join(" "),
        })
        .collect();
    lines.sort_by_key(|line| (line.start_ms, line.end_ms));
    let gaps = gaps(&call, &heard.lost, (start, end));
    let missing = |gap: &Gap| matches!(gap.reason, "transcriber_restarted" | "recording_lost");
    let word = if gaps.iter().any(missing) {
        TranscriptState::Partial
    } else {
        TranscriptState::Ready
    };

    let title = format!("Call between {} and {}", names[0], names[1]);
    let day: String = conn.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M', ?1 / 1000, 'unixepoch')",
        [start],
        |row| row.get(0),
    )?;
    let named = |who: &str| {
        let place = usize::from(call.caller().user_id != who);
        plain(&names[place])
    };
    let content = page(&title, &day, end - start, &lines, &gaps, &named);
    let artifact_id = format!("art_{}", uuid::Uuid::new_v4().simple());
    let engine = store::transcription(state).map(
        |scribe| json!({"model": scribe.speech.model, "locality": scribe.speech.locality.as_str()}),
    );
    let speakers = call.people.iter().zip(&names);
    let speakers =
        speakers.map(|(person, name)| json!({"user_id": person.user_id, "display_name": name}));
    let whole = json!({
        "schema": SCHEMA,
        "call_id": call.id,
        "room_id": call.room_id,
        "artifact_id": artifact_id,
        "state": word.as_str(),
        "started_at": start,
        "duration_ms": end - start,
        "speakers": speakers.collect::<Vec<_>>(),
        "segments": lines,
        "gaps": gaps,
        "engine": engine,
    });
    keep(conn, state, &call, &artifact_id, &title, &content, now)?;
    conn.execute(
        "INSERT INTO call_transcripts (call_id, transcript_json) VALUES (?1, ?2)",
        params![call.id, whole.to_string()],
    )?;
    let said = json!({"room_id": call.room_id, "state": word.as_str()});
    store::audit(conn, &call, None, "call.transcript", &said)?;
    kept.artifact_id = Some(artifact_id);
    store::becomes(conn, state, kept, (word, None), now)
}

/// The artifact. It is as old as the call, so whoever does not see the one does not see the other.
fn keep(
    conn: &Connection,
    state: &AppState,
    call: &Call,
    artifact_id: &str,
    title: &str,
    content: &str,
    now: i64,
) -> Result<(), ApiError> {
    let owner = &call.caller().user_id;
    let sha256 = sha256_hex(content.as_bytes());
    conn.execute(
        "INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                owner_user_id, source_room_id, created_at, revision, updated_at,
                                updated_by, artifact_kind)
         VALUES (?1, ?2, '', 'text/markdown', ?3, ?4, 'room:' || ?5, ?6, ?5, ?7, 1, ?8, ?6, ?9)",
        params![
            artifact_id,
            title,
            content,
            sha256,
            call.room_id,
            owner,
            call.created_at,
            now,
            KIND
        ],
    )?;
    conn.execute(
        "INSERT INTO artifact_revisions (artifact_id, revision, title, summary, content_type,
                                         content, sha256, updated_at, updated_by)
         SELECT id, revision, title, summary, content_type, content, sha256, updated_at, updated_by
         FROM artifacts WHERE id = ?1",
        [artifact_id],
    )?;
    // As of anything that is made in a room, the log says neither what it is called nor a hash to
    // know it by.
    let event = json!({
        "artifact_id": artifact_id,
        "org_id": state.org_id,
        "revision": 1,
        "updated_at": now,
        "updated_by": owner,
        "title": null,
        "content_type": null,
        "media_id": null,
        "sha256": null,
        "source_room_id": call.room_id,
    });
    record_artifact(
        conn,
        ARTIFACT_CREATED,
        artifact_id,
        Some(&call.room_id),
        &event,
    )
}

/// The transcript with its structure, if there is one.
pub(crate) fn load(conn: &Connection, call_id: &str) -> Result<Option<Value>, ApiError> {
    let found: Option<String> = conn
        .prepare_cached("SELECT transcript_json FROM call_transcripts WHERE call_id = ?1")?
        .query_row([call_id], |row| row.get(0))
        .optional()?;
    let whole = found.map(|whole| serde_json::from_str(&whole));
    whole
        .transpose()
        .map_err(|_| ApiError::internal("a transcript cannot be read"))
}

/// Deletes it, or what was to become one.
pub(crate) fn delete(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    by: &str,
    now: i64,
) -> Result<(), ApiError> {
    let (call_id, room_id) = (kept.call.id.clone(), kept.call.room_id.clone());
    if let Some(artifact_id) = kept.artifact_id.take() {
        conn.execute("DELETE FROM artifacts WHERE id = ?1", [&artifact_id])?;
        let said = json!({
            "org_id": state.org_id,
            "room_id": room_id,
            "artifact_id": artifact_id,
            "deleted_by": by,
            "ts_ms": now,
        });
        record_artifact_deleted(conn, &room_id, &said, kept.call.created_at)?;
    }
    conn.execute(
        "DELETE FROM call_transcripts WHERE call_id = ?1",
        [&call_id],
    )?;
    conn.execute("DELETE FROM call_jobs WHERE call_id = ?1", [&call_id])?;
    let said = json!({ "room_id": room_id });
    store::audit(conn, &kept.call, Some(by), "call.transcript_delete", &said)?;
    let deleted: (TranscriptState, Option<Detail>) = (TranscriptState::Deleted, None);
    store::becomes(conn, state, kept, deleted, now)
}

/// Overwrites what is left of deleted words in the log of the database. In the database itself
/// that happened with the deletion.
pub(crate) fn leave_no_trace(state: &AppState) -> Result<(), ApiError> {
    state.db.with_conn(|conn| {
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    })
}

/// Whether a directory of this name is one of a call.
pub(crate) fn is_call(name: &str) -> bool {
    let id = name.strip_prefix("call_").unwrap_or_default();
    id.len() == 32 && id.bytes().all(|sign| sign.is_ascii_hexdigit())
}

/// Deletes what was recorded of a call. What cannot be deleted now is tried again by the sweep.
pub(crate) fn forget_audio(state: &AppState, call_id: &str) {
    let Some(audio) = state.call_audio.as_ref().filter(|_| is_call(call_id)) else {
        return;
    };
    match std::fs::remove_dir_all(audio.join(call_id)) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            eprintln!("could not delete what was recorded of a call: {err}");
        }
        _ => {}
    }
}

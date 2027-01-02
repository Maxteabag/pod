//! What was recorded of a call that is over: the sound of both together, and of each of them by
//! itself. Both may have it until its time is over or one of them deletes it. What is known of it
//! stays.
use crate::consent::{words, KEPT_MS};
use crate::rules::{Call, Pause};
use org_core::{ApiError, AppState};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::path::PathBuf;

/// Why there is no sound of some time.
pub(crate) const PAUSED: &str = Pause::Paused.as_str();
/// An app that came back has to show the sign again. Nobody has to hear of that.
const SHORTEST_PAUSE_MS: i64 = 1_000;
const RESTARTED: &str = Pause::TranscriberRestarted.as_str();
pub(crate) const NO_ROOM: &str = Pause::NoRoom.as_str();
pub(crate) const CUT_OFF: &str = "connection_lost";
pub(crate) const LOST: &str = "recording_lost";

words! {
    Status {
        /// The recorder puts it together.
        Processing = "processing",
        Ready = "ready",
        Deleted = "deleted",
        /// Nothing of it could be saved.
        Failed = "failed",
    }
}

/// A time of which there is no sound, and why. It counts from when the two were in the call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Gap {
    pub start_ms: i64,
    pub end_ms: i64,
    pub reason: String,
    /// Of whom, where it is not of both.
    pub speaker: Option<String>,
}

/// What the recorder alone can know of what it has. The times are those of this server's clock.
#[derive(Default, Deserialize)]
pub(crate) struct Missing {
    /// The times that were to be recorded and of which it has nothing, or nothing it can read.
    #[serde(default)]
    lost: Vec<Span>,
    /// The times in which nothing came from somebody whose microphone was on.
    #[serde(default)]
    away: Vec<Away>,
}

#[derive(Deserialize)]
struct Span {
    start_ms: i64,
    end_ms: i64,
}

#[derive(Deserialize)]
struct Away {
    speaker: String,
    start_ms: i64,
    end_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Recording {
    pub state: Status,
    pub expires_at: i64,
    pub size_bytes: Option<u64>,
    /// `None` in one that is deleted: its time was over.
    pub deleted_by: Option<String>,
    pub gaps: Vec<Gap>,
}

impl Recording {
    /// What there is to put together of this call. `None`: nothing was recorded, or it goes on.
    pub fn of(call: &Call) -> Option<Self> {
        let ended_at = call.ended_at.filter(|_| !call.windows.is_empty())?;
        Some(Self {
            state: Status::Processing,
            expires_at: ended_at + KEPT_MS,
            size_bytes: None,
            deleted_by: None,
            gaps: gaps(call, &Missing::default()),
        })
    }

    /// Whether something of it is still there.
    pub fn is_kept(&self) -> bool {
        matches!(self.state, Status::Processing | Status::Ready)
    }

    /// What came of it. `None`: nothing of it could be saved.
    pub fn finish(&mut self, size_bytes: Option<u64>, gaps: Vec<Gap>) {
        self.size_bytes = size_bytes;
        (self.state, self.gaps) = match size_bytes {
            Some(_) => (Status::Ready, gaps),
            None => (Status::Failed, Vec::new()),
        };
    }

    /// `by`: whoever says so, if anybody does.
    pub fn delete(&mut self, by: Option<&str>) {
        self.state = Status::Deleted;
        self.size_bytes = None;
        self.deleted_by = by.map(str::to_string);
    }

    pub fn load(conn: &Connection, call_id: &str) -> Result<Option<Self>, ApiError> {
        let found = conn
            .prepare_cached(
                "SELECT state, expires_at, size_bytes, deleted_by, gaps_json FROM call_recordings
                 WHERE call_id = ?1",
            )?
            .query_row([call_id], |row| {
                let (state, gaps): (String, String) = (row.get(0)?, row.get(4)?);
                Ok(Self {
                    // One in a state that nobody here knows is not played.
                    state: Status::parse(&state).unwrap_or(Status::Failed),
                    expires_at: row.get(1)?,
                    size_bytes: row.get(2)?,
                    deleted_by: row.get(3)?,
                    gaps: serde_json::from_str(&gaps).unwrap_or_default(),
                })
            })
            .optional()?;
        Ok(found)
    }

    pub fn write(&self, conn: &Connection, call_id: &str) -> Result<(), ApiError> {
        conn.prepare_cached(
            "INSERT INTO call_recordings (call_id, state, expires_at, size_bytes, deleted_by,
                                          gaps_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (call_id) DO UPDATE SET state = excluded.state,
                 size_bytes = excluded.size_bytes, deleted_by = excluded.deleted_by,
                 gaps_json = excluded.gaps_json",
        )?
        .execute(params![
            call_id,
            self.state.as_str(),
            self.expires_at,
            self.size_bytes,
            self.deleted_by,
            json!(self.gaps).to_string()
        ])?;
        Ok(())
    }

    /// As both of them read it.
    pub fn described(&self) -> Value {
        json!({
            "state": self.state.as_str(),
            "expires_at": self.expires_at,
            "size_bytes": self.size_bytes,
            "deleted_by": self.deleted_by,
            "gaps": self.gaps,
        })
    }
}

/// From when to when the two were in the call, which is as long as its recording.
pub(crate) fn span(call: &Call) -> (i64, i64) {
    let start = call.active_at.unwrap_or(call.created_at);
    (start, call.ended_at.unwrap_or(start).max(start))
}

/// When somebody was cut off while the call was recorded.
fn cut_off<'a>(
    call: &'a Call,
    missing: &'a Missing,
    end: i64,
) -> impl Iterator<Item = (&'a str, i64, i64)> {
    let seen = call.absences.iter().map(move |away| {
        let back = away.end_ms.unwrap_or(end);
        (away.user_id.as_str(), away.start_ms, back)
    });
    let noticed = missing.away.iter().filter(|away| call.is_of(&away.speaker));
    let noticed = noticed.map(|away| (away.speaker.as_str(), away.start_ms, away.end_ms));
    seen.chain(noticed).filter(move |&(_, from, until)| {
        call.windows.iter().any(|window| {
            let stopped = window.end.map_or(end, |(stopped, _)| stopped);
            window.start_ms < until && from < stopped
        })
    })
}

/// Makes one of what is one time for a reader. The media server notices late that somebody was cut
/// off, and the recorder at once. Of a recorder that is gone, the server knows only since when it
/// does not answer, and the next one knows since when nothing was recorded.
fn joined(mut gaps: Vec<Gap>) -> Vec<Gap> {
    let is_pause = |gap: &Gap| gap.reason == PAUSED;
    gaps.sort_by(|a, b| (&a.speaker, a.start_ms).cmp(&(&b.speaker, b.start_ms)));
    let mut joined: Vec<Gap> = Vec::new();
    for gap in gaps {
        match joined.last_mut() {
            Some(last)
                if last.speaker == gap.speaker
                    && gap.start_ms <= last.end_ms
                    && is_pause(last) == is_pause(&gap) =>
            {
                last.end_ms = last.end_ms.max(gap.end_ms);
                if matches!(gap.reason.as_str(), RESTARTED | NO_ROOM) {
                    last.reason = gap.reason;
                }
            }
            _ => joined.push(gap),
        }
    }
    joined.sort_by_key(|gap| gap.start_ms);
    joined
}

/// The times that are missing in a call that is over, by when they begin. Before it was recorded
/// for the first time nothing is missing.
pub(crate) fn gaps(call: &Call, missing: &Missing) -> Vec<Gap> {
    let (start, end) = span(call);
    let gap = |from: i64, until: i64, reason: &str, speaker: Option<&str>| Gap {
        start_ms: from.clamp(start, end) - start,
        end_ms: until.clamp(start, end) - start,
        reason: reason.to_string(),
        speaker: speaker.map(str::to_string),
    };
    let mut gaps = Vec::new();
    for (place, window) in call.windows.iter().enumerate() {
        let next = call.windows.get(place + 1);
        let next = next.map_or(end, |next| next.start_ms);
        if let Some((until, reason)) = window.end.filter(|(_, reason)| *reason != Pause::Ended) {
            gaps.push(gap(until, next, reason.as_str(), None));
        }
    }
    let cut_off = cut_off(call, missing, end);
    gaps.extend(cut_off.map(|(who, from, until)| gap(from, until, CUT_OFF, Some(who))));
    let lost = missing.lost.iter();
    gaps.extend(lost.map(|span| gap(span.start_ms, span.end_ms, LOST, None)));
    let shortest = |gap: &Gap| match gap.reason.as_str() {
        PAUSED => SHORTEST_PAUSE_MS,
        _ => 1,
    };
    gaps.retain(|gap| gap.end_ms - gap.start_ms >= shortest(gap));
    joined(gaps)
}

/// Whether a directory of this name is one of a call.
pub(crate) fn is_call(name: &str) -> bool {
    let id = name.strip_prefix("call_").unwrap_or_default();
    id.len() == 32 && id.bytes().all(|sign| sign.is_ascii_hexdigit())
}

/// Where the recorder keeps what it has of this call.
fn directory(state: &AppState, call_id: &str) -> Option<PathBuf> {
    let audio = state.call_audio.as_ref()?;
    is_call(call_id).then(|| audio.join(call_id))
}

/// The file with both of them, or with this one alone.
pub(crate) fn file(state: &AppState, call_id: &str, speaker: Option<&str>) -> Option<PathBuf> {
    let name = format!("{}.flac", speaker.unwrap_or("call"));
    directory(state, call_id).map(|dir| dir.join(name))
}

/// How much there is to play of both, if the recorder has put away all that they are to have.
pub(crate) fn size(state: &AppState, call: &Call) -> Option<u64> {
    let size = |speaker: Option<&str>| {
        let found = std::fs::metadata(file(state, &call.id, speaker)?).ok()?;
        Some(found.len()).filter(|bytes| found.is_file() && *bytes > 0)
    };
    let people = call.people.iter();
    let each = people.map(|person| size(Some(&person.user_id)));
    each.collect::<Option<Vec<_>>>().and_then(|_| size(None))
}

/// Whether there is room to put all of these together. The files of both and of each take at most
/// twice what is there until then.
pub(crate) fn fit(state: &AppState, calls: &[String]) -> bool {
    let dirs = calls.iter().filter_map(|call_id| directory(state, call_id));
    let found = dirs.filter_map(|dir| std::fs::read_dir(dir).ok());
    let mut bytes = 0;
    for part in found.flatten().flatten() {
        // What a run that died had begun is deleted before anything is written.
        let is_begun = part.path().extension().is_some_and(|kind| kind == "new");
        if let (false, Ok(part)) = (is_begun, part.metadata()) {
            bytes += 2 * part.len();
        }
    }
    let room = state.room_for_calls();
    room.is_none_or(|room| room.fits_begun(bytes))
}

/// Takes what was recorded off the disk. What cannot be deleted now is tried again by the sweep.
pub(crate) fn forget(state: &AppState, call_id: &str) {
    let Some(dir) = directory(state, call_id) else {
        return;
    };
    match std::fs::remove_dir_all(dir) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            eprintln!("could not delete what was recorded of a call: {err}");
        }
        _ => {}
    }
}

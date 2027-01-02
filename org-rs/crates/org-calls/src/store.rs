//! Calls as they are written down, and what goes with a change of one: who hears of it, whose phone
//! rings, what the recorder has to do, and what is left to do at the media server.
use crate::consent::{self, words, Answer, Consent, Rule, Said, Setting, Source, Terms};
use crate::recording::{Recording, Status};
use crate::rules::*;
use crate::token::scribe_identity;
use crate::watch::complain_of;
use org_core::calls::Recorder;
use org_core::events::record_call_updated;
use org_core::media::Room;
use org_core::people::Profile;
use org_core::{get_meta_conn, push, record_audit, set_meta_conn, ApiError, AppState, OrgPolicy};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};

/// How long the recorder has a job without saying that it is still there.
pub(crate) const LEASE_MS: i64 = 10_000;

/// What a call of an hour takes up before it is packed, each of the two by itself and both
/// together: 32,000 bytes a second each.
const AN_HOUR: u64 = 3 * 32_000 * 3_600;
/// Where it is noted why the recorder cannot write anything down. It holds until the recorder says
/// something else.
const FAULT: &str = "calls_fault";
/// There is no service that hears what was said, so it never leaves the organization by itself.
pub const LOCALITY: &str = "local";

words! {
    /// What the recorder has to do, as the database has it.
    Phase { Capture = "capture", Assemble = "transcribe" }
}

words! {
    /// Why the recorder cannot write down what it would hear.
    Fault { NoRoom = "no_room", Failed = "failed" }
}

/// What somebody has written down of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Text {
    pub artifact_id: String,
    /// Whoever added it.
    pub user_id: String,
    /// The agent of theirs that did it for them.
    pub agent: Option<String>,
    pub updated_at: i64,
}

impl Text {
    pub fn posted_by(&self) -> Value {
        json!({"user_id": self.user_id, "agent_name": self.agent})
    }
}

/// A call, and what is known of it beside the rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub call: Call,
    pub revision: i64,
    /// The agent of the caller that asked an app of theirs to call. `None`: they did it themselves.
    pub started_by_agent: Option<String>,
    pub recording: Option<Recording>,
    pub text: Option<Text>,
}

/// What is left to do at the media server. It is done once the change is written down, and what
/// does not succeed is found again by whoever looks after the calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Errand {
    /// It has no room for a call that goes on.
    Open(String),
    Close(String),
    Remove(String, String),
}

impl Kept {
    /// How it is at the time `now`, as whoever looks after the calls will write it down.
    pub fn now(&self, now: i64) -> Self {
        let mut later = self.clone();
        later.call.tick(now);
        later.record(now);
        if later != *self {
            later.revision += 1;
        }
        later
    }

    /// Of a call that is over there is a recording, until its time is over too.
    fn record(&mut self, now: i64) {
        if self.recording.is_none() {
            self.recording = Recording::of(&self.call);
        }
        if let Some(recording) = &mut self.recording {
            if recording.is_kept() && now >= recording.expires_at {
                recording.delete(None);
            }
        }
    }

    pub fn recording_is(&self, status: Status) -> bool {
        let recording = self.recording.as_ref();
        recording.is_some_and(|recording| recording.state == status)
    }
}

fn unknown(what: &str) -> ApiError {
    ApiError::internal(format!(
        "a call has a {what} that this server does not know"
    ))
}

const COLUMNS: &str = "id, room_id, media, state, end_reason, silent, created_at, expires_at,
    answered_at, active_at, ended_at, transcript_state, transcript_detail, transcript_since,
    transcript_artifact_id, revision, sfu_lost_at, caller_user_id, callee_user_id,
    started_by_agent";

struct Written {
    words: [Option<String>; 5],
    call: Call,
    revision: i64,
    artifact_id: Option<String>,
    started_by_agent: Option<String>,
}

/// The list of words in the table is older than the recordings that somebody plays, and a call from
/// before them may still have another word.
fn transcript_state(word: &str) -> Option<TranscriptState> {
    match word {
        "processing" => Some(TranscriptState::NoText),
        "partial" => Some(TranscriptState::Ready),
        "failed" => Some(TranscriptState::Off),
        word => TranscriptState::parse(word),
    }
}

fn in_the_table(state: TranscriptState) -> &'static str {
    match state {
        TranscriptState::NoText => "processing",
        state => state.as_str(),
    }
}

fn written(row: &Row<'_>) -> rusqlite::Result<Written> {
    let [caller, callee]: [String; 2] = [row.get(17)?, row.get(18)?];
    let mut call = Call::new(
        &row.get::<_, String>(0)?,
        &row.get::<_, String>(1)?,
        Media::Audio,
        (&caller, ""),
        &callee,
        row.get(6)?,
    );
    call.silent = row.get(5)?;
    call.expires_at = row.get(7)?;
    call.answered_at = row.get(8)?;
    call.active_at = row.get(9)?;
    call.ended_at = row.get(10)?;
    call.transcript.since = row.get(13)?;
    call.lost_at = row.get(16)?;
    Ok(Written {
        words: [
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(11)?,
            row.get(12)?,
        ],
        call,
        artifact_id: row.get(14)?,
        revision: row.get(15)?,
        started_by_agent: row.get(19)?,
    })
}

/// The word in its meaning. `None` stays, and one that is not known is a mistake: the table has a
/// list of them.
fn meant<T>(
    word: Option<&str>,
    parse: impl Fn(&str) -> Option<T>,
    what: &str,
) -> Result<Option<T>, ApiError> {
    word.map(|word| parse(word).ok_or_else(|| unknown(what)))
        .transpose()
}

fn person(conn: &Connection, call_id: &str, user_id: &str) -> Result<Person, ApiError> {
    type Said = (String, Option<String>, Option<i64>, Option<String>);
    let (mut person, said): (Person, Said) = conn
        .prepare_cached(
            "SELECT device_id, joined_at, left_at, consent_at, sign_shown,
                    consent, consent_source, consent_text_version, consent_locality
             FROM call_people WHERE call_id = ?1 AND user_id = ?2",
        )?
        .query_row([call_id, user_id], |row| {
            let person = Person {
                user_id: user_id.to_string(),
                device_id: row.get(0)?,
                joined_at: row.get(1)?,
                left_at: row.get(2)?,
                consent: Consent::Unasked,
                consent_at: row.get(3)?,
                sign_shown: row.get(4)?,
            };
            Ok((person, (row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?)))
        })?;
    let (consent, source, text_version, locality) = said;
    person.consent = match consent.as_str() {
        "unasked" => Consent::Unasked,
        "no" => Consent::No,
        "withdrawn" => Consent::Withdrawn,
        // One without the terms it was given to is none, and so is one from somewhere that only a
        // later version knows.
        _ => {
            let source = source.as_deref().and_then(Source::parse);
            match (source, terms(text_version, &locality)) {
                (Some(source), Some(terms)) => Consent::Yes { source, terms },
                _ => Consent::Unasked,
            }
        }
    };
    Ok(person)
}

/// What they had before them. Where no locality is written down, nothing was recorded here, and so
/// there was nothing to agree to.
fn terms(text_version: Option<i64>, locality: &Option<String>) -> Option<Terms> {
    let text_version = text_version.filter(|_| locality.is_some())?;
    Some(Terms { text_version })
}

fn windows(conn: &Connection, call_id: &str) -> Result<Vec<Window>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT start_ms, end_ms, reason FROM call_windows WHERE call_id = ?1 ORDER BY start_ms",
    )?;
    let found = stmt.query_map([call_id], |row| {
        let end: Option<i64> = row.get(1)?;
        let reason: Option<String> = row.get(2)?;
        // Whatever a later version calls it, nothing was recorded until the next one begins.
        let reason = reason.as_deref().and_then(Pause::parse);
        Ok(Window {
            start_ms: row.get(0)?,
            end: end.map(|end| (end, reason.unwrap_or(Pause::Paused))),
        })
    })?;
    Ok(found.collect::<Result<_, _>>()?)
}

fn absences(conn: &Connection, call_id: &str) -> Result<Vec<Absence>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT user_id, start_ms, end_ms FROM call_absences WHERE call_id = ?1 ORDER BY start_ms",
    )?;
    let found = stmt.query_map([call_id], |row| {
        Ok(Absence {
            user_id: row.get(0)?,
            start_ms: row.get(1)?,
            end_ms: row.get(2)?,
        })
    })?;
    Ok(found.collect::<Result<_, _>>()?)
}

fn text(conn: &Connection, artifact_id: String) -> Result<Option<Text>, ApiError> {
    let found = conn
        .prepare_cached(
            "SELECT owner_user_id, source_agent, updated_at FROM artifacts WHERE id = ?1",
        )?
        .query_row([&artifact_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    Ok(found.map(|(user_id, agent, updated_at)| Text {
        artifact_id,
        user_id,
        agent,
        updated_at,
    }))
}

/// The calls that this asks for. `of` is the end of the statement.
fn select(
    conn: &Connection,
    of: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<Kept>, ApiError> {
    let mut stmt = conn.prepare_cached(&format!("SELECT {COLUMNS} FROM calls {of}"))?;
    let rows = stmt.query_map(values, written)?;
    let mut found = Vec::new();
    for row in rows {
        let Written {
            words: [media, state, reason, transcript, detail],
            mut call,
            revision,
            artifact_id,
            started_by_agent,
        } = row?;
        call.media = meant(media.as_deref(), Media::parse, "medium")?.unwrap_or(call.media);
        call.state = meant(state.as_deref(), State::parse, "state")?.unwrap_or(call.state);
        // A later version may have another, and the call is as good without it.
        call.reason = reason.as_deref().and_then(Reason::parse);
        let state = meant(transcript.as_deref(), transcript_state, "transcript")?;
        call.transcript.state = state.unwrap_or(TranscriptState::Off);
        call.transcript.detail = detail.as_deref().and_then(Detail::parse);
        call.people = [
            person(conn, &call.id, &call.caller().user_id)?,
            person(conn, &call.id, &call.callee().user_id)?,
        ];
        call.windows = windows(conn, &call.id)?;
        call.absences = absences(conn, &call.id)?;
        found.push(Kept {
            recording: Recording::load(conn, &call.id)?,
            text: artifact_id.map_or(Ok(None), |id| text(conn, id))?,
            call,
            revision,
            started_by_agent,
        });
    }
    Ok(found)
}

pub(crate) fn find(conn: &Connection, call_id: &str) -> Result<Option<Kept>, ApiError> {
    Ok(select(conn, "WHERE id = ?1", [call_id])?.pop())
}

pub(crate) fn exists(conn: &Connection, call_id: &str) -> Result<bool, ApiError> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM calls WHERE id = ?1")?
        .exists([call_id])?)
}

/// The calls of this room from the latest on, before this moment.
pub(crate) fn history(
    conn: &Connection,
    room_id: &str,
    (since, before): (i64, i64),
    limit: usize,
) -> Result<Vec<Kept>, ApiError> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let of = "WHERE room_id = ?1 AND created_at >= ?2 AND created_at < ?3
              ORDER BY created_at DESC, id DESC LIMIT ?4";
    select(conn, of, params![room_id, since, before, limit])
}

const UNDER_WAY: &str = "state IN ('ringing', 'connecting', 'active')";

/// Does this inside a transaction as if it had one of its own: of what fails nothing is left, and
/// whatever else is done stands.
pub(crate) fn apart<T>(
    conn: &Connection,
    act: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    conn.execute_batch("SAVEPOINT apart")?;
    let done = act();
    conn.execute_batch(match &done {
        Ok(_) => "RELEASE apart",
        Err(_) => "ROLLBACK TO apart; RELEASE apart",
    })?;
    done
}

/// Does this with each call that goes on. One that cannot be read holds up no other.
pub(crate) fn each_under_way(
    conn: &Connection,
    mut act: impl FnMut(&mut Kept) -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    let mut stmt = conn.prepare_cached(&format!("SELECT id FROM calls WHERE {UNDER_WAY}"))?;
    let calls = stmt.query_map([], |row| row.get(0))?;
    for call_id in calls.collect::<Result<Vec<String>, _>>()? {
        let done = apart(conn, || match find(conn, &call_id)? {
            Some(mut kept) => act(&mut kept),
            None => Ok(()),
        });
        if let Err(err) = done {
            complain_of(&err);
        }
    }
    Ok(())
}

/// Those that this person is part of, whether they have answered or not.
pub(crate) fn of_person(conn: &Connection, user_id: &str) -> Result<Vec<Kept>, ApiError> {
    let of = format!("WHERE {UNDER_WAY} AND ?1 IN (caller_user_id, callee_user_id)");
    select(conn, &of, [user_id])
}

pub(crate) fn in_room(conn: &Connection, room_id: &str) -> Result<Option<Kept>, ApiError> {
    let of = format!("WHERE {UNDER_WAY} AND room_id = ?1");
    Ok(select(conn, &of, [room_id])?.pop())
}

pub(crate) fn by_nonce(
    conn: &Connection,
    user_id: &str,
    nonce: &str,
) -> Result<Option<Kept>, ApiError> {
    let of = "WHERE caller_user_id = ?1 AND client_nonce = ?2";
    Ok(select(conn, of, [user_id, nonce])?.pop())
}

pub(crate) fn recorder(state: &AppState) -> Option<&Recorder> {
    state.calls.as_ref()?.recorder.as_ref()
}

/// What somebody who chooses something now has before them. `None`: nothing is recorded here.
pub fn current_terms(state: &AppState) -> Option<Terms> {
    recorder(state).map(|_| Terms::CURRENT)
}

/// Why no call is recorded, if none is.
pub(crate) fn unrecorded(
    conn: &Connection,
    state: &AppState,
) -> Result<Option<&'static str>, ApiError> {
    if recorder(state).is_none() {
        return Ok(Some("not_configured"));
    }
    let policy = get_meta_conn(conn, "org_policy")?;
    let policy = policy.map(|raw| serde_json::from_str::<OrgPolicy>(&raw));
    // One that cannot be read may say anything, and so it says no.
    let is_on = policy.is_none_or(|policy| policy.is_ok_and(|policy| policy.records_calls()));
    Ok((!is_on).then_some("turned_off"))
}

/// What somebody agrees to whose calls are to be recorded. `None`: none is, as things are.
pub fn offered(conn: &Connection, state: &AppState) -> Result<Option<Terms>, ApiError> {
    let is_off = unrecorded(conn, state)?.is_some();
    Ok(current_terms(state).filter(|_| !is_off))
}

/// The latest answer of a person to the question itself, and what they had before them then.
pub(crate) struct Standing {
    /// `None`: it was made void, and they have not answered since.
    pub answer: Option<Answer>,
    pub text_version: i64,
    terms: Option<Terms>,
    pub answered_at: i64,
}

impl Standing {
    fn said(&self) -> Option<Said<Answer>> {
        Some(Said {
            what: self.answer?,
            terms: self.terms,
        })
    }

    pub fn counts(&self, current: Terms) -> bool {
        self.said().is_some_and(|said| said.counts(current))
    }
}

pub(crate) fn standing(conn: &Connection, user_id: &str) -> Result<Option<Standing>, ApiError> {
    let found = conn
        .prepare_cached(
            "SELECT answer, text_version, locality, answered_at FROM transcription_consents
             WHERE user_id = ?1 ORDER BY id DESC LIMIT 1",
        )?
        .query_row([user_id], |row| {
            let answer: Option<String> = row.get(0)?;
            let text_version = row.get(1)?;
            let locality: Option<String> = row.get(2)?;
            Ok(Standing {
                answer: answer.as_deref().and_then(Answer::parse),
                text_version,
                terms: terms(Some(text_version), &locality),
                answered_at: row.get(3)?,
            })
        })
        .optional()?;
    Ok(found)
}

fn rule(conn: &Connection, call: &Call, user_id: &str, current: Terms) -> Result<Rule, ApiError> {
    let standing = standing(conn, user_id)?.and_then(|standing| standing.said());
    let chat: Option<(String, Option<i64>, Option<String>)> = conn
        .prepare_cached(
            "SELECT transcribe, transcribe_text_version, transcribe_locality FROM room_prefs
             WHERE room_id = ?1 AND user_id = ?2",
        )?
        .query_row([&call.room_id, user_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    let chat = match &chat {
        Some((word, text_version, locality)) => Said {
            // A word that nobody here knows is no yes.
            what: Setting::parse(word).unwrap_or(Setting::Never),
            terms: terms(*text_version, locality),
        },
        None => Said {
            what: Setting::Default,
            terms: None,
        },
    };
    Ok(consent::rule(standing, chat, current))
}

fn scribe(conn: &Connection, call_id: &str, now: i64) -> Result<Scribe, ApiError> {
    let found: Option<(bool, i64)> = conn
        .prepare_cached(
            "SELECT ready, lease_until FROM call_jobs WHERE call_id = ?1 AND phase = 'capture'",
        )?
        .query_row([call_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(match found {
        Some((true, lease_until)) if lease_until > now => Scribe::Ready,
        Some((true, lease_until)) => Scribe::Away(Some(lease_until)),
        _ => Scribe::Away(None),
    })
}

/// What the recorder said last of whether it can write anything down. `None`: it can.
pub(crate) fn fault(conn: &Connection) -> Result<Option<Fault>, ApiError> {
    let said = get_meta_conn(conn, FAULT)?;
    Ok(said.as_deref().and_then(Fault::parse))
}

pub(crate) fn set_fault(conn: &Connection, fault: Option<Fault>) -> Result<(), ApiError> {
    set_meta_conn(conn, FAULT, fault.map_or("", Fault::as_str))
}

/// Recordings leave the disk as much room as the files of the members do. Without it the database
/// could not write anything down either.
fn keeps(conn: &Connection, state: &AppState) -> Result<Keeps, ApiError> {
    Ok(match (fault(conn)?, state.room_for_calls()) {
        (Some(Fault::Failed), _) => Keeps::Broken,
        (Some(Fault::NoRoom), _) => Keeps::Nothing,
        (None, Some(room)) if !room.has(0) => Keeps::Nothing,
        (None, Some(room)) if !may_begin(&room) => Keeps::Begun,
        (None, _) => Keeps::All,
    })
}

/// Whether a recording begins where there is so much room.
pub(crate) fn may_begin(room: &Room) -> bool {
    room.has(AN_HOUR)
}

pub(crate) fn around(
    conn: &Connection,
    state: &AppState,
    call: &Call,
    now: i64,
) -> Result<Around, ApiError> {
    let people = [&call.caller().user_id, &call.callee().user_id];
    let terms = offered(conn, state)?;
    let rules = match terms {
        Some(terms) => [
            rule(conn, call, people[0], terms)?,
            rule(conn, call, people[1], terms)?,
        ],
        None => [Rule::Unanswered; 2],
    };
    Ok(Around {
        rules,
        terms,
        scribe: scribe(conn, &call.id, now)?,
        keeps: keeps(conn, state)?,
    })
}

/// What one of the two, or the server, does to a call.
type Act<'a> = &'a mut dyn FnMut(&mut Call, &Around) -> Result<(), Refusal>;

/// Does it, brings the rest in line, and writes down what came of it, in the transaction of the
/// caller.
pub(crate) fn change(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    now: i64,
    act: Act<'_>,
) -> Result<Vec<Errand>, ApiError> {
    let before = kept.clone();
    kept.call.tick(now);
    let around = around(conn, state, &kept.call, now)?;
    act(&mut kept.call, &around).map_err(refused)?;
    kept.call.settle(&around, now);
    kept.record(now);
    save(conn, state, &before, kept, now)
}

/// Changes what is left of a call once it is over: its recording, or its text.
pub(crate) fn change_after<T>(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    now: i64,
    act: impl FnOnce(&mut Kept) -> Result<T, ApiError>,
) -> Result<(T, Vec<Errand>), ApiError> {
    let before = kept.clone();
    kept.call.tick(now);
    kept.record(now);
    let done = act(kept)?;
    Ok((done, save(conn, state, &before, kept, now)?))
}

/// Looks at a call again, for something that it hangs on may have changed.
pub(crate) fn look_again(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    now: i64,
) -> Result<Vec<Errand>, ApiError> {
    change(conn, state, kept, now, &mut |_, _| Ok(()))
}

/// Whoever agrees has to have been shown what to.
pub(crate) fn consent_outdated() -> ApiError {
    ApiError::conflict(
        "consent_text_outdated",
        "another text is current; show that one and ask again",
    )
}

pub(crate) fn refused(refusal: Refusal) -> ApiError {
    let (code, message) = match refusal {
        Refusal::Over => ("call_over", "this call is over"),
        Refusal::Elsewhere => ("answered_elsewhere", "another device is in this call"),
        Refusal::OwnCall => ("own_call", "the other person answers this call"),
        Refusal::NotAnswered => ("not_answered", "answer the call first"),
        Refusal::ConsentUnanswered => (
            "consent_unanswered",
            "say once what you want of the recording of calls, before you agree to it in one",
        ),
        Refusal::ConsentOutdated => return consent_outdated(),
        Refusal::TranscriptionOff => (
            "transcription_off",
            "you have turned the recording of your calls off",
        ),
        Refusal::TranscriptionUnavailable => {
            ("transcription_unavailable", "calls are not recorded here")
        }
    };
    ApiError::conflict(code, message)
}

/// Writes a new call down, and has it ring.
pub(crate) fn begin(
    conn: &Connection,
    state: &AppState,
    call: Call,
    started_by_agent: Option<String>,
    nonce: &str,
    now: i64,
) -> Result<Kept, ApiError> {
    conn.execute(
        "INSERT INTO calls (id, room_id, caller_user_id, callee_user_id, media, state,
                            client_nonce, silent, created_at, expires_at, transcript_since,
                            checked_at, started_by_agent)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?9, ?9, ?11)",
        params![
            call.id,
            call.room_id,
            call.caller().user_id,
            call.callee().user_id,
            call.media.as_str(),
            call.state.as_str(),
            nonce,
            call.silent,
            call.created_at,
            call.expires_at,
            started_by_agent
        ],
    )?;
    for person in &call.people {
        write_person(conn, &call.id, person)?;
    }
    let mut said = json!({"room_id": call.room_id, "media": call.media.as_str()});
    if let Some(agent) = &started_by_agent {
        said["by_agent"] = json!(agent);
    }
    audit(
        conn,
        &call,
        Some(&call.caller().user_id),
        "call.start",
        &said,
    )?;
    if !call.silent {
        push::call_changed(conn, &call.id, &call.callee().user_id, 1, now)?;
    }
    let kept = Kept {
        call,
        revision: 1,
        started_by_agent,
        recording: None,
        text: None,
    };
    tell(conn, &state.org_id, &kept, false)?;
    Ok(kept)
}

/// Who, when and that it was. What anybody said, and whether they agreed to being recorded, is not
/// for those who read this log.
pub(crate) fn audit(
    conn: &Connection,
    call: &Call,
    who: Option<&str>,
    action: &str,
    said: &Value,
) -> Result<(), ApiError> {
    record_audit(
        conn,
        who,
        action,
        &format!("call:{}", call.id),
        "success",
        said,
    )?;
    Ok(())
}

fn write_person(conn: &Connection, call_id: &str, person: &Person) -> Result<(), ApiError> {
    let yes = match person.consent {
        Consent::Yes { source, terms } => Some((source, terms)),
        _ => None,
    };
    conn.prepare_cached(
        "INSERT INTO call_people (call_id, user_id, device_id, joined_at, left_at, consent,
                                  consent_at, consent_source, consent_text_version,
                                  consent_locality, sign_shown)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT (call_id, user_id) DO UPDATE SET
             device_id = excluded.device_id, joined_at = excluded.joined_at,
             left_at = excluded.left_at, consent = excluded.consent,
             consent_at = excluded.consent_at, consent_source = excluded.consent_source,
             consent_text_version = excluded.consent_text_version,
             consent_locality = excluded.consent_locality, sign_shown = excluded.sign_shown",
    )?
    .execute(params![
        call_id,
        person.user_id,
        person.device_id,
        person.joined_at,
        person.left_at,
        person.consent.as_str(),
        person.consent_at,
        yes.map(|(source, _)| source.as_str()),
        yes.map(|(_, terms)| terms.text_version),
        yes.map(|_| LOCALITY),
        person.sign_shown
    ])?;
    Ok(())
}

fn save(
    conn: &Connection,
    state: &AppState,
    was: &Kept,
    kept: &mut Kept,
    now: i64,
) -> Result<Vec<Errand>, ApiError> {
    if was == kept {
        return Ok(Vec::new());
    }
    kept.revision += 1;
    let (before, call) = (&was.call, &kept.call);
    conn.prepare_cached(
        "UPDATE calls SET state = ?2, end_reason = coalesce(?3, end_reason), answered_at = ?4,
                active_at = ?5,
                ended_at = ?6, transcript_state = ?7, transcript_detail = ?8,
                transcript_since = ?9, transcript_artifact_id = ?10, revision = ?11,
                sfu_lost_at = ?12
         WHERE id = ?1",
    )?
    .execute(params![
        call.id,
        call.state.as_str(),
        call.reason.map(Reason::as_str),
        call.answered_at,
        call.active_at,
        call.ended_at,
        in_the_table(call.transcript.state),
        call.transcript.detail.map(Detail::as_str),
        call.transcript.since,
        kept.text.as_ref().map(|text| &text.artifact_id),
        kept.revision,
        call.lost_at
    ])?;
    for (person, was) in call.people.iter().zip(&before.people) {
        if person != was {
            write_person(conn, &call.id, person)?;
        }
    }
    for window in call
        .windows
        .iter()
        .filter(|now| !before.windows.contains(now))
    {
        conn.prepare_cached(
            "INSERT INTO call_windows (call_id, start_ms, end_ms, reason, locality)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (call_id, start_ms) DO UPDATE SET end_ms = excluded.end_ms,
                 reason = excluded.reason",
        )?
        .execute(params![
            call.id,
            window.start_ms,
            window.end.map(|(end, _)| end),
            window.end.map(|(_, reason)| reason.as_str()),
            LOCALITY
        ])?;
    }
    if call.absences != before.absences {
        conn.prepare_cached("DELETE FROM call_absences WHERE call_id = ?1")?
            .execute([&call.id])?;
        for away in &call.absences {
            conn.prepare_cached(
                "INSERT INTO call_absences (call_id, user_id, start_ms, end_ms)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![call.id, away.user_id, away.start_ms, away.end_ms])?;
        }
    }
    let recording = kept.recording.as_ref();
    if let Some(recording) = recording.filter(|_| was.recording != kept.recording) {
        recording.write(conn, &call.id)?;
        if recording.state == Status::Deleted && recording.deleted_by.is_none() {
            let said = json!({ "room_id": call.room_id });
            audit(conn, call, None, "call.recording_delete", &said)?;
        }
    }
    let mut errands: Vec<Errand> = employ(conn, was, kept, now)?.into_iter().collect();
    if call.state.is_over() && !before.state.is_over() {
        errands.push(Errand::Close(call.id.clone()));
        let said = json!({
            "room_id": call.room_id,
            "state": call.state.as_str(),
            "reason": call.reason.map(Reason::as_str),
        });
        audit(conn, call, None, "call.end", &said)?;
        // One whose phone rang is to know that they missed it. Of any other end the ring that is
        // still under way is taken back, for there is nothing left to say.
        push::call_changed(conn, &call.id, &call.callee().user_id, kept.revision, now)?;
    }
    // A Host hears of a call once there is something to play or to read.
    let has_sound = kept.recording_is(Status::Ready) && !was.recording_is(Status::Ready);
    let to_play = has_sound && call.transcript.state == TranscriptState::NoText;
    let to_read = kept.text.is_some() && kept.text != was.text;
    tell(conn, &state.org_id, kept, to_play || to_read)?;
    Ok(errands)
}

/// Gives the recorder what there is to do for it now, and takes away what is not.
fn employ(
    conn: &Connection,
    was: &Kept,
    kept: &Kept,
    now: i64,
) -> Result<Option<Errand>, ApiError> {
    let call = &kept.call;
    if kept.recording_is(Status::Processing) {
        if !was.recording_is(Status::Processing) {
            // Whoever recorded it may still be writing down the last of it.
            let last = call.windows.last().and_then(|window| window.end);
            let heard = last.map_or(now, |(end, _)| end);
            give(conn, &call.id, Phase::Assemble, heard + LEASE_MS)?;
        }
        return Ok(None);
    }
    let is_recorded = call.admits_scribe();
    if is_recorded && !was.call.admits_scribe() {
        give(conn, &call.id, Phase::Capture, now)?;
    }
    if is_recorded {
        return Ok(None);
    }
    let out = put_out(conn, &call.id)?;
    conn.prepare_cached("DELETE FROM call_jobs WHERE call_id = ?1")?
        .execute([&call.id])?;
    Ok(out)
}

/// The run that recorded the call stays with the job. It alone knows when all of it is on the disk.
fn give(conn: &Connection, call_id: &str, phase: Phase, due_ms: i64) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO call_jobs (call_id, phase, due_ms) VALUES (?1, ?2, ?3)
         ON CONFLICT (call_id) DO UPDATE SET phase = excluded.phase, due_ms = excluded.due_ms,
             ready = 0, lease_until = 0, attempts = 0",
    )?
    .execute(params![call_id, phase.as_str(), due_ms])?;
    Ok(())
}

/// The run of the recorder that has this call to record.
pub(crate) fn run(conn: &Connection, call_id: &str) -> Result<Option<String>, ApiError> {
    let run: Option<Option<String>> = conn
        .prepare_cached("SELECT run FROM call_jobs WHERE call_id = ?1 AND phase = 'capture'")?
        .query_row([call_id], |row| row.get(0))
        .optional()?;
    Ok(run.flatten())
}

/// That run is not to be in the call any more, if there was one.
pub(crate) fn put_out(conn: &Connection, call_id: &str) -> Result<Option<Errand>, ApiError> {
    let gone = run(conn, call_id)?;
    Ok(gone.map(|run| Errand::Remove(call_id.to_string(), scribe_identity(call_id, &run))))
}

/// What everybody who may know of the call is told when something about it changed. The rest is
/// read from its route.
pub(crate) fn news(org_id: &str, kept: &Kept) -> Value {
    let call = &kept.call;
    json!({
        "org_id": org_id,
        "room_id": call.room_id,
        "call_id": call.id,
        "state": call.state.as_str(),
        "media": call.media.as_str(),
        "caller_user_id": call.caller().user_id,
        "expires_at": call.expires_at,
        "transcript_state": call.transcript.state.as_str(),
        "revision": kept.revision,
    })
}

/// Tells the two of it, each on the devices that are theirs, and the Hosts that may read the
/// conversation if it is for them as well.
fn tell(conn: &Connection, org_id: &str, kept: &Kept, hosts_too: bool) -> Result<(), ApiError> {
    let call = &kept.call;
    let data = news(org_id, kept);
    let told = |audience| {
        // It is as old as the call, so that whoever does not see the one does not hear the other.
        record_call_updated(conn, &call.room_id, &data, call.created_at, audience)
    };
    if hosts_too {
        return told(None);
    }
    told(Some(&call.caller().user_id))?;
    if call.state == State::Ringing && call.silent {
        return Ok(());
    }
    told(Some(&call.callee().user_id))
}

/// The call, as it is to `reader`.
pub(crate) fn described(
    conn: &Connection,
    state: &AppState,
    kept: &Kept,
    reader: &str,
) -> Result<Value, ApiError> {
    let call = &kept.call;
    let mut people = Vec::new();
    for person in &call.people {
        let profile = Profile::load(conn, &person.user_id)?;
        let source = match person.consent {
            Consent::Yes { source, .. } => Some(source.as_str()),
            _ => None,
        };
        people.push(json!({
            "user_id": person.user_id,
            "display_name": profile.map(|profile| profile.display_name),
            "connected": person.is_connected(),
            "joined_at": person.joined_at,
            "left_at": person.left_at,
            "consent": person.consent.as_str(),
            "consent_source": source,
            "sign_shown": person.sign_shown,
        }));
    }
    let unrecorded = unrecorded(conn, state)?;
    let rings = call.state == State::Ringing && !call.silent && call.callee().user_id == reader;
    Ok(json!({
        "call_id": call.id,
        "org_id": state.org_id,
        "room_id": call.room_id,
        "media": call.media.as_str(),
        "state": call.state.as_str(),
        "end_reason": call.reason.map(Reason::as_str),
        "ring": rings,
        "caller_user_id": call.caller().user_id,
        "callee_user_id": call.callee().user_id,
        "started_by_agent": kept.started_by_agent,
        "created_at": call.created_at,
        "expires_at": call.expires_at,
        "answered_at": call.answered_at,
        "active_at": call.active_at,
        "ended_at": call.ended_at,
        "people": people,
        "transcription": {
            "available": unrecorded.is_none(),
            "reason": unrecorded,
            "locality": recorder(state).map(|_| LOCALITY),
        },
        "transcript_state": call.transcript.state.as_str(),
        "transcript_detail": call.transcript.detail.map(Detail::as_str),
        "transcript_artifact_id": kept.text.as_ref().map(|text| &text.artifact_id),
        "transcript_posted_by": kept.text.as_ref().map(Text::posted_by),
        "recorded": !call.windows.is_empty(),
        "recording": kept.recording.as_ref().map(Recording::described),
        "revision": kept.revision,
    }))
}

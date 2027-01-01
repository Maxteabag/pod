//! Calls as they are written down, and what goes with a change of one: who hears of it, whose phone
//! rings, what the transcriber has to do, and what is left to do at the media server.
use crate::consent::{self, Answer, Consent, Locality, Rule, Said, Setting, Source, Terms};
use crate::consent::{words, TEXT_VERSION};
use crate::rules::*;
use crate::token::scribe_identity;
use org_core::calls::Transcription;
use org_core::events::record_call_updated;
use org_core::people::Profile;
use org_core::remote::Remote;
use org_core::{get_meta_conn, push, record_audit, ApiError, AppState, OrgPolicy};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};

/// How long the transcriber has a job without saying that it is still there.
pub(crate) const LEASE_MS: i64 = 10_000;

words! {
    /// What the transcriber has to do.
    Phase { Capture = "capture", Transcribe = "transcribe" }
}

/// A call, and what is known of it beside the rules.
#[derive(Debug, Clone)]
pub(crate) struct Kept {
    pub call: Call,
    pub revision: i64,
    pub artifact_id: Option<String>,
    /// The agent of the caller that asked an app of theirs to call. `None`: they did it themselves.
    pub started_by_agent: Option<String>,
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
        if later.call != self.call {
            later.revision += 1;
        }
        later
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

/// The word in its meaning. `None` stays, and one that is not known is a mistake.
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
        // One without the terms it was given to is none.
        _ => match (source, terms(text_version, locality.as_deref())) {
            (Some(source), Some(terms)) => Consent::Yes {
                source: Source::parse(&source).ok_or_else(|| unknown("source"))?,
                terms,
            },
            _ => Consent::Unasked,
        },
    };
    Ok(person)
}

fn terms(text_version: Option<i64>, locality: Option<&str>) -> Option<Terms> {
    Some(Terms {
        text_version: text_version?,
        locality: Locality::parse(locality?)?,
    })
}

fn windows(conn: &Connection, call_id: &str) -> Result<Vec<Window>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT start_ms, end_ms, reason FROM call_windows WHERE call_id = ?1 ORDER BY start_ms",
    )?;
    let found = stmt.query_map([call_id], |row| {
        let end: Option<i64> = row.get(1)?;
        let reason: Option<String> = row.get(2)?;
        let reason = reason.as_deref().and_then(Pause::parse);
        Ok(Window {
            start_ms: row.get(0)?,
            end: end.map(|end| (end, reason.unwrap_or(Pause::Ended))),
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
        call.reason = meant(reason.as_deref(), Reason::parse, "reason")?;
        let state = meant(transcript.as_deref(), TranscriptState::parse, "transcript")?;
        call.transcript.state = state.unwrap_or(TranscriptState::Off);
        call.transcript.detail = meant(detail.as_deref(), Detail::parse, "detail")?;
        call.people = [
            person(conn, &call.id, &call.caller().user_id)?,
            person(conn, &call.id, &call.callee().user_id)?,
        ];
        call.windows = windows(conn, &call.id)?;
        call.absences = absences(conn, &call.id)?;
        found.push(Kept {
            call,
            revision,
            artifact_id,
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

pub(crate) fn under_way(conn: &Connection) -> Result<Vec<Kept>, ApiError> {
    select(conn, &format!("WHERE {UNDER_WAY}"), [])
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

/// Whether calls can be transcribed, and if not, why.
pub(crate) struct Offer {
    pub terms: Option<Terms>,
    pub reason: Option<&'static str>,
    pub locality: Option<Locality>,
}

pub(crate) fn transcription(state: &AppState) -> Option<&Transcription> {
    state.calls.as_ref()?.scribe.as_ref()
}

/// What somebody who chooses something now has before them.
pub fn current_terms(state: &AppState) -> Option<Terms> {
    transcription(state).map(|scribe| Terms {
        text_version: TEXT_VERSION,
        locality: scribe.speech.locality,
    })
}

/// What the organization offers to these people. What it asks of an engine is asked for each of
/// them, for both are heard. Without any, it is what holds for everybody.
pub(crate) fn offer(
    conn: &Connection,
    state: &AppState,
    people: &[&str],
) -> Result<Offer, ApiError> {
    let Some(terms) = current_terms(state) else {
        return Ok(Offer {
            terms: None,
            reason: Some("not_configured"),
            locality: None,
        });
    };
    let policy = get_meta_conn(conn, "org_policy")?;
    let policy = policy.map(|raw| serde_json::from_str::<OrgPolicy>(&raw));
    let mut reason = None;
    // One that cannot be read may say anything, and so it says no.
    if matches!(&policy, Some(Err(_)))
        || matches!(&policy, Some(Ok(policy)) if !policy.transcribes_calls())
    {
        reason = Some("turned_off");
    } else if terms.locality == Locality::Hosted {
        let mut asked = people
            .iter()
            .map(|user_id| Remote::Voice.check(conn, user_id));
        if Remote::Voice.check_for_all(conn).is_err() || asked.any(|allowed| allowed.is_err()) {
            reason = Some("engine_not_allowed");
        }
    }
    Ok(Offer {
        terms: reason.is_none().then_some(terms),
        reason,
        locality: Some(terms.locality),
    })
}

/// The latest answer of a person to the question itself, and what they had before them then.
pub(crate) struct Standing {
    /// `None`: it was made void, and they have not answered since.
    pub answer: Option<Answer>,
    pub text_version: i64,
    locality: Option<Locality>,
    pub answered_at: i64,
}

impl Standing {
    fn said(&self) -> Option<Said<Answer>> {
        let text_version = self.text_version;
        Some(Said {
            what: self.answer?,
            terms: self.locality.map(|locality| Terms {
                text_version,
                locality,
            }),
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
            let locality: Option<String> = row.get(2)?;
            Ok(Standing {
                answer: answer.as_deref().and_then(Answer::parse),
                text_version: row.get(1)?,
                locality: locality.as_deref().and_then(Locality::parse),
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
            terms: terms(*text_version, locality.as_deref()),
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

pub(crate) fn around(
    conn: &Connection,
    state: &AppState,
    call: &Call,
    now: i64,
) -> Result<Around, ApiError> {
    let people = [&call.caller().user_id, &call.callee().user_id];
    let terms = offer(conn, state, &people.map(String::as_str))?.terms;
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
    let before = kept.call.clone();
    kept.call.tick(now);
    let around = around(conn, state, &kept.call, now)?;
    act(&mut kept.call, &around).map_err(refused)?;
    kept.call.settle(&around, now);
    save(conn, state, &before, kept, now)
}

/// What became of the transcription once the call is over. If there is a transcript, `kept` has the
/// name of it by now.
pub(crate) fn becomes(
    conn: &Connection,
    state: &AppState,
    kept: &mut Kept,
    (word, detail): (TranscriptState, Option<Detail>),
    now: i64,
) -> Result<(), ApiError> {
    let before = kept.call.clone();
    kept.call.transcribed(word, detail, now);
    // Of a call that is over nothing is left at the media server.
    save(conn, state, &before, kept, now)?;
    Ok(())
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

pub(crate) fn refused(refusal: Refusal) -> ApiError {
    let (code, message) = match refusal {
        Refusal::Over => ("call_over", "this call is over"),
        Refusal::Elsewhere => ("answered_elsewhere", "another device is in this call"),
        Refusal::OwnCall => ("own_call", "the other person answers this call"),
        Refusal::NotAnswered => ("not_answered", "answer the call first"),
        Refusal::ConsentUnanswered => (
            "consent_unanswered",
            "answer what transcription is, once, before you agree to it in a call",
        ),
        Refusal::TranscriptionOff => ("transcription_off", "you have turned transcription off"),
        Refusal::TranscriptionUnavailable => (
            "transcription_unavailable",
            "calls are not transcribed here",
        ),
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
        artifact_id: None,
        started_by_agent,
    };
    tell(conn, &state.org_id, &kept)?;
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
        yes.map(|(_, terms)| terms.locality.as_str()),
        person.sign_shown
    ])?;
    Ok(())
}

fn save(
    conn: &Connection,
    state: &AppState,
    before: &Call,
    kept: &mut Kept,
    now: i64,
) -> Result<Vec<Errand>, ApiError> {
    if *before == kept.call {
        return Ok(Vec::new());
    }
    kept.revision += 1;
    let call = &kept.call;
    conn.prepare_cached(
        "UPDATE calls SET state = ?2, end_reason = ?3, answered_at = ?4, active_at = ?5,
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
        call.transcript.state.as_str(),
        call.transcript.detail.map(Detail::as_str),
        call.transcript.since,
        kept.artifact_id,
        kept.revision,
        call.lost_at
    ])?;
    for (person, was) in call.people.iter().zip(&before.people) {
        if person != was {
            write_person(conn, &call.id, person)?;
        }
    }
    // Another engine may come after the one of this moment.
    let locality = current_terms(state).map_or(Locality::Local, |terms| terms.locality);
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
            locality.as_str()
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
    let mut errands: Vec<Errand> = employ(conn, before, call, now)?.into_iter().collect();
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
    tell(conn, &state.org_id, kept)?;
    Ok(errands)
}

/// Gives the transcriber what there is to do for it now, and takes away what is not.
fn employ(
    conn: &Connection,
    before: &Call,
    call: &Call,
    now: i64,
) -> Result<Option<Errand>, ApiError> {
    let processing = |call: &Call| call.transcript.state == TranscriptState::Processing;
    if processing(call) && !processing(before) {
        // Whoever recorded it may still be writing down the last of it.
        let last = call.windows.last().and_then(|window| window.end);
        let heard = last.map_or(now, |(end, _)| end);
        give(conn, &call.id, Phase::Transcribe, heard + LEASE_MS)?;
        return Ok(None);
    }
    match (before.admits_scribe(), call.admits_scribe()) {
        (false, true) => give(conn, &call.id, Phase::Capture, now)?,
        (true, false) => {
            let out = put_out(conn, &call.id)?;
            conn.execute("DELETE FROM call_jobs WHERE call_id = ?1", [&call.id])?;
            return Ok(out);
        }
        _ => {}
    }
    Ok(None)
}

/// The run that recorded the call stays with the job. It alone knows when all of it is on the disk.
fn give(conn: &Connection, call_id: &str, phase: Phase, due_ms: i64) -> Result<(), ApiError> {
    conn.prepare_cached(
        "INSERT INTO call_jobs (call_id, phase, due_ms) VALUES (?1, ?2, ?3)
         ON CONFLICT (call_id) DO UPDATE SET phase = excluded.phase, due_ms = excluded.due_ms,
             ready = 0, lease_until = 0, attempts = 0, last_error = NULL",
    )?
    .execute(params![call_id, phase.as_str(), due_ms])?;
    Ok(())
}

/// The run of the transcriber that has this call to record.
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

/// Tells the two of it, each on the devices that are theirs. A Host hears of a call only once
/// there is a transcript to read, and only of one that it may read.
fn tell(conn: &Connection, org_id: &str, kept: &Kept) -> Result<(), ApiError> {
    let call = &kept.call;
    let data = news(org_id, kept);
    let told = |audience| {
        // It is as old as the call, so that whoever does not see the one does not hear the other.
        record_call_updated(conn, &call.room_id, &data, call.created_at, audience)
    };
    if matches!(
        call.transcript.state,
        TranscriptState::Ready | TranscriptState::Partial
    ) {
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
    let both = [&call.caller().user_id, &call.callee().user_id].map(String::as_str);
    let offer = offer(conn, state, &both)?;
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
            "available": offer.terms.is_some(),
            "reason": offer.reason,
            "locality": offer.locality.map(Locality::as_str),
        },
        "transcript_state": call.transcript.state.as_str(),
        "transcript_detail": call.transcript.detail.map(Detail::as_str),
        "transcript_artifact_id": kept.artifact_id,
        "revision": kept.revision,
    }))
}

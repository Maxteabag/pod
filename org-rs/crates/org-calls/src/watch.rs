//! Looks after the calls: what time makes of them, who is in them, and what is left to do at the
//! media server. All of it is found in the database, so another server goes on where one stopped.
use crate::recording;
use crate::rules::{Call, Person, Reason, State};
use crate::store::{self, Errand};
use crate::token::{identity, scribe_identity};
use org_core::calls::{Calls, Unreachable};
use org_core::events::last_place;
use org_core::{now_ms, ApiError, AppState};
use rusqlite::{params, Connection};
use serde_json::json;
use std::time::Duration;
use tokio::task::JoinSet;

/// How often the media server is asked who is in a call, though it said nothing: while somebody is
/// missing, and otherwise.
const SOON_MS: i64 = 5_000;
const SELDOM_MS: i64 = 30_000;
/// A line that is cut makes no noise. The media server notices 17.5 to 22 s later: when it has had
/// no packet for 15 s, of which the last may have come 2.5 s before the cut, when it looks, which it
/// does every 2 s, and after 5 s more. Counted from the earliest, nobody gets less time to come back
/// than they have.
const NOTICED_MS: i64 = 17_500;

fn complain(why: &Unreachable) {
    eprintln!("the media server did not do what it was asked: {}", why.0);
}

pub(crate) fn complain_of(err: &ApiError) {
    eprintln!("could not look after the calls: {err}");
}

/// What a change leaves to be done at the media server.
#[must_use]
#[derive(Default)]
pub struct Errands(pub(crate) Vec<Errand>);

impl Errands {
    /// Does it, while whoever caused it goes on.
    pub fn begin(self, state: &AppState) {
        if !self.0.is_empty() {
            let state = state.clone();
            tokio::spawn(async move { self.done(&state).await });
        }
    }

    pub(crate) async fn done(self, state: &AppState) {
        let Some(calls) = &state.calls else {
            return;
        };
        for errand in self.0 {
            if let Err(err) = run_errand(state, calls, errand).await {
                complain_of(&err);
            }
        }
    }
}

async fn run_errand(state: &AppState, calls: &Calls, errand: Errand) -> Result<(), ApiError> {
    let (call_id, done) = match &errand {
        Errand::Open(call) => (call, calls.server.open(call).await),
        Errand::Close(call) => (call, calls.server.close(call).await),
        Errand::Remove(call, who) => (call, calls.server.remove(call, who).await),
    };
    if let Err(why) = &done {
        complain(why);
    }
    let sql = match (&errand, done) {
        (Errand::Close(_), Ok(())) => "UPDATE calls SET sfu_open = 0 WHERE id = ?1",
        // Whoever looks next finds what is still to be done, and looks at once.
        (Errand::Open(_) | Errand::Remove(..), Err(_)) => {
            "UPDATE calls SET checked_at = 0 WHERE id = ?1"
        }
        _ => return Ok(()),
    };
    state.db.write(|conn| Ok(conn.execute(sql, [call_id])?))?;
    Ok(())
}

/// Somebody decided anew whether they want to be recorded. It holds for the call they are in too.
pub fn reconsider(conn: &Connection, state: &AppState, user_id: &str) -> Result<Errands, ApiError> {
    let mut errands = Vec::new();
    let now = now_ms();
    for mut kept in store::of_person(conn, user_id)? {
        errands.extend(store::look_again(conn, state, &mut kept, now)?);
    }
    Ok(Errands(errands))
}

/// Whether both are still members who may call each other, each on a device that is signed in.
fn may_go_on(conn: &Connection, call: &Call) -> Result<bool, ApiError> {
    let missing = conn
        .prepare_cached(
            "SELECT 1 FROM call_people p JOIN calls c ON c.id = p.call_id
             LEFT JOIN room_members m ON m.room_id = c.room_id AND m.user_id = p.user_id
             LEFT JOIN devices d ON d.id = p.device_id AND d.user_id = p.user_id
             WHERE p.call_id = ?1 AND (m.user_id IS NULL
                 OR (p.device_id IS NOT NULL AND (d.id IS NULL OR d.revoked != 0)))",
        )?
        .exists([&call.id])?;
    Ok(!missing)
}

#[derive(Default)]
struct Round {
    errands: Errands,
    /// The calls that the media server is to be asked about.
    looks: Vec<String>,
}

/// Whether there is anything to look after. Most of the time there is not.
fn is_idle(conn: &Connection, configured: bool) -> Result<bool, ApiError> {
    let busy: bool = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM calls WHERE sfu_open != 0
                            AND (?1 OR state IN ('ringing', 'connecting', 'active')))",
        )?
        .query_row([configured], |row| row.get(0))?;
    Ok(!busy)
}

fn round(state: &AppState, now: i64) -> Result<Round, ApiError> {
    let configured = state.calls.is_some();
    if state.db.with_conn(|conn| is_idle(conn, configured))? {
        return Ok(Round::default());
    }
    let (round, changed) = state.db.write(|conn| {
        let place = last_place(conn)?;
        let mut round = Round::default();
        store::each_under_way(conn, |kept| {
            let go_on = may_go_on(conn, &kept.call)?;
            let errands = store::change(conn, state, kept, now, &mut |call, _| {
                if !go_on {
                    call.stop(Reason::PersonRemoved, now);
                }
                Ok(())
            })?;
            if configured && !kept.call.state.is_over() && is_due(conn, &kept.call, now)? {
                round.looks.push(kept.call.id.clone());
            }
            round.errands.0.extend(errands);
            Ok(())
        })?;
        if configured {
            // What could not be closed when the call ended.
            let mut stmt = conn.prepare_cached(
                "UPDATE calls SET checked_at = ?1 WHERE sfu_open != 0 AND checked_at <= ?1 - ?2
                 AND state NOT IN ('ringing', 'connecting', 'active') RETURNING id",
            )?;
            let left = stmt.query_map([now, SELDOM_MS], |row| row.get(0))?;
            let left = left.collect::<Result<Vec<String>, _>>()?;
            round.errands.0.extend(left.into_iter().map(Errand::Close));
        }
        Ok((round, last_place(conn)? > place))
    })?;
    if changed {
        state.org_events.send_replace(());
    }
    Ok(round)
}

/// Whether the media server is to be asked about this call now. If so, nobody else asks.
fn is_due(conn: &Connection, call: &Call, now: i64) -> Result<bool, ApiError> {
    let settled = match call.state {
        State::Ringing => true,
        State::Active => call.people.iter().all(Person::is_connected),
        _ => false,
    };
    let every = if settled { SELDOM_MS } else { SOON_MS };
    let taken = conn
        .prepare_cached("UPDATE calls SET checked_at = ?2 WHERE id = ?1 AND checked_at <= ?2 - ?3")?
        .execute(params![call.id, now, every])?;
    Ok(taken > 0)
}

/// Looks after all calls once.
pub async fn watch(state: &AppState) {
    match round(state, now_ms()) {
        Ok(round) => {
            round.errands.done(state).await;
            for call_id in round.looks {
                look(state, &call_id, None).await;
            }
        }
        Err(err) => complain_of(&err),
    }
}

/// Looks after them for as long as the server runs.
pub async fn run(state: AppState) {
    const SWEEPS: u32 = 60;
    let mut second = tokio::time::interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // A media server that is slow to answer holds up nothing else.
    let mut asked = JoinSet::new();
    let mut rounds = 0;
    loop {
        second.tick().await;
        while asked.try_join_next().is_some() {}
        if rounds % SWEEPS == 0 {
            if let Err(err) = sweep(&state) {
                complain_of(&err);
            }
        }
        rounds = rounds.wrapping_add(1);
        match round(&state, now_ms()) {
            Ok(Round { errands, looks }) => {
                errands.begin(&state);
                for call_id in looks {
                    let state = state.clone();
                    asked.spawn(async move { look(&state, &call_id, None).await });
                }
            }
            Err(err) => complain_of(&err),
        }
    }
}

/// The time of these recordings is over. Both are told, and the files go with the sweep.
fn expire(state: &AppState, now: i64) -> Result<(), ApiError> {
    let over = state.db.with_conn(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT call_id FROM call_recordings
             WHERE state IN ('processing', 'ready') AND expires_at <= ?1",
        )?;
        let over = stmt.query_map([now], |row| row.get(0))?;
        Ok(over.collect::<Result<Vec<String>, _>>()?)
    })?;
    for call_id in over {
        let told = state.db.write(|conn| {
            if let Some(mut kept) = store::find(conn, &call_id)? {
                // Time alone does it.
                store::change_after(conn, state, &mut kept, now, |_| Ok(()))?;
            }
            Ok(())
        });
        match told {
            Ok(()) => {
                state.org_events.send_replace(());
            }
            // One that cannot be read holds up no other.
            Err(err) => complain_of(&err),
        }
    }
    Ok(())
}

/// Deletes the recordings whose time is over, and what is on the disk of any that nobody is to have:
/// of calls of which there is none any more, or that this server does not know.
pub fn sweep(state: &AppState) -> Result<(), ApiError> {
    let now = now_ms();
    expire(state, now)?;
    let audio = state.call_audio.as_ref();
    let Some(entries) = audio.and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        // The directory may be shared, and what has another name is not ours to delete.
        let Some(call_id) = name.to_str().filter(|name| recording::is_call(name)) else {
            continue;
        };
        let needed = state.db.with_conn(|conn| {
            let needed = conn
                .prepare_cached(
                    "SELECT 1 FROM calls c LEFT JOIN call_recordings r ON r.call_id = c.id
                     WHERE c.id = ?1
                       AND (r.state IN ('processing', 'ready') AND r.expires_at > ?2
                            OR c.state IN ('ringing', 'connecting', 'active'))",
                )?
                .exists(params![call_id, now])?;
            Ok(needed)
        })?;
        if !needed {
            recording::forget(state, call_id);
        }
    }
    Ok(())
}

/// What the media server said of somebody who left.
pub(crate) struct Left {
    pub identity: String,
    pub cut_off: bool,
}

/// Asks the media server who is in this call, and brings the call in line with that. What anybody
/// says of it is a reason to look and nothing more.
pub(crate) async fn look(state: &AppState, call_id: &str, left: Option<&Left>) {
    let Some(calls) = &state.calls else {
        return;
    };
    let asked_at = now_ms();
    let present = match calls.server.present(call_id).await {
        Ok(present) => present,
        Err(why) => {
            complain(&why);
            // Something happened there, and it is seen as soon as it can be.
            if left.is_some() {
                let sql = "UPDATE calls SET checked_at = 0 WHERE id = ?1";
                let _ = state.db.write(|conn| Ok(conn.execute(sql, [call_id])?));
            }
            return;
        }
    };
    let done = state.db.write(|conn| {
        let place = last_place(conn)?;
        let errands = compare(conn, state, call_id, present, asked_at, left)?;
        Ok((errands, last_place(conn)? > place))
    });
    match done {
        Ok((errands, changed)) => {
            if changed {
                state.org_events.send_replace(());
            }
            errands.done(state).await;
        }
        Err(err) => complain_of(&err),
    }
}

/// `present` is who was there at `asked_at`. `None`: there was no such room.
fn compare(
    conn: &Connection,
    state: &AppState,
    call_id: &str,
    present: Option<Vec<String>>,
    asked_at: i64,
    left: Option<&Left>,
) -> Result<Errands, ApiError> {
    let Some(mut kept) = store::find(conn, call_id)? else {
        return Ok(Errands::default());
    };
    if kept.call.state.is_over() {
        // Whoever is there got in after the end.
        let there = present.is_some().then_some(Errand::Close(kept.call.id));
        return Ok(Errands(there.into_iter().collect()));
    }
    // Two may have asked at once, and the answer to the first comes last.
    let latest = conn
        .prepare_cached("UPDATE calls SET checked_at = ?2 WHERE id = ?1 AND checked_at <= ?2")?
        .execute(params![call_id, asked_at])?;
    if latest == 0 {
        return Ok(Errands::default());
    }
    let now = now_ms();
    let Some(present) = present else {
        let mut errands = store::change(conn, state, &mut kept, now, &mut |call, _| {
            call.lost(now);
            Ok(())
        })?;
        if !kept.call.state.is_over() {
            errands.push(Errand::Open(call_id.to_string()));
        }
        return Ok(Errands(errands));
    };

    let scribe = match store::run(conn, call_id)? {
        Some(run) if kept.call.admits_scribe() => scribe_identity(call_id, &run),
        _ => String::new(),
    };
    let mut here = Vec::new();
    let mut strangers = Vec::new();
    let mut errands = Vec::new();
    for name in present {
        let mut people = kept.call.people.iter();
        if let Some(person) = people.find(|person| is_named(person, &name)) {
            here.push(person.user_id.clone());
        } else if name != scribe {
            // A run of the recorder that is late to leave is no stranger. Everybody else is.
            if !name.starts_with("scribe:") {
                strangers.push(name.chars().take(128).collect::<String>());
            }
            errands.push(Errand::Remove(call_id.to_string(), name));
        }
    }
    if !strangers.is_empty() {
        let said = json!({ "identities": strangers });
        store::audit(conn, &kept.call, None, "call.security", &said)?;
    }
    let cut_off = left.filter(|left| left.cut_off);
    errands.extend(store::change(
        conn,
        state,
        &mut kept,
        now,
        &mut |call, _| {
            if !strangers.is_empty() {
                call.stop(Reason::Security, now);
                return Ok(());
            }
            let here: Vec<&str> = here.iter().map(String::as_str).collect();
            call.seen(&here, now);
            let dead =
                |person: &&Person| cut_off.is_some_and(|left| is_named(person, &left.identity));
            if let Some(dead) = call.people.iter().find(dead) {
                let user_id = dead.user_id.clone();
                call.cut_off(&user_id, now - NOTICED_MS);
            }
            Ok(())
        },
    )?);
    Ok(Errands(errands))
}

/// Whether this is what the media server calls this person, on the device that is in the call.
fn is_named(person: &Person, name: &str) -> bool {
    let device = person.device_id.as_deref();
    device.is_some_and(|device| identity(&person.user_id, device) == name)
}

//! What the stand-in for an organization's server does with the recording of a call, and with the text
//! that its people add to it.

use axum::routing::put;

use super::super::{OrgServer, State};
use super::*;

/// What was recorded of a call.
#[derive(Clone)]
pub(in super::super) struct Recording {
    sound: Vec<u8>,
    /// Who of the two deleted it.
    deleted_by: Option<String>,
}

pub(super) fn routes() -> Router<Arc<World>> {
    Router::new()
        .route("/v1/calls/{id}/recording", get(sound).delete(no_recording))
        .route("/v1/calls/{id}/transcript", put(add).delete(no_text))
}

impl State {
    /// What a call says of its recording and of who wrote it down. An older server says nothing.
    pub(in super::super) fn says_of_it(
        &self,
        recording: Option<&Recording>,
        posted_by: Option<&(String, Option<String>)>,
    ) -> Value {
        if self.before_recordings {
            return json!({});
        }
        let recording = recording.map(|it| {
            let is_there = it.deleted_by.is_none();
            json!({
                "state": if is_there { "ready" } else { "deleted" },
                "expires_at": now_ms() + 604_800_000,
                "size_bytes": is_there.then_some(it.sound.len()), "deleted_by": it.deleted_by,
                "gaps": [],
            })
        });
        json!({
            "recorded": recording.is_some(), "recording": recording,
            "transcript_posted_by": posted_by.map(|(person, agent)| {
                json!({ "user_id": person, "agent_name": agent })
            }),
        })
    }
}

pub(super) fn header_of(headers: &HeaderMap, name: &str) -> Option<String> {
    Some(headers.get(name)?.to_str().ok()?.to_owned())
}

/// The agent that a request names, in the letters that it has: the field holds some as `%C3%85`.
pub(super) fn agent_of(headers: &HeaderMap) -> Option<String> {
    let told = header_of(headers, "pod-by-agent")?;
    let mut pieces = told.split('%');
    let mut name = pieces.next()?.as_bytes().to_vec();
    for piece in pieces {
        let (byte, rest) = piece.split_at_checked(2)?;
        name.push(u8::from_str_radix(byte, 16).ok()?);
        name.extend(rest.bytes());
    }
    String::from_utf8(name).ok()
}

/// Who has something be deleted: here it is always an agent of theirs, by its name and on their word.
fn for_their_owner(world: &World, headers: &HeaderMap) -> Result<Who, Refused> {
    let who = asks(world, headers)?;
    let named = agent_of(headers).is_some();
    match header_of(headers, "pod-turn").as_deref() {
        Some("owner") if named => Ok(who),
        Some(_) if named => Err(refused(403, "agents_may_not")),
        _ => Err(refused(403, "person_required")),
    }
}

async fn sound(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let call = state.known_call(who.by(), &id)?;
    let recording = call.recording.as_ref();
    let recording = recording.ok_or_else(|| refused(404, "recording_not_found"))?;
    if recording.deleted_by.is_some() {
        return Err(refused(410, "recording_deleted"));
    }
    // Each is known by whose it is, and by nothing of what it holds.
    let (sound, tag) = match asked.get("speaker") {
        None => (recording.sound.clone(), id.clone()),
        Some(one) if call.people.contains(one) => {
            (format!("{one} alone").into_bytes(), format!("{id}.{one}"))
        }
        Some(_) => return Err(refused(400, "invalid_speaker")),
    };
    let part = header_of(&headers, "range").map(|range| {
        let (first, last) = range["bytes=".len()..].split_once('-').unwrap();
        let first: usize = first.parse().unwrap();
        (first, last.parse().unwrap_or(sound.len() - 1))
    });
    let response = Response::builder()
        .header("etag", format!("\"{tag}\""))
        .header("accept-ranges", "bytes")
        // What kind of a file it is the Host does not take from here.
        .header("content-type", "text/html");
    let response = match part {
        None => response.body(sound.into()),
        Some((first, _)) if first >= sound.len() => response
            .status(416)
            .header("content-range", format!("bytes */{}", sound.len()))
            .body(axum::body::Body::empty()),
        Some((first, last)) => response
            .status(206)
            .header(
                "content-range",
                format!("bytes {first}-{last}/{}", sound.len()),
            )
            .body(sound[first..=last].to_vec().into()),
    };
    Ok(response.unwrap())
}

async fn no_recording(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let who = for_their_owner(&world, &headers)?;
    let mut state = world.state();
    state.known_call(who.by(), &id)?;
    let call = state.calls.get_mut(&id).unwrap();
    let recording = call.recording.as_mut();
    let recording = recording.ok_or_else(|| refused(404, "recording_not_found"))?;
    recording.deleted_by.get_or_insert(who.person.clone());
    let call = state.call(who.by(), &id)?;
    done(200, json!({ "call": call }))
}

async fn add(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    let agent = agent_of(&headers);
    let text = match asked["segments"].as_array() {
        None => text(&asked, "text").to_owned(),
        Some(pieces) => pieces
            .iter()
            .map(|it| text(it, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    let mut state = world.state();
    let call = state.known_call(who.by(), &id)?;
    if call.recording.is_none() {
        return Err(refused(409, "not_recorded"));
    }
    let (room, before) = (call.room.clone(), call.posted_by.clone());
    if let Some((first, agent)) = before.as_ref().filter(|(first, _)| *first != who.person) {
        let mut why = refused(409, "transcript_exists");
        why.1["posted_by"] = json!({ "user_id": first, "agent_name": agent });
        return Err(why);
    }
    let artifact = state.transcript_of(&room, &who.person, &text);
    let call = state.calls.get_mut(&id).unwrap();
    call.transcript = Some((artifact, "ready".to_owned()));
    call.posted_by = Some((who.person.clone(), agent));
    call.in_one = asked["segments"].is_null();
    let answer = state.call(who.by(), &id)?;
    state.call_changed(&id);
    drop(state);
    world.told();
    done(
        if before.is_some() { 200 } else { 201 },
        json!({ "call": answer }),
    )
}

async fn no_text(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = for_their_owner(&world, &headers)?;
    let mut state = world.state();
    let call = state.known_call(who.by(), &id)?;
    let there = call.transcript.clone();
    let (artifact, _) = there.ok_or_else(|| refused(404, "transcript_not_found"))?;
    state.artifacts.remove(&artifact);
    state.calls.get_mut(&id).unwrap().posted_by = None;
    let call = state.call(who.by(), &id)?;
    done(200, json!({ "call": call }))
}

// ---- what a test does there ----------------------------------------------------------------------

impl OrgServer {
    /// It is a server from before calls were recorded.
    pub fn before_recordings(&self) {
        self.state().before_recordings = true;
    }

    /// It does not tell what an agent does from what its owner does themselves.
    pub fn before_acts(&self) {
        self.state().before_acts = true;
    }

    /// This one of the two writes a call down, in the organization's app.
    pub fn writes_down(&self, person: &str, call_id: &str, text: &str) {
        let mut state = self.state();
        let room = state.calls[call_id].room.clone();
        let artifact = state.transcript_of(&room, person, text);
        let call = state.calls.get_mut(call_id).unwrap();
        call.transcript = Some((artifact, "ready".to_owned()));
        call.posted_by = Some((person.to_owned(), None));
    }

    /// A call of these two in a room is over. It was recorded, and nobody has written it down.
    pub fn recorded(&self, room_id: &str, two: &[&str; 2], sound: &str) -> String {
        let mut state = self.state();
        let recording = Recording {
            sound: sound.as_bytes().to_vec(),
            deleted_by: None,
        };
        let id = state.a_call(room_id, two, Some(recording));
        state.call_changed(&id);
        drop(state);
        self.told();
        id
    }
}

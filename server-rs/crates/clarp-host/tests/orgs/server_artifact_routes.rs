//! The routes of the stand-in for an organization's server that are about artifacts.

use super::artifacts::{Broken, File};
use super::*;

/// At most so many rows stand on a page of a list, and it ends where it has come to so many bytes.
const ROWS_MOST: usize = 200;
const FULL: usize = 4 * 1024 * 1024;
/// Names the room a file belongs to, and says when it was sent there.
const ROOM: &str = "pod-room-id";
const SENT: &str = "pod-sent-ms";

pub(super) fn routes() -> Router<Arc<World>> {
    Router::new()
        .route("/v1/peers/self/card", get(card))
        .route("/v1/events", get(told))
        .route("/v1/artifacts", get(listed).post(publish))
        .route(
            "/v1/artifacts/{id}",
            get(artifact).put(revise).delete(remove),
        )
        .route("/v1/artifacts/{id}/revisions", get(revisions))
        .route("/v1/artifacts/{id}/revisions/{revision}", get(revision))
        .route("/v1/artifacts/{id}/restore", post(restore))
        .route("/v1/artifacts/{id}/sharing", get(sharing).put(share))
        .route("/v1/media", post(upload))
        .route("/v1/media/{id}", get(file))
}

fn whole(status: u16, artifact: Value) -> Answer {
    let etag = [(header::ETAG, format!("\"{}\"", artifact["revision"]))];
    let status = StatusCode::from_u16(status).unwrap();
    Ok((status, etag, Json(artifact)).into_response())
}

fn number(asked: &Asked, key: &str) -> Option<u64> {
    asked.get(key).map(|given| given.parse().unwrap())
}

async fn card(In(world): In<Arc<World>>) -> Answer {
    let state = world.state();
    let mut capabilities = vec!["rooms", "sse", "artifacts", "artifact_revisions", "media"];
    let mut card = json!({
        "org_id": state.org_id, "org_name": state.name, "peer_id": "self",
        "public_key": state.public_key(), "protocol_version": "1",
    });
    if !state.before_refs {
        capabilities.extend(["org_events", "artifact_refs"]);
        card["limits"] = json!({ "media_bytes": state.media_most });
        if let Some(most) = state.bio_most {
            card["limits"]["bio_chars"] = json!(most);
        }
    }
    if !state.before_people {
        capabilities.push("member_profiles");
    }
    if !state.before_chats {
        capabilities.extend(["direct_messages", "room_scope", "calls", "call_transcripts"]);
        if !state.before_answers {
            capabilities.push("seat_requests");
        }
        if !state.before_moves {
            capabilities.push("seat_moves");
        }
        if !state.before_signs {
            capabilities.push("agent_working");
        }
    }
    if !state.before_acts {
        capabilities.push("acts_by_agent");
    }
    if !state.before_names {
        capabilities.push("client_artifact_id");
    }
    if !state.before_computers {
        capabilities.push("member_hosts");
    }
    if !state.before_recordings {
        capabilities.push("call_recordings");
    }
    card["capabilities"] = json!(capabilities);
    done(200, card)
}

/// Everything that happens in the organization, for whoever asks.
async fn told(In(world): In<Arc<World>>, Query(asked): Query<Asked>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let heard = headers
        .get("last-event-id")
        .and_then(|id| id.to_str().ok()?.parse().ok());
    let (at, cut) = {
        let mut state = world.state();
        if state.before_refs {
            return Err(refused(404, "not_found"));
        }
        let last = state.told.len() as u64;
        let after = heard.or(number(&asked, "after_seq"));
        state.listened.push(after);
        (after.map_or(last, |after| after.min(last)), state.cut)
    };
    let news = world.news.subscribe();
    let follow = (world, news, who, at, cut, false);
    let told = stream::unfold(
        follow,
        |(world, mut news, who, mut at, cut, opened)| async move {
            if !opened {
                // Whoever is cut off before anything happened has a place to go on from too.
                let first = Event::default().id(at.to_string()).comment("open");
                return Some((
                    Ok::<_, Infallible>(first),
                    (world, news, who, at, cut, true),
                ));
            }
            loop {
                news.borrow_and_update();
                let next = {
                    let state = world.state();
                    if state.cut != cut {
                        return None;
                    }
                    let from = usize::try_from(at).unwrap();
                    let mut new = state.told.iter().enumerate().skip(from);
                    let found = new.find(|(_, told)| state.hears(who.by(), told));
                    let found = found.map(|(nth, told)| (nth as u64 + 1, told.clone()));
                    at = found
                        .as_ref()
                        .map_or(state.told.len() as u64, |(at, _)| *at);
                    found
                };
                if let Some((_, told)) = next {
                    let event = Event::default().id(at.to_string()).event(told.name);
                    let event = event.json_data(told.data).unwrap();
                    return Some((Ok(event), (world, news, who, at, cut, true)));
                }
                news.changed().await.ok()?;
            }
        },
    );
    Ok(Sse::new(told)
        .keep_alive(KeepAlive::default())
        .into_response())
}

async fn listed(
    In(world): In<Arc<World>>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let words = asked.get("q").map(|words| words.to_lowercase());
    let room = asked
        .get("scope")
        .and_then(|scope| scope.strip_prefix("room:"));
    if let Some(room) = room {
        state.since(who.by(), room)?;
    }
    let mut found: Vec<Value> = Vec::new();
    for (id, kept) in &state.artifacts {
        let artifact = kept.now();
        let named = words.as_ref().is_none_or(|words| {
            let said = format!("{} {}", artifact["title"], artifact["content"]);
            said.to_lowercase().contains(words)
        });
        // What is a room's is listed for whoever asks for that room.
        let scope = match (asked.get("scope"), kept.scope.starts_with("room:")) {
            (Some(scope), _) => *scope == kept.scope,
            (None, of_a_room) => !of_a_room,
        };
        if named && scope && state.readable(who.by(), id).is_ok() {
            found.push(state.row(&who.person, artifact));
        }
    }
    found.sort_by_key(place);
    in_parts(&state, found, &asked)
}

/// Where a row stands in the list: the last one made comes first.
fn place(row: &Value) -> (std::cmp::Reverse<i64>, String) {
    let made = row["created_at"].as_i64().unwrap();
    (std::cmp::Reverse(made), text(row, "id").to_owned())
}

/// The list as it is asked for: without the payloads, and a page of it.
fn in_parts(state: &State, mut found: Vec<Value>, asked: &Asked) -> Answer {
    if state.before_pages || state.before_refs {
        // It takes no notice of what it does not know.
        return done(200, json!({ "artifacts": found }));
    }
    match asked.get("payload").map(String::as_str) {
        None => {}
        Some("none") => {
            for row in &mut found {
                row.as_object_mut().unwrap().remove("payload");
                row["payload_left_out"] = json!(true);
            }
        }
        Some(_) => return Err(refused(400, "invalid_payload")),
    }
    let (limit, before) = (asked.get("limit"), asked.get("before"));
    if limit.is_none() && before.is_none() {
        return done(200, json!({ "artifacts": found }));
    }
    if let Some(mark) = before {
        let last = || {
            let (made, id) = mark.strip_prefix("after &")?.split_once('+')?;
            Some((std::cmp::Reverse(made.parse().ok()?), id.to_owned()))
        };
        let last = last().ok_or_else(|| refused(400, "invalid_paging"))?;
        found.retain(|row| place(row) > last);
    }
    let limit = limit.map_or(ROWS_MOST, |limit| limit.parse().unwrap());
    let limit = limit.clamp(1, ROWS_MOST).min(state.page_most);
    let (mut rows, mut bytes) = (Vec::new(), 0);
    let mut found = found.into_iter().peekable();
    while rows.len() < limit && bytes < FULL {
        let Some(row) = found.next() else { break };
        bytes += row.to_string().len();
        rows.push(row);
    }
    let next = rows.last().filter(|_| found.peek().is_some()).map(|last| {
        // Nobody else knows what it means, and whoever sends it back has to send all of it.
        let (made, id) = place(last);
        format!("after &{}+{id}", made.0)
    });
    done(
        200,
        json!({ "artifacts": rows, "has_more": next.is_some(), "next": next }),
    )
}

async fn publish(
    In(world): In<Arc<World>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    let mut state = world.state();
    if let Some(named) = state.named(who.by(), &asked)? {
        return whole(200, named);
    }
    let made = state.publish(who.by(), &asked)?;
    state.names(who.by(), &asked, &made);
    drop(state);
    world.told();
    whole(201, made)
}

async fn artifact(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let now = state.readable(who.by(), &id)?.0.now();
    whole(200, state.described(&who.person, now.clone()))
}

async fn revise(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let who = asks(&world, &headers)?;
    let seen = headers.get(header::IF_MATCH).map(|seen| {
        let seen = seen.to_str().unwrap().trim_matches('"');
        seen.parse().map_err(|_| refused(400, "invalid_revision"))
    });
    let made = world
        .state()
        .revise(who.by(), &id, &asked, seen.transpose()?)?;
    world.told();
    whole(200, made)
}

/// What is there only since artifacts are shared by reference.
fn since_refs(world: &World) -> Result<(), Refused> {
    match world.state().before_refs {
        true => Err(refused(404, "not_found")),
        false => Ok(()),
    }
}

async fn restore(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    since_refs(&world)?;
    let who = asks(&world, &headers)?;
    let made = world.state().restore(who.by(), &id, &asked)?;
    world.told();
    whole(200, made)
}

async fn sharing(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    since_refs(&world)?;
    let who = asks(&world, &headers)?;
    let said = world.state().sharing(who.by(), &id)?;
    done(200, said)
}

async fn share(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    since_refs(&world)?;
    let who = asks(&world, &headers)?;
    let said = world.state().share(who.by(), &id, &asked)?;
    world.told();
    done(200, said)
}

async fn remove(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    since_refs(&world)?;
    let who = asks(&world, &headers)?;
    let said = world.state().removes(who.by(), &id)?;
    world.told();
    done(200, said)
}

async fn revisions(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let (kept, _) = state.readable(who.by(), &id)?;
    let all = kept.revisions.iter().rev();
    let row = |one| state.revision_row(&who.person, one);
    if state.before_refs {
        let all: Vec<Value> = all.map(row).collect();
        return done(200, json!({ "artifact_id": id, "revisions": all }));
    }
    let before = number(&asked, "before").unwrap_or(u64::MAX);
    let limit = usize::try_from(number(&asked, "limit").unwrap_or(50).clamp(1, 100)).unwrap();
    let number_of = |one: &Value| one["revision"].as_u64().unwrap();
    let earlier = all.filter(|one| number_of(one) < before);
    let told = earlier.clone();
    let told = told.filter(|one| number_of(one) >= state.versions_from);
    let rows: Vec<Value> = told.take(limit).map(row).collect();
    let more = earlier.count() > rows.len();
    done(
        200,
        json!({ "artifact_id": id, "revisions": rows, "has_more": more }),
    )
}

async fn revision(
    In(world): In<Arc<World>>,
    Path((id, revision)): Path<(String, u64)>,
    headers: HeaderMap,
) -> Answer {
    let who = asks(&world, &headers)?;
    let state = world.state();
    let (kept, _) = state.readable(who.by(), &id)?;
    let found = kept
        .revisions
        .iter()
        .find(|one| one["revision"] == revision);
    let found = found.ok_or_else(|| refused(404, "revision_not_found"))?;
    whole(200, state.described(&who.person, found.clone()))
}

// ---- files ---------------------------------------------------------------------------------------

/// `?room_id=` brings a file to a room.
async fn upload(
    In(world): In<Arc<World>>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Answer {
    let who = asks(&world, &headers)?;
    if bytes.is_empty() {
        return Err(refused(400, "empty_media"));
    }
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok());
    let kind = kind.unwrap_or("application/octet-stream").to_owned();
    let mut state = world.state();
    if bytes.len() as u64 > state.media_most {
        return Err(refused(413, "media_too_large"));
    }
    // One from before two had a chat of their own takes no notice of it.
    let room = asked.get("room_id").filter(|_| !state.before_chats);
    if let Some(room) = room {
        state.since(who.by(), room)?;
    }
    let made = state.brought(&who.person, &kind, &bytes, room.map(String::as_str));
    done(201, made)
}

/// The part of a file that is asked for, as `bytes=2-5`, `bytes=2-` or `bytes=-3`.
fn part(headers: &HeaderMap, etag: &str, most: usize) -> Option<Result<(usize, usize), ()>> {
    let asked = headers
        .get(header::RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes=")?;
    let same = headers
        .get(header::IF_RANGE)
        .is_none_or(|known| *known == *etag);
    if !same {
        return None;
    }
    let (from, to) = asked.split_once('-')?;
    let (from, to) = match (from.parse::<usize>(), to.parse::<usize>()) {
        (Ok(from), Ok(to)) => (from, to.min(most.saturating_sub(1))),
        (Ok(from), Err(_)) => (from, most.saturating_sub(1)),
        (Err(_), Ok(last)) => (most.saturating_sub(last), most.saturating_sub(1)),
        _ => return None,
    };
    Some(if from <= to && from < most {
        Ok((from, to))
    } else {
        Err(())
    })
}

async fn file(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = asks(&world, &headers)?;
    let (file, broken) = world.state().opened_file(who.by(), &id)?;
    let File {
        kind,
        bytes,
        room,
        at,
        ..
    } = file;
    let etag = format!("\"{}\"", clarp_org::sha256_hex(&bytes));
    let named = [
        (header::CONTENT_TYPE, kind),
        (header::ETAG, etag.clone()),
        (header::ACCEPT_RANGES, "bytes".to_owned()),
    ];
    let sent = room.map(|room| [(ROOM, room), (SENT, at.to_string())]);
    let named = (named, AppendHeaders(sent.into_iter().flatten()));
    match broken {
        Some(Broken::Other) => {
            let other: Vec<u8> = bytes.iter().map(|byte| byte ^ 1).collect();
            return Ok((named, other).into_response());
        }
        Some(Broken::CutOff) => {
            let some = Bytes::from(bytes[..bytes.len() / 2].to_vec());
            let end = std::io::Error::other("the line is dead");
            let body = stream::iter([Ok(some), Err(end)]);
            let length = [(header::CONTENT_LENGTH, bytes.len().to_string())];
            return Ok((named, length, axum::body::Body::from_stream(body)).into_response());
        }
        Some(Broken::Endless) => {
            let more = Bytes::from(vec![b'x'; 1024 * 1024]);
            let body = stream::repeat_with(move || Ok::<_, std::io::Error>(more.clone()));
            return Ok((named, axum::body::Body::from_stream(body)).into_response());
        }
        None => {}
    }
    match part(&headers, &etag, bytes.len()) {
        None => Ok((named, bytes).into_response()),
        Some(Ok((from, to))) => {
            let place = format!("bytes {from}-{to}/{}", bytes.len());
            let some = bytes[from..=to].to_vec();
            let place = [(header::CONTENT_RANGE, place)];
            Ok((StatusCode::PARTIAL_CONTENT, named, place, some).into_response())
        }
        Some(Err(())) => {
            let place = [(header::CONTENT_RANGE, format!("bytes */{}", bytes.len()))];
            Ok((named, place, refused(416, "range_not_satisfiable")).into_response())
        }
    }
}

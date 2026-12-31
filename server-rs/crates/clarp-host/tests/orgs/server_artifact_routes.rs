//! The routes of the stand-in for an organization's server that are about artifacts.

use super::artifacts::{Broken, By, File};
use super::*;

pub(super) fn routes() -> Router<Arc<World>> {
    Router::new()
        .route("/v1/peers/self/card", get(card))
        .route("/v1/events", get(told))
        .route("/v1/artifacts", get(listed).post(publish))
        .route("/v1/artifacts/{id}", get(artifact).put(revise).delete(remove))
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

/// Who asks, and whether by a Host.
fn by(world: &World, headers: &HeaderMap) -> Result<(String, bool), Refused> {
    signed_in(world, headers).map(|(who, themselves)| (who.person, !themselves))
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
    }
    card["capabilities"] = json!(capabilities);
    done(200, card)
}

/// Everything that happens in the organization, for whoever asks.
async fn told(
    In(world): In<Arc<World>>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let heard = headers.get("last-event-id").and_then(|id| id.to_str().ok()?.parse().ok());
    let (at, cut) = {
        let state = world.state();
        let last = state.told.len() as u64;
        let after = heard.or(number(&asked, "after_seq"));
        (after.map_or(last, |after| after.min(last)), state.cut)
    };
    let news = world.news.subscribe();
    let follow = (world, news, who, at, cut, false);
    let told = stream::unfold(follow, |(world, mut news, who, mut at, cut, opened)| async move {
        if !opened {
            // Whoever is cut off before anything happened has a place to go on from too.
            let first = Event::default().id(at.to_string()).comment("open");
            return Some((Ok::<_, Infallible>(first), (world, news, who, at, cut, true)));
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
                let found = new.find(|(_, told)| state.hears(&who, told));
                let found = found.map(|(nth, told)| (nth as u64 + 1, told.clone()));
                at = found.as_ref().map_or(state.told.len() as u64, |(at, _)| *at);
                found
            };
            if let Some((_, told)) = next {
                let event = Event::default().id(at.to_string()).event(told.name);
                let event = event.json_data(told.data).unwrap();
                return Some((Ok(event), (world, news, who, at, cut, true)));
            }
            news.changed().await.ok()?;
        }
    });
    Ok(Sse::new(told).keep_alive(KeepAlive::default()).into_response())
}

async fn listed(
    In(world): In<Arc<World>>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let words = asked.get("q").map(|words| words.to_lowercase());
    let room = asked.get("scope").and_then(|scope| scope.strip_prefix("room:"));
    if let Some(room) = room {
        state.enters(&who, room)?;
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
        if named && scope && state.readable(&who, id).is_ok() {
            found.push(state.row(artifact));
        }
    }
    found.sort_by_key(|row| std::cmp::Reverse(row["created_at"].as_i64()));
    done(200, json!({ "artifacts": found }))
}

async fn publish(
    In(world): In<Arc<World>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let (who, host) = by(&world, &headers)?;
    let made = world.state().publish(By { person: &who, host }, &asked)?;
    world.told();
    whole(201, made)
}

async fn artifact(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let mut found = state.row(state.readable(&who, &id)?.0.now());
    found["content"] = state.artifacts[&id].now()["content"].clone();
    whole(200, found)
}

async fn revise(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    let (who, host) = by(&world, &headers)?;
    let seen = headers.get(header::IF_MATCH).map(|seen| {
        let seen = seen.to_str().unwrap().trim_matches('"');
        seen.parse().map_err(|_| refused(400, "invalid_revision"))
    });
    let by = By { person: &who, host };
    let made = world.state().revise(by, &id, &asked, seen.transpose()?)?;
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
    let (who, host) = by(&world, &headers)?;
    let made = world.state().restore(By { person: &who, host }, &id, &asked)?;
    world.told();
    whole(200, made)
}

async fn sharing(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    since_refs(&world)?;
    let who = person(&world, &headers)?;
    let said = world.state().sharing(&who, &id)?;
    done(200, said)
}

async fn share(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Answer {
    since_refs(&world)?;
    let who = person(&world, &headers)?;
    let said = world.state().share(&who, &id, &asked)?;
    world.told();
    done(200, said)
}

async fn remove(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    since_refs(&world)?;
    let who = person(&world, &headers)?;
    let said = world.state().removes(&who, &id)?;
    world.told();
    done(200, said)
}

async fn revisions(
    In(world): In<Arc<World>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let (kept, _) = state.readable(&who, &id)?;
    let all = kept.revisions.iter().rev();
    if state.before_refs {
        let told = |one: &Value| {
            let mut row = Map::new();
            for name in ["revision", "sha256", "updated_at", "updated_by", "summary"] {
                row.insert(name.to_owned(), state.row(one)[name].clone());
            }
            Value::Object(row)
        };
        let all: Vec<Value> = all.map(told).collect();
        return done(200, json!({ "artifact_id": id, "revisions": all }));
    }
    let before = number(&asked, "before").unwrap_or(u64::MAX);
    let limit = usize::try_from(number(&asked, "limit").unwrap_or(50).clamp(1, 100)).unwrap();
    let earlier = all.filter(|one| one["revision"].as_u64().unwrap() < before);
    let rows: Vec<Value> = earlier.clone().take(limit).map(|one| state.row(one)).collect();
    let more = earlier.count() > rows.len();
    done(200, json!({ "artifact_id": id, "revisions": rows, "has_more": more }))
}

async fn revision(
    In(world): In<Arc<World>>,
    Path((id, revision)): Path<(String, u64)>,
    headers: HeaderMap,
) -> Answer {
    let who = person(&world, &headers)?;
    let state = world.state();
    let (kept, _) = state.readable(&who, &id)?;
    let found = kept.revisions.iter().find(|one| one["revision"] == revision);
    let found = found.ok_or_else(|| refused(404, "revision_not_found"))?;
    let mut answer = state.row(found);
    answer["content"] = found["content"].clone();
    whole(200, answer)
}

// ---- files ---------------------------------------------------------------------------------------

async fn upload(In(world): In<Arc<World>>, headers: HeaderMap, bytes: Bytes) -> Answer {
    let who = person(&world, &headers)?;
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
    let made = state.brought(&who, &kind, &bytes);
    done(201, made)
}

/// The part of a file that is asked for, as `bytes=2-5`, `bytes=2-` or `bytes=-3`.
fn part(headers: &HeaderMap, etag: &str, most: usize) -> Option<Result<(usize, usize), ()>> {
    let asked = headers.get(header::RANGE)?.to_str().ok()?.strip_prefix("bytes=")?;
    let same = headers.get(header::IF_RANGE).is_none_or(|known| *known == *etag);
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
    Some(if from <= to && from < most { Ok((from, to)) } else { Err(()) })
}

async fn file(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let who = person(&world, &headers)?;
    let (file, broken) = world.state().opened_file(&who, &id)?;
    let File { kind, bytes, .. } = file;
    let etag = format!("\"{}\"", clarp_org::sha256_hex(&bytes));
    let named = [
        (header::CONTENT_TYPE, kind),
        (header::ETAG, etag.clone()),
        (header::ACCEPT_RANGES, "bytes".to_owned()),
    ];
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
            Ok((StatusCode::RANGE_NOT_SATISFIABLE, place).into_response())
        }
    }
}

//! Answers as a LiveKit server does. What it says was read off a real one (1.14.1).
use super::sfu::{checked, signed_now};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

/// A request, with what the leave of the one who asks says.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub path: String,
    pub leave: Value,
    pub body: Value,
}

#[derive(Default)]
pub struct LiveKit {
    pub asked: Mutex<Vec<Asked>>,
    /// Who is in which room.
    pub rooms: Mutex<BTreeMap<String, Vec<String>>>,
    /// Whom it tells of a new room.
    pub webhook: Mutex<Option<String>>,
    /// What it answers instead, if that is set.
    pub instead: Mutex<Option<StatusCode>>,
}

impl LiveKit {
    /// One on a port of its own, and where that is.
    pub async fn start() -> (Arc<Self>, String) {
        Self::after(0).await
    }

    /// One that hangs up on the first who come, without an answer.
    pub async fn after(missed: usize) -> (Arc<Self>, String) {
        let one = Arc::new(Self::default());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let place = listener.local_addr().unwrap().to_string();
        let app = Router::new().fallback(answer).with_state(one.clone());
        tokio::spawn(async move {
            for _ in 0..missed {
                drop(listener.accept().await);
            }
            axum::serve(listener, app).await
        });
        (one, place)
    }

    async fn tell(&self, event: &str, room: &str) {
        let Some(url) = self.webhook.lock().unwrap().clone() else {
            return;
        };
        let word = json!({"event":event,"room":{"name":room},"createdAt":"1767225600"});
        let word = word.to_string();
        let said = reqwest::Client::new().post(url);
        let said = said.header("authorization", signed_now(&word));
        let _ = said.body(word).send().await;
    }

    /// Does what it is asked to. `may` is what the leave of the one who asks is for.
    fn does(&self, what: &str, room: &str, may: &Value, body: &Value) -> Response {
        let mut rooms = self.rooms.lock().unwrap();
        let of_room = may["roomAdmin"] == true && may["room"] == room;
        match what {
            "CreateRoom" if may["roomCreate"] == true => {
                rooms.entry(room.to_string()).or_default();
                Json(json!({"sid":"RM_example","name":room,"empty_timeout":120})).into_response()
            }
            "DeleteRoom" if may["roomCreate"] == true => done(rooms.remove(room).is_some()),
            "ListRooms" if may["roomList"] == true => {
                let names = body["names"].as_array().unwrap().iter();
                let found = names.filter(|name| rooms.contains_key(name.as_str().unwrap()));
                let found = found.map(|name| json!({"sid":"RM_example","name":name}));
                Json(json!({"rooms": found.collect::<Vec<_>>()})).into_response()
            }
            "ListParticipants" if of_room => {
                // Of a room that is not there it says the same as of an empty one.
                let there = rooms.get(room).into_iter().flatten();
                let there = there.map(|name| json!({"identity":name,"state":"ACTIVE"}));
                Json(json!({"participants": there.collect::<Vec<_>>()})).into_response()
            }
            "RemoveParticipant" if of_room => {
                let there = rooms.entry(room.to_string()).or_default();
                let before = there.len();
                there.retain(|name| body["identity"] != name.as_str());
                done(there.len() < before)
            }
            "validate" if may["roomJoin"] == true => done(rooms.contains_key(room)),
            _ => denied(),
        }
    }
}

fn denied() -> Response {
    let said = json!({"code":"unauthenticated","msg":"permissions denied"});
    (StatusCode::UNAUTHORIZED, Json(said)).into_response()
}

fn done(was_there: bool) -> Response {
    let said = json!({"code":"not_found","msg":"requested room does not exist"});
    if was_there {
        Json(json!({})).into_response()
    } else {
        (StatusCode::NOT_FOUND, Json(said)).into_response()
    }
}

async fn answer(
    State(one): State<Arc<LiveKit>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let bearer = headers
        .get("authorization")
        .map(|said| said.to_str().unwrap());
    let token = bearer.and_then(|said| said.strip_prefix("Bearer "));
    let Some(leave) = token.and_then(checked) else {
        return denied();
    };
    let asked = Asked {
        path: uri.path().to_string(),
        body: serde_json::from_slice(&body).unwrap_or_default(),
        leave,
    };
    one.asked.lock().unwrap().push(asked.clone());
    if let Some(status) = *one.instead.lock().unwrap() {
        let elsewhere = [("location", "http://127.0.0.1:9/elsewhere")];
        return (status, elsewhere).into_response();
    }
    let Asked { path, leave, body } = asked;
    let may = &leave["video"];
    let named = [&body["room"], &body["name"], &may["room"]];
    let room = named
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or_default();
    let what = path.rsplit('/').next().unwrap();
    let answer = one.does(what, room, may, &body);
    if what == "CreateRoom" {
        one.tell("room_started", room).await;
    }
    answer
}

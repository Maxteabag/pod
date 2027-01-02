//! LiveKit as the media server: one of the operator's own, or theirs in the cloud. Both are asked
//! in the same way, and only the addresses and the key differ.
use crate::token;
use org_core::calls::{Asked, Key, MediaServer, Unreachable};
use org_core::net::operator_url;
use org_core::{now_ms, ApiError};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(5);
/// How long a room waits for the first to come: longer than it rings and they connect.
const EMPTY_S: u32 = 120;
/// How long it waits once the last has gone: longer than somebody has to come back.
const LEFT_S: u32 = 60;
/// The two, and the recorder.
const PEOPLE: u32 = 3;

pub struct LiveKit {
    api: Url,
    key: Key,
    client: Client,
}

#[derive(Deserialize)]
struct Named {
    identity: String,
}

#[derive(Deserialize, Default)]
struct Participants {
    #[serde(default)]
    participants: Vec<Named>,
}

#[derive(Deserialize, Default)]
struct Rooms {
    #[serde(default)]
    rooms: Vec<Value>,
}

enum Answer {
    Done(Value),
    NotThere,
}

fn client() -> Result<Client, ApiError> {
    let client = Client::builder()
        .timeout(PATIENCE)
        // What is sent there lets its reader into calls, so it goes there and nowhere else.
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    client
        .build()
        .map_err(|_| ApiError::internal("cannot make a client for the media server"))
}

/// The same place in the words of a request: `wss` is `https`.
pub(crate) fn asked_at(url: &str) -> Result<Url, ApiError> {
    let place = url
        .trim()
        .strip_prefix("ws")
        .map(|rest| format!("http{rest}"));
    let begins = || ApiError::bad_request("invalid_url", "it begins with wss://");
    operator_url(&place.ok_or_else(begins)?)
}

/// Whether somebody with this way in would be let in at the place where the apps connect to. It
/// is asked there as they ask it, and nobody enters.
pub(crate) async fn lets_in(url: &str, way: &str) -> Result<bool, Unreachable> {
    let failed = |why: String| Unreachable(format!("{url}: {why}"));
    let asked = asked_at(url)
        .and_then(|place| Ok((place, client()?)))
        .map_err(|err| failed(err.message))?;
    let (place, client) = asked;
    let place = place.join("rtc/validate");
    let place = place.map_err(|_| failed("no address".to_string()))?;
    let sent = client.get(place).bearer_auth(way).send().await;
    let status = sent.map_err(|err| failed(err.to_string()))?.status();
    match status.as_u16() {
        200 => Ok(true),
        401 | 403 => Ok(false),
        other => Err(failed(format!("answers {other}"))),
    }
}

impl LiveKit {
    pub fn new(api_url: &str, key: Key) -> Result<Self, ApiError> {
        Ok(Self {
            api: operator_url(api_url)?,
            key,
            client: client()?,
        })
    }

    /// `about` is the room that the leave is for. Without one it is for making and ending rooms.
    async fn ask(
        &self,
        method: &str,
        about: Option<&str>,
        body: Value,
    ) -> Result<Answer, Unreachable> {
        let failed = |why: String| Unreachable(format!("{method}: {why}"));
        let url = self
            .api
            .join(&format!("twirp/livekit.RoomService/{method}"))
            .map_err(|_| failed("no address".to_string()))?;
        let leave = token::admin(&self.key, about, now_ms()).map_err(|err| failed(err.message))?;
        let send = || {
            let request = self.client.post(url.clone()).bearer_auth(&leave);
            request.json(&body).send()
        };
        // After hours in which nobody asked it anything, on a machine that is short of memory, it
        // may take longer to wake up than anybody waits here. So it is asked once more, and each of
        // these may be asked twice. The address may be in what went wrong, and nothing secret.
        let answer = match send().await {
            Ok(answer) => answer,
            Err(_) => send().await.map_err(|err| failed(err.to_string()))?,
        };
        let status = answer.status();
        let said: Value = answer.json().await.unwrap_or_default();
        if status.is_success() {
            return Ok(Answer::Done(said));
        }
        if said["code"] == "not_found" {
            return Ok(Answer::NotThere);
        }
        let code = said["code"].as_str().unwrap_or_default();
        Err(failed(format!("{} {code}", status.as_u16())))
    }

    async fn is_there(&self, room: &str) -> Result<bool, Unreachable> {
        let asked = json!({ "names": [room] });
        let Answer::Done(said) = self.ask("ListRooms", None, asked).await? else {
            return Ok(false);
        };
        let found: Rooms = serde_json::from_value(said).unwrap_or_default();
        Ok(!found.rooms.is_empty())
    }
}

impl MediaServer for LiveKit {
    fn open<'a>(&'a self, room: &'a str) -> Asked<'a, ()> {
        Box::pin(async move {
            let wanted = json!({
                "name": room,
                "empty_timeout": EMPTY_S,
                "departure_timeout": LEFT_S,
                "max_participants": PEOPLE,
            });
            match self.ask("CreateRoom", None, wanted).await? {
                Answer::Done(_) => Ok(()),
                Answer::NotThere => Err(Unreachable("CreateRoom: not_found".to_string())),
            }
        })
    }

    fn close<'a>(&'a self, room: &'a str) -> Asked<'a, ()> {
        Box::pin(async move {
            self.ask("DeleteRoom", None, json!({ "room": room }))
                .await?;
            Ok(())
        })
    }

    fn present<'a>(&'a self, room: &'a str) -> Asked<'a, Option<Vec<String>>> {
        Box::pin(async move {
            let asked = json!({ "room": room });
            let Answer::Done(said) = self.ask("ListParticipants", Some(room), asked).await? else {
                return Ok(None);
            };
            let found: Participants = serde_json::from_value(said)
                .map_err(|_| Unreachable("ListParticipants: not understood".to_string()))?;
            // An empty room and none at all are answered alike.
            if found.participants.is_empty() && !self.is_there(room).await? {
                return Ok(None);
            }
            let names = found.participants.into_iter().map(|one| one.identity);
            Ok(Some(names.collect()))
        })
    }

    fn remove<'a>(&'a self, room: &'a str, identity: &'a str) -> Asked<'a, ()> {
        Box::pin(async move {
            let whom = json!({"room": room, "identity": identity});
            self.ask("RemoveParticipant", Some(room), whom).await?;
            Ok(())
        })
    }
}

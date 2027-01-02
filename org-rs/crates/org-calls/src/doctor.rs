//! Whether calls work the way they are set up, for the operator to ask before anybody calls. It
//! asks everything that this server needs of the media server. Whether sound and pictures get
//! through, the recorder says of itself: it has what it takes to send some.
use crate::{config, livekit, store, token};
use org_core::calls::{audio_dir, Calls};
use org_core::media::{largest_file, Room};
use org_core::{get_meta_conn, now_ms, ApiError};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio::time::{sleep, Instant};

/// What the rooms are called that are made to see whether word of them comes. No call has such
/// a name.
const PROBE: &str = "doctor_";
/// Where the running server notes the last of them that it heard of.
const HEARD: &str = "calls_doctor";
const NO_DATA: &str = "say with --data or POD_ORG_DATA where the server keeps its data";
const PATIENCE: Duration = Duration::from_secs(10);
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// Two who are no persons, and meet in such a room.
pub(crate) const GUESTS: [&str; 2] = ["usr_one:dev_one", "usr_two:dev_two"];

pub(crate) fn probe() -> String {
    format!("{PROBE}{}", uuid::Uuid::new_v4().simple())
}

/// Whether this room is one of the doctor's.
pub(crate) fn is_probe(room: &str) -> bool {
    room.starts_with(PROBE)
}

pub(crate) fn heard_of(conn: &Connection, room: &str) -> Result<(), ApiError> {
    org_core::set_meta_conn(conn, HEARD, room)
}

/// What was found, part by part. Of the parts after the first that fails nothing can be said.
#[derive(Default)]
struct Findings {
    parts: Vec<Value>,
    failed: bool,
}

impl Findings {
    async fn part(
        &mut self,
        name: &str,
        look: impl std::future::Future<Output = Result<(), String>>,
    ) {
        let part = if self.failed {
            json!({"part": name, "ok": null, "why": "not tried"})
        } else {
            match look.await {
                Ok(()) => json!({"part": name, "ok": true}),
                Err(why) => {
                    self.failed = true;
                    json!({"part": name, "ok": false, "why": why})
                }
            }
        };
        self.parts.push(part);
    }

    /// Nothing else hangs on this one, so it is always said.
    fn disk(&mut self, room: Result<Room, String>) {
        self.parts.push(match room {
            Ok(room) => {
                let ok = store::may_begin(&room);
                self.failed |= !ok;
                let mut part = json!({"part": "disk", "ok": ok, "free_bytes": room.free,
                    "stays_free_bytes": room.stays});
                if !ok {
                    part["why"] = json!("there is no room to record calls");
                }
                part
            }
            Err(why) => {
                self.failed = true;
                json!({"part": "disk", "ok": false, "why": why})
            }
        });
    }
}

/// `setting` is what the operator has set for a name, and `data` is where the running server keeps
/// its data. The answer has `ok`, and says of each part how it is.
pub async fn examine(setting: impl Fn(&str) -> Option<String>, data: Option<&Path>) -> Value {
    let mut found = Findings::default();
    let room_for_recordings = room_for_recordings(setting("POD_ORG_MAX_FILE_MIB"), data);
    let calls = config::configured(setting);
    let set_up = match &calls {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err("POD_ORG_CALLS is not set, so nobody calls anybody".to_string()),
        Err(err) => Err(err.message.clone()),
    };
    found.part("settings", async { set_up }).await;
    let calls = calls.ok().flatten();
    let room = probe();
    let calls = calls.as_ref();
    found.part("media_server", opens(calls, &room)).await;
    found.part("ways_in", lets_in(calls, &room)).await;
    found.part("webhook", hears(data, &room)).await;
    if let Some(calls) = calls {
        // It ends by itself soon if this does not reach it.
        let _ = calls.server.close(&room).await;
    }
    found.disk(room_for_recordings);
    json!({"ok": !found.failed, "parts": found.parts})
}

/// What the running server goes by. It has the same settings.
fn room_for_recordings(largest: Option<String>, data: Option<&Path>) -> Result<Room, String> {
    let largest = largest_file(largest).map_err(|err| err.message)?;
    let audio = audio_dir(data).ok_or(NO_DATA)?;
    Room::at(&audio, largest).map_err(|err| format!("{}: {err}", audio.display()))
}

fn none() -> String {
    "there is no media server".to_string()
}

async fn opens(calls: Option<&Calls>, room: &str) -> Result<(), String> {
    let calls = calls.ok_or_else(none)?;
    calls.server.open(room).await.map_err(|err| err.0)?;
    match calls.server.present(room).await.map_err(|err| err.0)? {
        Some(people) if people.is_empty() => Ok(()),
        Some(_) => Err("somebody is in a room that was made just now".to_string()),
        None => Err("a room that was made just now is not there".to_string()),
    }
}

/// Two people get in where the apps connect to, and nobody without the key does.
async fn lets_in(calls: Option<&Calls>, room: &str) -> Result<(), String> {
    let calls = calls.ok_or_else(none)?;
    let now = now_ms();
    for name in GUESTS {
        let way = token::join(&calls.key, room, name, now).map_err(|err| err.message)?;
        if !livekit::lets_in(&calls.url, &way)
            .await
            .map_err(|err| err.0)?
        {
            return Err(format!("{} refuses a way in of this server", calls.url));
        }
    }
    let mut other = calls.key.clone();
    other.secret = uuid::Uuid::new_v4().to_string();
    let forged = token::join(&other, room, GUESTS[0], now).map_err(|err| err.message)?;
    if livekit::lets_in(&calls.url, &forged)
        .await
        .map_err(|err| err.0)?
    {
        return Err(format!("{} lets anybody in", calls.url));
    }
    Ok(())
}

/// The running server hears from the media server that the room was made.
async fn hears(data: Option<&Path>, room: &str) -> Result<(), String> {
    let data = data.ok_or(NO_DATA)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(data.join("org.db"), flags)
        .map_err(|err| format!("cannot read the data of the server: {err}"))?;
    let until = Instant::now() + PATIENCE;
    while Instant::now() < until {
        let heard = get_meta_conn(&conn, HEARD).map_err(|err| err.message)?;
        if heard.as_deref() == Some(room) {
            return Ok(());
        }
        sleep(LOOK_AGAIN).await;
    }
    Err(
        "the server did not hear from the media server: it has to run, and the `webhook` of the \
         media server has to name its address with /v1/calls/webhook, and the same key"
            .to_string(),
    )
}

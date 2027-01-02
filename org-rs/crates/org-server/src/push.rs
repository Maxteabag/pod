//! Tells phones what happened while their app was not running. What is still to be told is in the
//! database, so a server that stops leaves it to the next, and of two servers one tells it. What
//! there is to say is looked up only when it is said: what was read by then, or concerns nobody
//! any more, is not.
use crate::attention;
use crate::usage::Remote;
use org_core::push::{Address, Kind, Notification, Outcome, Push};
use org_core::ringing::RUNG_BY;
use org_core::{now_ms, ApiError, AppState};
use org_rooms::{Meant, News};
use rusqlite::{params, Connection, Row};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;

mod sealed;

/// How long a server has for sending what it took. After that another one may take it.
const LEASE_MS: i64 = 60_000;
/// What does not get through waits for a second, then for two, then for four, which with this many
/// tries is about an hour.
const TRIES: u32 = 12;
/// How long after a push a phone rings at the most. The relay takes none for more than 45 seconds
/// by its own clock, which may be a little behind this one.
const RINGS_MS: i64 = 44_000;

/// A phone, and whose it is.
struct Phone {
    device_id: String,
    user_id: String,
    /// From when on it reads direct messages.
    since_ms: i64,
    sandbox: bool,
    alert: Option<String>,
    /// What it is made to ring by, if it can be.
    voip: Option<String>,
    origin: Option<String>,
    previews: bool,
    /// What names and words are sealed with on their way, if it gave such a key.
    sealing_key: Option<String>,
    /// Its app is told only that there is something, and looks for itself.
    is_android: bool,
    /// Whether they run the organization.
    is_administrator: bool,
}

/// What a phone is to be told now.
pub struct Due {
    way: Arc<dyn Push>,
    device_id: String,
    topic: String,
    id: String,
    mark: i64,
    tries: u32,
    address: String,
    sandbox: bool,
    sealing_key: Option<String>,
    push: Notification,
}

/// Adds what an alert says. By the key the app has it in the language of the phone, and puts these
/// into it. An app that does not know the key shows the English words.
fn say(payload: &mut Value, key: &str, args: &[&str], english: String) {
    payload["aps"]["alert"] = json!({"body": english});
    payload["body_loc_key"] = json!(format!("notify.body.{key}"));
    payload["body_loc_args"] = json!(args);
}

/// The name of a room may be of any length, and a push not.
fn shortened(name: &str) -> String {
    const MOST: usize = 80;
    match name.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name.to_string(),
    }
}

impl Phone {
    /// The phone of a member who is there, on a device that may read direct messages.
    fn load(conn: &Connection, device_id: &str) -> Result<Option<Self>, ApiError> {
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT d.id, d.user_id, d.private_from_ms, p.environment, p.alert, p.origin, p.previews,
                    {RUNG_BY},
                    u.role IN ('org_owner', 'org_admin'), p.sealing_key, p.platform = 'android'
             FROM push_devices p JOIN devices d ON d.id = p.device_id
             JOIN users u ON u.id = d.user_id
             WHERE d.id = ?1 AND d.revoked = 0 AND d.kind = 'app' AND u.active != 0
               AND d.private_from_ms IS NOT NULL"
        ))?;
        let read = |row: &Row<'_>| {
            Ok(Self {
                device_id: row.get(0)?,
                user_id: row.get(1)?,
                since_ms: row.get(2)?,
                sandbox: row.get::<_, String>(3)? == "sandbox",
                alert: row.get(4)?,
                origin: row.get(5)?,
                previews: row.get(6)?,
                voip: row.get(7)?,
                is_administrator: row.get(8)?,
                sealing_key: row.get(9)?,
                is_android: row.get(10)?,
            })
        };
        let mut found = stmt.query_map([device_id], read)?;
        Ok(found.next().transpose()?)
    }

    /// The latest message in a room of theirs that they have not read. Its words are left out,
    /// unless they want them and the organization lets such words go to services outside.
    fn message(
        &self,
        conn: &Connection,
        org_id: &str,
        room_id: &str,
        now: i64,
    ) -> Result<Option<(String, Notification)>, ApiError> {
        let news = org_rooms::news(conn, room_id, &self.user_id, self.since_ms, now)?;
        let (Some(News { message, room }), Some(alert_to)) = (news, self.alert.clone()) else {
            return Ok(None);
        };
        // What a room is called goes out only where nobody on the way can read it.
        let room = room.filter(|_| self.sealing_key.is_some());
        let room = room.map(|(room, meant)| (shortened(&room), meant));
        let name = message.from_agent.as_ref();
        let name = name.unwrap_or(&message.from_display_name);
        let shown = self.previews
            && Remote::Chat.check(conn, &self.user_id).is_ok()
            && Remote::Chat.check(conn, &message.from_user_id).is_ok();
        let mut payload = json!({
            "aps": {
                "sound": "default",
                "thread-id": format!("{org_id}/{room_id}"),
                // The app looks at it before the phone shows it.
                "mutable-content": 1,
            },
            "kind": "org-message",
            "org_id": org_id,
            "origin": self.origin,
            "device_id": self.device_id,
            "room_id": room_id,
            "seq": message.seq,
        });
        if shown {
            let said = message.preview();
            payload["aps"]["alert"] = match &room {
                Some((room, _)) => json!({"title": room, "body": format!("{name}: {said}")}),
                None => json!({"title": name, "body": said}),
            };
        } else if let Some((room, meant)) = &room {
            let (key, english) = match meant {
                Meant::ByName => ("room_mention", format!("{name} mentioned you in {room}")),
                Meant::AsAnAnswer => ("room_reply", format!("{name} replied to you in {room}")),
                Meant::ForAll => ("room_message", format!("New message from {name} in {room}")),
            };
            say(&mut payload, key, &[name, room], english);
        } else {
            let english = format!("New message from {name}");
            say(&mut payload, "message_from", &[name], english);
        }
        let name = format!("org-message:{room_id}");
        Ok(Some((alert_to, Notification::alert(name, payload))))
    }

    /// That somebody calls them, for as long as it rings, or else that they missed it. A phone that
    /// was not made to ring at the first try is told in words, so that no try keeps it waiting.
    fn call(
        &self,
        conn: &Connection,
        org_id: &str,
        call_id: &str,
        tries: u32,
        now: i64,
    ) -> Result<Option<(String, Notification)>, ApiError> {
        // No app for Android has a page for calls yet.
        if self.is_android {
            return Ok(None);
        }
        let ring = org_calls::ring(conn, call_id, &self.user_id, self.since_ms, now)?;
        let Some(ring) = ring else {
            return Ok(None);
        };
        let (name, caller) = (format!("org-call:{call_id}"), &ring.caller_name);
        let mut payload = json!({
            "org_id": org_id,
            "origin": self.origin,
            "call_id": call_id,
            "room_id": ring.room_id,
            "caller_name": caller,
            "media": ring.media,
        });
        let Some(until) = ring.until else {
            if !org_rooms::wants_news(conn, &ring.room_id, &self.user_id, now)? {
                return Ok(None);
            }
            payload["kind"] = json!("org-call-missed");
            payload["device_id"] = json!(self.device_id);
            payload["aps"] = json!({
                "sound": "default",
                "thread-id": format!("{org_id}/{}", ring.room_id),
                "mutable-content": 1,
            });
            let english = format!("Missed call from {caller}");
            say(&mut payload, "call_missed", &[caller], english);
            let alert = self.alert.clone();
            return Ok(alert.map(|to| (to, Notification::alert(name, payload))));
        };
        // With less than a second left nobody gets to the phone in time.
        if until - now < 1_000 {
            return Ok(None);
        }
        let until = until.min(now + RINGS_MS);
        // In whole seconds, and never for longer than it rings.
        let expiration = until / 1000;
        payload["expires_at"] = json!(until);
        if let Some(to) = self.voip.clone().filter(|_| tries == 0) {
            payload["kind"] = json!("org-call");
            return Ok(Some((to, Notification::call(name, expiration, payload))));
        }
        payload["kind"] = json!("org-call-alert");
        payload["device_id"] = json!(self.device_id);
        payload["aps"] = json!({
            "sound": "default",
            "interruption-level": "time-sensitive",
            "mutable-content": 1,
        });
        let english = format!("{caller} is calling");
        say(&mut payload, "call_ringing", &[caller], english);
        let alert = Notification::alert(name, payload).until(expiration);
        Ok(self.alert.clone().map(|to| (to, alert)))
    }

    /// Something that needs them, if it still does. What can wait makes no sound.
    fn attention(&self, state: &AppState, id: &str) -> Option<(String, Notification)> {
        if !self.is_administrator {
            return None;
        }
        let mut items = attention::items(state).into_iter();
        let item = items.find(|item| item.id == id);
        let (item, alert_to) = item.zip(self.alert.clone())?;
        let mut payload = json!({
            "aps": {"mutable-content": 1},
            "kind": "org-attention",
            "org_id": state.org_id,
            "origin": self.origin,
            "device_id": self.device_id,
            "id": id,
        });
        if item.level > 1 {
            payload["aps"]["sound"] = json!("default");
        }
        let (key, args, english) = item.words;
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        say(&mut payload, key, &args, english);
        let name = format!("org-attention:{id}");
        Some((alert_to, Notification::alert(name, payload)))
    }
}

/// Takes what is to be told by `now`.
pub fn due(state: &AppState, now: i64) -> Result<Vec<Due>, ApiError> {
    let Some(way) = &state.push else {
        return Ok(Vec::new());
    };
    state.db.write(|conn| {
        let mut stmt = conn.prepare_cached(
            "UPDATE push_queue SET due_ms = ?1 + ?2 WHERE due_ms <= ?1
             RETURNING device_id, topic, id, mark, tries",
        )?;
        let taken = stmt.query_map([now, LEASE_MS], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
        let taken = taken.collect::<Result<Vec<(String, String, String, i64, u32)>, _>>()?;
        let mut told = Vec::new();
        for (device_id, topic, id, mark, tries) in taken {
            let phone = Phone::load(conn, &device_id)?;
            let push = match &phone {
                Some(phone) => match topic.as_str() {
                    "message" => phone.message(conn, &state.org_id, &id, now)?,
                    "attention" => phone.attention(state, &id),
                    _ => phone.call(conn, &state.org_id, &id, tries, now)?,
                },
                None => None,
            };
            match (phone, push) {
                (Some(phone), Some((address, mut push))) => {
                    if phone.is_android {
                        sealed::only_ids(&mut push);
                    }
                    told.push(Due {
                        way: way.clone(),
                        device_id: phone.device_id,
                        topic,
                        id,
                        mark,
                        tries,
                        address,
                        sandbox: phone.sandbox,
                        sealing_key: phone.sealing_key,
                        push,
                    });
                }
                _ => done(conn, &device_id, &topic, &id, mark)?,
            }
        }
        Ok(told)
    })
}

/// There is nothing more to tell, unless something came meanwhile.
fn done(
    conn: &Connection,
    device_id: &str,
    topic: &str,
    id: &str,
    mark: i64,
) -> Result<(), ApiError> {
    conn.prepare_cached(
        "DELETE FROM push_queue WHERE device_id = ?1 AND topic = ?2 AND id = ?3 AND mark = ?4",
    )?
    .execute(params![device_id, topic, id, mark])?;
    Ok(())
}

impl Due {
    pub async fn send(mut self, state: &AppState) -> Result<(), ApiError> {
        if let Some(key) = &self.sealing_key {
            sealed::seal_push(&mut self.push.payload, key);
        }
        let to = Address {
            address: &self.address,
            sandbox: self.sandbox,
        };
        let outcome = self.way.send(to, &self.push).await;
        if let Outcome::Refused(reason) = &outcome {
            eprintln!("a push was not taken: {reason}");
        }
        state.db.write(|conn| self.finish(conn, &outcome, now_ms()))
    }

    fn finish(&self, conn: &Connection, outcome: &Outcome, now: i64) -> Result<(), ApiError> {
        if *outcome == Outcome::Gone {
            self.forget(conn)?;
        }
        match outcome {
            // It does not ring, and so its owner is told in words, at once.
            _ if self.push.push_type == Kind::Voip && *outcome != Outcome::Sent => {
                self.again(conn, now)
            }
            Outcome::Later(wait) if self.tries + 1 < TRIES => {
                let wait = wait.max(&Duration::from_secs(1 << self.tries)).as_millis();
                self.again(
                    conn,
                    now.saturating_add(i64::try_from(wait).unwrap_or(i64::MAX)),
                )
            }
            _ => done(conn, &self.device_id, &self.topic, &self.id, self.mark),
        }
    }

    fn again(&self, conn: &Connection, due_ms: i64) -> Result<(), ApiError> {
        conn.prepare_cached(
            "UPDATE push_queue SET due_ms = ?5, tries = tries + 1
             WHERE device_id = ?1 AND topic = ?2 AND id = ?3 AND mark = ?4",
        )?
        .execute(params![
            self.device_id,
            self.topic,
            self.id,
            self.mark,
            due_ms
        ])?;
        Ok(())
    }

    /// Forgets what the phone is not reached by any more. The app may have given another one
    /// since, and that one is not gone.
    fn forget(&self, conn: &Connection) -> Result<(), ApiError> {
        conn.execute(
            "UPDATE push_devices SET alert = nullif(alert, ?2), voip = nullif(voip, ?2)
             WHERE device_id = ?1",
            [&self.device_id, &self.address],
        )?;
        conn.execute(
            "DELETE FROM push_devices WHERE device_id = ?1 AND alert IS NULL AND voip IS NULL",
            [&self.device_id],
        )?;
        Ok(())
    }
}

/// How long there is nothing to do, unless somebody rings.
fn idle(state: &AppState) -> Result<Duration, ApiError> {
    let next: Option<i64> = state.db.with_conn(|conn| {
        let mut stmt = conn.prepare_cached("SELECT min(due_ms) FROM push_queue")?;
        Ok(stmt.query_row([], |row| row.get(0))?)
    })?;
    let wait = next.map_or(LEASE_MS, |next| next - now_ms());
    Ok(Duration::from_millis(wait.clamp(0, LEASE_MS) as u64))
}

/// Tells phones for as long as the server runs.
pub async fn run(state: AppState) {
    if state.push.is_none() {
        return std::future::pending().await;
    }
    let mut news = state.org_events.subscribe();
    let mut sending = JoinSet::new();
    loop {
        news.borrow_and_update();
        let mut wait = idle(&state);
        if matches!(wait, Ok(wait) if wait.is_zero()) {
            match due(&state, now_ms()) {
                Ok(told) => {
                    for push in told {
                        let state = state.clone();
                        sending.spawn(async move { push.send(&state).await });
                    }
                    wait = idle(&state);
                }
                Err(err) => wait = Err(err),
            }
        }
        let wait = wait.unwrap_or_else(|_| {
            eprintln!("could not read what phones are to be told");
            Duration::from_secs(5)
        });
        tokio::select! {
            _ = news.changed() => {}
            () = tokio::time::sleep(wait) => {}
            sent = sending.join_next(), if !sending.is_empty() => {
                if !matches!(sent, Some(Ok(Ok(())))) {
                    eprintln!("could not keep what came of a push");
                }
            }
        }
    }
}

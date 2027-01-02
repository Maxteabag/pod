//! What needs an administrator: a disk with little room left. They read it whenever they like. Their
//! devices hear when it is something else, and their phones once of each that is new or worse.
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use org_core::events::record_me_updated;
use org_core::media::Level;
use org_core::{get_meta_conn, now_ms, push, set_meta_conn, ApiError, AppState, Principal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

const BOOK: &str = "attention";
/// What comes and goes is told once within this time.
const AGAIN_MS: i64 = 24 * 3_600_000;

pub fn router() -> Router<AppState> {
    Router::new().route("/v1/org/attention", get(read))
}

pub(crate) struct Item {
    pub id: String,
    /// Whoever was told of it is told again when this is more.
    pub level: u8,
    said: Value,
    /// What a phone shows: the key to words of its own, what goes into them, and English ones.
    pub words: (&'static str, Vec<String>, String),
}

impl Item {
    /// As an administrator reads it. An app that does not know what it is shows the English words.
    fn said(mut self) -> Value {
        self.said["id"] = json!(self.id);
        self.said["text"] = json!(self.words.2);
        self.said
    }
}

/// The disks that have little room left, each once, with what is on it.
pub(crate) fn items(state: &AppState) -> Vec<Item> {
    let calls = state.calls.as_ref().and_then(|_| state.room_for_calls());
    let mut disks: Vec<(_, Vec<_>)> = Vec::new();
    for (what, room) in [("files", state.media.room()), ("recordings", calls)] {
        let Some(room) = room else {
            continue;
        };
        match disks
            .iter_mut()
            .find(|(known, _)| room.shares_disk_with(known))
        {
            Some((_, holds)) => holds.push(what),
            None => disks.push((room, vec![what])),
        }
    }
    let named = &state.org_name;
    let items = disks.into_iter().filter_map(|(room, holds)| {
        let level = room.level()?;
        let (key, english) = match level {
            Level::Low => ("disk_low", format!("The disk of {named} is almost full.")),
            Level::Full => {
                let holds = holds.join(" and ");
                let english = format!("The disk of {named} is full. It takes no more {holds}.");
                ("disk_full", english)
            }
        };
        Some(Item {
            id: format!("disk:{}", holds[0]),
            level: level as u8,
            said: json!({"kind": "disk", "holds": holds, "level": level.as_str(),
                "free_bytes": room.free, "stays_free_bytes": room.stays}),
            words: (key, vec![named.clone()], english),
        })
    });
    items.collect()
}

async fn read(
    State(state): State<AppState>,
    principal: Principal,
) -> Result<Json<Value>, ApiError> {
    if !principal.is_org_admin() {
        return Err(ApiError::forbidden(
            "forbidden",
            "organization administrator required",
        ));
    }
    let items: Vec<_> = items(&state).into_iter().map(Item::said).collect();
    Ok(Json(json!({"as_of": now_ms(), "items": items})))
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Told {
    level: u8,
    at: i64,
    /// The least that it was since. What was better for a while, or gone, is news again, and not
    /// on the same day.
    since: u8,
}

/// What administrators know by now.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
struct Book {
    /// What their devices read last.
    list: Vec<(String, u8)>,
    /// What their phones showed.
    told: BTreeMap<String, Told>,
}

impl Book {
    /// Brings it up to date. Answers what is new to them, or worse.
    fn note<'a>(&mut self, items: &'a [Item], now: i64) -> Vec<&'a Item> {
        let list = items.iter().map(|item| (item.id.clone(), item.level));
        self.list = list.collect();
        let mut news: Vec<_> = items.iter().collect();
        self.told.retain(|id, told| {
            let item = news.iter().find(|item| item.id == *id);
            told.since = told.since.min(item.map_or(0, |item| item.level));
            told.since > 0 || told.at > now - AGAIN_MS
        });
        news.retain(|item| {
            self.told.get(&item.id).is_none_or(|told| {
                let known = if told.at > now - AGAIN_MS {
                    told.level
                } else {
                    told.since
                };
                item.level > known
            })
        });
        for item in &news {
            let told = Told {
                level: item.level,
                at: now,
                since: item.level,
            };
            self.told.insert(item.id.clone(), told);
        }
        news
    }
}

/// Tells the administrators what they do not know yet.
pub fn tell(state: &AppState, now: i64) -> Result<(), ApiError> {
    let items = items(state);
    let changed = state.db.write(|conn| {
        let known = get_meta_conn(conn, BOOK)?;
        // One that cannot be read is begun anew.
        let known = known.and_then(|known| serde_json::from_str(&known).ok());
        let known: Book = known.unwrap_or_default();
        let mut book = known.clone();
        for item in book.note(&items, now) {
            eprintln!("an administrator is needed: {}", item.words.2);
            push::administrators_needed(conn, &item.id, now)?;
        }
        let changed = book.list != known.list;
        if changed {
            let mut stmt = conn.prepare(
                "SELECT id FROM users WHERE active != 0 AND role IN ('org_owner', 'org_admin')",
            )?;
            let administrators = stmt.query_map([], |row| row.get(0))?;
            for user_id in administrators.collect::<Result<Vec<String>, _>>()? {
                record_me_updated(conn, &state.org_id, &user_id, "attention")?;
            }
        }
        if book != known {
            set_meta_conn(conn, BOOK, &serde_json::to_string(&book)?)?;
        }
        Ok(changed)
    })?;
    if changed {
        // Phones are told by somebody who listens to this as well.
        state.org_events.send_replace(());
    }
    Ok(())
}

/// Tells them for as long as the server runs.
pub async fn run(state: AppState) {
    let mut minute = tokio::time::interval(Duration::from_secs(60));
    loop {
        minute.tick().await;
        if let Err(err) = tell(&state, now_ms()) {
            eprintln!("could not tell what needs an administrator: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(level: u8) -> Item {
        Item {
            id: "disk:files".to_string(),
            level,
            said: Value::Null,
            words: ("disk_low", Vec::new(), String::new()),
        }
    }

    #[test]
    fn of_each_thing_a_phone_is_told_once_and_again_when_it_is_worse_or_comes_back() {
        let [gone, low, full] = [None, Some(1), Some(2)];
        let mut book = Book::default();
        for (hour, now, is_told) in [
            (0, &low, true),
            (1, &low, false),
            (2, &full, true),
            // It is better for a while, and as bad again on the same day.
            (3, &low, false),
            (4, &full, false),
            (5, &gone, false),
            (6, &low, false),
            (25, &low, false),
            // As bad as it was the day before, and not as it has been since.
            (26, &full, true),
            (100, &full, false),
            (101, &low, false),
            (200, &low, false),
            (201, &full, true),
            (202, &gone, false),
            (224, &low, false),
            // It came back, and is still there the next day.
            (225, &low, true),
        ] {
            let items: Vec<_> = now.iter().map(|level| item(*level)).collect();
            let told = book.note(&items, hour * 3_600_000);
            assert_eq!(told.len(), usize::from(is_told), "after {hour} hours");
        }
    }
}

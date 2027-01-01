//! The heartbeat at the Host's edge: a turn an idle agent is given so that it looks at what
//! it has standing.
//!
//! The rules are in [`clarp_kernel::heartbeat`]. Here is what is kept (the owner's settings
//! and what is remembered of each agent, whole, with the fleet), what the apps ask (the
//! settings, an agent's switch, an agent's cadence), and the runner that looks once a
//! minute who is due and sends that agent the prompt, as something the Host sends by
//! itself: only to an agent that is idle with nothing waiting, and never to one whose
//! durable goal wakes it.
//!
//! What an agent answers is the conversation's to keep (the actor writes an answer that
//! says no more than that nothing is to be done as one line that says so). What the answer
//! counts as is read here from the turn once it has ended: once for each turn.
//!
//! The routes answer as the Python Host's do (`server/lib/routes/heartbeat.py`): the same
//! statuses, bodies and words.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use clarp_kernel::heartbeat::{self as rules, Counted, Known, Settings};
use clarp_kernel::python;
use clarp_ports::kv::{KeyValue, StoreError, Write};
use clarp_protocol::requests::SendRequest;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::Unavailable;
use crate::edge::{self, App};
use crate::ids;

mod api;
mod sight;

pub use api::routes;
use sight::{Seen, seen};

/// What this desk keeps, declared once (`kept.rs`: the registry walks it at every start).
pub(crate) const KEPT: &[crate::kept::Kind] =
    &[crate::kept::Kind::book(KIND, crate::kept::Key::Plain, fits_book).by_entries(unfit_entries)];

/// The kind of thing the heartbeat's book is, among what is left with the fleet.
const KIND: &str = "heartbeat";
const ALL: &str = "all";

/// What is kept: the owner's settings, what is remembered of each agent by its id, and the
/// heartbeat's turn that was last counted for each.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Book {
    settings: Settings,
    agents: BTreeMap<String, rules::State>,
    counted: BTreeMap<String, String>,
}

/// Prepare an offline policy import without replacing the destination's heartbeat state.
pub(crate) fn plan_import_settings(
    store: &dyn KeyValue,
    asked: Value,
) -> Result<(Settings, Option<Write>), StoreError> {
    let table = crate::fleet::shelf(KIND);
    let invalid = |_| StoreError("the Rust heartbeat policy could not be read".into());
    let mut book: serde_json::Map<String, Value> = match store.get(&table, ALL)? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(invalid)?,
        None => serde_json::Map::new(),
    };
    let kept = book.entry("settings").or_insert_with(|| json!({}));
    let previous: Settings = serde_json::from_value(kept.clone()).map_err(invalid)?;
    let next = previous.changed(&asked).map_err(StoreError)?;
    if previous == next {
        return Ok((previous, None));
    }
    // Change only known policy fields. Leave runtime and newer fields in the book as they are.
    let settings = kept
        .as_object_mut()
        .ok_or_else(|| StoreError("the Rust heartbeat policy is not an object".into()))?;
    let writes = [
        ("interval_sec", json!(next.interval_sec)),
        ("backoff_strategy", json!(next.backoff_strategy)),
        ("backoff_cap_sec", json!(next.backoff_cap_sec)),
        ("dormant_after_noops", json!(next.dormant_after_noops)),
    ];
    settings.extend(
        writes
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    );
    let body = serde_json::to_vec(&book)
        .map_err(|_| StoreError("the Rust heartbeat policy could not be encoded".into()))?;
    Ok((previous, Some((table, ALL.to_owned(), Some(body)))))
}

/// The heartbeat of this Host. `None` until its book was read where it is kept.
#[derive(Default)]
pub struct Desk {
    book: Arc<tokio::sync::Mutex<Option<Book>>>,
    /// The entries of its document that are not its book's, put back with every save.
    carried: std::sync::Mutex<crate::kept::Carried>,
    /// Wakes the runner when heartbeat settings or an agent's switch change.
    wake: tokio::sync::Notify,
}

/// Whether nobody is given a heartbeat (`CLARP_HEARTBEATS_DISABLED`).
pub(crate) fn disabled_set() -> bool {
    let said = std::env::var("CLARP_HEARTBEATS_DISABLED").unwrap_or_default();
    matches!(said.to_lowercase().as_str(), "1" | "true" | "yes")
}

/// The hours agents are given heartbeats in, on this machine's clock: `HH:MM-HH:MM`, empty for all.
pub(crate) fn active_hours_set() -> String {
    std::env::var("CLAUDE_PWA_HEARTBEAT_ACTIVE_HOURS").unwrap_or_default()
}

/// The fields of the heartbeat's book read entry by entry.
const ENTRIES: &[&str] = &["agents", "counted"];

fn fits_book(stored: &[u8]) -> bool {
    crate::kept::fits_carried::<Book, Value>(stored, ENTRIES)
}

fn unfit_entries(stored: &[u8]) -> Vec<String> {
    crate::kept::unfit::<Book, Value>(stored, ENTRIES)
}

impl Desk {
    /// One question to the book. What it changed is kept before this answers, and what was kept
    /// is then held also when whoever asked has hung up.
    async fn ask<T>(
        self: &Arc<Self>,
        app: &App,
        ask: impl FnOnce(&mut Book) -> T,
    ) -> Result<T, Unavailable> {
        let mut held = Arc::clone(&self.book).lock_owned().await;
        if held.is_none() {
            // Through the loader: a document that is not the book's is set aside, an entry that
            // is not is carried through (`kept.rs`); nobody is woken on a guess.
            let (book, carried) = app
                .fleet
                .read_book::<Book, Value>(KIND, ALL, ENTRIES)
                .await?;
            if let Ok(mut kept) = self.carried.lock() {
                *kept = carried;
            }
            *held = Some(book);
        }
        let Some(book) = held.as_mut() else {
            return Err(Unavailable::new(
                "the heartbeat's book could not be read".to_string(),
            ));
        };
        let mut next = book.clone();
        let answer = ask(&mut next);
        if next != *book {
            let (desk, fleet) = (Arc::clone(self), app.fleet.clone());
            let kept = tokio::spawn(async move {
                let carried = desk.carried.lock().map(|c| c.clone()).unwrap_or_default();
                let kept = crate::kept::saved(&next, &carried);
                fleet.keep(KIND, ALL.to_string(), Some(kept)).await?;
                fleet.written_over(KIND, ALL, &desk.carried, held.insert(next));
                Ok::<(), Unavailable>(())
            });
            kept.await
                .unwrap_or_else(|why| Err(Unavailable::new(why.to_string())))?;
        }
        Ok(answer)
    }
}

/// Seconds, of milliseconds.
fn seconds(ms: i64) -> f64 {
    ms as f64 / 1000.0
}

/// What is remembered of an agent, brought up to what was seen of it: the heartbeat's turn
/// that ended is counted, once, and a person who spoke to it since wakes it.
fn caught_up<'a>(book: &'a mut Book, agent_id: &str, seen: &Seen) -> &'a mut rules::State {
    let Book {
        settings,
        agents,
        counted,
    } = book;
    let state = agents.entry(agent_id.to_string()).or_default();
    // A run of interruptions begins with its first, and is not begun anew by a heartbeat
    // whose own turn is interrupted.
    state.saw(&seen.latest);
    if let Some((turn, what)) = &seen.turn
        && counted.get(agent_id) != Some(turn)
    {
        match what {
            Counted::Activity => state.was_active(),
            Counted::Nothing => state.found_nothing(settings, seen.latest.interrupted()),
            Counted::Neither => {}
        }
        counted.insert(agent_id.to_string(), turn.clone());
    }
    state.woken_by(seen.wake_signal_ms());
    // The actor folds the whole journal, including failures between heartbeat polls.
    if seen.latest.interrupted()
        && let Some(since) = seen.interrupted_since_ms
    {
        state.interrupted_since = seconds(since);
    }
    state
}

/// The prompt for an agent whose heartbeat is due now, when it is; and it is remembered as
/// started. Why not, otherwise, is the kernel's to say.
fn due(book: &mut Book, agent_id: &str, seen: &Seen, now_ms: i64) -> Option<String> {
    let policy = book.settings.clone();
    let state = caught_up(book, agent_id, seen);
    let now = seconds(now_ms);
    // Somebody spoke with it a moment ago: it is left alone for as long as its interval is.
    let age = now - seconds(seen.last_person_ms);
    let quiet = policy.interval_sec as f64;
    let recent_activity = if seen.last_person_ms != 0 && age < quiet {
        format!("recent-activity:{}s", (age.max(0.0)) as i64)
    } else {
        String::new()
    };
    let known = Known {
        latest: seen.latest.clone(),
        busy: seen.busy,
        active: false,
        compacting: false,
        recent_activity,
    };
    let why_not = rules::skip_reason(&known, state, &policy, now);
    if why_not == "dormant" {
        state.dormant = true;
    }
    if !why_not.is_empty() {
        return None;
    }
    state.started(now, seen.wake_signal_ms());
    let interrupted = seen.latest.interrupted() && !seen.latest.taken_down_by_a_restart();
    let plan = seen.plan.as_ref();
    let plan = plan.map(|(title, lines)| (title.as_str(), lines.as_slice()));
    Some(rules::prompt_text(interrupted, plan))
}

const MINUTES_OF_A_DAY: u32 = 24 * 60;

/// Whether a moment is in the owner's quiet hours, on this clock.
fn quiet_at(span: &str, at_ms: i64, zone: &TimeZone) -> bool {
    let Ok(at) = Timestamp::from_millisecond(at_ms) else {
        return false;
    };
    let clock = at.to_zoned(zone.clone()).time();
    let minute = i32::from(clock.hour()) * 60 + i32::from(clock.minute());
    rules::outside_active_hours(span, minute.unsigned_abs())
}

/// The first moment from this one on in which a heartbeat may be sent. `None`: there is none in
/// any day.
fn out_of_quiet(span: &str, from_ms: i64, zone: &TimeZone) -> Option<i64> {
    if !quiet_at(span, from_ms, zone) {
        return Some(from_ms);
    }
    let minute = from_ms.div_euclid(60_000);
    // A day in which the clock is set back is an hour longer.
    (1..=i64::from(MINUTES_OF_A_DAY) + 60)
        .map(|later| (minute + later) * 60_000)
        .find(|at| !quiet_at(span, *at, zone))
}

/// The runner's turn: every agent that has the heartbeat on is looked at, and the ones
/// that are due are sent the prompt. In the owner's quiet hours nobody is looked at, so that
/// what falls due then is sent once they are over.
async fn tick(app: &App) {
    if app.config.heartbeats_disabled
        || quiet_at(
            &app.config.heartbeat_active_hours,
            app.clock.now_ms(),
            &TimeZone::system(),
        )
    {
        return;
    }
    let directory = app.fleet.directory();
    for member in &directory.members {
        let record = &member.record;
        let here = record.archived_at_ms.is_none() && record.deleted_at_ms.is_none();
        if !record.heartbeat_enabled || !here || member.agent.view().status.moved.is_some() {
            continue;
        }
        let seen = seen(member).await;
        if seen.woken_by_a_goal {
            continue;
        }
        let now_ms = app.clock.now_ms();
        let desk = app.heartbeat.clone();
        let asked = desk.ask(app, |book| due(book, &record.agent_id, &seen, now_ms));
        let Ok(Some(prompt)) = asked.await else {
            continue;
        };
        // Only an agent that is idle with nothing held is sent it: the heartbeat was due
        // and is counted as started either way, so that it is not tried again at once.
        if seen.held {
            continue;
        }
        let request = SendRequest {
            session: record.session.clone(),
            text: prompt,
            client_msg_id: Some(format!("heartbeat-{}", ids::hex(8))),
            synthesize_audio: Some(false),
            hands_free: Some(false),
            force_session: Some(true),
            queue_if_busy: Some(true),
            origin: Some("heartbeat".to_string()),
            ..SendRequest::default()
        };
        if let Err(refused) = edge::send_own(app, request).await {
            eprintln!(
                "clarp-host: a heartbeat for {} was not sent: {}",
                record.session,
                refused.message()
            );
        }
    }
}

/// Defensive sleep ceiling when no agent currently has heartbeats enabled (wakes
/// immediately via [`Desk::wake`] on `POST /agent-heartbeat` or `POST /heartbeat/settings`).
const IDLE_CAP: Duration = Duration::from_secs(600);

fn any_enabled(app: &App) -> bool {
    let directory = app.fleet.directory();
    directory.members.iter().any(|member| {
        let record = &member.record;
        record.heartbeat_enabled
            && record.archived_at_ms.is_none()
            && record.deleted_at_ms.is_none()
    })
}

/// Starts the runner: it looks who is due every so often (once a minute, as a Host comes),
/// the first time that long from now. A Host that has just come up wakes nobody.
/// When heartbeats are disabled for this Host, no background task is spawned; when no agent
/// has heartbeats enabled, the runner sleeps until woken by a switch or settings change.
pub fn run(app: &App) {
    if app.config.heartbeats_disabled {
        return;
    }
    let span = &app.config.heartbeat_active_hours;
    if !python::strip(span).is_empty()
        && !(0..MINUTES_OF_A_DAY).any(|minute| rules::outside_active_hours(span, minute))
    {
        eprintln!(
            "clarp-host: CLAUDE_PWA_HEARTBEAT_ACTIVE_HOURS={span:?} leaves no quiet hours \
             (expected HH:MM-HH:MM)"
        );
    }
    let app = app.clone();
    let every = Duration::from_millis(app.config.heartbeats_checked_every_ms.max(50));
    let idle_wait = if every < Duration::from_secs(5) {
        every
    } else {
        every.max(IDLE_CAP)
    };
    tokio::spawn(async move {
        loop {
            let wait = if any_enabled(&app) { every } else { idle_wait };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = app.heartbeat.wake.notified() => {}
            }
            tick(&app).await;
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod due_work_tests {
    use super::*;

    #[test]
    fn a_heartbeat_due_in_the_quiet_hours_waits_until_they_are_over() {
        let zone = TimeZone::get("Europe/Oslo").unwrap();
        let at = |said: &str| {
            let said: jiff::civil::DateTime = said.parse().unwrap();
            said.to_zoned(zone.clone())
                .unwrap()
                .timestamp()
                .as_millisecond()
        };
        let span = "08:00-22:00";
        for (due, sent) in [
            ("2026-06-01T07:59:30", "2026-06-01T08:00:00"),
            ("2026-06-01T08:00:00", "2026-06-01T08:00:00"),
            ("2026-06-01T21:59:59", "2026-06-01T21:59:59"),
            ("2026-06-01T22:00:00", "2026-06-02T08:00:00"),
            // The night the clock is set back an hour.
            ("2026-10-24T23:10:00", "2026-10-25T08:00:00"),
        ] {
            assert_eq!(out_of_quiet(span, at(due), &zone), Some(at(sent)), "{due}");
        }
        assert_eq!(
            out_of_quiet("09:00-09:00", at("2026-06-01T09:00:00"), &zone),
            None
        );
        assert_eq!(out_of_quiet("", 5, &zone), Some(5));
        assert_eq!(out_of_quiet("in the day", 5, &zone), Some(5));
    }

    #[tokio::test]
    async fn the_cached_book_matches_what_the_store_accepted() {
        let place = crate::unkept::at_the_port::place("heartbeat-kept");
        let app = place.app().await;
        let desk = &app.heartbeat;
        let read = |book: &mut Book| book.settings.interval_sec;
        desk.ask(&app, |book| book.settings.interval_sec = 600)
            .await
            .unwrap();
        place.refuse_writes(Some(KIND));
        let refused = desk
            .ask(&app, |book| book.settings.interval_sec = 900)
            .await;
        assert!(refused.unwrap_err().0.contains("refused here"));
        assert_eq!(desk.ask(&app, read).await.unwrap(), 600);
        assert_eq!(
            Arc::new(Desk::default()).ask(&app, read).await.unwrap(),
            600
        );
        place.refuse_writes(None);
        desk.ask(&app, |book| book.settings.interval_sec = 900)
            .await
            .unwrap();
        assert_eq!(desk.ask(&app, read).await.unwrap(), 900);
        assert_eq!(
            Arc::new(Desk::default()).ask(&app, read).await.unwrap(),
            900
        );
    }

    /// Whoever asked may hang up while the store is at it: the change is then kept, and it is
    /// what the desk holds.
    #[tokio::test]
    async fn a_change_whose_asker_hung_up_is_held_as_it_is_kept() {
        use futures_util::FutureExt;

        let place = crate::unkept::at_the_port::place("heartbeat-hung-up");
        let app = place.app().await;
        let desk = &app.heartbeat;
        desk.ask(&app, |book| book.settings.interval_sec = 600)
            .await
            .unwrap();
        {
            let _store = place.hold_store();
            let asked = std::pin::pin!(desk.ask(&app, |book| book.settings.interval_sec = 900));
            assert!(asked.now_or_never().is_none());
        }

        let read = |book: &mut Book| book.settings.interval_sec;
        let held = desk.ask(&app, read).await.unwrap();
        // The store has done all that was asked of it before this.
        app.fleet.maintain().await.unwrap();
        let kept = Arc::new(Desk::default()).ask(&app, read).await.unwrap();
        assert_eq!((held, kept), (900, 900), "held, kept");
    }
}

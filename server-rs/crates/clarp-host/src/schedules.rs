//! Schedules at the Host's edge: a prompt an agent is sent at times a cron expression names.
//!
//! The pure rules live in [`clarp_schedules`]. Here is where they are asked: by an app's
//! screen and an agent's own tool (`clarp-admin schedule`), one request at a time; where the
//! schedules are kept (with the fleet, whole); and the runner that looks for what is due,
//! moves each schedule on first and then sends its prompt to its agent, as something the
//! Host sends by itself: nobody is waited for, and nothing is said aloud.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use clarp_protocol::requests::SendRequest;
use clarp_schedules::{Made, Schedule, Schedules, request};
use serde_json::{Value, json};

use crate::agent::Unavailable;
use crate::edge::{self, ApiError, App};
use crate::ids;

mod told;
pub(crate) use told::{Shown, Told};

/// What this desk keeps, declared once (`kept.rs`: the registry walks it at every start).
pub(crate) const KEPT: &[crate::kept::Kind] =
    &[crate::kept::Kind::book(KIND, crate::kept::Key::Plain, fits_book).by_entries(unfit_entries)];

/// The kind of thing the schedules are, among what is left with the fleet, and their name.
const KIND: &str = "schedule";
const ALL: &str = "all";

/// The schedules of this Host. `None` until they were read where they are kept.
#[derive(Default)]
pub struct Desk {
    schedules: Arc<tokio::sync::Mutex<Option<Schedules>>>,
    /// The schedules kept that are not schedules of this Host's, put back with every save.
    carried: std::sync::Mutex<crate::kept::Carried>,
    /// Wakes the runner when a schedule is created, updated, toggled, or removed, and when a
    /// message is planned to be sent again.
    wake: tokio::sync::Notify,
    /// What the agents' rows say of them, changed only while `schedules` is held.
    told: std::sync::RwLock<Arc<Told>>,
    /// When the next message is to be sent again (`crate::turn_retry`).
    pub(crate) retries: crate::turn_retry::Next,
    /// One-shot prompts can involve peer I/O and must not stall cron or retries.
    pub(crate) dashboard_draw: tokio::sync::Mutex<()>,
    pub(crate) plugin_wake: tokio::sync::Notify,
    pub(crate) plugin_gate: tokio::sync::Mutex<()>,
    pub(crate) prompt_wake: tokio::sync::Notify,
    /// The one running delivery, serialized with cancellation but never
    /// holding the gate while contacting a peer.
    pub(crate) prompt_claim: tokio::sync::Mutex<Option<String>>,
}

/// The longest the runner sleeps while nothing is due sooner: a timer stands still while the
/// machine is suspended, so what is due may be past when it wakes.
const LONGEST_SLEEP: Duration = Duration::from_secs(60);
/// Below this the cadence was chosen to be looked at that often, whatever is due (tests).
const FAST_CADENCE: Duration = Duration::from_secs(5);

/// How long the runner sleeps: to the first of `due`, and `every` at most while something has to
/// be looked at to be known (`looking`).
fn next_sleep(now_ms: i64, due: [Option<i64>; 2], looking: bool, every: Duration) -> Duration {
    if every < FAST_CADENCE {
        return every;
    }
    let most = if looking {
        every
    } else {
        every.max(LONGEST_SLEEP)
    };
    let Some(first) = due.into_iter().flatten().min() else {
        return most;
    };
    let left = u64::try_from(first.saturating_sub(now_ms)).unwrap_or(0);
    // What is due and could not be sent on is tried again, and not at once.
    if left == 0 {
        return every;
    }
    Duration::from_millis(left).min(most)
}

fn fits_book(stored: &[u8]) -> bool {
    crate::kept::fits_carried::<Vec<Schedule>, Schedule>(stored, &[])
}

fn unfit_entries(stored: &[u8]) -> Vec<String> {
    crate::kept::unfit::<Vec<Schedule>, Schedule>(stored, &[])
}

impl Desk {
    /// The schedules, read where they are kept if they were not yet. `aloud`: the apps may have
    /// been given rows without them.
    async fn read<'a>(
        &self,
        app: &App,
        held: &'a mut Option<Schedules>,
        aloud: bool,
    ) -> Result<&'a mut Schedules, Unavailable> {
        if held.is_none() {
            // Through the loader: what cannot be read is no schedule, and nothing is sent on a
            // guess; a schedule that is not one of this Host's is carried through (`kept.rs`).
            let (rows, carried) = app
                .fleet
                .read_book::<Vec<Schedule>, Schedule>(KIND, ALL, &[])
                .await?;
            if let Ok(mut kept) = self.carried.lock() {
                *kept = carried;
            }
            let schedules = Schedules::kept(rows);
            self.tell(app, &schedules, aloud);
            *held = Some(schedules);
        }
        held.as_mut()
            .ok_or_else(|| Unavailable::new("the schedules could not be read".to_string()))
    }

    /// What the agents' rows say of their schedules now. It waits for nothing.
    pub(crate) fn told(&self) -> Arc<Told> {
        let told = self.told.read().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&told)
    }

    /// The schedules are these now: the rows say so, and the apps are told whose rows moved. The
    /// event has no word of a schedule: each app reads what its reader may.
    fn tell(&self, app: &App, schedules: &Schedules, aloud: bool) {
        let (now, moved) = self.told().after(schedules);
        if moved.is_empty() {
            return;
        }
        *self.told.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(now);
        if !aloud {
            return;
        }
        let directory = app.fleet.directory();
        for member in moved.iter().filter_map(|id| directory.by_id(id)) {
            // The row of one put away has none.
            if member.record.archived_at_ms.is_none() {
                let event = crate::wire::roster("schedules-changed", &member.record.session);
                app.hub.publish(event, app.clock.now_ms());
            }
        }
    }

    /// One request on the schedules. What it changed is kept before this answers, and what was
    /// kept is then held and told also when whoever asked has hung up.
    pub async fn ask<T>(
        self: &Arc<Self>,
        app: &App,
        ask: impl FnOnce(&mut Schedules, i64) -> T,
    ) -> Result<T, Unavailable> {
        let mut held = Arc::clone(&self.schedules).lock_owned().await;
        let schedules = self.read(app, &mut held, true).await?;
        let mut next = schedules.clone();
        let answer = ask(&mut next, app.clock.now_ms());
        if next != *schedules {
            let (desk, app) = (Arc::clone(self), app.clone());
            let kept = tokio::spawn(async move {
                desk.keep(&app, &mut held, next).await?;
                desk.wake.notify_one();
                Ok::<(), Unavailable>(())
            });
            kept.await
                .unwrap_or_else(|why| Err(Unavailable::new(why.to_string())))?;
        }
        Ok(answer)
    }

    /// The schedules are to be these: kept first, then held and told.
    async fn keep(
        &self,
        app: &App,
        held: &mut Option<Schedules>,
        next: Schedules,
    ) -> Result<(), Unavailable> {
        let carried = self.carried.lock().map(|c| c.clone()).unwrap_or_default();
        let kept = crate::kept::saved(&next.rows(), &carried);
        app.fleet.keep(KIND, ALL.to_string(), Some(kept)).await?;
        self.tell(app, held.insert(next), true);
        Ok(())
    }

    /// Wakes the runner: something is due at another time than it knew.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    /// When the next schedule is due; `Err` where the schedules were not read yet.
    async fn next_due(&self) -> Result<Option<i64>, ()> {
        let held = self.schedules.lock().await;
        held.as_ref().map(Schedules::next_due).ok_or(())
    }

    /// Takes any due schedules without cloning or saving when nothing is due.
    async fn take_due(&self, app: &App) -> Result<Vec<(String, String, String)>, Unavailable> {
        let mut held = self.schedules.lock().await;
        let schedules = self.read(app, &mut held, true).await?;
        let now = app.clock.now_ms();
        if !schedules.has_due(now) {
            return Ok(Vec::new());
        }
        let mut next = schedules.clone();
        let due = next.run(now);
        if next != *schedules {
            self.keep(app, &mut held, next).await?;
        }
        Ok(due)
    }

    /// A schedule is made for the agent a request names by its session or its id. `Err`:
    /// why not, in words.
    pub async fn create(
        self: &Arc<Self>,
        app: &App,
        (named, name, cron, prompt): (&str, &str, &str, &str),
        enabled: bool,
        new_id: String,
    ) -> Result<Result<Value, String>, Unavailable> {
        let directory = app.fleet.directory();
        let by_id = || {
            let mut members = directory.members.iter();
            members.find(|member| member.record.agent_id == named)
        };
        let member = directory.by_session(named).or_else(by_id);
        let agent = member.map(|member| {
            (
                member.record.agent_id.as_str(),
                member.record.session.as_str(),
            )
        });
        let made = Made {
            agent,
            named,
            name,
            cron,
            prompt,
            enabled,
        };
        self.ask(app, |schedules, now| {
            let made = schedules.create(&made, &new_id, now);
            made.map(|schedule| json!(schedule))
        })
        .await
    }

    /// The runner's turn: what is due is moved on, and its prompts are sent.
    async fn run(&self, app: &App) {
        let Ok(due) = self.take_due(app).await else {
            return;
        };
        for (agent_id, _, prompt) in due {
            // To the agent the schedule is for, whatever its session is called now. One
            // that is no more is sent nothing.
            let directory = app.fleet.directory();
            let mut members = directory.members.iter();
            let Some(member) = members.find(|member| member.record.agent_id == agent_id) else {
                continue;
            };
            let request = SendRequest {
                session: member.record.session.clone(),
                text: prompt,
                client_msg_id: Some(format!("schedule-{}", ids::hex(8))),
                synthesize_audio: Some(false),
                hands_free: Some(false),
                force_session: Some(true),
                origin: Some("automation".to_string()),
                ..SendRequest::default()
            };
            if let Err(refused) = edge::send_scheduled_prompt(app, request).await {
                eprintln!(
                    "clarp-host: a scheduled prompt for {} was not sent: {}",
                    member.record.session,
                    refused.message()
                );
            }
        }
    }
}

/// Reads the schedules before the first row is told, so that no row is told without them. Where
/// they cannot be read, the runner tries again, and tells the apps.
pub async fn at_start(app: &App) {
    let desk = app.schedules.clone();
    let mut held = desk.schedules.lock().await;
    if let Err(why) = desk.read(app, &mut held, false).await {
        eprintln!("clarp-host: the schedules could not be read: {}", why.0);
    }
}

/// Starts the runner: it sleeps until the next schedule or planned message is due, and wakes
/// immediately when one is created, updated, or toggled. While a goal waits for another agent's
/// answer it looks every so often whether that answer can still come.
pub fn run(app: &App) {
    crate::admin_tool::delayed::start(app);
    crate::agent_folders::removal::recover(app);
    crate::features::plugins::worker::start(app);
    let app = app.clone();
    let every = Duration::from_millis(request::clamp_poll_interval_ms(
        app.config.schedules_checked_every_ms,
    ));
    tokio::spawn(async move {
        let desk = app.schedules.clone();
        let mut wait = every;
        let mut peers = crate::peer_waits::PeerWaits::default();
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = desk.wake.notified() => {}
            }
            let waits = crate::peer_waits::settle_failed_waits(&app, &mut peers).await;
            desk.run(&app).await;
            crate::turn_retry::run_due(&app).await;
            let (schedule, retry) = (desk.next_due().await, desk.retries.at());
            let looking = waits || schedule.is_err() || retry.is_err();
            let due = [schedule.unwrap_or(None), retry.unwrap_or(None)];
            wait = next_sleep(app.clock.now_ms(), due, looking, every);
        }
    });
}

// ---- SOLID HTTP router port ----------------------------------------------------------------

/// Narrow SOLID port inverting `/agent-schedules*` and `/schedules/*` from concrete Host
/// storage so routes can be tested in-memory with zero disk I/O.
pub(crate) trait SchedulesPort: Clone + Send + Sync + 'static {
    fn list_schedules(
        &self,
        session: String,
        agent_id: String,
    ) -> futures_util::future::BoxFuture<'_, Result<Value, Unavailable>>;

    fn create_schedule(
        &self,
        input: request::CreateInput,
    ) -> futures_util::future::BoxFuture<'_, Result<Result<Value, String>, Unavailable>>;

    fn update_schedule(
        &self,
        schedule_id: String,
        patch: request::PatchInput,
    ) -> futures_util::future::BoxFuture<'_, Result<Result<Option<Value>, String>, Unavailable>>;

    fn delete_schedule(
        &self,
        schedule_id: String,
    ) -> futures_util::future::BoxFuture<'_, Result<bool, Unavailable>>;
}

impl SchedulesPort for App {
    fn list_schedules(
        &self,
        session: String,
        agent_id: String,
    ) -> futures_util::future::BoxFuture<'_, Result<Value, Unavailable>> {
        Box::pin(async move {
            let desk = self.schedules.clone();
            desk.ask(
                self,
                |schedules, _| json!({ "schedules": schedules.list(&session, &agent_id) }),
            )
            .await
        })
    }

    fn create_schedule(
        &self,
        input: request::CreateInput,
    ) -> futures_util::future::BoxFuture<'_, Result<Result<Value, String>, Unavailable>> {
        Box::pin(async move {
            let desk = self.schedules.clone();
            desk.create(
                self,
                (&input.session, &input.name, &input.cron, &input.prompt),
                input.enabled,
                ids::hex(16),
            )
            .await
        })
    }

    fn update_schedule(
        &self,
        schedule_id: String,
        patch: request::PatchInput,
    ) -> futures_util::future::BoxFuture<'_, Result<Result<Option<Value>, String>, Unavailable>>
    {
        Box::pin(async move {
            let desk = self.schedules.clone();
            let change = patch.as_change();
            desk.ask(self, |schedules, now| {
                let done = schedules.update(&schedule_id, &change, now);
                done.map(|schedule| schedule.map(|schedule| json!(schedule)))
            })
            .await
        })
    }

    fn delete_schedule(
        &self,
        schedule_id: String,
    ) -> futures_util::future::BoxFuture<'_, Result<bool, Unavailable>> {
        Box::pin(async move {
            let desk = self.schedules.clone();
            desk.ask(self, |schedules, _| schedules.delete(&schedule_id))
                .await
        })
    }
}

fn refuse(status: StatusCode, why: &str) -> Response {
    ApiError::new(status, why).into_response()
}

fn answered<T>(asked: Result<T, Unavailable>, shown: impl FnOnce(T) -> Response) -> Response {
    match asked {
        Ok(answer) => shown(answer),
        Err(unavailable) => ApiError::from(unavailable).into_response(),
    }
}

/// `GET /agent-schedules?session=&agent_id=`: the schedules of one agent, or all of them.
async fn list<P: SchedulesPort>(
    State(port): State<P>,
    Query(asked): Query<HashMap<String, String>>,
) -> Response {
    let (session, agent_id) = request::normalize_list_filter(
        asked.get("session").map(String::as_str),
        asked.get("agent_id").map(String::as_str),
    );
    answered(port.list_schedules(session, agent_id).await, |listed| {
        Json(listed).into_response()
    })
}

/// `POST /agent-schedules` with `{session, name, cron_expression, prompt, enabled}`: a
/// schedule is made.
async fn create<P: SchedulesPort>(State(port): State<P>, bytes: Bytes) -> Response {
    let input = match request::parse_create(&bytes) {
        Ok(input) => input,
        Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
    };
    answered(port.create_schedule(input).await, |made| match made {
        Ok(schedule) => {
            let made = json!({ "ok": true, "schedule": schedule });
            (StatusCode::CREATED, Json(made)).into_response()
        }
        Err(why) => refuse(StatusCode::BAD_REQUEST, &why),
    })
}

/// `POST /agent-schedules/toggle` with `{schedule_id, enabled}`: a schedule is turned off
/// or on.
async fn toggle<P: SchedulesPort>(State(port): State<P>, bytes: Bytes) -> Response {
    let input = match request::parse_toggle(&bytes) {
        Ok(input) => input,
        Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
    };
    let patch = request::PatchInput {
        enabled: Some(input.enabled),
        ..request::PatchInput::default()
    };
    changed(&port, input.schedule_id, patch).await
}

/// A schedule is changed, and shown as it is now.
async fn changed<P: SchedulesPort>(
    port: &P,
    schedule_id: String,
    patch: request::PatchInput,
) -> Response {
    answered(
        port.update_schedule(schedule_id, patch).await,
        |done| match done {
            Ok(Some(schedule)) => Json(json!({ "ok": true, "schedule": schedule })).into_response(),
            Ok(None) => refuse(StatusCode::NOT_FOUND, "schedule not found"),
            Err(why) => refuse(StatusCode::BAD_REQUEST, &why),
        },
    )
}

/// `POST /agent-schedules/delete` with `{schedule_id}`: a schedule is removed; the answer
/// says whether there was one.
async fn remove<P: SchedulesPort>(State(port): State<P>, bytes: Bytes) -> Response {
    let schedule_id = match request::parse_delete_id(&bytes) {
        Ok(id) => id,
        Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
    };
    answered(port.delete_schedule(schedule_id).await, |removed| {
        Json(json!({ "ok": removed })).into_response()
    })
}

/// `DELETE /schedules/<id>`: a schedule is removed.
async fn remove_named<P: SchedulesPort>(
    State(port): State<P>,
    Path(schedule_id): Path<String>,
) -> Response {
    let schedule_id = request::normalize_path_id(&schedule_id).to_string();
    answered(port.delete_schedule(schedule_id).await, |removed| {
        if removed {
            Json(json!({ "ok": true })).into_response()
        } else {
            refuse(StatusCode::NOT_FOUND, "schedule not found")
        }
    })
}

/// `PATCH /schedules/<id>` with any of `{enabled, name, cron_expression, prompt}`: a
/// schedule is changed. What is given empty is left as it is.
async fn change_named<P: SchedulesPort>(
    State(port): State<P>,
    Path(schedule_id): Path<String>,
    bytes: Bytes,
) -> Response {
    let patch = match request::parse_patch(&bytes) {
        Ok(patch) => patch,
        Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
    };
    changed(
        &port,
        request::normalize_path_id(&schedule_id).to_string(),
        patch,
    )
    .await
}

pub(crate) fn routes_for<P: SchedulesPort>() -> Router<P> {
    Router::new()
        .route("/agent-schedules", get(list::<P>).post(create::<P>))
        .route("/agent-schedules/toggle", post(toggle::<P>))
        .route("/agent-schedules/delete", post(remove::<P>))
        .route(
            "/schedules/{*schedule_id}",
            delete(remove_named::<P>).patch(change_named::<P>),
        )
}

pub fn routes() -> Router<App> {
    use crate::admin_tool::delayed::http;
    routes_for::<App>()
        .route("/agent-schedules/one-offs", get(http::list))
        .route("/agent-schedules/one-offs/cancel", post(http::cancel))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod due_work_tests {
    use super::*;

    #[test]
    fn the_runner_sleeps_until_something_is_due() {
        let every = Duration::from_secs(15);
        let now = 1_800_000_000_000;
        let sleep = |due, looking| next_sleep(now, due, looking, every);
        // Nothing due, or not soon: a minute, where it read the store four times in one.
        assert_eq!(sleep([None, None], false), LONGEST_SLEEP);
        assert_eq!(sleep([Some(now + 3_600_000), None], false), LONGEST_SLEEP);
        // Due sooner than it would have looked, or later: at its time.
        let soon = [Some(now + 40_000), Some(now + 4_000)];
        assert_eq!(sleep(soon, false), Duration::from_secs(4));
        assert_eq!(sleep([soon[0], None], false), Duration::from_secs(40));
        // A goal waits for an answer, or the books were not read: as often as it is told to.
        assert_eq!(sleep([None, None], true), every);
        assert_eq!(sleep([soon[0], None], true), every);
        // Due and still there: not at once again.
        assert_eq!(sleep([Some(now), None], false), every);
        let (fast, slow) = (Duration::from_millis(200), Duration::from_secs(120));
        assert_eq!(next_sleep(now, soon, false, fast), fast);
        assert_eq!(next_sleep(now, [None, None], false, slow), slow);
    }

    #[tokio::test]
    async fn the_cached_book_matches_what_the_store_accepted() {
        let place = crate::unkept::at_the_port::place("schedules-kept");
        let app = place.app().await;
        let desk = &app.schedules;
        let made = Made {
            agent: Some(("agent-id", "agent")),
            named: "agent",
            name: "weekly",
            cron: "0 12 * * 1",
            prompt: "weekly report",
            enabled: true,
        };
        let id = desk
            .ask(&app, |rows, now| {
                rows.create(&made, "schedule-id", now)
                    .map(|row| row.schedule_id.clone())
            })
            .await
            .unwrap()
            .unwrap();
        let read = |rows: &mut Schedules, _now| rows.get(&id).is_some();
        place.refuse_writes(Some(KIND));
        let refused = desk.ask(&app, |rows, _| rows.delete(&id)).await;
        assert!(refused.unwrap_err().0.contains("refused here"));
        assert!(desk.ask(&app, read).await.unwrap());
        // The rows say what was kept, and not what was refused.
        let shown = || json!(desk.told().of("agent-id"));
        assert_eq!(shown()[0]["schedule_id"], json!(id));
        assert!(Arc::new(Desk::default()).ask(&app, read).await.unwrap());
        place.refuse_writes(None);
        assert!(desk.ask(&app, |rows, _| rows.delete(&id)).await.unwrap());
        assert!(!desk.ask(&app, read).await.unwrap());
        assert_eq!(shown(), json!([]));
        assert!(!Arc::new(Desk::default()).ask(&app, read).await.unwrap());
    }

    /// Whoever asked may hang up while the store is at it: the change is then kept, and it is
    /// what the desk and the rows say.
    #[tokio::test]
    async fn a_change_whose_asker_hung_up_is_held_as_it_is_kept() {
        use futures_util::FutureExt;

        let place = crate::unkept::at_the_port::place("schedules-hung-up");
        let app = place.app().await;
        let desk = &app.schedules;
        let made = Made {
            agent: Some(("agent-id", "agent")),
            named: "agent",
            name: "weekly",
            cron: "0 12 * * 1",
            prompt: "weekly report",
            enabled: true,
        };
        let make = |rows: &mut Schedules, now| {
            let row = rows.create(&made, "schedule-id", now);
            row.map(|row| row.schedule_id.clone())
        };
        let id = desk.ask(&app, make).await.unwrap().unwrap();

        {
            let _store = place.hold_store();
            let asked = std::pin::pin!(desk.ask(&app, |rows, _| rows.delete(&id)));
            assert!(asked.now_or_never().is_none());
        }

        let read = |rows: &mut Schedules, _now| rows.get(&id).is_some();
        let held = desk.ask(&app, read).await.unwrap();
        // The store has done all that was asked of it before this.
        app.fleet.maintain().await.unwrap();
        let kept = Arc::new(Desk::default()).ask(&app, read).await.unwrap();
        assert_eq!((held, kept), (false, false), "held, kept");
        assert_eq!(json!(desk.told().of("agent-id")), json!([]));
    }
}

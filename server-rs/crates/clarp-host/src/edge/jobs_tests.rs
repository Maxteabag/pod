//! The list of jobs while a change is on its way: it has its number already, and the list does
//! not show it yet.
use super::*;
use crate::unkept::at_the_port::place;
use clarp_kernel::jobs::Worker;
use futures_util::FutureExt as _;
use std::time::Instant;

fn register(id: &str) -> JobCommand {
    JobCommand::Register {
        id: id.into(),
        queued: false,
        kind: "fixture".into(),
        title: "A command".into(),
        detail: String::new(),
        worker: Worker::none(),
        restart_cancelled: false,
        started_trace_id: String::new(),
        heartbeat_timeout_ms: None,
        metadata: json!({}),
    }
}

/// What `GET /background-jobs` answers the owner. It waits for nobody.
fn answer(app: &App) -> Value {
    let asked = background_jobs(
        State(app.clone()),
        Extension(Principal::Administrator),
        Query(BackgroundJobsQuery::default()),
        HeaderMap::new(),
    );
    let answer = asked.now_or_never().expect("the list waits for nobody");
    let body = axum::body::to_bytes(answer.unwrap().into_body(), usize::MAX);
    let body = body.now_or_never().unwrap().unwrap();
    serde_json::from_slice(&body).unwrap()
}

/// The ids it lists.
fn listed(app: &App) -> Vec<String> {
    let answer = answer(app);
    let jobs = answer["jobs"].as_array().unwrap().iter();
    jobs.map(|job| job["job_id"].as_str().unwrap().to_owned())
        .collect()
}

/// An agent whose thread has opened it.
async fn worker(app: &App) -> Arc<Member> {
    let asked = CreateAgentRequest {
        name: "Worker".into(),
        backend: Some("scripted".into()),
        ..Default::default()
    };
    let made = app.fleet.create(asked).await.unwrap().unwrap();
    let member = app.member(&made.session).unwrap();
    let none = member.agent.job_record("none".into()).await.unwrap();
    assert!(none.is_none());
    member
}

/// Lets a change get its number while `held` keeps it from being written, asks for the list in
/// between, and lets the change go on.
async fn asked_in_between<T>(app: &App, held: impl Sized, change: impl Future<Output = T>) -> T {
    let mut change = std::pin::pin!(change);
    let before = app.revisions.latest();
    {
        let _held = held;
        assert!(change.as_mut().now_or_never().is_none());
        let since = Instant::now();
        while app.revisions.latest() == before {
            assert!(since.elapsed() < Duration::from_secs(60), "no number");
            std::thread::yield_now();
        }
        assert!(listed(app).is_empty());
    }
    change.await
}

/// Issue 1063: the list that was made in between was kept under the new number, and a command
/// that had just started was missing from it for 15 seconds.
#[tokio::test]
async fn a_list_asked_for_while_an_agents_job_is_written_does_not_hide_the_job() {
    let place = place("job-list-agent");
    let app = place.app().await;
    let member = worker(&app).await;
    let change = member.agent.job(register("command-1"));
    let change = asked_in_between(&app, place.hold_logs(), change).await;
    change.unwrap().unwrap();
    assert_eq!(listed(&app), ["command-1"]);
}

/// The same for a job of the computer, which the fleet's thread writes.
#[tokio::test]
async fn a_list_asked_for_while_a_job_of_the_computer_is_written_does_not_hide_the_job() {
    let place = place("job-list-computer");
    let app = place.app().await;
    let change = app.fleet.change_computer_job(register("install-1"));
    let change = asked_in_between(&app, place.hold_store(), change).await;
    change.unwrap().unwrap();
    assert_eq!(listed(&app), ["install-1"]);
}

/// A change that no list shows (a janitor's job) has a number and an event of its own. The phone
/// apps throw away a list with a lower number than the last event had, so none is given out.
#[tokio::test]
async fn a_list_is_never_given_out_under_a_lower_number_than_the_last_change() {
    let place = place("job-list-number");
    let app = place.app().await;
    answer(&app);
    let last = app.revisions.next(app.clock.now_ms());
    let number = answer(&app)["snapshot_revision"].as_u64().unwrap();
    assert!(number >= last, "{number} is below {last}");
}

/// An app asks for the list as soon as it hears of a job: the agent's view has the job by then.
/// Somebody who listens looks at the view at the very moment of each event. Told the other way
/// round, the view is late only for as long as it takes to make it, so many jobs are told of.
#[tokio::test]
async fn a_job_is_in_the_view_before_anybody_is_told_of_it() {
    const JOBS: usize = 300;
    let place = place("job-list-event");
    let app = place.app().await;
    let member = worker(&app).await;
    let (_, mut events) = app.hub.subscribe(None);
    let heard = {
        let member = member.clone();
        std::thread::spawn(move || {
            use tokio::sync::broadcast::error::TryRecvError;
            let (mut told, mut late) = (0, Vec::new());
            let since = Instant::now();
            while told < JOBS {
                assert!(since.elapsed() < Duration::from_secs(60), "{told} told");
                let event = match events.try_recv() {
                    Ok(event) => event,
                    Err(TryRecvError::Empty) => {
                        std::hint::spin_loop();
                        continue;
                    }
                    Err(why) => panic!("{why}"),
                };
                let view = member.agent.view();
                let event: Value = serde_json::from_str(&event.json).unwrap();
                if event["type"] != "background-job-updated" {
                    continue;
                }
                told += 1;
                let id = event["job"]["job_id"].as_str().unwrap();
                if !view.jobs.iter().any(|job| job.id == id) {
                    late.push(id.to_owned());
                }
            }
            late
        })
    };
    for n in 0..JOBS {
        let change = member.agent.job(register(&format!("command-{n}")));
        change.await.unwrap().unwrap();
    }
    assert_eq!(heard.join().unwrap(), Vec::<String>::new());
}

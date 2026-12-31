//! When the Goal keeper looks at its goals: its background loop, and what wakes it early.

use super::run_loop::pass;
use super::*;
use crate::start::Stage;

pub(super) fn next_sleep(has_active_work: bool, every: Duration, idle_cap: Duration) -> Duration {
    if every < FAST_TEST_THRESHOLD || has_active_work {
        every
    } else {
        idle_cap.max(every)
    }
}

fn is_relevant_event(json: &str) -> bool {
    json.contains("\"janitor-changed\"")
        || json.contains("\"plan-updated\"")
        || json.contains("\"agent-state\"")
        || json.contains("\"transcript-updated\"")
}

async fn wait_relevant_event(
    events: &mut tokio::sync::broadcast::Receiver<Arc<crate::hub::Published>>,
    app: &App,
    last_changes: u64,
) {
    loop {
        match events.recv().await {
            Ok(event) => {
                if app.janitors.changes() != last_changes || is_relevant_event(&event.json) {
                    return;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => return,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                std::future::pending::<()>().await;
            }
        }
    }
}

/// Starts the keeper's loop. Sleeps up to [`IDLE_CAP`] when no enabled keeper has active
/// durable goals to watch, waking immediately on janitor or goal/agent activity.
pub fn run(app: &App) {
    let app = app.clone();
    let every = Duration::from_millis(app.config.goals_kept_every_ms.max(50));
    tokio::spawn(async move {
        // What is kept of a goal that is not open any more is given up, and an agent that is still
        // being opened shows no goal at all.
        app.start.reached(Stage::Agents).await;
        let mut events = app.hub.resume(None).live;
        let mut wait = every;
        let mut checks = HashMap::new();
        loop {
            while matches!(
                events.try_recv(),
                Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
            ) {}
            let changes = app.janitors.changes();
            if wait >= IDLE_CAP {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = wait_relevant_event(&mut events, &app, changes) => {}
                }
            } else {
                tokio::time::sleep(wait).await;
            }
            let (has_active_work, cadence) = pass(&app, &mut checks, every).await;
            wait = next_sleep(has_active_work, cadence, IDLE_CAP);
        }
    });
}

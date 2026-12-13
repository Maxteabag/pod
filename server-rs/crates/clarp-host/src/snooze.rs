//! Host-side chat snooze lifecycle (issue #871, feature `chat_snooze`).
//!
//! Keeps a chat's `snoozed_until` consistent across every app: clears it automatically when its
//! deadline passes or when a new message from the agent arrives, broadcasting `agent-roster`
//! `snooze-changed` on every transition without polling.

use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;

use crate::edge::App;
use crate::fleet::Amend;

/// Starts the event-driven snooze watcher for this Host.
pub fn run(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        let mut events = app.hub.resume(None).live;
        expire_due(&app).await;
        loop {
            let next_ms = next_expiry(&app);
            let wait = async {
                match next_ms {
                    Some(until) => {
                        let remaining = until.saturating_sub(app.clock.now_ms()).max(0);
                        let millis = u64::try_from(remaining).unwrap_or(u64::MAX);
                        tokio::time::sleep(Duration::from_millis(millis)).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            // A reply clears its snooze on the fleet writer. Keep the same
            // timer across unrelated traffic, including busy live streams.
            let changed = async {
                loop {
                    match events.recv().await {
                        Ok(published) if !published.json.contains("\"snooze-changed\"") => {}
                        Ok(_) | Err(RecvError::Lagged(_)) => return true,
                        Err(RecvError::Closed) => return false,
                    }
                }
            };
            tokio::select! {
                () = wait => expire_due(&app).await,
                open = changed => if !open { break },
            }
        }
    });
}

fn next_expiry(app: &App) -> Option<i64> {
    let directory = app.fleet.directory();
    directory
        .members
        .iter()
        .filter(|m| !m.record.is_oracle_internal)
        .filter_map(|m| m.record.snoozed_until)
        .min()
}

async fn expire_due(app: &App) {
    let now = app.clock.now_ms();
    let due: Vec<_> = {
        let directory = app.fleet.directory();
        directory
            .members
            .iter()
            .filter(|m| !m.record.is_oracle_internal)
            .filter_map(|m| {
                m.record
                    .snoozed_until
                    .filter(|until| *until <= now)
                    .map(|until| (m.record.session.clone(), until))
            })
            .collect()
    };
    for (session, until) in due {
        let _ = app.fleet.amend(session, Amend::ExpireSnooze(until)).await;
    }
}

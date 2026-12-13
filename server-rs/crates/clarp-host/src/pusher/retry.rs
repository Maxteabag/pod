//! Only an explicit negative result authorizes another attempt. Timers return
//! work to the same ordered sender, never sleep in front of another device.

use super::{Event, Job, Reads, Works, still_waits};
use clarp_kernel::devices::PushRow;
use std::sync::mpsc;
use std::time::Duration;

pub(super) enum Dispatch {
    First(Job),
    // The fleet already saved one silent delivery per eligible device.
    ReadBoundary(super::Read),
    Due(String),
    Expiring(String),
    AndroidReady(Box<super::android_lanes::Pending>),
    AndroidDue { key: String, agent_id: String },
    Again(Job, Ticket),
}

/// Follow a rotation only within the original pairing and platform.
/// A phone may switch APNs environments while keeping its install key.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Ticket {
    token: String,
    owner: String,
    environment: String,
    platform: String,
    provider: String,
    #[serde(default)]
    install: Option<String>,
    attempt: u32,
}

fn token_key(row: &PushRow) -> String {
    use sha2::{Digest, Sha256};
    if row.principal.is_empty() {
        format!("{:x}", Sha256::digest(row.token.as_bytes()))
    } else {
        String::new()
    }
}

fn install_key(row: &PushRow) -> Option<String> {
    use sha2::{Digest, Sha256};
    clarp_kernel::devices::grant_installation(&row.push_grant)
        .map(|key| format!("{:x}", Sha256::digest(key.as_bytes())))
}

impl Ticket {
    pub(super) fn new(row: &PushRow, attempt: u32) -> Self {
        Self {
            token: token_key(row),
            owner: row.principal.clone(),
            environment: row.environment.clone(),
            platform: row.platform.clone(),
            provider: row.provider.clone(),
            install: install_key(row),
            attempt,
        }
    }

    pub(super) fn android(&self) -> bool {
        self.provider == "fcm"
    }

    pub(super) fn targets(&self, row: &PushRow) -> bool {
        if self.owner != row.principal
            || self.provider != row.provider
            || self.platform != row.platform
        {
            return false;
        }
        if self.owner.is_empty() {
            return self.environment == row.environment && self.token == token_key(row);
        }
        match (&self.install, install_key(row)) {
            (Some(install), Some(current)) => *install == current,
            _ => self.environment == row.environment,
        }
    }
}

pub(super) fn ordered(job: &Job) -> bool {
    matches!(job, Job::Read(_) | Job::Request(_))
        || matches!(job, Job::Turn(done, _) if matches!(done.event,
            Event::Reply | Event::Failed | Event::NeedsYou | Event::Update | Event::JobDone | Event::HelperReport))
}

pub(super) fn current_epoch(read: &super::Read) -> bool {
    read.order_epoch.is_empty() || read.order_epoch == super::order_epoch()
}

pub(super) fn relevant(job: &Job, reads: &Reads, works: &Works) -> bool {
    match job {
        Job::Turn(done, _) => !reads.opened_since(&done.session, &done.agent_id, done.order),
        Job::Request(asked) => {
            !reads.opened_since(&asked.session, &asked.agent_id, asked.order)
                && still_waits(works, asked, works.clock.now_ms())
        }
        Job::Read(read) => !current_epoch(read) || !reads.superseded(read),
        _ => false,
    }
}

/// Use the six exponential steps (1 through 32 seconds) once. A provider
/// or quota window may demand a longer wait at any step.
fn delay(attempt: u32, minimum: Duration) -> Option<Duration> {
    (attempt <= 5)
        .then(|| Duration::from_millis(clarp_push::retry_backoff_ms(attempt)).max(minimum))
}

/// Spread retries across devices. The first FCM retry has a ten-second
/// minimum. A longer provider or quota window always wins.
fn android_delay(attempt: u32, minimum: Duration, token: &str) -> Option<Duration> {
    use sha2::{Digest, Sha256};
    let window = delay(attempt, Duration::ZERO)? * 10;
    let salt = Sha256::digest(token.as_bytes());
    let spread = window / 5 * u32::from(salt[attempt as usize]) / 255;
    Some(minimum.max(window).saturating_add(spread))
}

pub(super) fn schedule(
    jobs: &mpsc::Sender<Dispatch>,
    previous: Option<&Ticket>,
    works: &Works,
    job: &Job,
    row: &PushRow,
    minimum: Duration,
) -> bool {
    let attempt = previous.map_or(0, |ticket| ticket.attempt);
    let wait = if row.provider == "fcm" {
        android_delay(attempt, minimum, &row.token)
    } else {
        delay(attempt, minimum)
    };
    let Some(delay) = wait else {
        return false;
    };
    let Some(due) = tokio::time::Instant::now().checked_add(delay) else {
        return false;
    };
    let job = match job {
        Job::Request(card) => {
            let due_ms = works
                .clock
                .now_ms()
                .saturating_add(i64::try_from(delay.as_millis()).unwrap_or(i64::MAX));
            if card.expires_at.is_some_and(|expires| expires <= due_ms) {
                return false;
            }
            Job::Request(card.clone())
        }
        // The account keeper and Live Activities already have their own
        // retry and accounting policies. A ring is tied to its live call.
        Job::Turn(done, _) if ordered(job) => Job::Turn(done.clone(), None),
        Job::Read(read) => Job::Read(read.clone()),
        _ => return false,
    };
    let ticket = Ticket::new(row, attempt + 1);
    let durable = match &job {
        Job::Request(asked) => Some((
            super::Reminder::new(asked, works.clock.now_ms(), delay, Some(ticket.clone())),
            asked.order,
            "push-reminder",
        )),
        Job::Read(read) if !read.agent_id.is_empty() => Some((
            super::Reminder::clear_after(read, works.clock.now_ms(), delay, ticket.clone()),
            read.order,
            "push-clear",
        )),
        _ => None,
    };
    if let Some((pending, order, table)) = durable {
        match works
            .runtime
            .block_on(works.fleet.defer_delivery(pending, order))
        {
            Ok(()) => return true,
            Err(why) => works.fleet.unkept(table, &why.0),
        }
    }
    let jobs = jobs.clone();
    works.runtime.spawn(async move {
        tokio::time::sleep_until(due).await;
        let _ = jobs.send(Dispatch::Again(job, ticket));
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_ticket_follows_a_signed_install_across_renewals_but_never_a_different_pairing() {
        use clarp_kernel::devices::{PushBook, Registration};
        let row = |who: &str, install: &str, token: &str, environment: &str| {
            let token = token.repeat(64);
            let grant = format!(
                "pg1.{}.{}.{}",
                install.repeat(64),
                &token[..16],
                "a".repeat(64)
            );
            PushBook::new()
                .register(
                    &Registration {
                        owner: who,
                        token: &token,
                        environment,
                        push_grant: &grant,
                        ..Registration::default()
                    },
                    1,
                )
                .unwrap()
                .remove(0)
        };
        let first = row("first", "a", "1", "production");
        let ticket = Ticket::new(&first, 2);
        assert!(ticket.targets(&row("first", "a", "2", "sandbox")));
        assert!(!ticket.targets(&row("first", "b", "3", "production")));
        assert!(!ticket.targets(&row("other", "a", "1", "production")));
        let data = serde_json::to_string(&ticket).unwrap();
        assert!(!data.contains(&first.token));
        assert!(!data.contains("pg1."));
    }

    #[test]
    fn backoff_honors_the_service_wait_and_stops_after_the_full_curve() {
        let seconds = Duration::from_secs;
        for (attempt, wait) in [1, 2, 4, 8, 16, 32].into_iter().enumerate() {
            assert_eq!(delay(attempt as u32, Duration::ZERO), Some(seconds(wait)));
            assert_eq!(delay(attempt as u32, seconds(900)), Some(seconds(900)));
            let actual = android_delay(attempt as u32, Duration::ZERO, "fixture");
            assert!(actual.is_some_and(|d| (seconds(10 * wait)..=seconds(12 * wait)).contains(&d)));
            assert!(
                android_delay(attempt as u32, seconds(3601), "fixture")
                    .is_some_and(|d| d >= seconds(3601))
            );
        }
        assert_eq!(delay(6, Duration::ZERO), None);
        assert_eq!(android_delay(6, Duration::ZERO, "fixture"), None);
    }
}

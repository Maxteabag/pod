//! Only an explicit negative result authorizes another attempt. Timers return
//! work to the same ordered sender, never sleep in front of another device.

use super::{Event, Job, Reads, Works, still_waits};
use clarp_kernel::devices::PushRow;
use std::sync::mpsc;
use std::time::Duration;

pub(super) enum Dispatch {
    First(Job),
    Due(String),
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

pub(super) fn relevant(job: &Job, reads: &Reads, works: &Works) -> bool {
    match job {
        Job::Turn(done, _) => !reads.opened_since(&done.session, done.order),
        Job::Request(asked) => {
            !reads.opened_since(&asked.session, asked.order)
                && still_waits(works, asked, works.clock.now_ms())
        }
        Job::Read(read) => !reads.superseded(read),
        _ => false,
    }
}

/// Use the six exponential steps (1 through 32 seconds) once. A provider
/// or quota window may demand a longer wait at any step.
fn delay(attempt: u32, minimum: Duration) -> Option<Duration> {
    (attempt <= 5)
        .then(|| Duration::from_millis(clarp_push::retry_backoff_ms(attempt)).max(minimum))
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
    let Some(delay) = delay(attempt, minimum) else {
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
        Job::Turn(done, _)
            if matches!(
                done.event,
                Event::Reply | Event::Failed | Event::NeedsYou | Event::Update
            ) =>
        {
            Job::Turn(done.clone(), None)
        }
        Job::Read(read) => Job::Read(read.clone()),
        _ => return false,
    };
    let ticket = Ticket::new(row, attempt + 1);
    if let Job::Request(asked) = &job {
        let reminder =
            super::Reminder::new(asked, works.clock.now_ms(), delay, Some(ticket.clone()));
        match works
            .runtime
            .block_on(works.fleet.defer_decision(reminder, asked.order))
        {
            Ok(()) => return true,
            Err(why) => works.fleet.unkept("push-reminder", &why.0),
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
        }
        assert_eq!(delay(6, Duration::ZERO), None);
    }
}

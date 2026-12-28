//! Asks an agent again that could not answer. Its log may be busy or failing for a moment, and
//! it opens itself again after an error, so what the user is owed is not given up at once.

use std::future::Future;
use std::time::{Duration, Instant};

use crate::agent::Unavailable;

const PATIENCE_MS: u64 = 60_000;
const FIRST_WAIT: Duration = Duration::from_millis(100);
pub(super) const LONGEST_WAIT: Duration = Duration::from_secs(5);

/// How long an agent that cannot answer is asked again.
pub(super) fn patience() -> Duration {
    let set = std::env::var("CLARP_CASUAL_AGENT_PATIENCE_MS")
        .ok()
        .and_then(|raw| raw.trim().parse().ok());
    Duration::from_millis(set.unwrap_or(PATIENCE_MS))
}

/// The agent's answer, asked for until it gives one or `patience` is over; then its last
/// refusal. `ask` must be safe to repeat: an agent may have done it before it failed.
pub(super) async fn until_it_answers<T, Asked>(
    patience: Duration,
    mut ask: impl FnMut() -> Asked,
) -> Result<T, Unavailable>
where
    Asked: Future<Output = Result<T, Unavailable>>,
{
    let began = Instant::now();
    let mut wait = FIRST_WAIT;
    loop {
        match ask().await {
            Err(_) if began.elapsed() + wait <= patience => tokio::time::sleep(wait).await,
            answer => return answer,
        }
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_agent_is_asked_until_it_answers_and_its_last_refusal_is_not_an_answer() {
        let mut asked = 0;
        let answer = until_it_answers(Duration::from_secs(30), || {
            asked += 1;
            let fails = asked < 3;
            async move {
                if fails {
                    Err(Unavailable::new("the log is busy".into()))
                } else {
                    Ok("taken")
                }
            }
        })
        .await;
        assert_eq!((answer, asked), (Ok("taken"), 3));

        let refused: Result<(), _> = until_it_answers(Duration::ZERO, || async {
            Err(Unavailable::new("the disk is full".into()))
        })
        .await;
        assert_eq!(refused, Err(Unavailable::new("the disk is full".into())));
    }
}

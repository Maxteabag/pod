//! The time as the organization server has it. The two may run on machines whose clocks differ,
//! and what was said has to fall into the times that the server names.
use std::time::Instant;

/// How far two clocks drift apart in a second, at the most.
const DRIFT: f64 = 0.000_1;

#[derive(Debug, Clone, Copy)]
struct Reading {
    at: Instant,
    server_ms: f64,
    /// How far off it may be.
    error_ms: f64,
}

/// What is known of the server's clock. The clock of this machine only measures how long ago
/// that was.
#[derive(Debug, Default, Clone, Copy)]
pub struct Clock {
    best: Option<Reading>,
}

fn ms_between(earlier: Instant, later: Instant) -> f64 {
    let ahead = later.saturating_duration_since(earlier).as_secs_f64();
    let behind = earlier.saturating_duration_since(later).as_secs_f64();
    (ahead - behind) * 1000.0
}

impl Clock {
    /// The server wrote `server_ms` into an answer some time between these two moments.
    pub fn heard(&mut self, server_ms: i64, asked: Instant, answered: Instant) {
        let error_ms = ms_between(asked, answered) / 2.0;
        let better = self.best.is_none_or(|best| {
            let age_ms = ms_between(best.at, answered);
            error_ms <= best.error_ms + age_ms * DRIFT
        });
        if better {
            self.best = Some(Reading {
                at: asked + answered.saturating_duration_since(asked) / 2,
                server_ms: server_ms as f64,
                error_ms,
            });
        }
    }

    /// What the server's clock says at this moment. `None` before it was ever heard.
    pub fn at(&self, moment: Instant) -> Option<i64> {
        let best = self.best?;
        Some((best.server_ms + ms_between(best.at, moment)).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn an_answer_that_came_at_once_is_believed_more_than_one_that_took_long() {
        let start = Instant::now();
        let mut clock = Clock::default();
        assert_eq!(clock.at(start), None);
        // It was answered in the middle of two milliseconds.
        clock.heard(50_001, start, start + ms(2));
        assert_eq!(clock.at(start), Some(50_000));
        // This one was written at the end of five seconds, or at the start of them.
        clock.heard(55_010, start + ms(10), start + ms(5_010));
        assert_eq!(clock.at(start + ms(5_010)), Some(55_010));
        clock.heard(55_010, start + ms(5_010), start + ms(10_010));
        assert_eq!(clock.at(start + ms(10_010)), Some(60_010));
    }

    #[test]
    fn a_reading_that_is_old_gives_way_to_a_new_one() {
        let start = Instant::now();
        let mut clock = Clock::default();
        clock.heard(1_000, start, start + ms(2));
        // An hour later the clocks may be a third of a second apart, and this knows it better.
        let later = start + Duration::from_secs(3_600);
        clock.heard(3_601_200, later, later + ms(100));
        assert_eq!(clock.at(later + ms(50)), Some(3_601_200));
    }
}

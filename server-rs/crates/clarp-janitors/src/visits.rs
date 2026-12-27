//! When the runner looks at the transcript of a session no turn runs in.
//!
//! A tool's session can still have something to tell after its turn ended: a background task it
//! began ends, or somebody goes on with the session in a terminal. Nothing tells the Host of it,
//! so it looks. How often follows how likely there is something to see: often while a task runs
//! of a turn that just ended, every few minutes for a session nobody has used for a while.

use std::collections::HashMap;

use crate::schedule::FAST_CADENCE_THRESHOLD_MS;

/// A turn that ended this recently leaves its session fresh.
pub const FRESH_FOR_MS: i64 = 10 * 60 * 1000;
/// How often a fresh session is looked at that has no task running.
pub const FRESH_EVERY_MS: i64 = 10_000;
/// How often a session is looked at whose task still runs long after its turn ended.
pub const TASK_EVERY_MS: i64 = 15_000;
/// How often a session is looked at that has nothing running and no recent turn: as seldom as the
/// runner wakes anyway ([`crate::schedule::IDLE_CAP_MS`]).
pub const QUIET_EVERY_MS: i64 = 2 * 60 * 1000;

/// A session the runner may look at: its agent and the tool's own name for it.
pub type SessionId = (String, String);

/// One session no turn runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleSession {
    pub id: SessionId,
    /// When its last turn ended, where that is known.
    pub ended_at_ms: Option<i64>,
    /// A background task of it is not known to have ended.
    pub unfinished: bool,
}

/// How long a session is left alone after a look. `every_ms` is the runner's own cadence: never
/// shorter than that, and just that on a Host set to a fast one (its tests).
pub fn pace_ms(session: &IdleSession, now_ms: i64, every_ms: u64) -> i64 {
    let every = i64::try_from(every_ms).unwrap_or(i64::MAX);
    if every_ms < FAST_CADENCE_THRESHOLD_MS {
        return every;
    }
    let fresh = session
        .ended_at_ms
        .is_some_and(|at| at > now_ms.saturating_sub(FRESH_FOR_MS));
    let pace = match (session.unfinished, fresh) {
        (true, true) => every,
        (true, false) => TASK_EVERY_MS,
        (false, true) => FRESH_EVERY_MS,
        (false, false) => QUIET_EVERY_MS,
    };
    pace.max(every)
}

/// When each session was last looked at.
#[derive(Debug, Default)]
pub struct Visits {
    looked: HashMap<SessionId, i64>,
}

impl Visits {
    fn due_at(&self, session: &IdleSession, now_ms: i64, every_ms: u64) -> i64 {
        match self.looked.get(&session.id) {
            // Never looked at, or a turn ended since, or the clock was set back.
            None => now_ms,
            Some(&looked) if looked > now_ms || session.ended_at_ms > Some(looked) => now_ms,
            Some(&looked) => looked.saturating_add(pace_ms(session, now_ms, every_ms)),
        }
    }

    /// The sessions whose time has come.
    pub fn due(&self, sessions: &[IdleSession], now_ms: i64, every_ms: u64) -> Vec<SessionId> {
        sessions
            .iter()
            .filter(|session| self.due_at(session, now_ms, every_ms) <= now_ms)
            .map(|session| session.id.clone())
            .collect()
    }

    pub fn looked(&mut self, id: SessionId, now_ms: i64) {
        self.looked.insert(id, now_ms);
    }

    /// How long until the next session's time comes, at least the runner's own cadence; `None`
    /// where there is no session to look at. Forgets the sessions that are no longer named.
    pub fn next_ms(
        &mut self,
        sessions: &[IdleSession],
        now_ms: i64,
        every_ms: u64,
    ) -> Option<u64> {
        self.looked
            .retain(|id, _| sessions.iter().any(|session| session.id == *id));
        let next = sessions
            .iter()
            .map(|session| self.due_at(session, now_ms, every_ms))
            .min()?;
        let left = u64::try_from(next.saturating_sub(now_ms)).unwrap_or(0);
        Some(left.max(every_ms))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::slice::from_ref;

    use super::*;

    const EVERY: u64 = 2_000;
    const HOUR: i64 = 3_600_000;
    const NOW: i64 = 1_800_000_000_000;

    fn session(agent: usize, ended_at_ms: Option<i64>, unfinished: bool) -> IdleSession {
        IdleSession {
            id: (format!("agent-{agent}"), format!("native-{agent}")),
            ended_at_ms,
            unfinished,
        }
    }

    /// Runs the runner's rule over `span_ms` of time, two sessions a pass at most, and counts
    /// the passes and the looks.
    fn run(sessions: &[IdleSession], span_ms: i64, every_ms: u64) -> (usize, usize) {
        let mut visits = Visits::default();
        let (mut now, mut passes, mut looks) = (NOW, 0, 0);
        while now < NOW + span_ms {
            passes += 1;
            for id in visits.due(sessions, now, every_ms).into_iter().take(2) {
                visits.looked(id, now);
                looks += 1;
            }
            now += i64::try_from(visits.next_ms(sessions, now, every_ms).unwrap()).unwrap();
        }
        (passes, looks)
    }

    #[test]
    fn a_session_is_looked_at_as_often_as_it_may_have_something_to_tell() {
        let just_now = Some(NOW - 1_000);
        let long_ago = Some(NOW - HOUR);
        let pace = |ended, unfinished| pace_ms(&session(0, ended, unfinished), NOW, EVERY);
        assert_eq!(pace(just_now, true), 2_000);
        assert_eq!(pace(just_now, false), FRESH_EVERY_MS);
        assert_eq!(pace(long_ago, true), TASK_EVERY_MS);
        assert_eq!(pace(long_ago, false), QUIET_EVERY_MS);
        assert_eq!(pace(None, false), QUIET_EVERY_MS);
        // A fast cadence is the cadence of every session, and a slow one is never outrun.
        assert_eq!(pace_ms(&session(0, long_ago, false), NOW, 100), 100);
        assert_eq!(pace_ms(&session(0, just_now, true), NOW, 60_000), 60_000);
    }

    #[test]
    fn twenty_quiet_sessions_cost_a_few_passes_an_hour_and_none_is_forgotten() {
        let quiet: Vec<IdleSession> = (0..20)
            .map(|agent| session(agent, Some(NOW - 2 * HOUR), false))
            .collect();
        let (passes, looks) = run(&quiet, HOUR, EVERY);
        // Every two seconds, whatever there was to see, was 1800 passes and 3600 looks.
        assert!(passes <= 310, "{passes} passes");
        assert!((580..=600).contains(&looks), "{looks} looks");
        let (passes, _) = run(&quiet[..1], HOUR, EVERY);
        assert_eq!(passes, 30);
    }

    #[test]
    fn a_turn_that_ended_since_the_last_look_is_looked_at_at_once() {
        let mut visits = Visits::default();
        let quiet = session(0, Some(NOW - HOUR), false);
        assert_eq!(visits.due(from_ref(&quiet), NOW, EVERY).len(), 1);
        visits.looked(quiet.id.clone(), NOW);
        let later = NOW + 60_000;
        assert!(visits.due(from_ref(&quiet), later, EVERY).is_empty());
        let ended = session(0, Some(later - 1), true);
        assert_eq!(visits.due(from_ref(&ended), later, EVERY).len(), 1);
        // A clock set back does not leave a session alone until it has caught up.
        assert_eq!(visits.due(from_ref(&quiet), NOW - HOUR, EVERY).len(), 1);
    }

    #[test]
    fn nothing_to_look_at_asks_for_no_pass_and_leaves_nothing_behind() {
        let mut visits = Visits::default();
        visits.looked(("gone".into(), "native".into()), NOW);
        assert_eq!(visits.next_ms(&[], NOW, EVERY), None);
        assert!(visits.looked.is_empty());
    }
}

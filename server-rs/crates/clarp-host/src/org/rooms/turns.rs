//! The answers of each seat: one after the other, in the order they were asked for, and no more
//! than so many.
//!
//! Whoever writes in a room has an agent's model asked, and the agent's owner pays for it. So a
//! seat takes only so many questions in an hour, and of one person only so many wait at a time.
//! What gave way is not lost on the agent: it is shown what was said before the message it
//! answers.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clarp_org::Verified;
use tokio::task::AbortHandle;

use super::{held, turn};
use crate::edge::App;

/// How many questions of one person wait for an agent, those of their agents among them. The next
/// one takes the place of the oldest.
pub(super) const WAIT_OF_ONE: usize = 3;
/// How many wait for an agent in one room, whoever asked.
const WAIT: usize = 12;
/// How many questions an agent takes in one room within [`WITHIN`]. A lively conversation has
/// fewer.
const TAKES: usize = 60;
const WITHIN: Duration = Duration::from_secs(60 * 60);

/// A message an agent is to answer, with the room as it was then.
#[derive(Debug, Clone)]
pub(super) struct ToAnswer {
    pub asked: Verified,
    pub before: Vec<Verified>,
    pub hop: u64,
}

/// What became of a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Taken {
    Yes,
    /// It waits in the place of an older one of the same person's.
    ForAnOlder,
    /// It is not answered.
    No,
}

impl Taken {
    /// Which question goes without an answer, as the room's record says it.
    pub(super) fn left_out(self) -> Option<&'static str> {
        match self {
            Self::Yes => None,
            Self::ForAnOlder => Some("an older question of theirs gave way to a newer one"),
            Self::No => Some("more was asked than the agent answers in an hour, or lets wait"),
        }
    }
}

#[derive(Default)]
pub(super) struct Turns(Mutex<Answering>);

#[derive(Default)]
struct Answering {
    seats: HashMap<String, Waiting>,
    /// When each seat took its last questions. A halt does not forget it: anybody may halt an
    /// agent, and let it go on.
    paces: HashMap<String, Pace>,
    begun: u64,
}

struct Waiting {
    /// Which run of answers this is: one that was halted takes nothing from the next.
    run: u64,
    waits: VecDeque<ToAnswer>,
    task: Option<AbortHandle>,
}

impl Waiting {
    /// The oldest question of this person's, where no more of theirs may wait.
    fn gives_way(&self, person: &str) -> Option<usize> {
        let theirs = |turn: &ToAnswer| turn.asked.from_user_id == person;
        let waits = self.waits.iter().filter(|turn| theirs(turn)).count();
        (waits >= WAIT_OF_ONE).then(|| self.waits.iter().position(theirs))?
    }
}

/// When an agent was last asked something by others, the oldest first.
#[derive(Default)]
pub(in crate::org) struct Pace(VecDeque<Instant>);

impl Pace {
    /// How long it is until it can be asked once more. `None`: it can be now.
    pub(in crate::org) fn waits(&mut self, now: Instant) -> Option<Duration> {
        while let Some(first) = self.0.front()
            && now.duration_since(*first) >= WITHIN
        {
            self.0.pop_front();
        }
        let first = self.0.front().filter(|_| self.0.len() >= TAKES)?;
        Some(WITHIN.saturating_sub(now.duration_since(*first)))
    }

    /// Whether it is asked once more now.
    pub(in crate::org) fn takes(&mut self, now: Instant) -> bool {
        let takes = self.waits(now).is_none();
        if takes {
            self.0.push_back(now);
        }
        takes
    }
}

impl Turns {
    /// Has the agent of this seat answer, after what it answers now.
    pub(super) fn add(&self, app: &App, key: &str, turn: ToAnswer) -> Taken {
        let mut answering = held(&self.0);
        let Answering {
            seats,
            paces,
            begun,
        } = &mut *answering;
        let mut waiting = seats.get_mut(key);
        if let Some(waiting) = &mut waiting {
            if let Some(older) = waiting.gives_way(&turn.asked.from_user_id) {
                waiting.waits.remove(older);
                waiting.waits.push_back(turn);
                return Taken::ForAnOlder;
            }
            if waiting.waits.len() >= WAIT {
                return Taken::No;
            }
        }
        let pace = paces.entry(key.to_string()).or_default();
        if !pace.takes(Instant::now()) {
            return Taken::No;
        }
        if let Some(waiting) = waiting {
            waiting.waits.push_back(turn);
            return Taken::Yes;
        }
        *begun += 1;
        let run = *begun;
        let (app, seat) = (app.clone(), key.to_string());
        let task = tokio::spawn(async move {
            while let Some(turn) = app.org.rooms().turns.next(&seat, run) {
                turn::answer(&app, &seat, turn).await;
            }
        });
        let waiting = Waiting {
            run,
            waits: VecDeque::from([turn]),
            task: Some(task.abort_handle()),
        };
        seats.insert(key.to_string(), waiting);
        Taken::Yes
    }

    fn next(&self, key: &str, run: u64) -> Option<ToAnswer> {
        let mut answering = held(&self.0);
        let waiting = answering.seats.get_mut(key).filter(|w| w.run == run)?;
        let next = waiting.waits.pop_front();
        if next.is_none() {
            answering.seats.remove(key);
        }
        next
    }

    /// Ends what the agent of this seat is answering, and what it was to answer. A tool that is
    /// asked is ended with it.
    pub(super) fn halt(&self, key: &str) -> bool {
        let waiting = held(&self.0).seats.remove(key);
        if let Some(task) = waiting.and_then(|waiting| waiting.task) {
            task.abort();
            return true;
        }
        false
    }

    /// Whether an answer is under way.
    pub(super) fn busy(&self, key: &str) -> bool {
        held(&self.0).seats.contains_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_takes_so_many_questions_in_an_hour_and_as_many_in_the_next() {
        let mut pace = Pace::default();
        let began = Instant::now();
        let minute = |at: u64| began + Duration::from_secs(60 * at);
        let taken = |pace: &mut Pace, at: u64| (0..200).filter(|_| pace.takes(minute(at))).count();
        assert_eq!(taken(&mut pace, 0), TAKES);
        assert_eq!(taken(&mut pace, 59), 0);
        // Each question is over an hour after it was asked, and not all of them at once.
        assert_eq!(taken(&mut pace, 60), TAKES);
        assert_eq!(taken(&mut pace, 119), 0);
        assert!(pace.0.len() <= TAKES);
        // Whoever can wait is told for how long.
        assert_eq!(pace.waits(minute(100)), Some(Duration::from_secs(60 * 20)));
        assert_eq!(pace.waits(minute(120)), None);
    }
}

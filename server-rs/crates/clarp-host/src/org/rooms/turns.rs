//! The turns of each seat, one after the other.
//!
//! What is asked while an agent answers waits, and is read together in its next turn: no question
//! gives way to another. Whoever writes in a room has an agent's model asked, and the agent's owner
//! pays for it. So the owner may say how many turns their agents have in a room in an hour at most
//! ([`super::limit`]). What is asked beyond that waits too, until the hour has room for a turn again.
//! What the owner asks themselves waits for no hour, and is counted in none.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clarp_org::{Question, Verified};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::stream::SHOWN;
use super::{held, limit, turn};
use crate::edge::App;

/// So much of what was asked is read in one turn, in characters. The rest is read in the next.
const READ_AT_ONCE: usize = 120_000;
/// What is done only so often is done so often within this.
const WITHIN: Duration = Duration::from_secs(60 * 60);

/// What an agent reads of a room in one turn: what was said there, and what of it it is to answer.
#[derive(Debug, Clone, Default)]
pub(in crate::org) struct ToAnswer {
    /// By its place in the room, as the questions are.
    said: BTreeMap<u64, Verified>,
    asked: BTreeMap<u64, Asks>,
}

/// What is known of a question beside its words.
#[derive(Debug, Clone, Copy)]
struct Asks {
    hop: u64,
    by_owner: bool,
}

impl ToAnswer {
    /// `said` is what was said in the room up to the last of these questions, and `owner` is whose
    /// agent they are for.
    pub(super) fn new(
        said: impl IntoIterator<Item = Verified>,
        questions: &[Question],
        owner: &str,
    ) -> Self {
        let said = said.into_iter().map(|message| (message.seq, message));
        let said: BTreeMap<u64, Verified> = said.collect();
        let asked = questions.iter().filter_map(|question| {
            let asks = Asks {
                hop: question.hop,
                by_owner: is_from(owner, said.get(&question.seq)?),
            };
            Some((question.seq, asks))
        });
        let asked = asked.collect();
        Self { said, asked }
    }

    fn joins(&mut self, more: Self) {
        self.said.extend(more.said);
        self.asked.extend(more.asked);
    }

    /// Everything that is read, the oldest first, each with whether it is to be answered.
    pub(super) fn said(&self) -> impl DoubleEndedIterator<Item = (&Verified, bool)> {
        let all = self.said.iter();
        all.map(|(seq, message)| (message, self.asked.contains_key(seq)))
    }

    /// What is to be answered, the oldest first.
    pub(super) fn questions(&self) -> impl DoubleEndedIterator<Item = &Verified> {
        self.asked.keys().filter_map(|seq| self.said.get(seq))
    }

    /// The same by who wrote it: what each person, and each agent of theirs, asked, the oldest
    /// first. Whoever asked last comes last.
    pub(super) fn by_writer(&self) -> Vec<Vec<&Verified>> {
        let mut writers: Vec<Vec<&Verified>> = Vec::new();
        for question in self.questions() {
            let is_theirs = |theirs: &Vec<&Verified>| {
                theirs.first().is_some_and(|one| {
                    (&one.from_user_id, &one.from_agent)
                        == (&question.from_user_id, &question.from_agent)
                })
            };
            let before = writers.iter().position(is_theirs);
            let mut theirs = before.map_or_else(Vec::new, |at| writers.remove(at));
            theirs.push(question);
            writers.push(theirs);
        }
        writers
    }

    /// The last question of each of them, in the same order.
    pub(super) fn last_of_each(&self) -> impl Iterator<Item = &Verified> {
        let writers = self.by_writer().into_iter();
        writers.filter_map(|theirs| theirs.last().copied())
    }

    /// The hop count of an answer to all of it: of whatever is the furthest from a person.
    pub(super) fn hop(&self) -> u64 {
        self.asked.values().map(|asks| asks.hop).max().unwrap_or(1)
    }

    /// The place of the last question.
    pub(super) fn upto(&self) -> u64 {
        self.asked.keys().next_back().copied().unwrap_or(0)
    }

    /// Takes as many of the questions as are read in one turn, the oldest first, with everything that
    /// was said before the first that is left. That one is then shown with what was said before it,
    /// like any other.
    fn takes(&mut self) -> Self {
        let mut chars = 0;
        let left = self.questions().enumerate().find(|(at, question)| {
            chars += question.body.chars().count();
            *at > 0 && chars > READ_AT_ONCE
        });
        let Some(left) = left.map(|(_, question)| question.seq) else {
            return std::mem::take(self);
        };
        let later = Self {
            said: self.said.split_off(&left),
            asked: self.asked.split_off(&left),
        };
        let now = std::mem::replace(self, later);
        let before = now.said.iter().rev().take(SHOWN);
        self.said
            .extend(before.map(|(seq, message)| (*seq, message.clone())));
        now
    }
}

/// Whether the agent's owner wrote this themselves. What an agent wrote in their name is at least one
/// hop away from them.
fn is_from(owner: &str, message: &Verified) -> bool {
    message.from_user_id == owner && message.from_agent.is_none() && message.hop_count == 0
}

#[derive(Default)]
pub(super) struct Turns(Mutex<Answering>);

#[derive(Default)]
struct Answering {
    seats: HashMap<String, Run>,
    /// When the agents here had their last turns in a room. A halt does not forget it: anybody may
    /// halt an agent, and let it go on.
    paces: HashMap<String, Pace>,
    /// Up to where an agent has read what it was asked, where that could not be written down.
    in_mind: HashMap<String, u64>,
    begun: u64,
}

/// The turns of an agent in a room, for as long as something waits for it there.
struct Run {
    /// Which one this is: one that was halted takes nothing from the next.
    id: u64,
    /// What it reads in its next turn.
    next: ToAnswer,
    /// Whether it has a turn now. Otherwise it waits until the hour has room for one.
    has_turn: bool,
    /// Ends that wait: it was asked something more, or its owner set another limit.
    anew: Arc<Notify>,
    task: Option<AbortHandle>,
}

/// What comes next for an agent in a room.
enum Next {
    Turn(ToAnswer),
    /// The hour has room for a turn after so long, if nothing changes before.
    Waits(Duration, Arc<Notify>),
    /// Nothing waits for it any more.
    Over,
}

/// When something was done that is done only so often in an hour, the oldest first.
#[derive(Default)]
pub(in crate::org) struct Pace(VecDeque<Instant>);

impl Pace {
    fn forgets(&mut self, now: Instant) {
        while let Some(first) = self.0.front()
            && now.duration_since(*first) >= WITHIN
        {
            self.0.pop_front();
        }
    }

    /// How long it is until it may be done once more, where that is `most` times in an hour. `None`:
    /// it may be now.
    pub(in crate::org) fn waits(&mut self, now: Instant, most: usize) -> Option<Duration> {
        self.forgets(now);
        let over = self.0.len().checked_sub(most)?;
        let first = self.0.get(over)?;
        Some(WITHIN.saturating_sub(now.duration_since(*first)))
    }

    /// Whether it is done once more now.
    pub(in crate::org) fn takes(&mut self, now: Instant, most: usize) -> bool {
        let takes = self.waits(now, most).is_none();
        if takes {
            self.0.push_back(now);
        }
        takes
    }

    /// It is done now, whether there is a limit to it or not.
    pub(in crate::org) fn had_one(&mut self, now: Instant) {
        self.forgets(now);
        self.0.push_back(now);
    }
}

impl Turns {
    /// The agent of this seat has read what it was asked up to here, and it cannot be written down.
    pub(super) fn keeps_in_mind(&self, key: &str, upto: u64) {
        let mut answering = held(&self.0);
        let known = answering.in_mind.entry(key.to_owned()).or_default();
        *known = upto.max(*known);
    }

    /// Up to where that was. `None`: it is written down.
    pub(super) fn has_in_mind(&self, key: &str) -> Option<u64> {
        held(&self.0).in_mind.get(key).copied()
    }

    pub(super) fn is_written_down(&self, key: &str) {
        held(&self.0).in_mind.remove(key);
    }

    /// Has the agent of this seat read this in its next turn.
    pub(super) fn add(&self, app: &App, key: &str, asked: ToAnswer) {
        let mut answering = held(&self.0);
        if let Some(run) = answering.seats.get_mut(key) {
            run.next.joins(asked);
            run.anew.notify_one();
            return;
        }
        answering.begun += 1;
        let id = answering.begun;
        let (app, seat) = (app.clone(), key.to_string());
        let task = tokio::spawn(async move {
            while let Some(turn) = app.org.rooms().turns.next(&app, &seat, id).await {
                turn::answer(&app, &seat, &turn).await;
                turn::has_read(&app, &seat, turn.upto()).await;
            }
        });
        let run = Run {
            id,
            next: asked,
            has_turn: true,
            anew: Arc::default(),
            task: Some(task.abort_handle()),
        };
        answering.seats.insert(key.to_string(), run);
    }

    /// Something was said that asks nothing of the agent of this seat. It is shown that with what
    /// waits for it, where something does.
    pub(super) fn hears(&self, key: &str, message: &Verified) {
        let mut answering = held(&self.0);
        let run = answering.seats.get_mut(key);
        if let Some(run) = run.filter(|run| !run.next.asked.is_empty()) {
            run.next.said.insert(message.seq, message.clone());
        }
    }

    /// What the agent of this seat reads next, as soon as it may have a turn for it. `None`: nothing
    /// waits for it any more, or it may not answer there any more.
    async fn next(&self, app: &App, key: &str, id: u64) -> Option<ToAnswer> {
        let mut is_told = false;
        loop {
            if self.is_over(key, id) {
                return None;
            }
            let Some(now) = turn::Now::once_read(app, key).await else {
                self.ends(key, id);
                turn::has_read(app, key, u64::MAX).await;
                return None;
            };
            let most = limit::once_read(app, &now.seat).await;
            let (until, anew) = match self.takes(key, id, (&limit::key_of(&now.seat), most)) {
                Next::Turn(turn) => return Some(turn),
                Next::Waits(until, anew) => (until, anew),
                Next::Over => return None,
            };
            if !std::mem::replace(&mut is_told, true) {
                limit::is_reached(app, &now.seat).await;
            }
            let _ = tokio::time::timeout(until, anew.notified()).await;
        }
    }

    /// Whether nothing waits for it in this run. Then the run is over.
    fn is_over(&self, key: &str, id: u64) -> bool {
        let mut answering = held(&self.0);
        let run = answering.seats.get(key).filter(|run| run.id == id);
        let waits = run.is_some_and(|run| !run.next.asked.is_empty());
        let is_over = run.is_some() && !waits;
        if is_over {
            answering.seats.remove(key);
        }
        !waits
    }

    fn ends(&self, key: &str, id: u64) {
        let mut answering = held(&self.0);
        if answering.seats.get(key).is_some_and(|run| run.id == id) {
            answering.seats.remove(key);
        }
    }

    /// Takes the next turn of this run, where its room has one left of the `most` it has in an hour.
    fn takes(&self, key: &str, id: u64, (room, most): (&str, Option<usize>)) -> Next {
        let mut answering = held(&self.0);
        let Answering { seats, paces, .. } = &mut *answering;
        let Some(run) = seats.get_mut(key).filter(|run| run.id == id) else {
            return Next::Over;
        };
        let pace = paces.entry(room.to_owned()).or_default();
        let (now, by_owner) = (
            Instant::now(),
            run.next.asked.values().any(|asks| asks.by_owner),
        );
        if !by_owner {
            if let Some(until) = most.and_then(|most| pace.waits(now, most)) {
                run.has_turn = false;
                return Next::Waits(until, run.anew.clone());
            }
            pace.had_one(now);
        }
        run.has_turn = true;
        Next::Turn(run.next.takes())
    }

    /// Ends what the agent of this seat is answering, and what it was to answer. A tool that is
    /// asked is ended with it.
    pub(super) fn halt(&self, key: &str) -> bool {
        let run = held(&self.0).seats.remove(key);
        if let Some(task) = run.and_then(|run| run.task) {
            task.abort();
            return true;
        }
        false
    }

    /// The owner set another limit for a room: whoever waits for a turn there looks at it anew.
    pub(super) fn look_again(&self, is_there: impl Fn(&str) -> bool) {
        for (key, run) in &held(&self.0).seats {
            if is_there(key) {
                run.anew.notify_one();
            }
        }
    }

    /// Whether an answer is under way.
    pub(super) fn busy(&self, key: &str) -> bool {
        held(&self.0).seats.get(key).is_some_and(|run| run.has_turn)
    }

    /// Whether the agent of this seat has a turn, or waits for one.
    pub(super) fn goes_on(&self, key: &str) -> bool {
        held(&self.0).seats.contains_key(key)
    }

    /// How many questions wait for its next turn.
    pub(super) fn waiting(&self, key: &str) -> usize {
        let answering = held(&self.0);
        answering
            .seats
            .get(key)
            .map_or(0, |run| run.next.asked.len())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

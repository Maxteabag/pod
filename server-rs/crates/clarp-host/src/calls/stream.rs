//! What the live audio streams of a call's phone (`GET /transcribe/live`) tell of its user, for a
//! phone that does not say itself who has the floor ([`super::floor`]).
//!
//! A phone opens such a stream when it hears its user begin, ends it once it has all of their words,
//! and takes it back where there were none. So a stream is a sign that they talk, and no more than
//! that: it may have opened on a noise, and it may break off on this side while they talk on, since
//! an engine closes some after a minute. That is why it is told to a model as what it is, and never
//! taken for what a phone says of its floor. It is kept in memory alone.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use super::Desk;
use crate::edge::App;

/// A stream that no words followed is no sign any more after so long. People do talk for minutes.
const HOLDS_MS: i64 = 15 * 60 * 1_000;
/// How long the words of a stream its phone ended are on their way at most.
const WORDS_COME_WITHIN_MS: i64 = 30 * 1_000;

/// The newest live audio stream of a phone since its user's last words came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stream {
    /// When it opened, or the first of those before it that broke off.
    pub first_ms: i64,
    pub opened_ms: i64,
    /// How and when it was over; `None` while it is open.
    pub over: Option<(Over, i64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Over {
    /// The phone has all of the user's words.
    Ended,
    /// It broke off, and the phone did not say that they are done.
    BrokeOff,
}

impl Stream {
    /// Whether it still tells anything.
    fn holds(&self, now_ms: i64) -> bool {
        match self.over {
            Some((Over::Ended, at_ms)) => now_ms - at_ms <= WORDS_COME_WITHIN_MS,
            _ => now_ms - self.opened_ms <= HOLDS_MS,
        }
    }
}

/// The streams by the agent they are for, each with the number it was given.
#[derive(Default)]
pub(super) struct Streams {
    given: AtomicU64,
    of: Mutex<HashMap<String, (u64, Stream)>>,
}

impl Streams {
    fn of(&self) -> std::sync::MutexGuard<'_, HashMap<String, (u64, Stream)>> {
        self.of.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn opened(&self, agent_id: &str, now_ms: i64) -> u64 {
        let number = self.given.fetch_add(1, Ordering::Relaxed);
        let mut of = self.of();
        of.retain(|_, (_, stream)| stream.holds(now_ms));
        // Where the one before broke off, the user may have talked all the while.
        let first_ms = match of.get(agent_id) {
            Some((_, before)) if !matches!(before.over, Some((Over::Ended, _))) => before.first_ms,
            _ => now_ms,
        };
        let stream = Stream {
            first_ms,
            opened_ms: now_ms,
            over: None,
        };
        of.insert(agent_id.to_owned(), (number, stream));
        number
    }

    fn over(&self, agent_id: &str, number: u64, how: Over, now_ms: i64) {
        if let Some((known, stream)) = self.of().get_mut(agent_id)
            && *known == number
            && stream.over.is_none()
        {
            stream.over = Some((how, now_ms));
        }
    }

    /// One that was ended before is of words that come another way: its recording is sent.
    fn taken_back(&self, agent_id: &str, number: u64) {
        self.of().retain(|agent, (known, stream)| {
            agent != agent_id || *known != number || stream.over.is_some()
        });
    }

    /// One that is open is of words that are still being said, not of those that came.
    fn words_came(&self, agent_id: &str) {
        self.of()
            .retain(|agent, (_, stream)| agent != agent_id || stream.over.is_none());
    }

    fn newest<'a>(&self, agents: impl Iterator<Item = &'a str>, now_ms: i64) -> Option<Stream> {
        let of = self.of();
        let streams = agents.filter_map(|agent| of.get(agent).map(|(_, stream)| *stream));
        streams
            .filter(|stream| stream.holds(now_ms))
            .max_by_key(|stream| stream.opened_ms)
    }
}

/// One stream while it is served. Dropped without a word of its phone's, it broke off.
#[derive(Default)]
pub(crate) struct Listening {
    app: Option<App>,
    /// The agent it is for, and its number.
    of: Mutex<Option<(String, u64)>>,
}

impl Listening {
    pub(crate) fn on(app: App) -> Self {
        Self {
            app: Some(app),
            of: Mutex::default(),
        }
    }

    /// It opened, for the chat its phone named, or else the one in focus.
    pub(crate) fn opened(&self, session: &str) {
        let Some(app) = &self.app else { return };
        let directory = app.fleet.directory();
        let named = if session.is_empty() {
            directory.focus.as_deref().unwrap_or("")
        } else {
            session
        };
        if let Some(member) = directory.named(named) {
            let agent_id = member.record.agent_id.clone();
            let number = app.calls.streams.opened(&agent_id, app.clock.now_ms());
            *self.of.lock().unwrap_or_else(PoisonError::into_inner) = Some((agent_id, number));
        }
    }

    fn done(&self, tell: impl FnOnce(&Streams, &str, u64, i64)) {
        let of = self.of.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(app), Some((agent_id, number))) = (&self.app, of.as_ref()) {
            tell(&app.calls.streams, agent_id, *number, app.clock.now_ms());
        }
    }

    /// Its phone has all of the user's words.
    pub(crate) fn ended(&self) {
        self.done(|streams, agent, number, now| streams.over(agent, number, Over::Ended, now));
    }

    /// Its phone threw it away: there were no words.
    pub(crate) fn taken_back(&self) {
        self.done(|streams, agent, number, _| streams.taken_back(agent, number));
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.done(|streams, agent, number, now| streams.over(agent, number, Over::BrokeOff, now));
    }
}

impl Desk {
    /// Words of the user's came for this agent, as a recording or as a message.
    pub(crate) fn words_came(&self, agent_id: &str) {
        self.streams.words_came(agent_id);
    }

    /// The newest stream of this call's phone that no words followed yet.
    pub(crate) async fn stream_in(&self, app: &App, call_id: &str) -> Option<Stream> {
        let now_ms = app.clock.now_ms();
        let mut held = self.books.lock().await;
        let books = Self::read(&mut held, app).await.ok()?;
        let (_, call) = books.calls.record(call_id)?;
        let agents = call.participants.iter().map(|part| part.agent_id.as_str());
        self.streams.newest(agents, now_ms)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60 * 1_000;

    fn of(streams: &Streams, now_ms: i64) -> Option<Stream> {
        streams.newest(["a", "b"].into_iter(), now_ms)
    }

    /// An engine closes the stream after 51 s of an utterance of minutes. Nothing says that the user
    /// is done, so it is told of until their words come, or it is too long ago.
    #[test]
    fn a_stream_that_broke_off_is_a_sign_until_the_words_come() {
        let streams = Streams::default();
        let first = streams.opened("a", 0);
        assert_eq!(of(&streams, 40_000).unwrap().over, None);
        streams.over("a", first, Over::BrokeOff, 51_000);
        let later = of(&streams, 8 * MINUTE + 37_000).unwrap();
        assert_eq!(
            (later.opened_ms, later.over),
            (0, Some((Over::BrokeOff, 51_000)))
        );
        assert!(of(&streams, HOLDS_MS + 1).is_none());
        // Its phone opens another for the same words.
        let second = streams.opened("a", 52_000);
        let again = of(&streams, MINUTE).unwrap();
        assert_eq!((again.first_ms, again.opened_ms), (0, 52_000));
        // The one before can say nothing of it any more.
        streams.over("a", first, Over::Ended, MINUTE);
        assert_eq!(of(&streams, MINUTE).unwrap().over, None);
        streams.over("a", second, Over::BrokeOff, 2 * MINUTE);
        streams.words_came("a");
        assert!(of(&streams, 3 * MINUTE).is_none());
    }

    #[test]
    fn a_phone_ends_a_stream_or_takes_it_back() {
        let streams = Streams::default();
        let noise = streams.opened("a", 0);
        streams.taken_back("a", noise);
        assert!(of(&streams, 1_000).is_none());
        let words = streams.opened("a", 2_000);
        streams.over("a", words, Over::Ended, 9_000);
        // It is over as its phone said, whatever becomes of the connection.
        streams.over("a", words, Over::BrokeOff, 9_500);
        streams.taken_back("a", words);
        let ended = of(&streams, 10_000).unwrap();
        assert_eq!(ended.over, Some((Over::Ended, 9_000)));
        assert!(of(&streams, 9_000 + WORDS_COME_WITHIN_MS + 1).is_none());
        // The user talks on: the words of before are not those of this one.
        streams.opened("a", 12_000);
        streams.words_came("a");
        let on = of(&streams, 13_000).unwrap();
        assert_eq!((on.first_ms, on.over), (12_000, None));
        assert!(streams.newest(["b"].into_iter(), 13_000).is_none());
    }
}

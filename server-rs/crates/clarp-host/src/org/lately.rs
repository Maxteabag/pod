//! What was heard of an organization lately, for whoever waits for what comes next
//! ([`super::follow`]).
//!
//! It is in memory alone, and so much of it. Where somebody asks for what came before that, they
//! are told that something may be missing, and never that nothing happened.

use std::collections::VecDeque;

use super::artifacts::Place;
use super::listener::News;

/// So much is kept of each organization.
const MOST: usize = 1_000;

/// One thing that was heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Heard {
    /// Its place in the stream, as the organization's server counts.
    pub at: u64,
    pub news: News,
    /// Where an artifact that is gone was kept, as far as anybody knew.
    pub was: Option<Place>,
}

#[derive(Debug, Default)]
pub(super) struct Lately {
    /// Everything after this place is here, as far as it was heard.
    from: u64,
    /// Up to here it was heard.
    at: u64,
    heard: VecDeque<Heard>,
    /// Whether the organization is listened to now.
    open: bool,
}

impl Lately {
    /// Nothing was heard yet but what was written down before: up to here.
    pub(super) fn from(at: u64) -> Self {
        Self {
            from: at,
            at,
            ..Self::default()
        }
    }

    /// It is listened to from here on, or no more for now.
    pub(super) fn is_open(&mut self, open: bool) {
        self.open = open;
    }

    /// Everything was heard up to this place, and `news` stands there where it is worth telling.
    /// What is told once more, since the stream began again before it, is not news. Answers
    /// whether there is something new for whoever waits.
    pub(super) fn hears(&mut self, at: u64, news: Option<(News, Option<Place>)>) -> bool {
        if at <= self.at {
            return false;
        }
        self.at = at;
        let Some((news, was)) = news else {
            return false;
        };
        self.heard.push_back(Heard { at, news, was });
        if self.heard.len() > MOST
            && let Some(gone) = self.heard.pop_front()
        {
            self.from = gone.at;
        }
        true
    }

    /// How far it was heard.
    pub(super) fn at(&self) -> u64 {
        self.at
    }

    pub(super) fn listens(&self) -> bool {
        self.open
    }

    /// What was heard after this place.
    pub(super) fn after(&self, at: u64) -> Vec<Heard> {
        self.heard
            .iter()
            .filter(|heard| heard.at > at)
            .cloned()
            .collect()
    }

    /// Whether something after this place may have been heard and is not here.
    pub(super) fn misses(&self, at: u64) -> bool {
        at < self.from
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn news(seq: u64) -> Option<(News, Option<Place>)> {
        let room_id = "room-1".to_owned();
        Some((News::Message { room_id, seq }, None))
    }

    fn places(lately: &Lately, after: u64) -> Vec<u64> {
        lately.after(after).iter().map(|heard| heard.at).collect()
    }

    #[test]
    fn what_comes_after_a_place_is_told_once() {
        let mut lately = Lately::from(7);
        assert!(lately.hears(8, news(1)));
        assert!(!lately.hears(9, None), "nothing worth telling stands here");
        assert!(lately.hears(12, news(2)));
        assert_eq!(lately.at(), 12);
        assert_eq!(
            (places(&lately, 7), places(&lately, 8)),
            (vec![8, 12], vec![12])
        );
        // The stream begins again before what was heard already.
        assert!(!lately.hears(8, news(1)) && !lately.hears(12, news(2)));
        assert!(lately.hears(13, news(3)));
        assert_eq!(places(&lately, 7), [8, 12, 13]);
        assert_eq!(places(&lately, 13), [0; 0]);
        // Somebody was told of more than this computer remembers.
        assert_eq!(places(&lately, 99), [0; 0]);
    }

    #[test]
    fn what_is_not_here_any_more_is_said_to_be_missing() {
        let mut lately = Lately::from(7);
        assert_eq!((lately.misses(6), lately.misses(7)), (true, false));
        for at in 8..=1_007 {
            lately.hears(at, news(at));
        }
        assert_eq!((lately.misses(7), lately.after(7).len()), (false, MOST));
        lately.hears(1_008, news(1));
        assert_eq!((lately.misses(7), lately.misses(8)), (true, false));
        assert_eq!(lately.after(8).len(), MOST);
    }
}

//! What the person does with the versions of what they read: which line
//! stands over it, where the keys are in the list, and what they mean.

use chrono::{DateTime, TimeZone};
use clarp_core::versions::{Version, VersionPage};

use super::{Choice, Notice, is_private, looked};

/// What is on its way to the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coming {
    Earlier(u64),
    /// The newest one, once it is this one or a later one.
    Newest(u64),
    /// The one before this, once the list goes that far back.
    Before(u64),
}

/// What Escape leaves first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    Notice,
    Earlier,
    List,
    Nothing,
}

/// Where the keys go in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    First,
    Last,
}

#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// The list of versions is open.
    pub open: bool,
    /// The earlier version that the person chose to look at.
    pub looking: Option<Version>,
    /// The one that the keys are at. None: the one that is read.
    pub selected: Option<u64>,
    pub coming: Option<Coming>,
    /// What became of what the person did last.
    pub notice: Option<Notice>,
}

impl Reading {
    /// What was done is put away first, then the earlier version, then the
    /// list of them. A question stays until it is answered.
    pub fn leaves(&self) -> Leave {
        if self.notice.as_ref().is_some_and(|notice| !notice.stays) {
            Leave::Notice
        } else if self.looking.is_some() || matches!(self.coming, Some(Coming::Earlier(_) | Coming::Before(_))) {
            Leave::Earlier
        } else if self.open {
            Leave::List
        } else {
            Leave::Nothing
        }
    }

    /// The line over what is read.
    pub fn line<Tz: TimeZone>(&self, page: &VersionPage, may_change: bool, now: &DateTime<Tz>) -> Option<Notice>
    where
        Tz::Offset: std::fmt::Display,
    {
        self.notice.clone().or_else(|| Some(looked(page, self.looking.as_ref()?, may_change, now)))
    }

    /// The version that one key brings back: the one that the line offers, or
    /// the one on screen, or else the row that the keys are at. `current` is
    /// the one that counts now.
    pub fn brings_back(&self, page: &VersionPage, may_change: bool, current: u64) -> Option<u64> {
        let offered = self.notice.iter().flat_map(|notice| &notice.choices).find_map(|choice| match choice {
            Choice::Restore(number) | Choice::Undo(number) | Choice::Anyway(number) => Some(*number),
            Choice::Current | Choice::Look | Choice::Mine | Choice::Theirs | Choice::Draft => None,
        });
        let looking = self.looking.as_ref().map(|version| version.number);
        let chosen = self.selected.filter(|_| self.open);
        offered.or(looking).or(chosen).filter(|number| may_change && *number != current && !is_private(page, *number))
    }

    /// The row that the keys are at. `shown` is the version that is read.
    pub fn row(&self, page: &VersionPage, shown: u64) -> Option<usize> {
        let at = self.selected.unwrap_or(shown);
        page.versions.iter().position(|version| version.number == at)
    }

    /// Moves the keys in the list. False at its ends.
    pub fn go(&mut self, page: &VersionPage, shown: u64, to: Move) -> bool {
        let last = page.versions.len().saturating_sub(1);
        let row = self.row(page, shown);
        let next = match (to, row) {
            (Move::First, _) | (_, None) => 0,
            (Move::Last, _) => last,
            (Move::Up, Some(row)) => row.saturating_sub(1),
            (Move::Down, Some(row)) => (row + 1).min(last),
        };
        let Some(version) = page.versions.get(next).filter(|_| row != Some(next)) else { return false };
        self.selected = Some(version.number);
        true
    }
}

/// The versions before and after version `number`, as far as they are known.
pub fn around(page: &VersionPage, number: u64) -> (Option<u64>, Option<u64>) {
    // The newest stands first.
    let numbers = || page.versions.iter().map(|version| version.number);
    (numbers().find(|known| *known < number), numbers().rev().find(|known| *known > number))
}

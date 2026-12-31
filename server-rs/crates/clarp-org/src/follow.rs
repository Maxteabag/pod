//! What an agent follows in an organization, and which changes there it is woken for.
//!
//! A change is known here by an id, a revision and the kind of account that made it. What it says,
//! and whether that matters, is for the model of the turn it leads to: nothing here reads it.
//! Where agents change the same thing in turns it ends as it does in a room, after as many
//! changes in a row as are allowed, until a person makes one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::gate::artifact_id;

/// So many things that were looked at are remembered with their revisions. Of one that was
/// forgotten the agent is shown its last change alone.
const LOOKED_MOST: usize = 500;
/// So many things wait to be looked at. Whoever makes more of them than an agent looks at does not
/// fill this computer with it.
const WAIT_MOST: usize = 500;

/// What somebody follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum To {
    /// One artifact, by its id there.
    Artifact(String),
    /// A chat: what is written in it, its artifacts, and the transcripts of its calls.
    Room(String),
    /// Everything that is published for everybody there (`org`), or for a group (`group:<slug>`).
    Scope(String),
}

/// An artifact by where it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed<'a> {
    pub id: &'a str,
    pub scope: &'a str,
    /// The chat it was made in, where it was in one.
    pub from_room: Option<&'a str>,
}

impl To {
    /// A scope that something is published under. A chat's and a member's own are none.
    pub fn scope(named: &str) -> Option<Self> {
        let named = named.trim();
        let group = named.strip_prefix("group:").and_then(artifact_id);
        (named == "org" || group.is_some()).then(|| Self::Scope(named.to_owned()))
    }

    /// Whether an artifact is among what is followed. `group` is the group whose chat it is, for
    /// one that is followed: what was made in a chat is its own where everybody in it may read
    /// it, and not where somebody kept it to themselves.
    pub fn has(&self, it: &Placed<'_>, group: Option<&str>) -> bool {
        match self {
            Self::Artifact(followed) => followed == it.id,
            Self::Scope(followed) => followed == it.scope,
            Self::Room(room) => {
                let of_the_group = it
                    .scope
                    .strip_prefix("group:")
                    .is_some_and(|of| group == Some(of));
                let of_the_room = it.scope.strip_prefix("room:") == Some(room);
                let from_the_room = it.from_room == Some(room.as_str());
                of_the_room || (from_the_room && (it.scope == "org" || of_the_group))
            }
        }
    }

    /// What it is, as whoever names it says it: `artifact`, `room` or `scope`, and which.
    pub fn named(&self) -> (&'static str, &str) {
        match self {
            Self::Artifact(id) => ("artifact", id),
            Self::Room(id) => ("room", id),
            Self::Scope(scope) => ("scope", scope),
        }
    }
}

/// Who made a revision, as far as that decides whether an agent is woken for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// The agent that follows it.
    Itself,
    Agent,
    Person,
}

/// Something that changed and was not looked at yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// The last revision the agent was shown. Zero: none.
    pub seen: u64,
    /// The newest that was heard of.
    pub now: u64,
}

/// What became of a change that was heard of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hears {
    /// It is looked at.
    News,
    /// It was heard before.
    Known,
    /// More waits than is kept, and this is not looked at.
    TooMany,
}

/// Whether an agent is woken for what changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wakes {
    Yes,
    /// It made all of it itself.
    Own,
    /// Agents have changed things in a row as often as is allowed. The next change of a person's
    /// wakes it, and shows it these too.
    HopLimit,
}

/// What is remembered of one that was looked at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Looked {
    id: String,
    /// The last revision the agent was shown.
    seen: u64,
    /// The last one that was looked at, whether it was shown or not.
    past: u64,
}

/// What an agent that follows something remembers from one change to the next.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Following {
    /// What was not looked at yet, by the id it has there: the newest revision that was heard of.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    waits: BTreeMap<String, u64>,
    /// What was, the last one at the end.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    looked: VecDeque<Looked>,
    /// Calls whose transcripts are finished and were not looked at yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    calls: Vec<String>,
    /// Calls whose transcripts it was told of. Each is told of once.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    told: VecDeque<String>,
    /// Changes agents made since a person last made one.
    #[serde(default)]
    by_agents: u64,
}

impl Following {
    fn looked(&self, id: &str) -> Option<&Looked> {
        self.looked.iter().find(|looked| looked.id == id)
    }

    /// Something it follows has this revision now.
    pub fn hears(&mut self, id: &str, revision: u64) -> Hears {
        if self
            .looked(id)
            .is_some_and(|looked| looked.past >= revision)
        {
            return Hears::Known;
        }
        let waiting = self.waits.len();
        match self.waits.get_mut(id) {
            Some(now) if *now >= revision => Hears::Known,
            Some(now) => {
                *now = revision;
                Hears::News
            }
            None if waiting >= WAIT_MOST => Hears::TooMany,
            None => {
                self.waits.insert(id.to_owned(), revision);
                Hears::News
            }
        }
    }

    /// The transcript of a call is finished.
    pub fn hears_call(&mut self, call_id: &str) -> Hears {
        if self.told.iter().any(|told| told == call_id) {
            return Hears::Known;
        }
        if self.calls.len() >= WAIT_MOST {
            return Hears::TooMany;
        }
        self.told.push_back(call_id.to_owned());
        if self.told.len() > LOOKED_MOST {
            self.told.pop_front();
        }
        self.calls.push(call_id.to_owned());
        Hears::News
    }

    /// Whether an artifact that was looked at before has a later revision now.
    pub fn is_behind(&self, id: &str, revision: u64) -> bool {
        self.looked(id).is_some_and(|looked| looked.past < revision)
    }

    /// The call whose transcript is looked at next. What is left for `later` stands behind nobody:
    /// it could not be read just now, and holds back none of the others.
    pub fn next_call(&self, later: &BTreeSet<String>) -> Option<&str> {
        let mut calls = self.calls.iter().filter(|id| !later.contains(*id));
        calls.next().map(String::as_str)
    }

    /// The artifact that is looked at next: the one that was looked at longest ago.
    pub fn next(&self, later: &BTreeSet<String>) -> Option<(&str, Span)> {
        let last = |id: &str| self.looked.iter().position(|looked| looked.id == id);
        let waits = self.waits.iter().filter(|(id, _)| !later.contains(*id));
        let (id, now) = waits.min_by_key(|(id, _)| last(id))?;
        let seen = self
            .looked(id)
            .map_or(now.saturating_sub(1), |looked| looked.seen);
        Some((id, Span { seen, now: *now }))
    }

    /// How many things wait to be looked at.
    pub fn waiting(&self) -> usize {
        self.waits.len() + self.calls.len()
    }

    /// Takes in who made which revisions of an artifact, the oldest first, and says whether the
    /// agent is woken. None is counted twice.
    pub fn counts(&mut self, id: &str, made: &[(u64, By)], max_hops: u64) -> Wakes {
        let past = self.looked(id).map_or(0, |looked| looked.past);
        let mut own = !made.is_empty();
        for (_, by) in made.iter().filter(|(revision, _)| *revision > past) {
            own &= *by == By::Itself;
            self.by_agents = match by {
                By::Person => 0,
                By::Itself | By::Agent => self.by_agents.saturating_add(1),
            };
        }
        if own {
            Wakes::Own
        } else if self.by_agents >= max_hops {
            Wakes::HopLimit
        } else {
            Wakes::Yes
        }
    }

    /// How many changes in a row were made by agents.
    pub fn hops(&self) -> u64 {
        self.by_agents
    }

    /// A person did something where this agent is.
    pub fn a_person_acted(&mut self) {
        self.by_agents = 0;
    }

    /// This one is not among what it follows. Nothing is remembered of it, so that however much
    /// goes on elsewhere, what is known of the ones it follows stays.
    pub fn is_none_of_it(&mut self, id: &str) {
        self.waits.remove(id);
        self.looked.retain(|looked| looked.id != id);
    }

    /// The agent was shown this one as it was at this revision, or began to follow it there.
    pub fn saw(&mut self, id: &str, revision: u64) {
        self.looks(id, revision, Some(revision));
    }

    /// Nothing up to this revision of this one is looked at any more. The agent was not shown it,
    /// and is once something else wakes it for this one.
    pub fn is_past(&mut self, id: &str, revision: u64) {
        self.looks(id, revision, None);
    }

    fn looks(&mut self, id: &str, past: u64, seen: Option<u64>) {
        let before = self.looked.iter().position(|looked| looked.id == id);
        let before = before.and_then(|at| self.looked.remove(at));
        let unseen = || {
            before
                .as_ref()
                .map_or(past.saturating_sub(1), |looked| looked.seen)
        };
        let looked = Looked {
            id: id.to_owned(),
            seen: seen.unwrap_or_else(unseen),
            past,
        };
        self.looked.push_back(looked);
        if self.looked.len() > LOOKED_MOST {
            self.looked.pop_front();
        }
        if self.waits.get(id).is_some_and(|now| *now <= past) {
            self.waits.remove(id);
        }
    }

    pub fn is_past_call(&mut self, call_id: &str) {
        self.calls.retain(|waits| waits != call_id);
    }
}

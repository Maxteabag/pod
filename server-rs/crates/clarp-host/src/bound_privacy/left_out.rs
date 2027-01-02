//! What a route leaves out for one reader, where it filters its rows itself.
//!
//! Dashboards, widgets, past sessions and the vocabulary are lists of the whole Host. An agent
//! reads the rows that are not a withheld agent's; a row whose maker cannot be told is left out
//! too, for as long as there is an agent this reader may not read.

use std::sync::Arc;

use super::{Reader, Withheld, withheld_in};
use crate::edge::App;
use crate::fleet::{Directory, Member};

/// The maker of what the owner made, where a row names its maker.
const BY_THE_OWNER: &str = "owner";

/// Who asks, and which agents' rows are left out of the answer. The guard puts it on every
/// request of a route of [`super::Class::Rows`]; a handler that takes it is not reached
/// without.
#[derive(Clone)]
pub(crate) struct LeftOut {
    reader: Reader,
    withheld: Option<Arc<Known>>,
}

struct Known {
    withheld: Withheld,
    directory: Arc<Directory>,
}

impl LeftOut {
    pub(crate) fn of(app: &App, reader: Reader) -> Self {
        let directory = app.fleet.directory();
        let withheld = withheld_in(&directory, &reader).map(|withheld| {
            Arc::new(Known {
                withheld,
                directory,
            })
        });
        Self { reader, withheld }
    }

    /// Nothing is left out: as the owner reads.
    #[cfg(test)]
    pub(crate) fn nothing() -> Self {
        Self {
            reader: Reader::Owner,
            withheld: None,
        }
    }

    /// Who asks, as the privacy guard resolved the request.
    pub(crate) fn reader(&self) -> &Reader {
        &self.reader
    }

    /// Whether the user asks, and no agent and no script.
    pub(crate) fn is_the_owner(&self) -> bool {
        self.reader == Reader::Owner
    }

    /// Whether there is an agent this reader may not read.
    pub(crate) fn anything(&self) -> bool {
        self.withheld.is_some()
    }

    /// Whether what this agent said (named by its session or its id) is in the answer. One this
    /// Host does not know is not, where anything is left out.
    pub(crate) fn reads(&self, agent: &str) -> bool {
        self.withheld.as_ref().is_none_or(|known| {
            known.directory.anyone(agent).is_some() && !known.withheld.has(agent)
        })
    }

    /// The organization the reader works for, when it is an agent that works for one.
    pub(crate) fn org_id(&self) -> Option<&str> {
        self.reader.org_id()
    }

    /// Whether this reader is an organization's agent that is kept from the owner's own things.
    pub(crate) fn kept_from_owner(&self) -> bool {
        self.reader.kept_from_owner()
    }

    /// Whether what `maker` made is in the answer: the owner's own, and that of an agent whose
    /// words this reader reads. What the owner made is not for an organization's agents unless
    /// `org_agents_reach_owner` is enabled.
    pub(crate) fn reads_made_by(&self, maker: Option<&str>) -> bool {
        if self.kept_from_owner() && maker == Some(BY_THE_OWNER) {
            return false;
        }
        self.withheld.is_none()
            || maker.is_some_and(|maker| maker == BY_THE_OWNER || self.reads(maker))
    }

    /// Whether the reader may change or run what `maker` made: only the line between
    /// organizations keeps it from that. What the owner made, or nobody can say who, is on the
    /// other side of it for an organization's agent unless `org_agents_reach_owner` is enabled.
    pub(crate) fn changes_made_by(&self, maker: Option<&str>) -> bool {
        let known = self.withheld.as_ref();
        let across = |maker: &str| known.is_some_and(|known| known.withheld.across_orgs(maker));
        match (self.kept_from_owner(), maker) {
            (false, maker) => !maker.is_some_and(across),
            (true, maker) => self.reads_made_by(maker) && maker.is_some_and(|it| !across(it)),
        }
    }

    /// Who makes what this request writes: the owner, or the agent whose turn it is. `None`
    /// for a tool that cannot say whose turn it is.
    pub(crate) fn writer(&self) -> Option<String> {
        match &self.reader {
            Reader::Owner => Some(BY_THE_OWNER.to_owned()),
            reader => reader.agent_id().map(str::to_owned),
        }
    }

    /// The agents this reader may not read.
    pub(crate) fn agents(&self) -> Vec<Arc<Member>> {
        let Some(known) = &self.withheld else {
            return Vec::new();
        };
        let all = known.directory.members.iter();
        all.chain(known.directory.janitors.iter())
            .filter(|member| known.withheld.has(&member.record.agent_id))
            .cloned()
            .collect()
    }
}

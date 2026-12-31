//! An organization that speaks for agents of this Host in place of the owner's own engines.

use std::collections::{BTreeMap, BTreeSet};

use super::Who;

/// Effective managed speech for a roster, without endpoint or credentials.
/// Session overrides identify the actual agent even when personas are shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Organization {
    pub default_allowed: bool,
    pub allowed: BTreeMap<String, bool>,
    pub local_input: Option<String>,
    pub spares: Spares,
}

/// The agents an organization has no say in, though it speaks for others on the same Host: they
/// are heard with the owner's own engines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Spares {
    #[default]
    Nobody,
    /// These, by their ids: they work for another organization, which leaves it to the owner.
    These(BTreeSet<String>),
    /// Every agent it does not list: only those that work for one are spoken for.
    AllButListed,
}

impl Organization {
    pub(super) fn spares(&self, who: Who<'_>) -> bool {
        match &self.spares {
            Spares::Nobody => false,
            Spares::These(spared) => spared.contains(who.agent_id),
            Spares::AllButListed => !self.allowed.contains_key(who.agent_id),
        }
    }

    pub(super) fn allows(&self, who: Who<'_>) -> bool {
        if who.agent_id.is_empty() {
            self.default_allowed
        } else {
            self.allowed.get(who.agent_id).copied().unwrap_or(false)
        }
    }
}

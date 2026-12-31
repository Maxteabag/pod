//! Who made what an agent publishes: asked by those that decide who may see or change it.

use std::sync::Arc;

use super::Fleet;
use crate::edge::App;
use crate::fleet::Member;

/// The session of the agent that made the artifact with this id, a discarded one too; `None`
/// where no agent of the roster has it. The guard of bound agents' words asks it
/// ([`crate::bound_privacy`]).
pub(crate) fn maker_of(app: &App, artifact_id: &str) -> Option<String> {
    let fleet = Fleet::of(app);
    let maker = fleet.holder(artifact_id, true);
    maker.map(|member| member.record.session.clone())
}

/// The agent that has the artifact with this id, where it was not discarded.
pub(crate) fn holder_of(app: &App, artifact_id: &str) -> Option<Arc<Member>> {
    Fleet::of(app).holder(artifact_id, false).cloned()
}

/// Who made what, read once for a request that may name many things.
pub(crate) struct Makers(Fleet);

impl Makers {
    pub(crate) fn of(app: &App) -> Self {
        Self(Fleet::of(app))
    }

    /// The session of the agent that made the artifact with this id, a discarded one too, or
    /// asked the owner the question with this id.
    pub(crate) fn by(&self, id: &str) -> Option<&str> {
        let asker = || self.0.asker(id).map(|(member, _)| member);
        let maker = self.0.holder(id, true).or_else(asker);
        maker.map(|member| member.record.session.as_str())
    }
}

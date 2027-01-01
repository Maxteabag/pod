//! Who made what an agent publishes: asked by those that decide who may see or change it.

use std::sync::Arc;

use axum::http::HeaderMap;
use clarp_kernel::artifacts::shared::Side;

use super::{Fleet, libraries};
use crate::bound_privacy::{self, Reader};
use crate::edge::{ApiError, App, Principal};
use crate::fleet::Member;

/// What of an artifact this reader is given: what others in an organization made of it is for its
/// owner in person.
pub(crate) fn side_of(reader: &Reader) -> Side {
    match reader {
        Reader::Owner => Side::Owner,
        _ => Side::Agent,
    }
}

/// The same for a request: its owner asks in an app of theirs, and everybody else reads as an agent.
pub(super) fn read_by(principal: &Principal, headers: &HeaderMap) -> Side {
    match crate::edge::is_owner_reader(principal, headers) {
        true => Side::Owner,
        false => Side::Agent,
    }
}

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

/// The same for this reader, also where the books of the agent lie closed: `None` where nobody has
/// such an artifact, and a refusal where the reader may not read the agent that has it.
pub(crate) async fn readable(
    app: &App,
    reader: &Reader,
    artifact_id: &str,
) -> Result<Option<Arc<Member>>, ApiError> {
    let mut found = holder_of(app, artifact_id);
    if found.is_none() {
        libraries::load_owners(app, reader, "").await?;
        found = holder_of(app, artifact_id);
    }
    match found {
        Some(member) if !bound_privacy::may_read(reader, &member.record) => {
            Err(bound_privacy::words_refused(&member.record.persona))
        }
        found => Ok(found),
    }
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

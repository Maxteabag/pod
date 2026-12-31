//! Who may have Stories, one Story a turn, and the owner's ceiling on a day of them.

use super::{AgentRecord, ArtifactBook};

/// The most Stories one agent has up from the last 24 hours, unless the owner says otherwise
/// with [`STORIES_A_DAY_ENV`]. When to post, and how often, is the Storyteller's judgment; this
/// only stops one that has gone wrong.
const STORIES_A_DAY: usize = 6;
const STORIES_A_DAY_ENV: &str = "CLARP_STORIES_PER_DAY";
const DAY_MS: i64 = 86_400_000;

/// The owner's ceiling on the Stories the Storyteller posts for one agent in 24 hours.
pub(crate) fn stories_a_day() -> usize {
    std::env::var(STORIES_A_DAY_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(STORIES_A_DAY)
}

/// Rechecked inside the publishing actor, including competing manual posts.
#[derive(Debug, Clone, PartialEq)]
pub struct StoryGuard {
    pub conversation: String,
}

impl StoryGuard {
    pub(crate) fn eligible(agent: &AgentRecord) -> bool {
        agent.deleted_at_ms.is_none()
            && agent.archived_at_ms.is_none()
            && !agent.is_janitor
            && !agent.is_oracle_internal
            && agent.parent_agent_id.is_none()
            && !agent.is_helper_chat()
            && !agent.kept_apart()
    }

    /// How many more Stories the ceiling of `most` lets this agent have now.
    pub(crate) fn left(book: &ArtifactBook, now: i64, most: usize) -> usize {
        let up = book
            .artifacts()
            .filter(|a| a.kind == "story" && a.deleted_at.is_none())
            .filter(|a| now.saturating_sub(a.created_at) < DAY_MS)
            .count();
        most.saturating_sub(up)
    }

    pub(crate) fn blocked(
        book: &ArtifactBook,
        reference: &str,
        now: i64,
        most: usize,
    ) -> Option<&'static str> {
        // A discarded story must never be resurrected by replaying its reply.
        if book
            .artifacts()
            .any(|a| a.kind == "story" && a.reference_id == reference)
        {
            return Some("already_posted");
        }
        (Self::left(book, now, most) == 0).then_some("daily_cap")
    }
}

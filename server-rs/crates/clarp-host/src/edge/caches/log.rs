//! Cache for settled chat `/log` responses.

use super::*;

pub(in crate::edge) const LOG_CACHE_MAX: usize = 32;
pub(in crate::edge) const LOG_CACHE_MAX_BYTES: usize = 4 << 20;
pub(in crate::edge) const LOG_CACHE_TOTAL_MAX_BYTES: usize = 4 << 20;
pub(in crate::edge) const LOG_INLINE_DIGEST_MAX: usize = 256 << 10;

/// What must stand for a kept page to be the chat's still, beside its agent's view and the
/// roster.
///
/// A chat at rest changes only with its own log. It used to be let go with every write anywhere
/// on the Host, and the tools of working agents write every few seconds (16,532 `POST /tools/run`
/// on 26 Dec 2026), so a page was rarely there when its chat was opened again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::edge) enum LogStands {
    /// The chat is at rest, and its log is where it was.
    AtRest(crate::agent::ChatStamp),
    /// It is not: it stands until anything on the Host is changed.
    UntilAnyWrite(u64),
}

impl LogStands {
    pub(in crate::edge) fn of(app: &App, member: &Member) -> Self {
        // Read first: a write that ends while the stamp is read is not taken for one before it.
        let epoch = app.snapshot_cache.mutation_epoch.load(Ordering::Acquire);
        match member.agent.chat_stamp() {
            Some(stamp) => Self::AtRest(stamp),
            None => Self::UntilAnyWrite(epoch),
        }
    }
}

#[derive(PartialEq)]
pub(in crate::edge) struct LogCacheKey {
    pub(in crate::edge) agent_id: String,
    pub(in crate::edge) limited: bool,
    pub(in crate::edge) stands: LogStands,
    /// What helpers used, as the page's rows say it: it moves with their turns, not this log.
    pub(in crate::edge) helper_costs: crate::usage::HelperCosts,
    /// Whether turns are given tokens: without them no row of a chat is kept from its user. The
    /// key may be read late, when the store refused it at the start.
    pub(in crate::edge) has_turn_key: bool,
    pub(in crate::edge) head_revision: u64,
    pub(in crate::edge) after_revision: Option<u64>,
    pub(in crate::edge) limit: usize,
    pub(in crate::edge) before: Option<String>,
    pub(in crate::edge) view_param: Option<String>,
    pub(in crate::edge) include_automated: bool,
    pub(in crate::edge) include_tool_details: bool,
    pub(in crate::edge) budget: bool,
    pub(in crate::edge) coordination: Option<String>,
    pub(in crate::edge) coordination_read: Option<String>,
}

pub(in crate::edge) struct CachedLogEntry {
    pub(in crate::edge) key: LogCacheKey,
    pub(in crate::edge) view: std::sync::Weak<crate::agent::View>,
    pub(in crate::edge) directory: std::sync::Weak<crate::fleet::Directory>,
    pub(in crate::edge) etag: Arc<str>,
    pub(in crate::edge) exact_digest: crate::tagged::ExactDigest,
    pub(in crate::edge) body: axum::body::Bytes,
}

#[derive(Default)]
pub struct LogCache(pub(in crate::edge) Mutex<Vec<CachedLogEntry>>);

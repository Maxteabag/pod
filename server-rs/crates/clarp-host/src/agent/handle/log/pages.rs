//! The pages of an agent's conversation, each read without its thread where that can be done.

use super::*;

impl AgentHandle {
    /// Returns a cache stamp when this agent's committed conversation tail is uniquely determined
    /// by `(conversation_id, head_revision)` with no live in-memory drafts, so fleet-wide scans
    /// like `GET /agent-conversations` can skip reopening unchanged `log.db` files.
    pub(crate) fn pair_cache_stamp(&self, conversation_id: &str) -> Option<PairCacheStamp> {
        let view = self.view.borrow().clone();
        if view.broken.is_some() || view.glanced {
            return None;
        }
        if self.is_dormant() {
            if view.status.live.is_some() {
                return None;
            }
            return Some(PairCacheStamp {
                conversation_id: conversation_id.to_owned(),
                head_revision: view.status.head_revision,
            });
        }
        let (_, snapshot) = self.committed_log.load();
        let snapshot = snapshot?;
        if snapshot.has_drafts || snapshot.head_revision != view.status.head_revision {
            return None;
        }
        Some(PairCacheStamp {
            conversation_id: conversation_id.to_owned(),
            head_revision: snapshot.head_revision,
        })
    }

    /// The stamp of a chat at rest: while it and the agent's view stand, every page of the chat
    /// reads the same, whatever is written elsewhere on the Host. `None` while a turn runs or
    /// waits, or the agent is being opened: such a chat may change with neither.
    pub(crate) fn chat_stamp(&self) -> Option<ChatStamp> {
        let view = self.view.borrow().clone();
        if view.broken.is_some()
            || view.glanced
            || view.status.live.is_some()
            || view.status.queue_depth > 0
            || !view.status.waiting.is_empty()
        {
            return None;
        }
        if self.is_dormant() {
            return Some(ChatStamp::default());
        }
        let (invalidation, snapshot) = self.committed_log.load();
        let snapshot = snapshot?;
        if snapshot.has_drafts || snapshot.head_revision != view.status.head_revision {
            return None;
        }
        Some(ChatStamp {
            awake: true,
            invalidation,
            last_seq: snapshot.last_seq,
            stop_generation: snapshot.status_stop_generation,
            held_deliveries: snapshot.held_deliveries,
        })
    }

    /// The tail of a chat, where it can be read without its agent's thread.
    async fn tail_unasked(&self, limit: usize, which: Which) -> Option<Result<Page, Unavailable>> {
        if let Some(read) = self
            .read_glance(move |actor, _| actor.tail_of(limit, actor.chat_read(which)))
            .await
        {
            return Some(read);
        }
        if let Some(page) = self
            .read_dormant_log(which, move |log, kept, meta, head, eff| {
                clarp_actor::dormant_tail(log, kept, meta, head, limit, eff)
            })
            .await
        {
            return Some(Ok(page));
        }
        self.read_awake_log(which, true, move |log, kept, meta, head, eff| {
            clarp_actor::dormant_tail(log, kept, meta, head, limit, eff)
        })
        .await
        .map(Ok)
    }

    pub async fn tail(&self, limit: usize, which: Which) -> Result<Page, Unavailable> {
        if let Some(read) = self.tail_unasked(limit, which).await {
            return read;
        }
        self.ask(|answer| Ask::Tail {
            limit,
            which,
            answer,
        })
        .await
    }

    /// Reads the tail of a chat only if it is already awake or has read-only dormant metadata.
    /// Never spawns an agent worker thread (used by fleet-wide scans like `GET /agent-conversations`).
    pub async fn tail_without_waking(&self, limit: usize, which: Which) -> Option<Page> {
        match self.tail_unasked(limit, which).await {
            Some(read) => return read.ok(),
            None if self.is_dormant() => return None,
            None => {}
        }
        self.ask(|answer| Ask::Tail {
            limit,
            which,
            answer,
        })
        .await
        .ok()
    }

    pub async fn after(
        &self,
        revision: u64,
        limit: usize,
        which: Which,
    ) -> Result<Page, Unavailable> {
        if let Some(read) = self
            .read_glance(move |actor, _| actor.after_of(revision, limit, actor.chat_read(which)))
            .await
        {
            return read;
        }
        if let Some(page) = self
            .read_dormant_log(which, move |log, kept, meta, head, eff| {
                clarp_actor::dormant_after(log, kept, meta, head, revision, limit, eff)
            })
            .await
        {
            return Ok(page);
        }
        if let Some(page) = self
            .read_awake_log(which, true, move |log, kept, meta, head, eff| {
                clarp_actor::dormant_after(log, kept, meta, head, revision, limit, eff)
            })
            .await
        {
            return Ok(page);
        }
        self.ask(|answer| Ask::After {
            revision,
            limit,
            which,
            answer,
        })
        .await
    }

    pub async fn before(
        &self,
        id: String,
        limit: usize,
        which: Which,
    ) -> Result<Option<Page>, Unavailable> {
        let asked = id.clone();
        if let Some(read) = self
            .read_glance(move |actor, _| actor.before_of(&asked, limit, actor.chat_read(which)))
            .await
        {
            return read;
        }
        let dormant_id = id.clone();
        if let Some(page) = self
            .read_dormant_log(which, move |log, kept, meta, head, eff| {
                clarp_actor::dormant_before(log, kept, meta, head, &dormant_id, limit, eff)
            })
            .await
        {
            return Ok(page);
        }
        let awake_id = id.clone();
        if let Some(page) = self
            .read_awake_log(which, false, move |log, kept, meta, head, eff| {
                clarp_actor::dormant_before(log, kept, meta, head, &awake_id, limit, eff)
            })
            .await
        {
            return Ok(page);
        }
        self.ask(|answer| Ask::Before {
            id,
            limit,
            which,
            answer,
        })
        .await
    }
}

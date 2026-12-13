//! Speculative reads never enter the conversation, search, or viewport maps.
//! Only open_log may adopt a decoded page, under the original Host and policy.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use clarp_core::{conversation::Conversation, coordination, protocol::Agent};

use crate::{Engine, Message};

const LIFETIME: Duration = Duration::from_secs(300);
const SLOTS: usize = 8;

#[derive(Default)]
pub(crate) struct Prefetch {
    serial: u64,
    pages: HashMap<String, Page>,
}

struct Page {
    ticket: u64,
    agent: String,
    conversation: String,
    visibility: String,
    expires: Instant,
    ready: Option<Box<Conversation>>,
}

impl Page {
    fn matches(&self, agent: &Agent, now: Instant) -> bool {
        self.expires > now
            && self.agent == agent.agent_id
            && !agent.archived
            && self.conversation == agent.conversation_id
            && self.visibility == agent.coordination_visibility
    }
}

impl Prefetch {
    pub(crate) fn clear(&mut self) {
        self.pages.clear();
    }

    pub(crate) fn forget(&mut self, session: &str) {
        self.pages.remove(session);
    }

    pub(crate) fn expire(&mut self, session: &str, ticket: u64) {
        if self.pages.get(session).is_some_and(|p| p.ticket == ticket) {
            self.forget(session);
        }
    }
}

impl Engine {
    /// An intent to open, never a selection. The worker has access to the
    /// file cache and its retirement flag. It has no network client.
    pub fn prefetch_chat(&mut self, session: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine
            .prefetch_chat(local));
        if session.is_empty()
            || session.starts_with("pair:")
            || self.selected == session
            || self.conversations.contains_key(session)
            || !self.coordination_cacheable(session)
            || !self.cache_readable(session)
        {
            return;
        }
        let Some(cache) = self.transcript_cache.clone() else {
            return;
        };
        // Only the same cache owner that may read the file synchronously
        // may start an off-thread read. Forget can revoke an offline alias.
        let Some(owner) = self.cache_save_token.clone().filter(|w| !w.is_retired()) else {
            return;
        };
        let Some(agent) = self.roster.find(session) else {
            return;
        };
        if agent.archived || agent.agent_id.is_empty() || self.cache_key.is_empty() {
            return;
        }
        let now = Instant::now();
        self.prefetch.pages.retain(|_, page| page.expires > now);
        if self
            .prefetch
            .pages
            .get(session)
            .is_some_and(|p| p.matches(agent, now))
        {
            return;
        }
        self.prefetch.forget(session);
        // Don't queue more disk reads when all slots are still loading.
        if self.prefetch.pages.len() == SLOTS {
            let oldest = self
                .prefetch
                .pages
                .iter()
                .filter(|(_, p)| p.ready.is_some())
                .min_by_key(|(_, p)| p.expires)
                .map(|(s, _)| s.clone());
            let Some(oldest) = oldest else { return };
            self.prefetch.forget(&oldest);
        }
        self.prefetch.serial += 1;
        let ticket = self.prefetch.serial;
        self.prefetch.pages.insert(
            session.to_owned(),
            Page {
                ticket,
                agent: agent.agent_id.clone(),
                conversation: agent.conversation_id.clone(),
                visibility: agent.coordination_visibility.clone(),
                expires: now + LIFETIME,
                ready: None,
            },
        );
        let (base, session) = (self.cache_key.clone(), session.to_owned());
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.runtime.spawn_blocking(move || {
            if owner.is_retired() {
                return;
            }
            let snapshot = cache.load(&base, &session);
            let mut page = Conversation::new();
            page.open_session(&session);
            page.take_ops();
            let loaded = page
                .restore_cache_snapshot(&snapshot)
                .then(|| Box::new(page));
            if !owner.is_retired()
                && sender
                    .send(Message::Prefetched(session, ticket, loaded))
                    .is_ok()
            {
                wake();
            }
        });
    }

    pub(crate) fn prefetched(
        &mut self,
        session: &str,
        ticket: u64,
        loaded: Option<Box<Conversation>>,
    ) {
        if !self.cache_readable(session)
            || self
                .cache_save_token
                .as_ref()
                .is_none_or(|w| w.is_retired())
        {
            self.prefetch.expire(session, ticket);
            return;
        }
        let Some(page) = self
            .prefetch
            .pages
            .get_mut(session)
            .filter(|p| p.ticket == ticket)
        else {
            return;
        };
        if loaded.is_some() && page.expires > Instant::now() {
            page.ready = loaded;
            let remaining = page.expires.saturating_duration_since(Instant::now());
            self.after(
                remaining,
                Message::ExpirePrefetch(session.to_owned(), ticket),
            );
        } else {
            self.prefetch.forget(session);
        }
    }

    pub(crate) fn take_prefetched(&mut self, session: &str) -> Option<Box<Conversation>> {
        let page = self.prefetch.pages.remove(session)?;
        let agent = self.roster.find(session)?;
        if !page.matches(agent, Instant::now())
            || !self.cache_readable(session)
            || self
                .cache_save_token
                .as_ref()
                .is_none_or(|w| w.is_retired())
        {
            return None;
        }
        let ready = page.ready?;
        (self.coordination_cacheable(session)
            && (page.conversation.is_empty() || ready.conversation_id() == page.conversation)
            && !coordination::requested(ready.coordination())
            && !coordination::needs_reload(
                self.hidden_coordination(),
                false,
                ready.coordination(),
                &page.visibility,
            ))
        .then_some(ready)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_expire_and_never_cross_replacement_agents_or_visibility_changes() {
        let mut prefetch = Prefetch::default();
        let now = Instant::now();
        let mut agent = Agent {
            agent_id: "agent".into(),
            conversation_id: "one".into(),
            coordination_visibility: "hide".into(),
            ..Agent::default()
        };
        let page = Page {
            ticket: 2,
            agent: agent.agent_id.clone(),
            conversation: agent.conversation_id.clone(),
            visibility: agent.coordination_visibility.clone(),
            expires: now + LIFETIME,
            ready: None,
        };
        assert!(page.matches(&agent, now + Duration::from_secs(299)));
        assert!(!page.matches(&agent, now + Duration::from_secs(300)));
        agent.coordination_visibility = "show".into();
        assert!(!page.matches(&agent, now));
        agent.coordination_visibility = "hide".into();
        agent.conversation_id = "two".into();
        assert!(!page.matches(&agent, now));
        agent.conversation_id = "one".into();
        agent.agent_id = "new".into();
        assert!(!page.matches(&agent, now));
        prefetch.pages.insert("chat".into(), page);
        prefetch.expire("chat", 1);
        assert!(prefetch.pages.contains_key("chat"));
        prefetch.expire("chat", 2);
        assert!(prefetch.pages.is_empty());
    }
}

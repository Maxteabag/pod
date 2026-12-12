//! Message-scoped forks. A peer sends to its own Host. Only the primary
//! navigates, and only if the reader stayed with the source chat.
use crate::{Change, Engine};
use clarp_core::all_hosts;
use clarp_core::branches::{Source, eligible, exact};
use clarp_core::json::{self, Object};
use clarp_core::tr;
use serde_json::json;
use std::collections::HashMap;

// i18n-screen: chat

const TAG: &str = "conversation-branch:";

#[derive(Default)]
pub(crate) struct Branches {
    pub offered: bool,
    pub visit: u64,
    in_flight: HashMap<String, Pending>,
    waiting: Vec<Created>,
    replies: Vec<Result<Created, ()>>,
}

struct Pending {
    session: String,
    visit: u64,
    server: String,
    from: Source,
}

struct Created {
    pending: Pending,
    session: String,
    agent_id: String,
    conversation_id: String,
    after_generation: u64,
    truncated: bool,
}

impl Engine {
    pub fn branches_offered(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .branches_offered(local));
        self.branches.offered
            && self.roster.find(session).is_some_and(|a| {
                !a.janitor && !a.archived && a.moved_to.is_empty() && !a.agent_id.is_empty()
            })
    }

    pub fn branch_pending(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .branch_pending(local));
        self.branches
            .in_flight
            .values()
            .any(|p| p.session == session)
            || self
                .branches
                .waiting
                .iter()
                .any(|c| c.pending.session == session)
    }

    /// A capability can arrive before the live connection and the chat it
    /// describes. Keep the strip in place, but don't offer a write yet.
    pub fn branch_ready(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .branch_ready(local));
        self.connected
            && self.branches_offered(session)
            && !self.branch_pending(session)
            && self.conversation(session).is_some_and(|chat| {
                !chat.conversation_id().is_empty()
                    && self
                        .roster
                        .find(session)
                        .is_some_and(|a| a.conversation_id == chat.conversation_id())
            })
    }

    /// The chat action uses the newest stored text. A row action carries
    /// its displayed revision, even if the model refreshed after drawing.
    pub fn branch_from(&mut self, session: &str, point: Option<(&str, i64)>) -> bool {
        let visit = self.branches.visit;
        on_peer!(self.peer_mut(session), |engine, local| engine
            .post_branch(local, point, visit));
        self.post_branch(session, point, visit)
    }

    fn post_branch(&mut self, session: &str, point: Option<(&str, i64)>, visit: u64) -> bool {
        if !self.branch_ready(session) {
            return false;
        }
        let Some(agent) = self.roster.find(session) else {
            return false;
        };
        let Some(chat) = self.conversation(session) else {
            return false;
        };
        let row = if let Some((message_id, revision)) = point {
            exact(chat.rows(), message_id, revision)
        } else {
            let filtered =
                self.chat_view_conversation(session) && clarp_core::chat_view::tagged(chat.rows());
            chat.rows()
                .iter()
                .rev()
                .find(|m| {
                    eligible(m)
                        && m.phase != "commentary"
                        && (!filtered || clarp_core::chat_view::in_conversation(m))
                })
                .and_then(|m| exact(chat.rows(), &m.id, m.revision))
        };
        let Some(row) = row else { return false };
        let from = Source {
            agent_id: agent.agent_id.clone(),
            conversation_id: agent.conversation_id.clone(),
            message_id: row.id.clone(),
            message_revision: row.revision,
        };
        let request = uuid::Uuid::new_v4().to_string();
        let body = json!({"request_id":request,"agent_id":from.agent_id,
            "conversation_id":from.conversation_id,"message_id":from.message_id,
            "message_revision":row.revision});
        let path = format!(
            "/agents/{}/branch",
            clarp_core::endpoint::percent_encode_segment(session)
        );
        self.branches.in_flight.insert(
            request.clone(),
            Pending {
                visit,
                session: session.to_string(),
                server: self.server_id.clone(),
                from,
            },
        );
        self.api
            .post_json(&format!("{TAG}{request}"), &path, body, None);
        self.changes.push(Change::Composer(session.into()));
        true
    }

    pub(crate) fn branch_reply(&mut self, tag: &str, answer: Option<&Object>) -> bool {
        let Some(request) = tag.strip_prefix(TAG) else {
            return false;
        };
        let Some(pending) = self.branches.in_flight.remove(request) else {
            return true;
        };
        self.changes.push(Change::Composer(pending.session.clone()));
        if pending.server != self.server_id {
            return true;
        }
        let created = answer.and_then(|object| {
            let session = json::string(object, "session");
            let agent_id = json::string(object, "agent_id");
            let conversation_id = json::string(object, "conversation_id");
            if session.is_empty()
                || session.contains(['/', ':', '@'])
                || agent_id.is_empty()
                || conversation_id.is_empty()
                || conversation_id == pending.from.conversation_id
                || session == pending.session
                || agent_id == pending.from.agent_id
                || Source::decode(object).as_ref() != Some(&pending.from)
            {
                return None;
            }
            Some(Created {
                pending,
                session,
                agent_id,
                conversation_id,
                after_generation: self.snapshot_generation,
                truncated: json::boolean(object, "truncated"),
            })
        });
        match created {
            Some(created) => self.branches.waiting.push(created),
            None => self.branches.replies.push(Err(())),
        }
        // A lost response may still represent a created chat. Reconcile by
        // reading. Never repeat this write from a retry timer.
        self.force_snapshot();
        true
    }

    /// A POST confirms one mutation, while the roster establishes which
    /// agent owns that session now. Ignore snapshots sent before the POST.
    pub(crate) fn confirm_branches(&mut self, generation: u64, failed: bool) {
        for created in std::mem::take(&mut self.branches.waiting) {
            if generation <= created.after_generation && !failed {
                self.branches.waiting.push(created);
                continue;
            }
            let matches = !failed
                && self.roster.find(&created.session).is_some_and(|row| {
                    row.agent_id == created.agent_id
                        && row.conversation_id == created.conversation_id
                        && row.branch_from.as_ref() == Some(&created.pending.from)
                        && !row.is_helper()
                        && !row.archived
                        && row.moved_to.is_empty()
                });
            self.changes
                .push(Change::Composer(created.pending.session.clone()));
            self.branches
                .replies
                .push(if matches { Ok(created) } else { Err(()) });
        }
    }

    pub(crate) fn settle_branches(&mut self) {
        if self.peer {
            return;
        }
        let mut results = std::mem::take(&mut self.branches.replies);
        for peer in &mut self.peers.list {
            for mut reply in peer.engine.branches.replies.drain(..) {
                if let Ok(created) = &mut reply {
                    if peer.server_id != created.pending.server {
                        continue;
                    }
                    let qualify = |id: &str| all_hosts::qualify(&peer.server_id, id);
                    created.pending.session = qualify(&created.pending.session);
                    created.pending.from.agent_id = qualify(&created.pending.from.agent_id);
                    created.session = qualify(&created.session);
                    created.agent_id = qualify(&created.agent_id);
                }
                results.push(reply);
            }
        }
        for result in results {
            let Ok(created) = result else {
                // i18n: chat, after an uncertain or refused fork
                self.set_error(&tr!(
                    "Could not confirm the fork. Check the chat list before trying again."
                ));
                continue;
            };
            let source = &created.pending;
            if self.branches.visit != source.visit
                || self.panes().active_session() != source.session
                || !self
                    .roster()
                    .find(&source.session)
                    .is_some_and(|a| source.from.refers_to(a))
                || self.roster().find(&created.session).is_none_or(|a| {
                    a.agent_id != created.agent_id
                        || a.conversation_id != created.conversation_id
                        || a.branch_from.as_ref() != Some(&source.from)
                })
            {
                continue;
            }
            self.with_panes(|tree| tree.show_related(&created.session, true));
            if created.truncated {
                // i18n: the new chat contains recent text only
                self.set_error(&tr!(
                    "Fork created with shortened history. The original chat is unchanged."
                ));
            }
        }
    }

    pub fn follow_branch(&mut self, session: &str, target: &str, compare: bool) -> bool {
        if !self
            .roster()
            .branch_links(session)
            .iter()
            .any(|a| a.session == target)
        {
            return false;
        }
        self.with_panes(|tree| tree.show_related(target, compare));
        true
    }
}

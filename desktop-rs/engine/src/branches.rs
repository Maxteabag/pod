//! Message-scoped forks. A peer sends to its own Host. Only the primary
//! navigates, and only if the reader stayed with the source chat.
use crate::{Change, Engine};
use clarp_core::all_hosts;
use clarp_core::branches::{Source, eligible, exact};
use clarp_core::json::{self, Object};
use clarp_core::protocol::Agent;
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
    // The two panes must agree on which fork they are comparing. Positions
    // in the sibling list change when a fork is created or archived.
    choices: HashMap<String, Comparison>,
}

#[derive(Clone)]
struct Comparison {
    from: Source,
    fork_id: String,
    fork_chat: String,
}

impl Comparison {
    fn between(a: &Agent, b: &Agent) -> Option<Self> {
        let (source, fork) = if a.branch_from.as_ref().is_some_and(|s| s.refers_to(b)) {
            (b, a)
        } else {
            (a, b)
        };
        let from = fork.branch_from.as_ref().filter(|s| s.refers_to(source))?;
        Some(Self {
            from: from.clone(),
            fork_id: fork.agent_id.clone(),
            fork_chat: fork.conversation_id.clone(),
        })
    }

    fn joins(&self, a: &Agent, b: &Agent) -> bool {
        let child = |c: &Agent| {
            c.agent_id == self.fork_id
                && c.conversation_id == self.fork_chat
                && c.branch_from.as_ref() == Some(&self.from)
        };
        (self.from.refers_to(a) && child(b)) || (self.from.refers_to(b) && child(a))
    }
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
                        && row.role != "helper"
                        && row.parent_agent_id.is_empty()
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
            self.follow_branch(&source.session, &created.session, true);
            if created.truncated {
                // i18n: the new chat contains recent text only
                self.set_error(&tr!(
                    "Fork created with shortened history. The original chat is unchanged."
                ));
            }
        }
    }

    /// Every link in the merged roster is already scoped to the right Host.
    /// A new source/fork pair takes precedence over alphabetical order.
    pub fn branch_choices(&self, session: &str) -> (Vec<&Agent>, usize) {
        let roster = self.roster();
        let links = roster.branch_links(session);
        let index = self
            .branches
            .choices
            .get(session)
            .and_then(|choice| {
                let here = roster.find(session)?;
                links.iter().position(|target| choice.joins(here, target))
            })
            .unwrap_or_default();
        (links, index)
    }

    pub fn showing_branch_point(&self, session: &str, cut: &Source) -> bool {
        let (links, index) = self.branch_choices(session);
        self.roster()
            .find(session)
            .is_some_and(|a| cut.refers_to(a))
            && links
                .get(index)
                .is_some_and(|child| child.branch_from.as_ref() == Some(cut))
    }

    fn choose_branch(&mut self, session: &str, target: &str, both: bool) -> bool {
        let roster = self.peers.merged.as_ref().unwrap_or(&self.roster);
        let Some(here) = roster.find(session) else {
            return false;
        };
        let Some(choice) = roster
            .branch_links(session)
            .into_iter()
            .find(|row| row.session == target)
            .and_then(|other| Comparison::between(here, other))
        else {
            return false;
        };
        self.branches
            .choices
            .retain(|session, _| roster.find(session).is_some());
        if both {
            self.branches
                .choices
                .insert(target.to_owned(), choice.clone());
            self.changes.push(Change::Composer(target.to_owned()));
        }
        self.branches.choices.insert(session.to_owned(), choice);
        self.changes.push(Change::Composer(session.to_owned()));
        true
    }

    /// Cycling through candidates changes only this pane's link and marker.
    pub fn next_branch(&mut self, session: &str) -> bool {
        let (links, index) = self.branch_choices(session);
        if links.len() < 2 {
            return false;
        }
        let target = links[(index + 1) % links.len()].session.clone();
        self.choose_branch(session, &target, false)
    }

    pub fn follow_branch(&mut self, session: &str, target: &str, compare: bool) -> bool {
        if !self.choose_branch(session, target, true) {
            return false;
        }
        self.with_panes(|tree| tree.show_related(target, compare));
        true
    }
}

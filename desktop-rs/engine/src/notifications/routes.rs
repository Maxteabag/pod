//! An archived chat can be missing from the active snapshot. Its last
//! archive page is not proof of ownership when a notification is clicked.
use super::{Engine, Object, Value};
use clarp_core::protocol::Agent;
use std::collections::HashMap;

pub(super) const TAG: &str = "notification-owner:";

/// Returned to the desktop while the original click is held. A check
/// cannot be reused on a different connection or for another target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClickState {
    #[default]
    Rejected,
    Ready,
    CheckingHost(u64),
    CheckingOwner(u64, u64),
}

struct Lookup {
    session: String,
    agent: String,
    result: Option<Result<Object, ()>>,
}

#[derive(Default)]
pub(super) struct Routes {
    next: u64,
    lookups: HashMap<u64, Lookup>,
    verified: HashMap<String, Agent>,
}

impl Routes {
    pub(super) fn cancel_lookups(&mut self) {
        self.lookups.clear();
    }

    pub(super) fn reset(&mut self) {
        self.lookups.clear();
        self.verified.clear();
    }
}

impl Engine {
    /// The verified row only keeps an already open archive selection
    /// alive. A later click always requires independent verification.
    pub(crate) fn verified_route(&self, session: &str) -> Option<&Agent> {
        self.notifications.routes.verified.get(session)
    }

    /// Identity of the log currently loaded for this roster entry. In
    /// particular the first, empty snapshot of a new agent cannot lend
    /// its identity to the previous owner's rows.
    pub fn transcript_identity(&self, session: &str) -> Option<(&str, &str, &str)> {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .transcript_identity(local));
        let agent = self
            .roster
            .find(session)
            .or_else(|| self.verified_route(session))?;
        let log = self.conversations.get(session)?;
        if self.has_chat_cursors()
            && (agent.conversation_id != log.conversation_id()
                || (agent.conversation_id.is_empty() && !log.is_empty()))
        {
            return None;
        }
        Some((&self.server_id, &agent.agent_id, log.conversation_id()))
    }

    pub(crate) fn chat_artifacts_match_log(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .chat_artifacts_match_log(local));
        !self.has_chat_cursors()
            || self
                .conversations
                .get(session)
                .is_none_or(|log| log.is_empty())
            || self.transcript_identity(session).is_some()
    }

    pub(crate) fn prune_notification_routes(&mut self) {
        self.notifications.routes.verified.retain(|session, row| {
            session == &self.selected
                && self.roster.find(session).is_none()
                && (!row.archived || self.archived_count != Some(0))
        });
    }

    pub(crate) fn invalidate_notification_route(&mut self, event: &Object) {
        let Some(session) = event.get("session").and_then(Value::as_str) else {
            return;
        };
        let owner = event.get("agent_id").and_then(Value::as_str);
        let removed = matches!(
            event.get("kind").and_then(Value::as_str),
            Some("deleted" | "created")
        );
        let conflicts = |id: &str| removed || owner.is_some_and(|other| other != id);
        let routes = &mut self.notifications.routes;
        if routes
            .verified
            .get(session)
            .is_some_and(|row| conflicts(&row.agent_id))
        {
            routes.verified.remove(session);
        }
        for request in routes
            .lookups
            .values_mut()
            .filter(|r| r.session == session && conflicts(&r.agent))
        {
            request.result = Some(Err(()));
        }
    }

    pub(super) fn finish_owner_lookup(&mut self, suffix: &str, reply: Option<&Object>) {
        let Ok(id) = suffix.parse::<u64>() else {
            return;
        };
        let confirmed = reply.filter(|row| self.notification_host_matches(row));
        let Some(target) = self.notifications.routes.lookups.get_mut(&id) else {
            return;
        };
        if target.result.is_some() {
            return;
        }
        target.result = Some(
            confirmed
                .filter(|row| {
                    row.get("session").and_then(Value::as_str) == Some(target.session.as_str())
                        && row.get("agent_id").and_then(Value::as_str)
                            == Some(target.agent.as_str())
                })
                .cloned()
                .ok_or(()),
        );
    }

    pub fn check_notification_click(
        &mut self,
        session: &str,
        host: &str,
        agent: &str,
        prior: Option<ClickState>,
    ) -> ClickState {
        use ClickState::*;
        on_peer!(self.peer_mut(session), |engine, local| engine
            .check_notification_click(local, host, agent, prior));
        let generation = self.notifications.generation;
        match prior {
            Some(CheckingHost(g) | CheckingOwner(g, _)) if g == generation => {}
            Some(_) => return Rejected,
            None => {}
        }
        if let Some(probe) = self.notification_check(session, host) {
            return CheckingHost(probe);
        }
        if !self.server_info_loaded
            || self.notification_features_stale()
            || host.is_empty()
            || host != self.server_id
            || session.is_empty()
        {
            return Rejected;
        }
        if !self.notifications.action_targets || !self.roster_rows.row {
            return if self.notification_target_matches(session, host, agent) {
                Ready
            } else {
                Rejected
            };
        }
        if agent.is_empty() || !self.connected() {
            return Rejected;
        }
        let conflicts = self
            .roster
            .find(session)
            .is_some_and(|row| row.agent_id != agent);
        let routes = &mut self.notifications.routes;
        if let Some(CheckingOwner(_, id)) = prior {
            let Some(target) = routes.lookups.get(&id) else {
                return Rejected;
            };
            if target.session != session || target.agent != agent {
                return Rejected;
            }
            if !conflicts && target.result.is_none() {
                return CheckingOwner(generation, id);
            }
            let Some(Ok(row)) = routes.lookups.remove(&id).and_then(|r| r.result) else {
                return Rejected;
            };
            if conflicts {
                return Rejected;
            }
            if self.roster.find(session).is_none() {
                routes
                    .verified
                    .insert(session.to_owned(), Agent::from_json(&row));
                self.accept_verified_cursor(&row);
            }
            return Ready;
        }
        if conflicts {
            return Rejected;
        }
        routes.next = routes.next.wrapping_add(1);
        let id = routes.next;
        routes.lookups.insert(
            id,
            Lookup {
                session: session.to_owned(),
                agent: agent.to_owned(),
                result: None,
            },
        );
        let path = format!(
            "/agents/{}",
            clarp_core::endpoint::percent_encode_segment(session)
        );
        self.api
            .get_with_timeout(&format!("{TAG}{id}"), &path, self.snapshot_timeout);
        CheckingOwner(generation, id)
    }
}

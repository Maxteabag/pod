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
    // A snapshot already in flight can predate this verification.
    snapshot_at_start: u64,
    full_list: bool,
    newer_verified: bool,
    result: Option<Result<Object, ()>>,
}

struct Verified {
    row: Agent,
    snapshot_at_start: u64,
}

impl Lookup {
    fn row<'a>(&self, reply: &'a Object) -> Option<&'a Object> {
        let row = if self.full_list {
            let mut matches = reply
                .get("agents")?
                .as_array()?
                .iter()
                .filter_map(Value::as_object)
                .filter(|r| {
                    r.get("session").and_then(Value::as_str) == Some(self.session.as_str())
                });
            let first = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            first
        } else {
            reply
        };
        (row.get("session").and_then(Value::as_str) == Some(self.session.as_str())
            && row.get("agent_id").and_then(Value::as_str) == Some(self.agent.as_str()))
        .then_some(row)
    }
}

#[derive(Default)]
pub(super) struct Routes {
    next: u64,
    lookups: HashMap<u64, Lookup>,
    verified: HashMap<String, Verified>,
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
    /// Keep the selected archive and a popup answer awaiting feedback
    /// across list refreshes. Every subsequent click gets a fresh lookup.
    pub(crate) fn verified_route(&self, session: &str) -> Option<&Agent> {
        self.notifications
            .routes
            .verified
            .get(session)
            .map(|route| &route.row)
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

    pub(crate) fn prune_notification_routes(&mut self, snapshot: u64) {
        let questions = &self.notifications.last_question;
        let answers = &self.notifications.answers;
        let checks = &mut self.notifications.routes.lookups;
        for lookup in checks.values_mut() {
            if snapshot <= lookup.snapshot_at_start {
                continue;
            }
            // A later complete absence also retires a success awaiting
            // consumption, even when the delete event was missed.
            let absent = match self.roster.find(&lookup.session) {
                Some(active) => active.agent_id != lookup.agent,
                None => match self.archived_count {
                    Some(count) => count == 0,
                    None => self
                        .archived
                        .find(&lookup.session)
                        .is_none_or(|a| a.agent_id != lookup.agent),
                },
            };
            if absent {
                lookup.result = Some(Err(()));
            }
        }
        self.notifications.routes.verified.retain(|session, route| {
            let row = &route.row;
            let answering = questions
                .get(session)
                .is_some_and(|id| answers.contains_key(id));
            // A later click, for example Mute, can trigger a roster
            // refresh before an earlier Mark Read verifies the same
            // archived chat. Neither action needs to select it.
            let waiting = checks.values().any(|lookup| {
                lookup.newer_verified
                    && lookup.session == *session
                    && lookup.agent == row.agent_id
                    && !matches!(lookup.result, Some(Err(())))
            });
            if session != &self.selected && !answering && !waiting {
                return false;
            }
            if let Some(active) = self.roster.find(session) {
                // An older, in-flight snapshot may still list this archived
                // owner as active. The next one will omit the row entirely.
                return (row.archived || waiting) && active.agent_id == row.agent_id;
            }
            match self.archived_count {
                Some(count) => count > 0 || snapshot <= route.snapshot_at_start,
                None => self
                    .archived
                    .find(session)
                    .is_some_and(|a| a.agent_id == row.agent_id),
            }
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
            .is_some_and(|route| conflicts(&route.row.agent_id))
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

    pub(super) fn finish_owner_lookup(&mut self, suffix: &str, reply: Result<&Object, u16>) {
        let Ok(id) = suffix.parse::<u64>() else {
            return;
        };
        let Some(target) = self.notifications.routes.lookups.get(&id) else {
            return;
        };
        if target.result.is_some() {
            return;
        }
        let missing = matches!(reply, Err(404));
        let confirmed = reply
            .ok()
            .filter(|body| self.notification_host_matches(body));
        let result = confirmed
            .and_then(|body| target.row(body))
            .filter(|row| self.notification_host_matches(row))
            .cloned()
            .ok_or(());
        // While lifecycle events are delayed, a newer authoritative
        // absence must also retire an earlier click's captured success.
        // A transport failure alone says nothing about that owner.
        let retired =
            (result.is_err() && (missing || confirmed.is_some()) && !target.newer_verified)
                .then(|| (target.session.clone(), target.agent.clone()));
        let checks = &mut self.notifications.routes.lookups;
        if let Some((session, agent)) = retired {
            for (&older, pending) in checks.iter_mut() {
                if older < id && pending.session == session && pending.agent == agent {
                    pending.result = Some(Err(()));
                }
            }
        }
        if let Some(target) = checks.get_mut(&id) {
            target.result = Some(result);
        }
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
        if !self.notifications.action_targets {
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
            let newer_verified = target.newer_verified;
            let snapshot_at_start = target.snapshot_at_start;
            let Some(Ok(row)) = routes.lookups.remove(&id).and_then(|r| r.result) else {
                return Rejected;
            };
            if conflicts {
                return Rejected;
            }
            // Each click needs its own verification. When the later
            // click has already opened an archive, the older response
            // can complete its action but cannot replace that route.
            if newer_verified {
                return if self.notification_target_matches(session, host, agent) {
                    Ready
                } else {
                    Rejected
                };
            }
            let mut earlier_waiting = false;
            for (&other_id, pending) in &mut routes.lookups {
                if other_id < id && pending.session == session {
                    if pending.agent == agent && !matches!(pending.result, Some(Err(()))) {
                        earlier_waiting = true;
                        pending.newer_verified = true;
                    } else {
                        pending.result = Some(Err(()));
                    }
                }
            }
            let current = Agent::from_json(&row);
            // A matching archive can arrive after both clicks and remove
            // the active row before the earlier lookup is consumed.
            if current.archived || earlier_waiting || self.roster.find(session).is_none() {
                routes.verified.insert(
                    session.to_owned(),
                    Verified {
                        row: current,
                        snapshot_at_start,
                    },
                );
                self.accept_verified_cursor(&row);
            } else {
                routes.verified.remove(session);
            }
            return Ready;
        }
        if conflicts {
            return Rejected;
        }
        routes.next = routes.next.wrapping_add(1);
        let id = routes.next;
        // Fixed routes take priority over the parameterized agent path.
        // These are legal names, so check the complete, uncached roster.
        let full_list =
            !self.roster_rows.row || matches!(session, "snapshot" | "archived" | "import");
        routes.lookups.insert(
            id,
            Lookup {
                session: session.to_owned(),
                agent: agent.to_owned(),
                snapshot_at_start: self.snapshot_generation,
                full_list,
                newer_verified: false,
                result: None,
            },
        );
        let path = if full_list {
            crate::SNAPSHOT_PATH.to_owned()
        } else {
            format!(
                "/agents/{}",
                clarp_core::endpoint::percent_encode_segment(session)
            )
        };
        self.api
            .get_fresh_with_timeout(&format!("{TAG}{id}"), &path, self.snapshot_timeout);
        CheckingOwner(generation, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_unconsumed_negative_lookup_does_not_borrow_a_later_success() {
        let mut engine = Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.connected = true;
        engine.server_id = "home".into();
        engine.server_info_loaded = true;
        engine.notifications.action_targets = true;
        let generation = engine.notifications.generation;
        for id in 1..=2 {
            engine.notifications.routes.lookups.insert(
                id,
                Lookup {
                    session: "mike".into(),
                    agent: "a2".into(),
                    snapshot_at_start: 0,
                    full_list: false,
                    newer_verified: false,
                    result: None,
                },
            );
        }
        engine.finish_owner_lookup("1", Err(404));
        let found = json!({"session":"mike","agent_id":"a2","archived_at":1700000000});
        engine.finish_owner_lookup("2", Ok(found.as_object().unwrap()));
        let mut consume = |id| {
            engine.check_notification_click(
                "mike",
                "home",
                "a2",
                Some(ClickState::CheckingOwner(generation, id)),
            )
        };
        assert_eq!(consume(2), ClickState::Ready);
        assert_eq!(consume(1), ClickState::Rejected);
    }
}

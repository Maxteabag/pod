//! Personal history belongs to the desktop. The Host's activity includes
//! autonomous work, and restoring a selection is not a new visit.

use crate::Engine;
use clarp_core::protocol::Agent;
use std::cmp::Reverse;

impl Engine {
    // Each agent has its own setting so separate windows can update different
    // chats without overwriting one another. Merged peer IDs are already qualified.
    fn interaction_key(agent: &Agent, host: &str) -> String {
        let id = if agent.agent_id.is_empty() {
            &agent.session
        } else {
            &agent.agent_id
        };
        let key = clarp_core::presentation::chat_key(host, id);
        format!("recentAgents/{key}")
    }

    // A cached roster can be opened before /server-info answers. Prefer
    // the saved identity, falling back to this endpoint and credential.
    fn interaction_host(&self) -> String {
        self.known_server_ids()
            .into_iter()
            .next()
            .unwrap_or_else(|| self.endpoint_scope())
    }

    fn endpoint_scope(&self) -> String {
        clarp_core::artifact_summary::scope("", &self.base_url, &self.token)
    }

    /// Record an explicit visit, voice recording or outgoing message on the
    /// primary engine before routing to any peer's in-memory settings.
    pub fn record_interaction(&mut self, session: &str) {
        if self.peer {
            return;
        }
        // A newly created local chat can be selected before the next pump
        // rebuilds the merged roster.
        let roster = if clarp_core::all_hosts::is_peer_session(session) {
            self.roster()
        } else {
            &self.roster
        };
        if let Some(agent) = roster.find(session).filter(|a| a.is_personal_chat()) {
            let key = Self::interaction_key(agent, &self.interaction_host());
            self.settings
                .set(&key, chrono::Utc::now().timestamp_micros());
        }
    }

    /// Current roster names for the user's history, newest first.
    pub fn recent_sessions(&self) -> Vec<String> {
        self.recent_visits().into_iter().map(|(_, session)| session).collect()
    }

    /// The same, each with when it was, in epoch milliseconds.
    pub fn recent_visits(&self) -> Vec<(i64, String)> {
        let host = self.interaction_host();
        let endpoint = self.endpoint_scope();
        let mut visits: Vec<_> = self
            .roster()
            .agents()
            .iter()
            .filter(|a| a.is_personal_chat())
            .filter_map(|a| {
                let mut at = self.settings.integer(&Self::interaction_key(a, &host), 0);
                if host != endpoint && !clarp_core::all_hosts::is_peer_session(&a.session) {
                    at = at.max(
                        self.settings
                            .integer(&Self::interaction_key(a, &endpoint), 0),
                    );
                }
                (at > 0).then_some((Reverse(at), &a.session))
            })
            .collect();
        visits.sort_unstable();
        visits
            .into_iter()
            .map(|(Reverse(at), session)| (at / 1_000, session.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use clarp_core::chat_key::Session;
    use super::*;
    use crate::Config;
    use clarp_core::{roster::Roster, settings::Settings};

    fn agent(session: &str) -> Agent {
        Agent {
            session: session.into(),
            agent_id: format!("id-{session}"),
            ..Agent::default()
        }
    }

    fn desktop(settings: Settings) -> Engine {
        let mut engine = Engine::new(
            Config {
                base_url: "http://127.0.0.1:9".into(),
                token: String::new(),
                settings,
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.server_id = "primary".into();
        engine.roster = Roster::from_agents(vec![
            Agent {
                last_activity: i64::MAX,
                focused: true,
                ..agent("cron")
            },
            agent("a"),
            agent("b"),
            Agent {
                role: "helper".into(),
                ..agent("child")
            },
        ]);
        engine
    }

    #[test]
    fn explicit_opens_and_sends_survive_restart_and_ignore_restores_and_helpers() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("settings.json");
        {
            let mut engine = desktop(Settings::at(&path));
            engine.open_session(&Session::new("cron"), true);
            engine.preview_chat(&Session::new("a"));
            engine.send_to(&Session::new("cron"), "  ", false);
            engine.select(&Session::new("child"));
            engine.send_to(&Session::new("child"), "hello", false);
            assert!(engine.recent_sessions().is_empty());
            assert!(
                !engine
                    .settings
                    .values()
                    .keys()
                    .any(|k| k.starts_with("recentAgents/"))
            );
            engine.select(&Session::new("a"));
            engine.select(&Session::new("b"));
            assert_eq!(engine.recent_sessions(), ["b", "a"]);
            assert!(engine.send_composer_to(&Session::new("b"), &Session::new("a"), "hello", false));
            assert_eq!(engine.recent_sessions(), ["a", "b"]);
            assert_eq!(engine.selected_session(), "b");
        }
        let mut engine = desktop(Settings::at(path));
        engine.open_session(&Session::new("b"), true);
        assert_eq!(engine.recent_sessions(), ["a", "b"]);
        engine.select(&Session::new("b"));
        assert_eq!(engine.recent_sessions(), ["b", "a"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn visits_before_server_info_survive_identification() {
        let mut engine = desktop(Settings::in_memory());
        engine.server_id.clear();
        engine.record_interaction("a");
        engine.server_id = "primary".into();
        assert_eq!(engine.recent_sessions(), ["a"]);
        engine.base_url = "https://elsewhere.invalid".into();
        engine.server_id = "elsewhere".into();
        assert!(engine.recent_sessions().is_empty());
    }

    #[test]
    fn visits_follow_the_agent_across_host_views_but_never_transfer_to_a_reused_name() {
        let mut engine = desktop(Settings::in_memory());
        engine.record_interaction("a");
        engine.server_id = "another".into();
        assert!(engine.recent_sessions().is_empty());
        engine.roster = Roster::from_agents(vec![
            Agent {
                agent_id: "@primary/id-a".into(),
                ..agent("@primary/a")
            },
            agent("a"),
        ]);
        assert_eq!(engine.recent_sessions(), ["@primary/a"]);
        engine.server_id = "primary".into();
        engine.roster = Roster::from_agents(vec![Agent {
            agent_id: "replacement".into(),
            ..agent("a")
        }]);
        assert!(engine.recent_sessions().is_empty());
    }
}

//! Host mode (`self_hosted` vs `managed`), abstract routing profiles, and
//! live loaded skills / MCP servers fetched from `GET /skills/loaded` and
//! `GET /mcp/loaded`.

use clarp_core::host_mode::{HostMode, HostModeInfo, RoutingProfile};
use clarp_core::json::Object;
use clarp_core::loaded_skills::{
    LoadedMcpServer, LoadedSkill, parse_loaded_mcp, parse_loaded_skills,
};

use crate::{Change, Engine};

#[derive(Debug, Default)]
pub(crate) struct LoadedSkillsState {
    pub(crate) host_mode_info: HostModeInfo,
    pub(crate) skills: Vec<LoadedSkill>,
    pub(crate) mcp_servers: Vec<LoadedMcpServer>,
    pub(crate) generation: u64,
    pub(crate) pending: i32,
    pub(crate) error: String,
    pub(crate) session: String,
    /// When the lists were last asked for.
    asked: Option<std::time::Instant>,
    pub(crate) supported: Option<bool>,
    /// How many each chat has, as last answered. The lists above are only
    /// those of `session`.
    counts: std::collections::HashMap<String, usize>,
}

impl LoadedSkillsState {
    /// Both lists were answered: how many `session` has is known.
    fn note_count(&mut self) {
        if self.pending == 0 && self.error.is_empty() && self.supported == Some(true) {
            self.counts.insert(self.session.clone(), self.skills.len() + self.mcp_servers.len());
        }
    }
}

impl Engine {
    // ---- Host mode & routing profiles (primary + peer-aware per session) ----

    pub fn host_mode_info(&self) -> &HostModeInfo {
        &self.loaded_skills.host_mode_info
    }

    pub fn host_mode(&self) -> HostMode {
        self.loaded_skills.host_mode_info.host_mode
    }

    pub fn is_managed_host(&self) -> bool {
        self.loaded_skills.host_mode_info.is_managed()
    }

    pub fn managed_org_name(&self) -> Option<&str> {
        self.loaded_skills.host_mode_info.managed_org_name.as_deref()
    }

    pub fn routing_profiles(&self) -> &[RoutingProfile] {
        &self.loaded_skills.host_mode_info.routing_profiles
    }

    pub fn connector_client(&self) -> Option<clarp_net::connectors::Client> {
        // The API endpoint may outlive a forgotten key or a URL change
        // while the next credential is being looked up.
        if self.token.is_empty() || self.server_contract.is_none()
            || !self.server_info_loaded || !self.host_mode_info().oauth_connectors
        {
            return None;
        }
        self.api.connectors()
    }

    pub fn loaded_skills_offered(&self) -> bool {
        self.loaded_skills.host_mode_info.loaded_skills_offered
    }

    /// Host mode of the Host owning `session` (peer-aware).
    pub fn host_mode_for_session(&self, session: &str) -> HostMode {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| engine.host_mode());
        }
        self.host_mode()
    }

    /// True when the Host owning `session` runs in `managed` mode.
    pub fn is_managed_session(&self, session: &str) -> bool {
        self.host_mode_for_session(session).is_managed()
    }

    /// Organization name of the Managed Host owning `session`, if any.
    pub fn managed_org_name_for_session(&self, session: &str) -> Option<String> {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| {
                engine.managed_org_name().map(str::to_owned)
            });
        }
        self.managed_org_name().map(str::to_owned)
    }

    /// Routing profiles of the Host owning `session` (peer-aware).
    pub fn routing_profiles_for_session(&self, session: &str) -> Vec<RoutingProfile> {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| {
                engine.routing_profiles().to_vec()
            });
        }
        self.routing_profiles().to_vec()
    }

    // ---- Loaded skills & MCP queries (peer-aware per session) ---------------

    pub fn loaded_skills_for_session(&self, session: &str) -> Vec<LoadedSkill> {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| {
                engine.loaded_skills.skills.clone()
            });
        }
        self.loaded_skills.skills.clone()
    }

    /// The skills `session`'s agent has, for the list after "/". `None`
    /// when its Host cannot say (an older Host, or a read that failed). The
    /// Host is asked for a chat it was not asked about yet, and again when
    /// the list opens (`opening`) on an answer older than half a minute;
    /// `Change::LoadedSkills` says that the answer is here.
    pub fn agent_skills(&mut self, session: &str, opening: bool) -> Option<Vec<LoadedSkill>> {
        on_peer!(self.peer_mut(session), |engine, local| {
            return engine.agent_skills(local, opening);
        });
        if !self.loaded_skills_offered() || self.loaded_skills.supported == Some(false) {
            return None;
        }
        let old = self.loaded_skills.asked.is_none_or(|at| at.elapsed() > std::time::Duration::from_secs(30));
        if self.loaded_skills.session != session || (opening && old) {
            self.load_skills_and_mcp(session);
        }
        self.loaded_skills.error.is_empty().then(|| self.loaded_skills.skills.clone())
    }

    pub fn loaded_mcp_for_session(&self, session: &str) -> Vec<LoadedMcpServer> {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| {
                engine.loaded_skills.mcp_servers.clone()
            });
        }
        self.loaded_skills.mcp_servers.clone()
    }

    /// How many skills and servers `session`'s agent has; 0 until its Host
    /// said so, never the number of another chat.
    pub fn loaded_skills_count_for_session(&self, session: &str) -> usize {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, local| {
                engine.loaded_skills_count_for_session(local)
            });
        }
        self.loaded_skills.counts.get(session).copied().unwrap_or(0)
    }

    /// The chat was opened: its header says how many skills it has, so its
    /// Host is asked once.
    pub(crate) fn learn_skills_count(&mut self, session: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.learn_skills_count(local));
        let state = &self.loaded_skills;
        let known = state.counts.contains_key(session) || state.session == session && state.asked.is_some();
        if !session.is_empty() && !session.starts_with("pair:") && !known
            && self.loaded_skills_offered() && state.supported != Some(false)
        {
            self.load_skills_and_mcp(session);
        }
    }

    pub fn loaded_skills_loading_for_session(&self, session: &str) -> bool {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| {
                engine.loaded_skills.pending > 0
            });
        }
        self.loaded_skills.pending > 0
    }

    pub fn loaded_skills_error_for_session(&self, session: &str) -> String {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| {
                engine.loaded_skills.error.clone()
            });
        }
        self.loaded_skills.error.clone()
    }

    pub fn loaded_skills_supported_for_session(&self, session: &str) -> bool {
        if !session.is_empty() {
            on_peer!(self.peer_ref(session), |engine, _local| {
                engine.loaded_skills.supported.unwrap_or(true)
            });
        }
        self.loaded_skills.supported.unwrap_or(true)
    }

    // ---- Lifecycle & HTTP fetch --------------------------------------------

    pub(crate) fn reset_loaded_skills(&mut self) {
        self.loaded_skills.host_mode_info = HostModeInfo::default();
        self.loaded_skills.skills.clear();
        self.loaded_skills.mcp_servers.clear();
        self.loaded_skills.generation += 1;
        self.loaded_skills.pending = 0;
        self.loaded_skills.error.clear();
        self.loaded_skills.session.clear();
        self.loaded_skills.counts.clear();
        self.loaded_skills.asked = None;
        self.loaded_skills.supported = None;
    }

    pub(crate) fn loaded_skills_server_info(&mut self, info: &Object) {
        let parsed = HostModeInfo::from_server_info(info);
        let changed = parsed != self.loaded_skills.host_mode_info;
        let org_name = parsed.managed_org_name.clone().unwrap_or_default();
        let mode_str = parsed.host_mode.as_str();
        self.loaded_skills.host_mode_info = parsed;
        let before = clarp_core::hosts::list(&self.settings);
        clarp_core::hosts::set_mode(&mut self.settings, &self.base_url, mode_str, &org_name);
        if clarp_core::hosts::list(&self.settings) != before {
            self.changes.push(Change::Hosts);
        }
        if changed {
            self.changes.push(Change::ServerInfo);
            self.changes.push(Change::Roster);
            self.changes.push(Change::LoadedSkills);
        }
        if self.loaded_skills.host_mode_info.loaded_skills_offered {
            let active = self.selected.clone();
            let local = if clarp_core::all_hosts::is_peer_session(&active) {
                String::new()
            } else {
                active
            };
            self.load_skills_and_mcp(&local);
        }
    }

    /// Fetches `GET /skills/loaded` (with `?session=<slug>` when a chat is active)
    /// and `GET /mcp/loaded` from the Host owning `session` (or the primary Host).
    pub fn load_skills_and_mcp(&mut self, session: &str) {
        if !session.is_empty() {
            on_peer!(self.peer_mut(session), |engine, local| {
                engine.load_skills_and_mcp(local);
            });
        }
        self.loaded_skills.generation += 1;
        let generation = self.loaded_skills.generation;
        self.loaded_skills.pending = 2;
        self.loaded_skills.error.clear();
        if self.loaded_skills.session != session {
            // The other chat's skills are not this one's, not even meanwhile.
            self.loaded_skills.skills.clear();
            self.loaded_skills.mcp_servers.clear();
        }
        self.loaded_skills.session = session.to_owned();
        self.loaded_skills.asked = Some(std::time::Instant::now());
        self.changes.push(Change::LoadedSkills);

        let session_clean = session.trim();
        let query: Vec<(&str, &str)> = if session_clean.is_empty() || session_clean.starts_with("pair:") {
            Vec::new()
        } else {
            vec![("session", session_clean)]
        };
        self.api.get(&format!("loaded-skills:{generation}"), "/skills/loaded", &query);
        self.api.get(&format!("loaded-mcp:{generation}"), "/mcp/loaded", &query);
    }

    pub(crate) fn loaded_skills_json(&mut self, tag: &str, object: &Object) -> bool {
        if let Some(gen_str) = tag.strip_prefix("loaded-skills:") {
            if gen_str.parse::<u64>().ok() == Some(self.loaded_skills.generation) {
                let parsed = parse_loaded_skills(object);
                self.loaded_skills.skills = parsed.skills;
                self.loaded_skills.supported = Some(true);
                self.loaded_skills.pending = (self.loaded_skills.pending - 1).max(0);
                self.loaded_skills.note_count();
                self.changes.push(Change::LoadedSkills);
            }
            return true;
        }
        if let Some(gen_str) = tag.strip_prefix("loaded-mcp:") {
            if gen_str.parse::<u64>().ok() == Some(self.loaded_skills.generation) {
                let parsed = parse_loaded_mcp(object);
                self.loaded_skills.mcp_servers = parsed.servers;
                self.loaded_skills.supported = Some(true);
                self.loaded_skills.pending = (self.loaded_skills.pending - 1).max(0);
                self.loaded_skills.note_count();
                self.changes.push(Change::LoadedSkills);
            }
            return true;
        }
        false
    }

    pub(crate) fn loaded_skills_failure(&mut self, tag: &str, detail: &str, status: u16) -> bool {
        let gen_str = tag
            .strip_prefix("loaded-skills:")
            .or_else(|| tag.strip_prefix("loaded-mcp:"));
        let Some(gen_str) = gen_str else {
            return false;
        };
        if gen_str.parse::<u64>().ok() == Some(self.loaded_skills.generation) {
            self.loaded_skills.pending = (self.loaded_skills.pending - 1).max(0);
            if status == 404 {
                self.loaded_skills.supported = Some(false);
            } else if self.loaded_skills.error.is_empty() {
                self.loaded_skills.error = detail.to_owned();
            }
            self.changes.push(Change::LoadedSkills);
        }
        true
    }
}

#[cfg(test)]
mod skill_list_tests {
    use crate::connection::forget_order::idle_engine;
    use serde_json::json;

    #[test]
    fn the_slash_list_is_the_open_chats_own() {
        let mut engine = idle_engine("https://host.test");
        assert_eq!(engine.agent_skills("rachel", true), None, "the Host has not said it can tell");
        let info = json!({"contract": {"host": 300}, "capabilities": {"features": ["loaded_skills"]}});
        engine.loaded_skills_server_info(info.as_object().unwrap());

        let answer = |engine: &mut crate::Engine, name: &str| {
            let tag = format!("loaded-skills:{}", engine.loaded_skills.generation);
            engine.loaded_skills_json(&tag, json!({"skills": [{"id": name, "name": name}]}).as_object().unwrap());
        };
        assert_eq!(engine.agent_skills("rachel", true), Some(Vec::new()), "asked, not answered yet");
        answer(&mut engine, "deploy");
        let asked = engine.loaded_skills.generation;
        assert_eq!(engine.agent_skills("rachel", true).unwrap()[0].name, "deploy");
        assert_eq!(engine.loaded_skills.generation, asked, "a fresh answer is not asked for again");
        assert_eq!(engine.agent_skills("bella", false), Some(Vec::new()), "never another chat's skills");
        assert!(engine.loaded_skills.generation > asked);

        let tag = format!("loaded-skills:{}", engine.loaded_skills.generation);
        engine.loaded_skills_failure(&tag, "no answer", 500);
        assert_eq!(engine.agent_skills("bella", false), None);
        engine.loaded_skills_failure(&tag, "", 404);
        assert_eq!(engine.agent_skills("bella", true), None, "an older Host");
    }

    #[test]
    fn a_header_never_shows_another_chats_count() {
        let mut engine = idle_engine("https://host.test");
        let info = json!({"contract": {"host": 300}, "capabilities": {"features": ["loaded_skills"]}});
        engine.loaded_skills_server_info(info.as_object().unwrap());
        let answer = |engine: &mut crate::Engine, skills: usize, servers: usize| {
            let generation = engine.loaded_skills.generation;
            let items = |n: usize| (0..n).map(|i| json!({"id": format!("i{i}"), "name": format!("n{i}")})).collect::<Vec<_>>();
            engine.loaded_skills_json(&format!("loaded-skills:{generation}"), json!({"skills": items(skills)}).as_object().unwrap());
            engine.loaded_skills_json(&format!("loaded-mcp:{generation}"), json!({"servers": items(servers)}).as_object().unwrap());
        };
        engine.learn_skills_count("rachel");
        assert_eq!(engine.loaded_skills_count_for_session("rachel"), 0, "asked, not answered yet");
        answer(&mut engine, 3, 1);
        assert_eq!(engine.loaded_skills_count_for_session("rachel"), 4);
        assert_eq!(engine.loaded_skills_count_for_session("bella"), 0, "not rachel's");
        engine.learn_skills_count("bella");
        assert_eq!(engine.loaded_skills_count_for_session("rachel"), 4, "still shown in the other pane");
        answer(&mut engine, 1, 0);
        assert_eq!(engine.loaded_skills_count_for_session("bella"), 1);
        let asked = engine.loaded_skills.generation;
        engine.learn_skills_count("rachel");
        assert_eq!(engine.loaded_skills.generation, asked, "a known count is not asked for again");
        engine.reset_loaded_skills();
        assert_eq!(engine.loaded_skills_count_for_session("rachel"), 0, "another Host's chat of that name");
    }
}

#[cfg(test)]
mod connector_tests {
    use super::*;
    use crate::Config;
    use clarp_core::settings::Settings;
    use serde_json::json;

    #[test]
    fn connectors_unavailable_before_handshake_after_switch_or_after_forget() {
        for forget in [true, false] {
            let mut engine = Engine::new(
                Config {
                    base_url: "https://host.test".into(),
                    token: "fixture".into(),
                    settings: Settings::in_memory(),
                    workspace_store: None,
                    keyring: false,
                    transcript_cache: None,
                    form_events: None,
                },
                || {},
            ).unwrap();
            engine.api.set_endpoint(engine.base_url.parse().unwrap(), &engine.token);
            assert!(engine.connector_client().is_none());
            let info = json!({
                "contract": {"host": 248},
                "capabilities": {"features": ["oauth_connectors"]},
            });
            engine.server_contract = Some(248);
            engine.server_info_loaded = true;
            engine.loaded_skills_server_info(info.as_object().unwrap());
            assert!(engine.connector_client().is_some());
            if forget {
                engine.forget_credential();
            } else {
                engine.set_base_url("https://another.test");
            }
            assert!(engine.connector_client().is_none());
        }
    }
}

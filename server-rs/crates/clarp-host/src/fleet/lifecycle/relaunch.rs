//! An agent started again in place.

use std::collections::HashSet;

use super::*;

impl Fleet {
    /// An agent started again in place, by the Python Host's rules for it
    /// (`policies/agent_spec.py`, with `replace_sid`): it has to have a name, be an agent
    /// of this Host and no janitor; what the request does not say stays as the agent has
    /// it; its name must be no other agent's. A tool this Host has not is refused, as for a
    /// new agent. With another tool the model it had is the old tool's and is not kept,
    /// and neither is an effort the new tool has not.
    pub(in crate::fleet) fn start_again(
        &mut self,
        replaces: &str,
        request: CreateAgentRequest,
        dry: bool,
    ) -> Result<AgentRecord, NotMade> {
        let persona = request.name.trim().to_string();
        if persona.is_empty() {
            return Err(Told::new(400, "name required", "name required").into());
        }
        let by_session = |member: &Arc<Member>| member.record.session == replaces;
        let Some(at) = self.members.iter().position(by_session) else {
            let why = "no such agent to replace";
            return Err(Told::new(404, why, why).into());
        };
        let before = self.members[at].record.clone();
        self.members[at]
            .agent
            .accepting_work()
            .map_err(|why| Told::new(503, agent::REMOVING_CODE, why.0))?;
        if before.is_janitor {
            let why = "Janitors are managed from their maintenance configuration";
            return Err(Told::new(409, "janitor_managed", why).into());
        }
        let said = |said: &Option<String>| said.as_deref().map_or("", strip).to_string();
        let cwd = match said(&request.cwd) {
            asked if asked.is_empty() => before.cwd.clone(),
            asked => {
                let default_cwd = &self.works.config.default_cwd;
                let cwd = crate::config::requested_working_dir(
                    &asked,
                    &crate::config::home(),
                    default_cwd,
                )
                .ok_or_else(|| Told::new(400, "cwd_not_found", "cwd is not a directory"))?;
                cwd.display().to_string()
            }
        };
        let backend = match said(&request.backend) {
            asked if asked.is_empty() => before.backend.clone(),
            asked => asked,
        };
        let backend = clarp_backend::canonical_id(&backend).to_string();
        if clarp_backend::by_id(&backend).is_none() {
            return Err(format!("this Host has no backend named `{backend}`").into());
        }
        if let Some(owner) = self.owner_of_name(&persona, &before.agent_id) {
            return Err(NotMade::Occupied {
                owner: owner.persona.clone(),
                session: owner.session.clone(),
            });
        }
        let another_tool = backend != clarp_backend::canonical_id(&before.backend);
        let model = match &request.model {
            Some(model) => model.trim().to_string(),
            None if another_tool => String::new(),
            None => before.model.clone(),
        };
        let routing = self.routing(before.org_id.as_deref());
        let model = routing
            .selection(&backend, &model)
            .map_err(|code| Told::new(400, code, code))?
            .to_owned();
        let efforts = routing.efforts(&backend, &model);
        let effort = match &request.effort {
            Some(asked) => match roster::effort(asked, efforts) {
                Some(effort) => effort,
                None => {
                    let why = "invalid effort for backend";
                    return Err(Told::new(400, why, why).into());
                }
            },
            None if efforts.contains(&before.effort.as_str()) => before.effort.clone(),
            None => String::new(),
        };
        crate::mcp::check(&backend, request.mcp_servers.as_deref())?;
        let or_kept = |asked: String, kept: &str| {
            if asked.is_empty() {
                kept.to_string()
            } else {
                asked
            }
        };
        let parent = said(&request.parent);
        let role = said(&request.role);
        let change_lineage = !parent.is_empty() || !role.is_empty();
        let role = if role.is_empty() {
            before.role()
        } else {
            &role
        };
        let Some(role) = helpers::parse_role(role) else {
            return Err(Told::new(400, "invalid_role", "role must be 'agent' or 'helper'").into());
        };
        let parent_agent_id = if parent.is_empty() {
            before.parent_agent_id.clone()
        } else {
            let Some(parent_at) = self.place_of(&parent) else {
                let why = format!("No live agent matches parent '{parent}'.");
                return Err(Told::new(404, "parent_not_found", why).into());
            };
            let parent = &self.members[parent_at].record;
            if parent.org_id != before.org_id {
                return Err(super::create::another_org(&parent.persona));
            }
            Some(parent.agent_id.clone())
        };
        if change_lineage {
            self.check_relaunch_lineage(&before.agent_id, parent_agent_id.as_deref(), role)?;
        }
        let given = creation_picture(&said(&request.avatar_base64))?;
        let file = self.voice_pool_settings();
        let [named, cartesia, gemini] = crate::owner::personas(&file);
        let owner = Owner {
            roster: &named,
            cartesia: &cartesia,
            gemini: &gemini,
        };
        let definition = self.book.named(&owner, &persona);
        let presented = |request: &Option<String>, key: &str, before: &str| {
            let Some(request) = request else {
                return before.to_string();
            };
            let inherited = definition
                .as_ref()
                .and_then(|row| row[key].as_str())
                .unwrap_or("");
            let selected = if strip(request).is_empty() {
                strip(inherited)
            } else {
                strip(request)
            };
            selected.to_string()
        };
        let personality = presented(&request.personality, "personality", &before.personality);
        personas::whole_personality(&personality)
            .map_err(|why| Told::new(400, "personality_too_long", why))?;
        let avatar_symbol = presented(
            &request.avatar_symbol,
            "avatar_symbol",
            &before.avatar_symbol,
        );
        let avatar_symbol = python::first(&avatar_symbol, personas::SYMBOL_MOST).to_string();
        let imported_avatar = if request.avatar_path.is_some() {
            definition
                .as_ref()
                .and_then(|row| row["id"].as_str())
                .and_then(|id| self.book.picture_of(&owner, id))
        } else {
            before.avatar.clone()
        };
        let voice_id = said(&request.voice_id);
        let voice_id = if clarp_kernel::said::has_voice(Some(&voice_id)) {
            voice_id
        } else {
            or_kept(before.voice_id.clone(), &voice_id)
        };
        let voice_id = voice_or_contact(voice_id, definition.as_ref());
        self.check_creation_voice(
            &file,
            &persona,
            &voice_id,
            definition.as_ref(),
            Some(&before),
        )?;
        Self::check_creation_effort(&backend, &model, &effort, &file)?;
        let (codex_home, codex_provider, agy_home, agy_provider, cloud_speech) =
            bound_as(&request, &backend, Some(&before))?;
        let record = AgentRecord {
            persona,
            backend_set_at_ms: Some(self.now_ms()),
            backend,
            cwd,
            model,
            effort,
            codex_home,
            codex_provider,
            agy_home,
            agy_provider,
            cloud_speech,
            mcp_servers: request.mcp_servers.or(before.mcp_servers.clone()),
            claude_allow_user_mcp: before.claude_allow_user_mcp,
            voice_id,
            parent_agent_id,
            role: if role == "agent" {
                String::new()
            } else {
                role.to_string()
            },
            // A chat that was a helper's stays one when the agent is launched again as another.
            helper_chat: before.is_helper_chat(),
            helper_state: if change_lineage {
                helpers::initial_state(role).map(str::to_string)
            } else {
                before.helper_state.clone()
            },
            helper_completed_at_ms: if change_lineage {
                None
            } else {
                before.helper_completed_at_ms
            },
            avatar: given
                .as_ref()
                .map(|(_, digest)| digest.clone())
                .or(imported_avatar),
            personality,
            avatar_symbol,
            // A conversation of a new name: an app that kept the old one drops it.
            conversation_id: ids::uuid(),
            branch_from: None,
            ..before.clone()
        };
        if dry {
            return Ok(record);
        }
        if let Some((bytes, digest)) = &given {
            self.works
                .blobs
                .put(&picture_name(digest), bytes)
                .map_err(|error| error.to_string())?;
        }
        let (took, _taken) = oneshot::channel();
        self.put_launch(&record)?;
        self.replaced(at, record.clone(), took);
        self.works
            .hub
            .publish(wire::roster_started_again(&record), self.now_ms());
        Ok(record)
    }

    fn check_relaunch_lineage(
        &self,
        child: &str,
        parent: Option<&str>,
        role: &str,
    ) -> Result<(), NotMade> {
        let Some(parent) = parent else {
            return if role == "helper" {
                Err(Told::new(
                    400,
                    "helper_requires_parent",
                    "A helper needs a parent session.",
                )
                .into())
            } else {
                Ok(())
            };
        };
        let mut seen = HashSet::new();
        let mut chain = Vec::new();
        let mut next = Some(parent);
        while let Some(id) = next.filter(|id| seen.insert(*id)) {
            if id != parent {
                chain.push(id);
            }
            next = self
                .place_of_any(id)
                .and_then(|at| self.members[at].record.parent_agent_id.as_deref());
        }
        if let Some(code) = helpers::parent_refusal(child, parent, &chain) {
            let message = if code == "self_parent" {
                "An agent cannot be its own parent."
            } else {
                "That parent is already a descendant of this agent."
            };
            return Err(Told::new(409, code, message).into());
        }
        Ok(())
    }
}

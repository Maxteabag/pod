//! An agent made: a new one, a fork, or a branch of a conversation.

use super::*;

impl Fleet {
    pub(in crate::fleet) fn create(
        &mut self,
        mut request: CreateAgentRequest,
        forked: Option<Forked>,
        contact: Option<ContactAsked>,
        catalogue: &VoiceCatalogue,
        branch: Option<&crate::session_history::branches::Branch>,
    ) -> Result<AgentRecord, NotMade> {
        // Asked for again, and made the first time.
        if let Some(id) = &request.agent_id
            && let Some(made) = self.members.iter().find(|m| &m.record.agent_id == id)
        {
            return Ok(made.record.clone());
        }
        if let Some(branch) = branch {
            // Validate again on the single writer. A reset, move or provider change
            // during paging must never give an old transcript to a new identity.
            let original = &branch.original;
            let current = self
                .members
                .iter()
                .find(|m| m.record.agent_id == original.agent_id);
            let Some(current) = current.filter(|m| &m.record == original) else {
                return Err(Told::new(409, "source_changed", "Reopen the source chat.").into());
            };
            current
                .agent
                .accepting_work()
                .map_err(|e| Told::new(409, "source_changed", e.0))?;
            current
                .agent
                .require_here()
                .map_err(|e| Told::new(409, "source_changed", e.0))?;
            if self
                .has_delegated_ancestor(&original.session)
                .map_err(|e| Told::new(503, "delegation_unavailable", e.message()))?
            {
                return Err(
                    Told::new(409, "delegate", "A bookkeeping delegate cannot branch.").into(),
                );
            }
            if let Some(previous) = self.members.iter().find(|m| {
                m.record.branch_request_id.as_ref() == Some(&branch.source.request_id)
                    || m.record
                        .branch_from
                        .as_ref()
                        .is_some_and(|s| s.request_id == branch.source.request_id)
            }) {
                if previous.record.branch_from.as_ref() == Some(&branch.source) {
                    return Ok(previous.record.clone());
                }
                return Err(Told::new(
                    409,
                    "request_conflict",
                    "This request already names a different branch.",
                )
                .into());
            }
        }
        let org_id = self.org_of_new(&request, branch.map(|branch| &branch.original))?;
        let routing = self.routing(org_id.as_deref());
        if routing.profiles_only()
            && request
                .backend
                .as_deref()
                .is_none_or(|v| v.trim().is_empty())
        {
            request.backend = Some(clarp_backend::gateway::ID.into());
        }
        if let Some(backend) = request.backend.as_mut() {
            let canonical = clarp_backend::canonical_id(backend.trim());
            if canonical != backend.as_str() {
                *backend = canonical.to_owned();
            }
        }
        if let Some(parent) = request
            .parent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(at) = self.place_of(parent) {
                self.members[at]
                    .agent
                    .accepting_work()
                    .map_err(|why| Told::new(503, agent::REMOVING_CODE, why.0))?;
            }
            match self.has_delegated_ancestor(parent) {
                Ok(true) => {
                    return Err(Told::new(
                        409,
                        "a bookkeeping delegate does not start helpers or forks",
                        "a bookkeeping delegate does not start helpers or forks",
                    )
                    .into());
                }
                Ok(false) => {}
                Err(why) => {
                    let code = "delegation_unavailable";
                    return Err(Told::new(why.status().as_u16(), code, why.message()).into());
                }
            }
        }
        // The contact asked for in place of a name of its own: its name, and no session of
        // its own (`agent_spec`: the session asked for is dropped).
        if let Some(contact) = contact {
            let backend = request
                .backend
                .as_deref()
                .map(str::trim)
                .filter(|backend| !backend.is_empty())
                .unwrap_or("claude")
                .to_string();
            match contact {
                ContactAsked::Pool { mint } => {
                    request.name = self.contact_of_launch(&backend, mint, catalogue)?;
                    request.session = None;
                }
                ContactAsked::Anonymous => {
                    request.name = self.anonymous_name(&backend);
                    request.session = None;
                    request.voice_id = Some("{}".into());
                    request.personality = None;
                    request.avatar_symbol = None;
                }
            }
        }
        let was_forked = forked.is_some() || branch.is_some();
        let mut persona = request.name.trim().to_string();
        if request.from_folder && !persona.is_empty() {
            let base = persona.clone();
            let mut suffix = 2;
            while self.owner_of_name(&persona, "").is_some() {
                persona = format!("{base} {suffix}");
                suffix += 1;
            }
        }
        if persona.is_empty() {
            return Err(Told::new(400, "name required", "name required").into());
        }
        // Where it works: what was asked for, or this Host's own directory for agents.
        let asked = request.cwd.as_deref().unwrap_or("");
        let default_cwd = &self.works.config.default_cwd;
        let cwd = crate::config::requested_working_dir(asked, &crate::config::home(), default_cwd)
            .ok_or_else(|| Told::new(400, "cwd_not_found", "cwd is not a directory"))?;
        let cwd = cwd.display().to_string();
        // One agent has a name at a time: who is written to by name must be one agent.
        if let Some(owner) = self.owner_of_name(&persona, "") {
            return Err(NotMade::Occupied {
                owner: owner.persona.clone(),
                session: owner.session.clone(),
            });
        }
        // The session name that was asked for is the agent's when no agent has it.
        let asked: String = request
            .session
            .as_deref()
            .unwrap_or("")
            .trim()
            .chars()
            .filter(|c| c.is_alphanumeric() || "._-".contains(*c))
            .collect();
        let session = if asked.is_empty() || self.taken(&asked) {
            let base = ids::slug(&persona);
            let mut session = base.clone();
            while self.taken(&session) {
                session = format!("{base}-{}", ids::hex(2));
            }
            session
        } else {
            asked
        };
        let backend = request
            .backend
            .as_deref()
            .and_then(non_empty)
            .unwrap_or_else(|| "claude".to_string());
        if clarp_backend::by_id(&backend).is_none() {
            return Err(format!("this Host has no backend named `{backend}`").into());
        }
        let model = routing
            .selection(&backend, request.model.as_deref().unwrap_or("").trim())
            .map_err(|code| Told::new(400, code, code))?
            .to_owned();
        let said_effort = request.effort.as_deref().unwrap_or("");
        let Some(effort) = roster::effort(said_effort, routing.efforts(&backend, &model)) else {
            let why = "invalid effort for backend";
            return Err(Told::new(400, why, why).into());
        };
        crate::mcp::check(&backend, request.mcp_servers.as_deref())?;
        // Who makes it, and as what.
        let Some(role) = helpers::parse_role(request.role.as_deref().unwrap_or("")) else {
            let why = "role must be 'agent' or 'helper'";
            return Err(Told::new(400, "invalid_role", why).into());
        };
        let said_parent = request.parent.as_deref().unwrap_or("").trim();
        let parent_idx = match (said_parent, self.place_of(said_parent)) {
            ("", _) => None,
            (_, Some(at)) => Some(at),
            (_, None) => {
                let why = format!("No live agent matches parent '{said_parent}'.");
                return Err(Told::new(404, "parent_not_found", why).into());
            }
        };
        let parent_turn_id = parent_idx.and_then(|at| {
            let view = self.members[at].agent.view();
            view.status.live.as_ref().map(|live| {
                live.trace_id
                    .clone()
                    .unwrap_or_else(|| live.turn.0.to_string())
            })
        });
        let parent = parent_idx.map(|at| &self.members[at].record);
        if role == "helper" && parent.is_none() {
            let why = "A helper needs a parent session.";
            return Err(Told::new(400, "helper_requires_parent", why).into());
        }
        // Who it is made as: the persona of its name, built in or the owner's own. What the
        // request does not say of the agent is the persona's, and is written down with the
        // agent, so that it keeps it under another name.
        let file = self.voice_pool_settings();
        let [named, cartesia, gemini] = crate::owner::personas(&file);
        let owner = Owner {
            roster: &named,
            cartesia: &cartesia,
            gemini: &gemini,
        };
        let definition = self.book.named(&owner, &persona);
        let of_persona = |key: &str| {
            let persona = definition.as_ref();
            persona
                .and_then(|persona| persona[key].as_str())
                .unwrap_or("")
        };
        let asked = |said: &Option<String>| said.as_deref().map_or("", strip).to_string();
        let or_persona = |asked: String, key: &str| {
            if asked.is_empty() {
                strip(of_persona(key)).to_string()
            } else {
                asked
            }
        };
        let personality = or_persona(asked(&request.personality), "personality");
        personas::whole_personality(&personality)
            .map_err(|why| Told::new(400, "personality_too_long", why))?;
        let avatar_symbol = or_persona(asked(&request.avatar_symbol), "avatar_symbol");
        let avatar_symbol = python::first(&avatar_symbol, personas::SYMBOL_MOST).to_string();
        let voice_id = voice_or_contact(asked(&request.voice_id), definition.as_ref());
        if !request.from_folder {
            self.check_creation_voice(&file, &persona, &voice_id, definition.as_ref(), None)?;
        }
        Self::check_creation_effort(
            &backend,
            request.model.as_deref().unwrap_or(""),
            &effort,
            &file,
        )?;
        // A helper of an agent bound to a provider of its own is given its words: it is bound
        // as its parent is (as a fork of it is), unless the request binds it itself.
        let inherits = request.codex_home.is_none()
            && request.codex_provider.is_none()
            && request.agy_home.is_none()
            && request.agy_provider.is_none();
        let (codex_home, codex_provider, agy_home, agy_provider, cloud_speech) =
            match parent.filter(|p| p.bound()) {
                Some(bound) if inherits => {
                    if bound.agy_bound() && !bound.codex_bound() {
                        if backend != clarp_backend::agy_acp::ID {
                            let why = format!(
                                "{} is bound to a model provider of its own, and its helpers run \
                                 on agy-acp on that provider: make it with backend agy-acp.",
                                bound.persona
                            );
                            return Err(Told::new(409, "own_provider", why).into());
                        }
                        let cloud_speech = request.cloud_speech.or(bound.cloud_speech);
                        (
                            String::new(),
                            String::new(),
                            bound.agy_home.clone(),
                            bound.agy_provider.clone(),
                            cloud_speech,
                        )
                    } else {
                        if backend != "codex" {
                            let why = format!(
                                "{} is bound to a model provider of its own, and its helpers run \
                                 on Codex on that provider: make it with backend codex.",
                                bound.persona
                            );
                            return Err(Told::new(409, "own_provider", why).into());
                        }
                        let cloud_speech = request.cloud_speech.or(bound.cloud_speech);
                        (
                            bound.codex_home.clone(),
                            bound.codex_provider.clone(),
                            String::new(),
                            String::new(),
                            cloud_speech,
                        )
                    }
                }
                _ => bound_as(&request, &backend, None)?,
            };
        let voice_id = self.assigned_voice(
            &file,
            &owner,
            &persona,
            &voice_id,
            catalogue,
            parent.filter(|_| role == "helper"),
        );
        // Its picture: the one it is given, else the one its persona has of its own.
        let given = creation_picture(&asked(&request.avatar_base64))?;
        let avatar = match &given {
            Some((_, digest)) => Some(digest.clone()),
            None => definition
                .as_ref()
                .and_then(|persona| persona["id"].as_str())
                .and_then(|id| self.book.picture_of(&owner, id)),
        };
        // Neither: a robot of its tool that no agent in the list wears, or the fewest, until it
        // has a picture.
        let robot = (avatar.is_none() && avatar_symbol.is_empty())
            .then_some(self.works.config.static_dir.as_deref())
            .and_then(|pictures| {
                let members = self.members.iter().map(|member| &member.record);
                let worn = members
                    .filter(|record| record.archived_at_ms.is_none())
                    .filter(|record| record.avatar.is_none() && record.avatar_symbol.is_empty())
                    .filter_map(|record| record.robot.as_deref());
                crate::faces::robot_for(pictures, &persona, &backend, worn)
            });
        let (conversation_id, branched_by) = match forked {
            Some(forked) => (forked.conversation, forked.by),
            None => (ids::uuid(), branch.and_then(|b| b.by.clone())),
        };
        let record = AgentRecord {
            agent_id: request.agent_id.unwrap_or_else(|| ids::hex(8)),
            session,
            persona,
            backend,
            cwd,
            model,
            effort,
            mcp_servers: request.mcp_servers,
            codex_home,
            codex_provider,
            agy_home,
            agy_provider,
            cloud_speech,
            org_id,
            is_test: request.test.unwrap_or_default(),
            conversation_id,
            branched_by,
            branch_from: branch.map(|b| b.source.clone()),
            branch_request_id: branch.map(|b| b.source.request_id.clone()),
            created_at_ms: self.now_ms(),
            parent_agent_id: parent.map(|parent| parent.agent_id.clone()),
            parent_turn_id,
            role: if role == "helper" {
                role.to_string()
            } else {
                String::new()
            },
            helper_state: helpers::initial_state(role).map(str::to_string),
            voice_id,
            personality,
            avatar_symbol,
            avatar,
            robot,
            ..AgentRecord::default()
        };
        // Refused before anything is written: an agent whose backend this Host lacks.
        let setup = setup(&self.works, &self.delegation_desk, &self.versions, &record)?;
        // Its picture is kept before the agent that names it.
        if let Some((bytes, digest)) = &given {
            let kept = self.works.blobs.put(&picture_name(digest), bytes);
            kept.map_err(|error| error.to_string())?;
        }
        // Finish the private log before exposing the new session to any sender.
        if let Some(branch) = branch {
            branch
                .install(&setup)
                .map_err(|why| Told::new(503, "branch_write_failed", why))?;
        }
        // The definition is materialized on its first edit or export.
        // An empty folder must not put file syncs on the fleet writer.
        if record.org_id.is_none()
            && !record.is_janitor
            && !request.from_folder
            && let Err(why) =
                crate::agent_folders::start(&self.works.config.data_dir, &record.agent_id)
        {
            self.works.log.unkept("agent folder", why.message());
        }
        self.put_launch(&record)?;
        self.members.push(Arc::new(Member {
            record: record.clone(),
            agent: agent::spawn(setup),
        }));
        self.publish();
        // The apps are told when the fleet has the agent: that it is there, and then what
        // an agent that has never run is doing, in the Python Host's order. That its
        // conversation changed is not said: nothing is in it, and the Python Host says so
        // when the first thing is written to it, as the agent's own thread does here.
        let (hub, now, new) = (&self.works.hub, self.now_ms(), agent::never_ran());
        let made = if was_forked {
            wire::roster_forked(&record)
        } else {
            wire::roster_created(&record)
        };
        hub.publish(made, now);
        hub.publish(wire::state(&record, &new, &record.backend, None), now);
        hub.publish(wire::activity(&record, &new), now);
        Ok(record)
    }

    /// Which organization a new agent works for: the one asked for, or the one the agent it comes
    /// from works for. The two never differ: a helper reports to its parent, and a branch holds
    /// what its source was told.
    fn org_of_new(
        &self,
        request: &CreateAgentRequest,
        source: Option<&AgentRecord>,
    ) -> Result<Option<String>, NotMade> {
        let named = |said: &Option<String>| said.as_deref().map(str::trim).and_then(non_empty);
        let asked = named(&request.org_id);
        let parent = named(&request.parent)
            .and_then(|parent| self.place_of(&parent))
            .map(|at| &self.members[at].record);
        let Some(from) = source.or(parent) else {
            return Ok(asked);
        };
        if asked.is_some() && asked != from.org_id {
            return Err(another_org(&from.persona));
        }
        Ok(from.org_id.clone())
    }
}

/// The refusal of an agent that would come from one of another organization, or of none.
pub(super) fn another_org(persona: &str) -> NotMade {
    let why = format!(
        "{persona} does not work for that organization. An agent works for the same one as the \
         agent it comes from."
    );
    Told::new(409, crate::bound_privacy::OTHER_ORG, why).into()
}

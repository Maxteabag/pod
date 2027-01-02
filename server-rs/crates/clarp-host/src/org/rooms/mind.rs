//! The model that answers in a room: the agent's own, with nothing to act with.
//!
//! It is asked through no session of the agent's. What it knows is what it is given here, and all
//! it can do is answer: what it asks for in its answer is the Host's to decide
//! ([`clarp_org::CapabilityProfile::judge`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clarp_backend::Reading;
use clarp_org::{EffectivePolicy, RoomAnswer};

use crate::edge::App;
use crate::fleet::AgentRecord;
use crate::lane::gateway::{GatewayTurnRequest, run_gateway_turn};
use crate::once::{Reader, Unanswered};
use crate::org::server::OrgRefusal;

/// The longest a model is given for one answer.
const WITHIN: Duration = Duration::from_secs(240);

/// A test's model: what it prints for what it is given to read.
#[cfg(test)]
pub(crate) type Script = Arc<dyn Fn(&Reading) -> String + Send + Sync>;

pub(crate) struct Mind {
    way: Way,
    /// What the organization has every one of its agents told.
    rules: String,
    model: String,
    effort: String,
}

enum Way {
    /// The agent's tool, held to reading: no tool of its own, no file and no program.
    Tool(Reader),
    /// The organization's gateway, with no tool server named to it.
    Gateway(Box<GatewayTurnRequest>),
    #[cfg(test)]
    Scripted(Script),
}

/// Whether an agent with this tool can sit in a room at all: whether the tool can be asked with
/// nothing left to act with.
pub(in crate::org) fn can_sit(record: &AgentRecord) -> Result<(), OrgRefusal> {
    let backend = clarp_backend::canonical_id(record.backend.trim());
    let bare = clarp_backend::by_id(backend).is_some_and(|tool| tool.reads_bare());
    let (persona, tool) = (&record.persona, &record.backend);
    let why = if record.bound() {
        format!(
            "{persona} works with a model provider of its own, whose settings its model is told of."
        )
    } else if bare || backend == clarp_backend::gateway::ID {
        return Ok(());
    } else {
        format!(
            "{persona} works with {tool}, which keeps tools of its own even when it only reads."
        )
    };
    let why = format!(
        "{why} What others write in a room is answered by a model with nothing to act with and \
         nothing to tell: seat an agent that works with Claude, Codex or the organization's \
         gateway."
    );
    Err(OrgRefusal::new(409, "no_room_sandbox", why))
}

impl Mind {
    /// The agent's model, where its organization lets a turn of it run now. `Err`: why not.
    pub(in crate::org) async fn of(app: &App, record: &AgentRecord) -> Result<Self, String> {
        let governing = app.governing(record.org_id.as_deref());
        if let Some(why) = governing.forbids(&record.backend) {
            return Err(why);
        }
        can_sit(record).map_err(|why| why.message)?;
        let policy = governing
            .bundle()
            .as_ref()
            .map(EffectivePolicy::from_bundle);
        let rules = policy.as_ref().map(EffectivePolicy::mandatory_instructions);
        let mind = |way: Way| Self {
            way,
            rules: rules.unwrap_or_default(),
            model: record.model.clone(),
            effort: record.effort.clone(),
        };
        #[cfg(test)]
        if let Some(script) = super::held(&app.org.rooms().scripted).clone() {
            return Ok(mind(Way::Scripted(script)));
        }
        if record.backend == clarp_backend::gateway::ID {
            let bundle = governing.bundle();
            let effective = governing.routing_for(bundle.as_ref());
            let profile = match effective.selection(clarp_backend::gateway::ID, &record.model)? {
                "" => "default",
                profile => profile,
            };
            let user_id = bundle.map(|bundle| bundle.user_id).unwrap_or_default();
            let request = GatewayTurnRequest {
                base_url: effective.base_url.clone(),
                api_key: effective.api_key.clone(),
                user_id: if user_id.is_empty() {
                    "local-user".to_string()
                } else {
                    user_id
                },
                session: record.session.clone(),
                profile: profile.to_string(),
                effort: named(&record.effort),
                profiles: effective.profiles.clone(),
                dlp_fallback_profile: effective.dlp_fallback_profile.clone(),
                system_prompt: None,
                prompt: String::new(),
                mcp_servers: Vec::new(),
                org_policy: policy,
                max_tool_rounds: 1,
            };
            return Ok(mind(Way::Gateway(Box::new(request))));
        }
        let binding = record.binding()?;
        let reader = Reader::of(&record.backend, binding)
            .await
            .map_err(|why| why.words())?;
        // Asked of the tool that is run, and not of its name alone.
        if !reader.is_bare() {
            return Err("no_room_sandbox".to_string());
        }
        Ok(mind(Way::Tool(reader)))
    }

    /// Asks it once. Dropped, whatever runs for it is ended. `None` where it did its part, and there
    /// is no one answer in what it printed, or nothing at all.
    pub(super) async fn ask(
        &self,
        app: &App,
        instructions: &str,
        asked: &str,
    ) -> Result<Option<RoomAnswer>, String> {
        let schema = RoomAnswer::schema().to_string();
        let printed = match &self.way {
            Way::Tool(reader) => {
                let reading = self.reading(instructions, asked, schema);
                match reader.ask(app, &reading, WITHIN).await {
                    Ok(printed) => printed,
                    // It ended well and said nothing: like an answer that cannot be read.
                    Err(Unanswered::NoAnswer(_)) => return Ok(None),
                    Err(why) => return Err(why.words()),
                }
            }
            Way::Gateway(request) => {
                let mut request = request.as_ref().clone();
                request.system_prompt = Some(instructions.to_string());
                request.prompt = format!(
                    "{asked}\n\nAnswer with one JSON object that matches this schema, and with \
                     nothing else: {schema}"
                );
                through_gateway(request).await?
            }
            // On a thread of its own, since a script may take its time as a model does.
            #[cfg(test)]
            Way::Scripted(script) => {
                let (script, reading) = (script.clone(), self.reading(instructions, asked, schema));
                let printed = tokio::task::spawn_blocking(move || script(&reading)).await;
                printed.map_err(|why| why.to_string())?
            }
        };
        Ok(RoomAnswer::read(&printed))
    }

    fn reading(&self, instructions: &str, asked: &str, schema: String) -> Reading {
        let instructions = match self.rules.trim() {
            "" => instructions.to_string(),
            rules => format!("{instructions}\n\n{rules}"),
        };
        Reading {
            instructions,
            asked: asked.to_string(),
            schema,
            model: named(&self.model),
            effort: named(&self.effort),
            // A directory would come with the tools to read it.
            read_dir: None,
        }
    }
}

fn named(chosen: &str) -> Option<String> {
    Some(chosen.trim().to_string()).filter(|chosen| !chosen.is_empty())
}

/// Ends a request when whoever waits for it goes.
struct Ends(Arc<AtomicBool>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn through_gateway(request: GatewayTurnRequest) -> Result<String, String> {
    let ends = Ends(Arc::default());
    let cancel = ends.0.clone();
    let asked = tokio::task::spawn_blocking(move || run_gateway_turn(&request, &cancel, |_| {}));
    match tokio::time::timeout(WITHIN, asked).await {
        Ok(Ok(done)) => done.map(|done| done.final_reply),
        Ok(Err(why)) => Err(why.to_string()),
        Err(_) => Err("the model did not answer in time".to_string()),
    }
}

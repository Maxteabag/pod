//! The models the message delegator inherits from the Host's Janitor models: each is asked the
//! router's one question after the one before it failed.

use clarp_kernel::delivery::message_id;
use clarp_kernel::janitors::fallbacks::{Pick, choices};

use super::*;
use crate::model_fallbacks::{self, Failure};

/// The word a fallback receipt names the router's one question by, as it always has.
const QUESTION: &str = "initial";

/// The models the delegator inherits from the Host's Janitor models, tried in order.
pub(super) struct Chain {
    first: Pick,
    /// The run whose configuration holds the models after the first, claimed for this message.
    /// `None` where there is none to claim (the same message asked before, or the delegator is
    /// at another one): the first model alone is asked then, so that no fallback is made twice.
    run: Option<String>,
}

pub(super) fn known_tool(provider: &str) -> bool {
    let id = clarp_backend::canonical_id(provider);
    TOOLS
        .iter()
        .any(|(tool, _)| clarp_backend::canonical_id(tool) == id)
}

/// `None` where the delegator has a model of its own, or inherits only tools of this Host
/// that cannot be asked read-only: [`resolve_frontier_runtime`] says who is asked then.
pub(super) async fn of(
    app: &App,
    request: &SendRequest,
    trace_id: &str,
) -> Result<Option<Chain>, ApiError> {
    let client = request.client_msg_id.as_deref().map(python::strip);
    let client = client.filter(|id| !id.is_empty()).map(message_id);
    let request = rules::request_id(client.as_deref(), trace_id);
    let chain = app.janitors.with(app, |book, world, now_ms| {
        let own = book.builtins.iter().find(|(_, role)| role.as_str() == JOB);
        let janitor = own?.0.clone();
        let agent = world.agent(&janitor)?;
        let config = book.configs.get(&janitor)?;
        let effective = book.model_policy.effective(&agent.session, &agent, config);
        if effective["source"] != "global" {
            return None;
        }
        let (first, others) = choices(Pick::default(), &effective);
        let mut tools = std::iter::once(&first)
            .chain(others.iter().map(|(_, pick)| pick))
            .map(|pick| rules::provider(Some(&pick.backend)))
            .filter(|provider| known_tool(provider))
            .peekable();
        if tools.peek().is_some() && !tools.any(|provider| supports_read_only(&provider)) {
            return None;
        }
        let begun = book.begin_run_of(Some(janitor), JOB, &request, None, None, world, now_ms);
        let run = begun.ok().flatten();
        let run = run.and_then(|run| run["run_id"].as_str().map(str::to_string));
        let run = run.filter(|run| book.claim_run(run, world, now_ms));
        Some(Chain { first, run })
    });
    Ok(chain.await?)
}

/// One message, as every model of a chain is asked about it.
pub(super) struct Asking {
    pub(super) app: App,
    pub(super) within: Duration,
    pub(super) defaults: JanitorDefaults,
    pub(super) utterance: String,
    pub(super) requested: String,
    pub(super) roster: Vec<RosterEntry>,
}

impl Asking {
    /// Asks the models in order. The run is seen to its end though the client that sent the
    /// message goes: one left open would keep the next messages from the chain.
    pub(super) async fn chain(self, chain: Chain) -> Result<Told, ApiError> {
        let asked = tokio::spawn(async move {
            let Chain { first, run } = chain;
            let unplaced = |why: String| Told::unplaced(why, &first.backend, &first.model);
            let Some(run) = run else {
                let answer = self.ask(first.clone()).await;
                return Ok(answer.unwrap_or_else(|why| unplaced(why.detail)));
            };
            let ask = |pick| self.ask(pick);
            let answer =
                model_fallbacks::execute(&self.app, &run, QUESTION, first.clone(), ask).await;
            let (outcome, error, activity) = match &answer {
                Ok(_) => ("completed", "", ("worked", "Placed a spoken message")),
                Err(why) => (
                    "failed",
                    why.code,
                    ("failed", "No model placed the message"),
                ),
            };
            let closed = self.app.janitors.with(&self.app, |book, world, now_ms| {
                let said = Some(activity);
                book.complete_run(&run, outcome, None, error, said, world, now_ms)
            });
            let stands = matches!(closed.await?, Ok(true));
            Ok::<Told, ApiError>(match answer {
                Ok((told, _)) if stands => told,
                // Whoever set the delegator anew meanwhile did not ask for this answer.
                Ok(_) => unplaced("its configuration changed".to_string()),
                Err(why) => unplaced(why.detail),
            })
        });
        let broke = |_| Unavailable::new("the delegator could not be asked".to_string());
        asked.await.map_err(broke)?
    }

    async fn ask(&self, pick: Pick) -> Result<Told, Failure> {
        let provider = rules::provider(Some(&pick.backend));
        let refused = |why: String| Failure::model("tool_unavailable", why).because("RuntimeError");
        if !known_tool(&provider) || !supports_read_only(&provider) {
            return Err(refused(not_a_tool(&provider)));
        }
        let own = rules::Settings {
            provider,
            model: pick.model,
            effort: pick.effort,
            ..rules::Settings::default()
        };
        let runtime = resolve_frontier_runtime(&own, &self.defaults).map_err(refused)?;
        crate::logins::sign_in::ready(&self.app, &runtime.backend, true)
            .await
            .map_err(|why| refused(format!("{} {why}", runtime.backend)))?;
        let reading = build_reading(&self.utterance, &self.requested, &self.roster, &runtime);
        let raw = context::read(
            &self.app,
            &runtime.backend,
            reading,
            self.within,
            scope(&self.roster),
        )
        .await
        .map_err(Failure::routing)?;
        let verdict = parse_verdict(&raw)
            .map_err(|why| Failure::model("parse_error", invalid(&why)).because("ValueError"))?;
        Ok(Told::placed(verdict, runtime))
    }
}

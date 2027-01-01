//! The two Janitor Defaults of the Host (`GET`/`PATCH /janitors/defaults`): what a janitor runs
//! on unless it was given a model of its own.
//!
//! - [`Tier::Fast`]: the janitors asked often, whose answer somebody waits for. It is the single
//!   default there was before there were two, kept where it was (`modules.db`) and still the flat
//!   fields of the answer, for the apps that know no other.
//! - [`Tier::Deep`]: the janitors asked rarely, whose judgment matters more than their speed. It
//!   is the tool and model of proactive thinking ([`crate::proactive::Settings`]): one value, set
//!   from either place, so that no janitor of this tier can run on something the other does not
//!   show.

mod ready;
pub(crate) use ready::{Job, choose, for_job};
use std::path::Path;

use axum::http::StatusCode;
use clarp_kernel::goals::keeper;
use clarp_kernel::janitors::own_id;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::module_store::db;
use crate::edge::App;
use crate::fleet::{AgentRecord, Directory};
use crate::proactive;

/// Which of the two defaults a janitor follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tier {
    /// Attention Arbiter, Decision Catcher, Intentions, Storyteller, call routing, interruptions,
    /// what is said to an agent that waits to speak, what listens along with a recording.
    Fast,
    /// Second Thought, Lingering, Goal Keeper, the speech vocabulary curator, the Live Agent of a
    /// recording.
    Deep,
}

impl Tier {
    /// The tier of a janitor the Host installs, by its role.
    pub(crate) fn of_role(role: &str) -> Self {
        if role == keeper::ROLE
            || clarp_kernel::janitors::template(role).is_ok_and(|t| t["default_tier"] == "deep")
        {
            Self::Deep
        } else {
            Self::Fast
        }
    }
}

/// A tool, a model and an effort. An empty field is left to the Host or the tool.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JanitorDefaults {
    pub backend: String,
    pub model: String,
    pub effort: String,
}

type Refusal = (StatusCode, String);

fn bad(why: impl Into<String>) -> Refusal {
    (StatusCode::BAD_REQUEST, why.into())
}

fn unavailable(why: impl std::fmt::Display) -> Refusal {
    eprintln!("clarp-host: the Janitor Defaults could not be kept: {why}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Module settings are unavailable".to_owned(),
    )
}

/// The Fast default as it is stored in `data_dir/modules.db`, for who has no [`App`] at hand.
pub(crate) fn read_fast(data_dir: &Path) -> JanitorDefaults {
    let read = db(data_dir).and_then(|db| {
        db.query_row(
            "SELECT backend, model, effort FROM janitor_defaults WHERE id = 1",
            [],
            |r| {
                Ok(JanitorDefaults {
                    backend: r.get(0)?,
                    model: r.get(1)?,
                    effort: r.get(2)?,
                })
            },
        )
        .optional()
    });
    match read {
        Ok(found) => found.unwrap_or_default(),
        Err(why) => {
            eprintln!("clarp-host: the Janitor Defaults could not be read: {why}");
            JanitorDefaults::default()
        }
    }
}

/// Use only the sign-in evidence already kept on this Host. An unavailable
/// or stale credential must not outrank a current one on another installed tool.
/// Never probe, sign in, or switch accounts while resolving the default.
fn login_available(tool: &str, now: i64) -> bool {
    let home = crate::config::home();
    if tool == "agy-acp" {
        return home
            .join(".gemini/antigravity-cli/antigravity-oauth-token")
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0);
    }
    let Some(file) = clarp_backend::by_id(tool).and_then(|driver| driver.login_file(&home)) else {
        return false;
    };
    let (present, expires) = crate::logins::credential(tool, &file);
    present && (expires == 0 || expires > now)
}

pub(crate) fn signed_in_default(now: i64) -> Option<&'static str> {
    proactive::PROVIDERS
        .into_iter()
        .find(|tool| there(tool) && login_available(tool, now))
}

pub(crate) fn missing_login(app: &App, tool: &str) -> Option<&'static str> {
    if signed_in_default(app.clock.now_ms()).is_some() {
        return None;
    }
    match tool {
        "claude" => Some("Claude"),
        "codex" => Some("Codex"),
        "agy-acp" => Some("Antigravity"),
        _ => None,
    }
}

/// What a tier is set to.
pub(crate) fn read(app: &App, tier: Tier) -> JanitorDefaults {
    match tier {
        Tier::Fast => read_fast(&app.config.data_dir),
        Tier::Deep => {
            let directory = app.fleet.directory();
            let set = proactive::Settings::of(&directory);
            if proactive::Settings::stored_runtime(&directory) == JanitorDefaults::default()
                && let Some(tool) = signed_in_default(app.clock.now_ms())
                && tool != set.provider
            {
                return JanitorDefaults {
                    backend: tool.to_owned(),
                    ..Default::default()
                };
            }
            JanitorDefaults {
                backend: set.provider,
                model: set.model,
                effort: set.effort,
            }
        }
    }
}

/// Both tiers as the wire tells them: the Fast one also flat, as it was when it was the only one,
/// and the tools the Deep one can run on.
pub(crate) fn told(app: &App) -> Value {
    let fast = read(app, Tier::Fast);
    let mut told = json!(fast);
    told["fast"] = json!(fast);
    told["deep"] = json!(read(app, Tier::Deep));
    told["deep_backends"] = json!(proactive::PROVIDERS);
    told
}

/// Report the runtime alongside the stored choice. This is an observation,
/// never an edit to the defaults.
pub(crate) async fn with_readiness(app: &App) -> Value {
    let mut result = told(app);
    let status = async |job, tier| match for_job(app, job, tier, "", "", "").await {
        Ok(runtime) => json!({"selected":runtime}),
        Err(reason) => json!({"unavailable":reason}),
    };
    result["readiness"] = json!({
        "fast":status(Job::Agent, Tier::Fast).await,
        "deep":status(Job::Agent, Tier::Deep).await,
        "fast_reader":status(Job::Reader, Tier::Fast).await,
        "deep_reader":status(Job::Reader, Tier::Deep).await,
        "proactive":status(Job::Proactive, Tier::Deep).await,
    });
    result
}

/// `now` with the fields a request names; `null` and `""` unset one. A model and an effort are a
/// tool's own words: with another tool they go, unless the request names new ones.
fn patched(now: &JanitorDefaults, asked: &Map<String, Value>) -> Result<JanitorDefaults, Refusal> {
    let field = |key: &str| match asked.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(String::new())),
        Some(Value::String(text)) => Ok(Some(text.trim().to_owned())),
        Some(_) => Err(bad(format!("{key} must be a string or null"))),
    };
    let mut next = now.clone();
    if let Some(backend) = field("backend")? {
        if !backend.is_empty() && clarp_backend::by_id(&backend).is_none() {
            return Err(bad("Unsupported Janitor backend"));
        }
        let backend = clarp_backend::canonical_id(&backend);
        if backend != clarp_backend::canonical_id(&now.backend) {
            next = JanitorDefaults::default();
        }
        next.backend = backend.to_owned();
    }
    next.model = field("model")?.unwrap_or(next.model);
    next.effort = field("effort")?.unwrap_or(next.effort);
    if next.model.len() > 160 {
        return Err(bad("Model name is too long"));
    }
    if next.effort.len() > 64 {
        return Err(bad("Effort value is too long"));
    }
    Ok(next)
}

/// Sets what a request names, of either tier or of both: `fast` and `deep` are each an object of
/// `backend`, `model` and `effort`, or `null` to unset it. The flat fields are the Fast tier's.
/// Nothing is written where any of it is refused. Answers whether the Deep tier changed.
pub(crate) async fn write(app: &App, asked: &Map<String, Value>) -> Result<bool, Refusal> {
    let unset = json!({"backend": null, "model": null, "effort": null});
    let part = |key: &str| match asked.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(unset.as_object()),
        Some(Value::Object(fields)) => Ok(Some(fields)),
        Some(_) => Err(bad(format!("{key} must be an object or null"))),
    };
    let was_fast = read(app, Tier::Fast);
    let mut fast = patched(&was_fast, asked)?;
    if let Some(fields) = part("fast")? {
        fast = patched(&fast, fields)?;
    }
    let deep = match part("deep")? {
        None => None,
        Some(fields) => {
            // What is not set shows as the Host's own choice: a request is about what is shown, and
            // only what it sets is stored.
            let stored = proactive::Settings::stored_runtime(&app.fleet.directory());
            let shown = read(app, Tier::Deep).backend;
            let base = JanitorDefaults {
                backend: shown.clone(),
                ..stored.clone()
            };
            let mut next = patched(&base, fields)?;
            if !fields.contains_key("backend") && next.model.is_empty() {
                next.backend.clone_from(&stored.backend);
            }
            if !next.backend.is_empty() && !proactive::PROVIDERS.contains(&next.backend.as_str()) {
                return Err(bad(format!(
                    "Deep janitors run on one of: {}",
                    proactive::PROVIDERS.join(", ")
                )));
            }
            (next != stored).then_some(next)
        }
    };
    if fast != was_fast {
        let db = db(&app.config.data_dir).map_err(unavailable)?;
        db.execute(
            "INSERT INTO janitor_defaults (id, backend, model, effort) VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET backend=excluded.backend, model=excluded.model, effort=excluded.effort",
            params![fast.backend, fast.model, fast.effort],
        )
        .map_err(unavailable)?;
    }
    let Some(deep) = deep else { return Ok(false) };
    let writes = proactive::Settings::runtime_writes(&deep);
    app.fleet
        .set(writes)
        .await
        .map_err(|why| unavailable(why.0))?;
    Ok(true)
}

/// What a janitor runs on: its own choice, field by field, over its tier, over a tool this Host
/// has. A tier's model and effort are for the tier's tool, and go to no other.
pub(crate) fn resolve(
    app: &App,
    tier: Tier,
    backend: &str,
    model: &str,
    effort: &str,
) -> JanitorDefaults {
    let set = read(app, tier);
    let left_to_the_host = tier == Tier::Deep
        && proactive::Settings::stored_runtime(&app.fleet.directory())
            .backend
            .is_empty();
    let set = if left_to_the_host {
        or_what_is_here(set, &own_tool(), there)
    } else {
        set
    };
    layered(&set, backend, model, effort)
}

/// The Host's own choice for the Deep tier is one of the few tools proactive thinking can run on.
/// A janitor of the tier runs as any agent does: on a computer without that tool it goes to the
/// tool that is there, instead of failing at every run.
fn or_what_is_here(
    set: JanitorDefaults,
    own: &str,
    there: impl Fn(&str) -> bool,
) -> JanitorDefaults {
    if !there(&set.backend) && there(own) {
        JanitorDefaults::default()
    } else {
        set
    }
}

fn layered(tier: &JanitorDefaults, backend: &str, model: &str, effort: &str) -> JanitorDefaults {
    let known = |named: &str| {
        let named = named.trim();
        clarp_backend::by_id(named)?;
        Some(clarp_backend::canonical_id(named).to_owned())
    };
    let of_tier = known(&tier.backend);
    let backend = known(backend)
        .or_else(|| of_tier.clone())
        .unwrap_or_else(own_tool);
    let follows = of_tier.is_none_or(|tool| tool == backend);
    let pick = |own: &str, tier: &str| match own.trim() {
        "" if follows => tier.to_owned(),
        own => own.to_owned(),
    };
    JanitorDefaults {
        model: pick(model, &tier.model),
        effort: pick(effort, &tier.effort),
        backend,
    }
}

/// The tool a janitor runs on where neither it nor its tier names one.
fn own_tool() -> String {
    let named = [
        ("CLARP_CLAUDE_PROGRAM", "claude"),
        ("CLARP_CODEX_PROGRAM", "codex"),
    ]
    .into_iter()
    .find_map(|(program, tool)| std::env::var_os(program).map(|_| tool));
    named
        .filter(|tool| there(tool))
        .or_else(|| first_there(there))
        .unwrap_or("claude")
        .to_owned()
}

/// The tools a janitor or an agent can be put on where nobody chose one, in the order they are
/// looked for.
const LOOKED_FOR: [&str; 5] = ["claude", "codex", "agy-acp", "opencode", "grok"];

fn first_there(there: impl Fn(&str) -> bool) -> Option<&'static str> {
    LOOKED_FOR.into_iter().find(|tool| there(tool))
}

/// Whether this computer has the CLI of a tool, now: one installed after the Host counts.
pub(crate) fn there(tool: &str) -> bool {
    clarp_backend::program(tool).is_some_and(|program| crate::logins::installed(&program))
}

/// The tool a new agent is given where its maker names none and Claude Code, which it would get,
/// is not on this computer. `None` where Claude Code is there, or no tool is.
pub(crate) fn instead_of_claude() -> Option<&'static str> {
    if there("claude") {
        None
    } else {
        first_there(there)
    }
}

/// Where a janitor that follows its tier goes when the tool its agent has is not on this
/// computer: the Host installs its janitors before the user has installed any CLI. `None` where
/// its tool is there, somebody chose it, or there is no other.
pub(crate) fn instead(app: &App, record: &AgentRecord) -> Option<(Tier, JanitorDefaults)> {
    if there(&record.backend) {
        return None;
    }
    let role = followed_role(record)?;
    let own = own_choice(&app.fleet.directory(), record, || {
        read_fast(&app.config.data_dir)
    })?;
    if !own.backend.is_empty() || !own.model.is_empty() {
        return None;
    }
    let tier = Tier::of_role(role);
    let next = resolve(app, tier, "", "", "");
    there(&next.backend).then_some((tier, next))
}

// ---- the janitors whose own choice is their agent's -----------------------------------------------
//
// The Goal Keeper and the message delegator have no settings of their own beside their agent's tool,
// model and effort, and the Goal Keeper's agent also has to be given what its tier says before each
// run. What was put there by the Host is remembered, so that it is never taken for a choice.

/// What is remembered of an agent somebody chose a tool or a model for.
const CHOSEN: &str = "chosen";

/// Whether the janitor with this role reads its default at every run.
pub(crate) fn follows_at_run(role: &str) -> bool {
    matches!(role, keeper::ROLE | "message-delegator")
        || clarp_kernel::janitors::template(role)
            .is_ok_and(|t| matches!(t["default_tier"].as_str(), Some("fast" | "deep")))
}

fn by_agent(record: &AgentRecord) -> bool {
    followed_role(record).is_some()
}

fn followed_role(record: &AgentRecord) -> Option<&'static str> {
    clarp_kernel::janitors::templates()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .find(|role| own_id(role) == Some(record.agent_id.as_str()) && follows_at_run(role))
}

fn memory_key(agent_id: &str) -> String {
    format!("janitors.followed.{agent_id}")
}

fn on_record(record: &AgentRecord) -> JanitorDefaults {
    JanitorDefaults {
        backend: record.backend.clone(),
        model: record.model.clone(),
        effort: record.effort.clone(),
    }
}

/// What the Host put on the agent the last times.
fn put_there(directory: &Directory, record: &AgentRecord) -> Vec<JanitorDefaults> {
    directory
        .setting(&memory_key(&record.agent_id))
        .and_then(|kept| serde_json::from_str(kept).ok())
        .unwrap_or_default()
}

/// What such a janitor was given for itself; an empty field follows its tier. `None` for every
/// other agent, whose record says it all. `fast` is read only where nothing is remembered: a Host
/// that had one default copied it to the agent, which was no choice either.
pub(crate) fn own_choice(
    directory: &Directory,
    record: &AgentRecord,
    fast: impl FnOnce() -> JanitorDefaults,
) -> Option<JanitorDefaults> {
    if !by_agent(record) {
        return None;
    }
    let now = on_record(record);
    let kept = directory.setting(&memory_key(&record.agent_id));
    if kept == Some(CHOSEN) {
        return Some(now);
    }
    let only_effort = |effort: String| {
        Some(JanitorDefaults {
            effort,
            ..JanitorDefaults::default()
        })
    };
    let mut put = put_there(directory, record);
    if put.is_empty() && !now.model.is_empty() {
        put.push(fast());
    }
    let same = |put: &&JanitorDefaults| (&put.backend, &put.model) == (&now.backend, &now.model);
    match put.iter().find(same) {
        Some(put) if put.effort == now.effort => only_effort(String::new()),
        Some(_) => only_effort(now.effort),
        None if now.model.is_empty() => only_effort(now.effort),
        None => Some(now),
    }
}

/// [`own_choice`] of the janitor with this role, as it is now.
pub(crate) fn own_choice_of(app: &App, role: &str) -> JanitorDefaults {
    let directory = app.fleet.directory();
    own_id(role)
        .and_then(|id| directory.janitor(id))
        .and_then(|member| {
            own_choice(&directory, &member.record, || {
                read_fast(&app.config.data_dir)
            })
        })
        .unwrap_or_default()
}

/// Remembers what the Host is about to put on an agent whose janitor follows `tier`, together with
/// what is there: written first, so that a Host that stops in between still knows both for its own.
pub(crate) async fn remember(app: &App, record: &AgentRecord, tier: Tier) {
    let directory = app.fleet.directory();
    let follows = own_choice(&directory, record, || read_fast(&app.config.data_dir))
        .is_some_and(|own| own.backend.is_empty() && own.model.is_empty());
    let next = resolve(app, tier, "", "", "");
    let put = put_there(&directory, record);
    if !follows || put.first() == Some(&next) {
        return;
    }
    // What was put last may not have reached an agent that was at work: what it has now stays known.
    let there =
        |put: &JanitorDefaults| (&put.backend, &put.model) == (&record.backend, &record.model);
    let before = put
        .into_iter()
        .find(there)
        .unwrap_or_else(|| on_record(record));
    let kept = json!([next, before]).to_string();
    if let Err(why) = app
        .fleet
        .set(vec![(memory_key(&record.agent_id), kept)])
        .await
    {
        eprintln!("clarp-host: what a janitor follows was not kept: {}", why.0);
    }
}

/// What to put on such a janitor's agent when somebody sets it, `None` for a field they left out.
/// A tool or a model they name is a choice; the model set to none, with the same tool, goes back to
/// following the tier. Remembers which.
pub(crate) async fn chosen(
    app: &App,
    record: &AgentRecord,
    (backend, model, effort): (Option<&str>, Option<String>, Option<String>),
) -> (Option<String>, Option<String>) {
    let directory = app.fleet.directory();
    let Some(own) = own_choice(&directory, record, || read_fast(&app.config.data_dir)) else {
        return (model, effort);
    };
    let another_tool =
        backend.is_some_and(|tool| clarp_backend::canonical_id(tool) != record.backend);
    let tool_stays = model.is_none() && !own.backend.is_empty();
    let model = model.unwrap_or(own.model);
    let effort = effort.unwrap_or(own.effort);
    let choice = !model.is_empty() || another_tool || tool_stays;
    let kept = if choice { CHOSEN } else { "" };
    let writes = vec![(memory_key(&record.agent_id), kept.to_owned())];
    if let Err(why) = app.fleet.set(writes).await {
        eprintln!("clarp-host: a janitor's own choice was not kept: {}", why.0);
    }
    (Some(model), Some(effort))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "janitor_defaults_tests.rs"]
mod tests;

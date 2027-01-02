//! An agent's plans and goals, as the apps read them and as the user acts on them.
//!
//! The rules are in [`clarp_kernel::goals`], and an agent keeps its plans with its own tool
//! (`clarp-goal`, [`crate::goaltool`]). Here are the routes the apps have beside it, answered
//! as the Python Host's are (`server/lib/routes/goals.py`): the plan a session works, its
//! plans, a document of a goal, and what the user or their personal agent does to it.
//!
//! What is read is read off the books the agents publish. What the user does is carried out
//! on the thread of the agent that owns the plan, the way the agent's own tool is: one
//! writer for a plan, whoever acts on it.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_goals_domain::validation::PlanActionRequest;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::edge::{ApiError, App, Principal};
use crate::fleet::Member;
use crate::goaltool::{self, Ask};

type Params = Query<HashMap<String, String>>;

/// The header an agent's turn names itself with. A request that carries one is that agent,
/// not the user.
const TURN_HEADER: &str = "x-clarp-turn";
/// The header an app sets on requests sent while carrying out an agent command.
const AGENT_ACTION_HEADER: &str = "x-pod-agent-action";

fn unverified() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, crate::turn_identity::UNVERIFIED)
}

/// Resolves the non-owner reader for a plan action, enforcing privacy and organization boundaries
/// when an agent acts directly or drives a paired app.
fn action_reader(
    app: &App,
    principal: &Principal,
    caller: Option<&Member>,
    controlled: bool,
    action: &str,
    plan_id: &str,
) -> Result<Option<crate::bound_privacy::Reader>, ApiError> {
    if *principal == Principal::Tools || caller.is_some() {
        return Ok(Some(match caller {
            Some(caller) => crate::bound_privacy::Reader::agent(&caller.record),
            None => {
                eprintln!(
                    "clarp-host: unattributed agent plan action {action:?} on plan {plan_id}"
                );
                crate::bound_privacy::Reader::Unknown
            }
        }));
    }
    if !controlled {
        return Ok(None);
    }
    if crate::client_control::nameless().is_some() {
        if !crate::bound_privacy::local_script(app) {
            return Err(unverified());
        }
        return Ok(Some(crate::bound_privacy::Reader::Unknown));
    }
    Ok(Some(crate::client_control::who_acts(
        app,
        &crate::bound_privacy::Reader::Owner,
    )))
}

fn session_of(query: &HashMap<String, String>) -> Result<&str, ApiError> {
    clarp_goals_domain::validation::validate_session_query(query.get("session").map(String::as_str))
        .map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, why))
}

/// The agent a plan belongs to, when the Host has it.
fn owner(app: &App, plan_id: &str) -> Option<Arc<Member>> {
    let agent_id = goaltool::owner_of(plan_id);
    let directory = app.fleet.directory();
    directory
        .members
        .iter()
        .find(|member| member.record.agent_id == agent_id)
        .cloned()
}

/// Keep the tool and HTTP routes on the same attribution rule. Existing
/// privacy and organization checks remain in force on both paths.
pub(crate) fn verified_caller(
    app: &App,
    who: &Member,
    target: Option<&Member>,
) -> crate::agent::GoalCaller {
    use crate::agent::GoalCaller;
    let id = who.record.agent_id.clone();
    if crate::controls::personal(app, &crate::bound_privacy::Reader::agent(&who.record))
        && target.is_some_and(|member| {
            member.record.org_id.is_none()
                && crate::bound_privacy::may_read(
                    &crate::bound_privacy::Reader::agent(&who.record),
                    &member.record,
                )
        })
    {
        GoalCaller::Personal(id, who.record.persona.clone())
    } else {
        GoalCaller::Verified(id)
    }
}

/// Narrow SOLID port inverting `/task-plan*` and `/goal-ledger*` from concrete agent actors,
/// keeper state, and fleet storage so routes can be tested in-memory with zero disk I/O.
pub(crate) trait PlansPort: Clone + Send + Sync + 'static {
    fn active_plan(&self, session: String) -> BoxFuture<'_, Result<Option<Value>, ApiError>>;
    fn list_plans(&self, session: String) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn read_document(
        &self,
        plan_id: String,
        name: String,
        revision: Option<i64>,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn run_plan_action(
        &self,
        principal: Principal,
        turn_header: Option<String>,
        req: PlanActionRequest,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn read_ledger(
        &self,
        plan_id: String,
        after: i64,
        limit: i128,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn goal_delegation(
        &self,
        req: crate::fleet::delegations::Request,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
}

impl PlansPort for App {
    fn active_plan(&self, session: String) -> BoxFuture<'_, Result<Option<Value>, ApiError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_ms();
            let mut plan = match self.member(&session) {
                Some(member) => Some(member.agent.goal_show_for_client(now_ms).await?),
                None => None,
            }
            .filter(|plan| plan.as_object().is_some_and(|fields| !fields.is_empty()));
            crate::keeper::tell(self, plan.iter_mut()).await;
            Ok(plan)
        })
    }

    fn list_plans(&self, session: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_ms();
            let mut plans = match self.member(&session) {
                Some(member) => member.agent.goal_list(now_ms).await?,
                None => json!([]),
            };
            crate::keeper::tell(self, plans.as_array_mut().into_iter().flatten()).await;
            Ok(plans)
        })
    }

    fn read_document(
        &self,
        plan_id: String,
        name: String,
        revision: Option<i64>,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let not_found = |why: String| ApiError::new(StatusCode::NOT_FOUND, why);
            let Some(member) = owner(self, &plan_id) else {
                return Err(not_found("goal document not found".to_string()));
            };
            match member
                .agent
                .goal_read_document(plan_id, name, revision)
                .await?
            {
                Ok(document) => Ok(document),
                Err(why) => Err(not_found(why)),
            }
        })
    }

    fn run_plan_action(
        &self,
        principal: Principal,
        turn_header: Option<String>,
        parsed: PlanActionRequest,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let conflict = |why: &str| ApiError::new(StatusCode::CONFLICT, why);
            let PlanActionRequest {
                plan_id,
                revision,
                action,
                data,
            } = parsed;
            let change = matches!(action.as_str(), "waive" | "unwaive");
            let controlled = crate::client_control::controlled();
            if change && controlled {
                return Err(unverified());
            }
            let caller = match turn_header.as_deref() {
                Some(value) => crate::turn_identity::presented(self, Some(value)).await?,
                None => None,
            };
            let member = owner(self, &plan_id);
            let agent_reader = action_reader(
                self,
                &principal,
                caller.as_deref(),
                controlled,
                &action,
                &plan_id,
            )?;
            if let Some(reader) = &agent_reader
                && let Some(member) = &member
                && !crate::bound_privacy::may_read(reader, &member.record)
            {
                return Err(
                    if !crate::bound_privacy::may_prompt(reader, &member.record) {
                        crate::bound_privacy::other_org(reader, &member.record.persona)
                    } else {
                        crate::bound_privacy::words_refused(&member.record.persona)
                    },
                );
            }
            use crate::agent::GoalCaller;
            let script = change && principal == Principal::Tools && caller.is_none();
            let who = match &caller {
                Some(who) => verified_caller(self, who, member.as_deref()),
                None if script
                    && crate::bound_privacy::local_script(self)
                    && !crate::features::package_control::managed(self) =>
                {
                    GoalCaller::Script
                }
                None if controlled => match agent_reader.as_ref().and_then(|r| r.agent_id()) {
                    Some(id) => GoalCaller::Verified(id.to_owned()),
                    None => GoalCaller::Default,
                },
                None => GoalCaller::Default,
            };
            if change {
                if (principal == Principal::Tools || caller.is_some())
                    && (principal.device_id().is_some()
                        || !matches!(who, GoalCaller::Personal(..) | GoalCaller::Script))
                {
                    return Err(unverified());
                }
                if caller.is_none() && !script {
                    if let Some(device) = crate::own_device::not_theirs_yet(self, &principal) {
                        return Err(crate::own_device::refused(self, &device).await.into());
                    }
                    if !principal.connector_owner(self) {
                        return Err(unverified());
                    }
                }
            }
            let script_note = if script {
                member.as_ref().map(|m| {
                    (
                        m.record.agent_id.clone(),
                        if action == "waive" {
                            "goal waive"
                        } else {
                            "goal unwaive"
                        },
                    )
                })
            } else {
                None
            };
            let ask = if caller.is_some() || script || controlled {
                Ask::Act {
                    plan_id: plan_id.clone(),
                    revision,
                    action,
                    data,
                }
            } else {
                Ask::UserAct {
                    plan_id: plan_id.clone(),
                    revision,
                    action,
                    data,
                }
            };
            let answered = match member {
                Some(member) => member.agent.goal_as(ask, who).await?,
                None => goaltool::nobody(&ask, self.clock.now_ms()),
            };
            if answered.exit != 0 {
                return Err(conflict(goaltool::refusal(&answered)));
            }
            if let Some((agent, verb)) = script_note {
                crate::admin_tool::activity::item(
                    self,
                    &crate::bound_privacy::Reader::Unknown,
                    verb,
                    Some(&agent),
                    Some(&plan_id),
                )
                .await;
            }
            let mut plan: Value =
                serde_json::from_str(answered.stdout.trim()).unwrap_or(Value::Null);
            crate::keeper::tell(self, std::iter::once(&mut plan)).await;
            Ok(plan)
        })
    }

    fn read_ledger(
        &self,
        plan_id: String,
        after: i64,
        limit: i128,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move { ledger_page(self, &plan_id, after, limit).await })
    }

    fn goal_delegation(
        &self,
        req: crate::fleet::delegations::Request,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move { self.fleet.goal_delegation(req).await })
    }
}

/// The plan a session is working, or nothing.
async fn active<P: PlansPort>(
    State(port): State<P>,
    Query(query): Params,
) -> Result<Json<Value>, ApiError> {
    let session = session_of(&query)?.to_owned();
    let plan = port.active_plan(session).await?;
    Ok(Json(json!({ "plan": plan })))
}

/// A session's plans, the last changed first.
async fn plans<P: PlansPort>(
    State(port): State<P>,
    Query(query): Params,
) -> Result<Json<Value>, ApiError> {
    let session = session_of(&query)?.to_owned();
    let plans = port.list_plans(session).await?;
    Ok(Json(json!({ "plans": plans })))
}

/// One version of a goal's document: the newest, or the one asked for.
async fn document<P: PlansPort>(
    State(port): State<P>,
    Query(query): Params,
) -> Result<Json<Value>, ApiError> {
    let not_found = |why: String| ApiError::new(StatusCode::NOT_FOUND, why);
    let given = |key: &str| query.get(key).map_or("", String::as_str);
    let revision = clarp_goals_domain::validation::parse_document_revision(
        query.get("revision").map(String::as_str),
    )
    .map_err(not_found)?;
    let document = port
        .read_document(
            given("plan_id").to_owned(),
            given("name").to_owned(),
            revision,
        )
        .await?;
    Ok(Json(json!({ "document": document })))
}

/// What the user does to a goal: `{plan_id, revision, action, data}`. Answers the plan as it
/// then is, or 409 with the rule that refused.
async fn action<P: PlansPort>(
    State(port): State<P>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let conflict = |why: &str| ApiError::new(StatusCode::CONFLICT, why);
    let parsed = clarp_goals_domain::validation::parse_plan_action_request(&body).map_err(
        |err| match err {
            clarp_goals_domain::validation::PlanRequestError::BadRequest(why) => {
                ApiError::new(StatusCode::BAD_REQUEST, why)
            }
            clarp_goals_domain::validation::PlanRequestError::Conflict(why) => conflict(why),
        },
    )?;
    let turn_header = headers
        .get(TURN_HEADER)
        .map(|value| value.to_str().unwrap_or("").to_owned());
    let agent_driven =
        headers.contains_key(AGENT_ACTION_HEADER) || crate::client_control::controlled();
    let from_peer = crate::coordination::from_a_peer(&headers);
    if matches!(parsed.action.as_str(), "waive" | "unwaive") && (agent_driven || from_peer) {
        return Err(unverified());
    }
    let plan = port.run_plan_action(principal, turn_header, parsed).await?;
    Ok(Json(json!({ "plan": plan })))
}

pub(crate) async fn ledger_page(
    app: &App,
    plan_id: &str,
    after: i64,
    limit: i128,
) -> Result<Value, ApiError> {
    let limit = clarp_goals_domain::validation::clamp_ledger_limit(limit);
    let (events, more) = match owner(app, plan_id) {
        None => app.fleet.past_ledger(plan_id.into(), after, limit).await?,
        Some(member) => {
            member
                .agent
                .goal_events(plan_id.into(), after, limit)
                .await?
        }
    };
    let mut sessions = HashMap::from([(String::new(), String::new())]);
    let next = events.last().map_or(after, |e| e.event_id);
    let mut rows = Vec::with_capacity(events.len());
    for event in events {
        let name = match sessions.entry(event.actor_agent_id.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let session = app
                    .fleet
                    .stored_agent(event.actor_agent_id.clone())
                    .await?
                    .map(|r| r.session)
                    .unwrap_or_default();
                e.insert(session)
            }
        };
        let mut row = json!(event);
        row["actor_session"] = json!(name);
        rows.push(row);
    }
    Ok(json!({"plan_id":plan_id,"events":rows,"has_more":more,"next_after":next}))
}

async fn ledger<P: PlansPort>(
    State(port): State<P>,
    Query(query): Params,
) -> Result<Json<Value>, ApiError> {
    let id = query.get("plan_id").map_or("", |s| s.trim());
    if id.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "plan_id required"));
    }
    let integer = |key: &str, default| {
        query
            .get(key)
            .filter(|s| !s.is_empty())
            .map_or(Some(default), |s| clarp_kernel::python::int(s))
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "after and limit are integers"))
    };
    let after = i64::try_from(integer("after", 0)?).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "after outside signed integer range",
        )
    })?;
    let limit = integer(
        "limit",
        clarp_goals_domain::validation::DEFAULT_LEDGER_LIMIT,
    )?;
    Ok(Json(port.read_ledger(id.to_owned(), after, limit).await?))
}

async fn delegation_enable<P: PlansPort>(
    State(port): State<P>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let field = |k| clarp_kernel::control::field(body.get(k));
    port.goal_delegation(crate::fleet::delegations::Request::Enable {
        principal: field("principal"),
        delegate: field("delegate"),
        reason: field("reason"),
    })
    .await
    .map(Json)
}

async fn delegation_stop<P: PlansPort>(
    State(port): State<P>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let field = |k| clarp_kernel::control::field(body.get(k));
    port.goal_delegation(crate::fleet::delegations::Request::Stop {
        id: field("delegation_id"),
        reason: field("reason"),
    })
    .await
    .map(Json)
}

async fn delegation_list<P: PlansPort>(
    State(port): State<P>,
    Query(query): Params,
) -> Result<Json<Value>, ApiError> {
    port.goal_delegation(crate::fleet::delegations::Request::List(
        query.get("session").map_or("", |s| s.trim()).into(),
    ))
    .await
    .map(Json)
}

pub(crate) fn routes_for<P: PlansPort>() -> Router<P> {
    Router::new()
        .route(
            "/goal-ledger/delegations",
            get(delegation_list::<P>).post(delegation_enable::<P>),
        )
        .route("/goal-ledger/delegations/stop", post(delegation_stop::<P>))
        .route("/goal-ledger", get(ledger::<P>))
        .route("/task-plan", get(active::<P>))
        .route("/task-plans", get(plans::<P>))
        .route("/task-plan/document", get(document::<P>))
        .route("/task-plan/action", post(action::<P>))
}

pub fn routes() -> Router<App> {
    routes_for::<App>()
}

//! A Stop and a repair, as an agent's tool and a request both ask them (contract 61).
//!
//! Who acts and why is the kernel's rule ([`clarp_kernel::control`]); this finds out whose turn a
//! token is, asks the agent, and answers in the Python Host's shapes and words.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use clarp_kernel::control::{self, Control};
use clarp_kernel::python;
use clarp_protocol::responses::StopResponse;
use serde_json::{Map, Value, json};

use crate::bound_privacy::{self, Reader};
use crate::edge::{ApiError, App, Principal, turn_of};
use crate::fleet::AgentRecord;

/// The caller of a mutation that needs attribution or touches a particular agent's state.
pub(crate) struct MutationCaller {
    pub actor: String,
    reader: Reader,
}

impl MutationCaller {
    pub(crate) async fn from_request(
        app: &App,
        principal: &Principal,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        match crate::turn_identity::presented(app, turn_of(headers)).await? {
            Some(member) => Ok(Self {
                actor: format!("agent:{}", member.record.session),
                reader: bound_privacy::reader_of_agent(app, &member.record),
            }),
            None if *principal == Principal::Tools => {
                eprintln!("clarp-host: unattributed agent mutation (no verified turn)");
                Ok(Self {
                    actor: "agent:unattributed".to_owned(),
                    reader: Reader::Unknown,
                })
            }
            None => Ok(Self {
                actor: control::USER.to_owned(),
                reader: Reader::Owner,
            }),
        }
    }

    pub(crate) async fn record(
        &self,
        app: &App,
        action: &'static str,
        target: &str,
        key: Option<&str>,
    ) {
        crate::admin_tool::activity::item(app, &self.reader, action, Some(target), key).await;
    }

    pub(crate) fn agent_id(&self) -> Option<&str> {
        self.reader.agent_id()
    }

    pub(crate) fn into_reader(self) -> Reader {
        self.reader
    }

    pub(crate) fn may_read(&self, record: &AgentRecord) -> bool {
        bound_privacy::may_read(&self.reader, record)
    }

    /// Whether an agent asks, and not the owner.
    pub(crate) fn is_agent(&self) -> bool {
        self.reader != Reader::Owner
    }

    /// Who asks to change something about the agent `key` names (its session name or its id):
    /// an agent changes only one it may read, and the Host's log says which agent did it.
    /// Whom nobody is named after is the route's to refuse.
    pub(crate) async fn changing(
        app: &App,
        principal: &Principal,
        headers: &HeaderMap,
        key: &str,
        route: &str,
    ) -> Result<Self, ApiError> {
        let by = Self::from_request(app, principal, headers).await?;
        if by.is_agent() {
            if let Some(member) = app.fleet.directory().anyone(python::strip(key)) {
                by.require_readable(&member.record)?;
            }
            eprintln!("clarp-host: agent request: {route} ({})", by.actor);
        }
        Ok(by)
    }

    pub(crate) fn require_readable(&self, record: &AgentRecord) -> Result<(), ApiError> {
        if self.may_read(record) {
            Ok(())
        } else {
            Err(bound_privacy::words_refused(&record.persona))
        }
    }
}

/// Shared by app routes, direct tool commands and goals. A personal
/// conversation on an organization-managed Host gets no extra authority.
pub(crate) fn personal(app: &App, by: &Reader) -> bool {
    matches!(by, Reader::Owner)
        || matches!(
            by,
            Reader::Agent { org_id: None, .. }
                | Reader::Agent {
                    org_id: Some(_),
                    reaches_owner: true,
                    ..
                }
        ) && !crate::features::package_control::managed(app)
}

pub(crate) async fn personal_call(
    app: &App,
    call: &crate::tools::ToolCall,
    owner_token: bool,
) -> Result<Reader, crate::tools::ToolAnswer> {
    let reader = bound_privacy::reader_of_call(app, call, owner_token).await;
    match reader {
        Ok(by) if personal(app, &by) => Ok(by),
        _ => Err(crate::tools::ToolAnswer::said(
            4,
            "Use a verified personal turn on a personal Host or the owner's sign-in.",
        )),
    }
}

/// The authority of a local personal agent ends at the operation. Keep
/// the signed identity and the original reader for any data it touches.
pub(crate) async fn personal_turn(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Option<Reader>, ApiError> {
    if principal.device_id().is_some() || crate::coordination::from_a_peer(headers) {
        return Ok(None);
    }
    let Some(member) = crate::turn_identity::presented(app, turn_of(headers)).await? else {
        return Ok(None);
    };
    let by = bound_privacy::reader_of_agent(app, &member.record);
    Ok(personal(app, &by).then_some(by))
}

/// Who asks what the owner may do, by a route of the Host: the owner, where `owner` says it is
/// they (`Ok("user")`), or an agent as [`acting`] lets one (`Ok("agent:<session>")`). Anybody
/// else is told `refusal`. A paired device never asks as an agent.
pub(crate) async fn owner_or_agent(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    route: &str,
    owner: bool,
    refusal: impl FnOnce() -> ApiError,
) -> Result<String, ApiError> {
    let agent = principal.is_agent_request(headers);
    if agent && principal.device_id().is_none() {
        return acting(app, turn_of(headers), route).await;
    }
    if owner && !agent {
        return Ok(control::USER.to_owned());
    }
    Err(refusal())
}

/// The agent that does `what`, which the owner may do, in its own name (feature
/// `agent_expanded_capabilities`): one that proves whose turn it is, on a Host that no
/// organization manages. The Host's log names it.
pub(crate) async fn acting(app: &App, turn: Option<&str>, what: &str) -> Result<String, ApiError> {
    let forbidden = |why| ApiError::new(StatusCode::FORBIDDEN, why);
    let turn = turn.map(str::trim).filter(|turn| !turn.is_empty());
    let Some(member) = crate::turn_identity::presented(app, turn).await? else {
        return Err(forbidden("verified_turn_required"));
    };
    if crate::features::package_control::managed(app) {
        return Err(forbidden("organization_managed"));
    }
    let actor = format!("agent:{}", member.record.session);
    eprintln!("clarp-host: agent request: {what} ({actor})");
    Ok(actor)
}

/// The same for a command of `pod-admin`: `None` where the owner's token came with it.
pub(crate) async fn owner_or_agent_call(
    app: &App,
    call: &crate::tools::ToolCall,
    owner_token: bool,
    what: &str,
) -> Result<Option<String>, ApiError> {
    if owner_token {
        return Ok(None);
    }
    let turn = call.env.get(crate::turn_identity::TURN_ENV);
    let turn = turn.map(String::as_str);
    acting(app, turn, what).await.map(Some)
}

/// For a route that has its own rule for the owner and the devices: an agent's token passes
/// where [`acting`] lets the agent. It says whether an agent asks, by its token or its turn, or may
/// be behind it ([`Principal::may_be_an_agent`]).
pub(crate) struct ActingAgent(pub bool);

impl FromRequestParts<App> for ActingAgent {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let principal = parts.extensions.get::<Principal>();
        if principal == Some(&Principal::Tools) {
            let what = format!("{} {}", parts.method, parts.uri.path());
            acting(app, turn_of(&parts.headers), &what).await?;
        }
        let by_an_agent = principal.is_some_and(|who| who.may_be_an_agent(app, &parts.headers));
        Ok(Self(by_an_agent))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Caller {
    Device,
    AgentToken,
    Claimed,
}

impl From<&Principal> for Caller {
    fn from(principal: &Principal) -> Self {
        match principal {
            Principal::Device { .. } => Self::Device,
            Principal::Tools => Self::AgentToken,
            Principal::Administrator => Self::Claimed,
        }
    }
}

/// Who stops or repairs an agent, and why: the agent whose own turn asks, by the token it
/// presents (`token`); the user, where a paired device says so; else the claim, which
/// the Host does not know to be true. A token whose agent cannot be said is answered so (503),
/// never taken for the claim. The agent token requires a verified turn before acting.
pub(crate) async fn control_of(
    app: &App,
    caller: Caller,
    token: Option<&str>,
    actor: Option<&Value>,
    reason: Option<&Value>,
) -> Result<Control, ApiError> {
    let claimed = control::claimed(actor);
    let turn_of = match token {
        None => None,
        Some(token) => {
            let found = crate::turn_identity::caller(app, token).await;
            let found =
                found.map_err(|why| ApiError::retryable(StatusCode::SERVICE_UNAVAILABLE, why.0))?;
            found.map(|member| member.record.session.clone())
        }
    };
    if matches!(caller, Caller::AgentToken) && turn_of.is_none() {
        eprintln!("clarp-host: unattributed agent control request (claimed={claimed:?})");
        let actor = if claimed.is_empty() || claimed == control::USER {
            "agent:unattributed".to_owned()
        } else {
            claimed
        };
        return Ok(Control {
            actor,
            verified: false,
            reason: control::reason(reason),
        });
    }
    let (actor, verified) = control::acting(
        &claimed,
        turn_of.as_deref(),
        matches!(caller, Caller::Device),
    );
    Ok(Control {
        actor,
        verified,
        reason: control::reason(reason),
    })
}

/// `POST /stop`: end the turn and pause the queue. A user's Stop lets their waiting sends run.
/// The agent's goals and its helpers are left as they are.
/// `main`: the agent's turn alone, and not the helper it is.
pub(crate) async fn stop(
    app: &App,
    session: &str,
    by: Control,
    main: bool,
) -> Result<StopResponse, ApiError> {
    let answer = StopResponse {
        ok: true,
        stop_actor: Some(by.actor.clone()),
        stop_actor_verified: Some(by.verified),
        stop_reason: Some(by.reason.clone()),
        text: Some(control::STOP_TEXT.to_owned()),
        ..StopResponse::default()
    };
    let Some(member) = app.member(session) else {
        // Nothing runs under a name the Host does not have: nothing was ended, and that is all.
        return Ok(answer);
    };
    let stopped = member.agent.stop_as(by).await?;
    if !main
        && member.record.is_helper()
        && member.record.helper_state.as_deref() == Some("running")
    {
        let _ = app
            .fleet
            .helper_stopped(member.record.agent_id.clone())
            .await;
    }
    Ok(StopResponse {
        terminated: u64::from(stopped.told),
        // The queue as the Stop left it, read in the same step: what `GET /turn-queue` says
        // after it until the user sends again or resumes it.
        queue_paused: Some(stopped.paused),
        // A Stop pauses no goal. The field stays for the apps that read it.
        goals_paused: Some(0),
        ..answer
    })
}

/// `POST /repair-slot {session, reason, actor?}`: gives back a turn of an agent that nothing
/// runs, interrupting nothing and holding or letting go nothing, and keeps a note of who and why
/// on its state. Nothing on this Host can hold a turn that nothing runs (a turn ends when its
/// shim stops answering, and is found ended after a restart), so nothing is given back and no
/// queue is started; the note is kept, as the Python Host keeps it whatever it released.
pub(crate) async fn repair(
    app: &App,
    data: &Map<String, Value>,
    caller: Caller,
    token: Option<&str>,
) -> Result<Value, ApiError> {
    let session = control::field(data.get("session"));
    let session = python::strip(&session).to_string();
    let member = app.fleet.directory().named(&session).cloned();
    let Some(member) = member.filter(|_| !session.is_empty()) else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "agent not found"));
    };
    let by = control_of(app, caller, token, data.get("actor"), data.get("reason")).await?;
    if by.reason.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "reason is required"));
    }
    member.agent.repair(by.clone()).await?;
    Ok(json!({
        "ok": true,
        "session": session,
        "released_trace": "",
        "queue_recovered": 0,
        "repair_actor": by.actor,
        "repair_actor_verified": by.verified,
        "repair_reason": by.reason,
    }))
}

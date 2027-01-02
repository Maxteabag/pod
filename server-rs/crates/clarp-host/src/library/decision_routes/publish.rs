//! Trusted delivery options and publication of ordinary Decisions.
use super::*;

pub(crate) struct DecisionRequest<'a> {
    pub fields: &'a Map<String, Value>,
    pub guard: Option<DecisionGuard>,
    /// Only an internal publisher can reserve delivery for the Host.
    pub host_managed_answer: bool,
}

impl<'a> From<&'a Map<String, Value>> for DecisionRequest<'a> {
    fn from(fields: &'a Map<String, Value>) -> Self {
        Self {
            fields,
            guard: None,
            host_managed_answer: false,
        }
    }
}

/// Asks the user something for this agent or janitor, from what a request says: the
/// artifact the request is, as it is shown. The Quota keeper asks its owner so.
pub(crate) async fn asked_of<'a>(
    app: &App,
    member: &Member,
    data: impl Into<DecisionRequest<'a>>,
) -> Result<Value, ApiError> {
    let DecisionRequest {
        fields,
        guard,
        host_managed_answer,
    } = data.into();
    let mut ask = ask_of(fields);
    ask.host_managed_answer = host_managed_answer;
    publish_request(app, member, Want::Request(Box::new(ask), guard)).await
}

pub(crate) async fn publish_request(
    app: &App,
    member: &Member,
    request: Want,
) -> Result<Value, ApiError> {
    let by_name = match &request {
        Want::Request(ask, _) => ask.by_name.clone(),
        _ => None,
    };
    let done = ask_agent(member, request).await?;
    if !done.changed {
        return Ok(done.artifact);
    }
    let asked = done.artifact;
    if let Some(id) = asked["decision"]["decision_id"].as_str()
        && asked["decision"]["status"] == "pending"
        && let Err(why) = app
            .fleet
            .decision_step(&member.record.agent_id, id, Step::Asked)
            .await
    {
        app.fleet.unkept(DECISION_OWNER, &why.0);
    }
    push_request(app, &asked, by_name.as_ref()).await;
    Ok(asked)
}

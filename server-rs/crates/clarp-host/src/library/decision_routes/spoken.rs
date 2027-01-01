use super::*;

/// Match the supplied words without answering the decision.
pub(super) async fn spoken(
    app: &App,
    decision_id: &str,
    data: &Map<String, Value>,
    reader: Option<&crate::bound_privacy::Reader>,
) -> Result<Value, ApiError> {
    let Some(text) = data.get("text").and_then(Value::as_str) else {
        return Err(refused(StatusCode::BAD_REQUEST, "text must be a string"));
    };
    use crate::features::janitor_defaults::{self, Tier};
    use clarp_kernel::artifacts::voice_match;
    let (holder, view) = decision_holder(app, decision_id, reader).await?;
    let decision = view
        .books
        .artifacts
        .of_decision(decision_id)
        .and_then(|artifact| artifact.decision.as_ref());
    let Some(decision) = decision else {
        return Err(refused(StatusCode::CONFLICT, "decision not found"));
    };
    if !decision.open(app.clock.now_ms()) {
        return Err(refused(StatusCode::CONFLICT, "decision is not open"));
    }
    if holder.record.kept_apart()
        || !holder.record.speaks_to_cloud()
        || crate::config::EffectiveGateway::for_app(app).profiles_only()
    {
        return Err(refused(
            StatusCode::CONFLICT,
            "Voice matching is unavailable for this private decision.",
        ));
    }
    let fast =
        janitor_defaults::for_job(app, janitor_defaults::Job::Reader, Tier::Fast, "", "", "")
            .await
            .map_err(|why| refused(StatusCode::SERVICE_UNAVAILABLE, &why))?;
    let named = |word: String| Some(word).filter(|s| !s.is_empty());
    let reading = clarp_backend::Reading {
        instructions: voice_match::INSTRUCTIONS.into(),
        asked: voice_match::input(decision, text, data.get("commands")).to_string(),
        schema: voice_match::SCHEMA.into(),
        model: named(fast.model),
        effort: named(fast.effort),
        read_dir: None,
    };
    let raw = crate::once::read_on(
        app,
        &fast.backend,
        &reading,
        std::time::Duration::from_secs(20),
    )
    .await
    .map_err(|_| {
        refused(
            StatusCode::BAD_GATEWAY,
            "Voice matching failed. The decision is unchanged.",
        )
    })?;
    let proposal = voice_match::proposal(decision, text, &raw)
        .ok_or_else(|| refused(StatusCode::BAD_GATEWAY, "Invalid voice match"))?;
    let (current, latest) = decision_holder(app, decision_id, reader).await?;
    let unchanged = latest
        .books
        .artifacts
        .of_decision(decision_id)
        .and_then(|a| a.decision.as_ref())
        .is_some_and(|d| d == decision && d.open(app.clock.now_ms()));
    if !unchanged || current.record.agent_id != holder.record.agent_id {
        return Err(refused(StatusCode::CONFLICT, "decision changed"));
    }
    // Old clients can submit a match immediately. They must use the card instead.
    if proposal["kind"] == "confirmation_required"
        && data.get("supports_confirmation") != Some(&Value::Bool(true))
    {
        return Err(refused(
            StatusCode::CONFLICT,
            "Confirm this answer on the decision card.",
        ));
    }
    Ok(proposal)
}

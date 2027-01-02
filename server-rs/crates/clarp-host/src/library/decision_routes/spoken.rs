use clarp_kernel::artifacts::voice_match;

use super::*;

/// What the model is given to match. It reads the card as the one does that reads it aloud: with the
/// names of people, and not with how they are reached.
fn asked(card: &Artifact, said: &str, commands: Option<&Value>) -> Option<String> {
    let read = card.for_side(Side::Narrator);
    let asked = read.decision.as_ref()?;
    Some(voice_match::input(asked, said, commands).to_string())
}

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
    let (holder, view) = decision_holder(app, decision_id, reader).await?;
    let card = view.books.artifacts.of_decision(decision_id);
    let decision = card.and_then(|card| card.decision.as_ref());
    let asked = card.and_then(|card| asked(card, text, data.get("commands")));
    let (Some(decision), Some(asked)) = (decision, asked) else {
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
        asked,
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::janitors::reading::tests::{book_of, goes_by_name, of_somebody};

    #[test]
    fn what_was_said_is_matched_with_the_names_on_a_card_and_with_no_address() {
        let (book, card) = book_of(&of_somebody());
        let decision = card.decision.as_ref().unwrap();
        let card = book.of_decision(&decision.decision_id).unwrap();
        let read = asked(card, "yes, let them", None).unwrap();
        goes_by_name(&read);
        let read: Value = serde_json::from_str(&read).unwrap();
        assert_eq!(
            (&read["type"], &read["yes_label"], &read["transcript"]),
            (
                &json!("approval"),
                &json!("Change"),
                &json!("yes, let them")
            )
        );
    }
}

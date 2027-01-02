//! A worker can correct its own question without assigning an old answer
//! to new content. The actor serializes this change with ordinary answers.
use super::*;

impl ArtifactBook {
    pub fn revise_managed_question(
        &self,
        id: &str,
        expected: i64,
        ask: &Ask,
        now: i64,
    ) -> Result<(Artifact, bool), Refused> {
        let Some(card) = self.of_decision(id) else {
            return refuse("decision not found");
        };
        let Some(old) = &card.decision else {
            return refuse("decision not found");
        };
        if !old.host_managed_answer
            || !ask.host_managed_answer
            || card.kind != "question"
            || card.reference_id.is_empty()
            || card.reference_id != ask.reference_id
            || card.deleted_at.is_some()
            || !matches!(old.status.as_str(), "pending" | "answered")
        {
            return refuse("question cannot be revised");
        }
        if old.revision != expected {
            return refuse("decision revision changed");
        }
        let (mut next, _) = asked(ask, now)?;
        if next.response_type == "approval" {
            return refuse("expected a question");
        }
        // A restart after the actor commit can replay this exact operation.
        // Keep any answer that already belongs to the corrected card.
        if old.context == next.context
            && old.question == next.question
            && old.response_type == next.response_type
            && old.options == next.options
            && old.allow_custom_text == next.allow_custom_text
        {
            return Ok((card.clone(), false));
        }
        let mut updated = card.clone();
        next.decision_id.clone_from(&old.decision_id);
        next.revision = old.revision + 1;
        next.undone = old.undone;
        next.snoozed_until = old.snoozed_until;
        updated.summary.clone_from(&next.question);
        updated.updated_at = now.max(card.updated_at + 1);
        updated.completed_at = None;
        updated.status = "active".into();
        updated.decision = Some(next);
        Ok((updated, true))
    }
}

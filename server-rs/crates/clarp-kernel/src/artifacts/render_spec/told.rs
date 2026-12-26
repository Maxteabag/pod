//! What the agent is told of an answered render spec, and how its rows show it.

use serde_json::{Map, Value, json};

use super::json::{self, J};
use super::v2;
use crate::artifacts::Artifact;
use crate::artifacts::forms::Submission;

/// What the agent is told when its user answered (`render_spec.message_text`): the title as
/// a JSON text, so that every Host writes the same bytes.
pub fn message_text(
    title: &str,
    artifact_id: &str,
    version: &str,
    submission_id: &str,
    answers_json: &str,
) -> String {
    message_with_action(title, artifact_id, version, submission_id, answers_json, "")
}

/// A button submission names the chosen label and action before the values.
pub fn message_with_payload(
    title: &str,
    artifact_id: &str,
    version: &str,
    submission_id: &str,
    answers_json: &str,
    payload: &Map<String, Value>,
    answers: &J,
) -> String {
    let mut line = String::new();
    if let Some(action) = answers
        .get("state")
        .and_then(|state| state.get("action"))
        .and_then(J::str)
        && let Some(label) = v2::label(payload, action)
    {
        let mut quoted = String::new();
        json::quoted(label, &mut quoted);
        line = format!("Action: {quoted} ({action})\n");
    }
    message_with_action(
        title,
        artifact_id,
        version,
        submission_id,
        answers_json,
        &line,
    )
}

fn message_with_action(
    title: &str,
    artifact_id: &str,
    version: &str,
    submission_id: &str,
    answers_json: &str,
    action: &str,
) -> String {
    let mut quoted = String::new();
    json::quoted(title, &mut quoted);
    format!(
        "The user answered {quoted}.\nArtifact ID: {artifact_id}\nVersion: {version}\n\
         Submission ID: {submission_id}\nThese are user preferences for review, not approval \
         to perform protected actions.\n{action}Answers:\n{answers_json}"
    )
}

/// The answer that closed a render spec, while its user may still take it back.
pub(in crate::artifacts) fn held_answer(artifact: &Artifact) -> Option<&Submission> {
    if artifact.status != "completed" {
        return None;
    }
    artifact
        .submissions
        .first()
        .filter(|submission| submission.undo_until().is_some())
}

/// What the earliest accepted answer chose, if this is a completed button form.
pub(in crate::artifacts) fn answered_button(artifact: &Artifact) -> Option<(&str, &str)> {
    if artifact.status != "completed" {
        return None;
    }
    let first = artifact.submissions.iter().min_by(|left, right| {
        (left.created_at, &left.submission_id).cmp(&(right.created_at, &right.submission_id))
    })?;
    let action = first
        .answers
        .as_ref()?
        .get("state")?
        .get("action")?
        .as_str()?;
    Some((action, v2::label(&artifact.payload, action)?))
}

/// The fields a row of a client that knows the kind has besides the plain ones.
const MARKED: [&str; 5] = [
    "version",
    "catalog",
    "catalog_version",
    "catalog_sha256",
    "element_count",
];

/// A row as a client that knows the kind is shown it in a list (`render_spec_store.summary`):
/// what the spec is, and that it was left out, as of the row's last change.
pub fn marked(row: &mut Value, artifact: &Artifact) {
    let updated_at = row.get("updated_at").cloned().unwrap_or(Value::Null);
    let Some(fields) = row.as_object_mut() else {
        return;
    };
    for key in MARKED {
        let value = artifact.payload.get(key).cloned().unwrap_or(Value::Null);
        fields.insert(key.to_string(), value);
    }
    let mut omitted = match artifact.payload.get("content_identity") {
        Some(Value::Object(identity)) => identity.clone(),
        _ => Map::new(),
    };
    omitted.insert("updated_at".to_string(), updated_at);
    fields.insert("content_omitted".to_string(), Value::Object(omitted));
}

/// The artifact itself as a client that knows the kind reads it
/// (`render_spec_store.open_current`): the spec with what it is, and once it was answered,
/// the answers.
pub fn opened(row: &mut Value, artifact: &Artifact) {
    let Some(fields) = row.as_object_mut() else {
        return;
    };
    for (key, value) in &artifact.payload {
        fields.insert(key.clone(), value.clone());
    }
    let answered = artifact.submissions.first();
    if let Some(submission) = answered.filter(|_| artifact.status == "completed") {
        let mut shown = json!({
            "submission_id": submission.submission_id,
            "version": submission.version,
            "answers": submission.answers.clone().unwrap_or(Value::Null),
            "accepted_at": submission.created_at,
            "delivery_status": submission.status(),
        });
        submission.mark_undoable(&mut shown);
        fields.insert("submission".to_string(), shown);
    }
}

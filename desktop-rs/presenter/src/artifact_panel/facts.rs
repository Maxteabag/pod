//! What the side panel says of something that has no page of its own there.

use clarp_core::text::list_comma;
use serde_json::Value;

use super::{artifact_summary, format_file_size};
use crate::artifacts::{number, project_artifact_card, text};
use crate::artifacts_library::outcome_label;

/// One line: when a countdown is due, where a folder is, how far a run is, or
/// what a file is and how large. It repeats nothing of the summary below it.
pub fn overview_facts(artifact: &Value) -> String {
    let kind = artifact.get("type").and_then(Value::as_str).unwrap_or_default();
    let facts = if matches!(kind, "countdown" | "directory" | "workflow_run") {
        let card = project_artifact_card(artifact, |_| false);
        match kind {
            "countdown" => vec![card.countdown_line, card.countdown_note],
            "directory" => vec![card.repo],
            _ => vec![card.repo, card.progress, outcome_label(&card.outcome), card.current],
        }
    } else {
        let size = number(artifact, "size_bytes");
        vec![text(artifact, "mime_type"), format_file_size(size)]
    };
    let said = artifact_summary(artifact);
    facts.into_iter().filter(|fact| !fact.is_empty() && *fact != said).collect::<Vec<_>>().join(list_comma())
}

//! A process can finish a batch before its output reaches the Host.
//! Carry the observation on the original work, without inferring when
//! the underlying event occurred from when we read it.
use super::*;

pub(crate) const UNSEEN: &str =
    "I haven’t seen a batch finish in the output yet. I’m still waiting for the result.";
pub(crate) const UNKNOWN: &str = "I can’t confirm a completed batch from the output I have.";
pub(crate) const GUIDANCE: &str = "\nAt the earlier status question, the latest batch was unconfirmed in the available output. Do not describe that reply as saying nothing had finished. Report later confirmed results separately. Only say which batch had finished by the question or finished later if you have timestamped evidence for both the event and the question.";

/// Store the owner identity on the answer itself in the same append.
/// The answer keeps its independent trace and terminal.
pub(crate) fn mark(item: &mut NewItem, owner: u64) -> Result<(), ActorError> {
    let mut body: serde_json::Value =
        serde_json::from_slice(&item.body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
    body["_casual_batch_for"] = owner.into();
    item.body = serde_json::to_vec(&body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
    Ok(())
}

#[derive(serde::Deserialize)]
struct Observation {
    #[serde(rename = "_casual_batch_for")]
    owner: u64,
    text: String,
}

/// Use only the last batch answer on this request and before this reply.
/// A later repeat on the same trace must not change a historical page.
pub(crate) fn uncertain(
    log: &dyn AgentLog,
    turn: u64,
    request: Seq,
    before: Seq,
) -> Result<bool, ActorError> {
    let mut cursor = before;
    loop {
        let notes = log.read_before(cursor, Kinds::only(kind::AGENT_NOTE), 16)?;
        let Some(first) = notes.first() else {
            return Ok(false);
        };
        for item in notes.iter().rev() {
            if item.seq <= request {
                return Ok(false);
            }
            if item
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("casual-reply-"))
                && let Ok(observation) = serde_json::from_slice::<Observation>(&item.body)
                && observation.owner == turn
            {
                return Ok(matches!(observation.text.as_str(), UNSEEN | UNKNOWN));
            }
        }
        if notes.len() < 16 || first.seq >= cursor {
            return Ok(false);
        }
        cursor = first.seq;
    }
}

pub(crate) fn candidate(text: &str) -> bool {
    if !text.contains("batch") && !text.contains("Batch") {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("no batch") && (lower.contains("earlier") || lower.contains("previous"))
}

pub(super) fn reconcile(text: &mut String) {
    let mut offset = 0;
    let mut fenced = false;
    let mut replacements = Vec::new();
    for line in text.split_inclusive('\n') {
        let trim = line.trim_start();
        if trim.starts_with("```") || trim.starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced && !trim.starts_with('>') && !line.starts_with("    ") {
            let mut start = 0;
            for end in line
                .match_indices(['.', '!', '?'])
                .map(|(i, _)| i + 1)
                .filter(|&i| i == line.len() || line[i..].starts_with(char::is_whitespace))
            {
                let sentence = line[start..end].trim_start();
                let lower = sentence.to_ascii_lowercase();
                if let Some(rest) = [
                    "the earlier interim reply ",
                    "the earlier reply ",
                    "my earlier reply ",
                    "my previous message ",
                ]
                .iter()
                .find_map(|p| lower.strip_prefix(p))
                    && let Some(claim) = rest
                        .strip_prefix("saying ")
                        .or_else(|| rest.strip_prefix("that said "))
                    && let Some(claim) = claim
                        .strip_suffix(" was wrong.")
                        .or_else(|| claim.strip_suffix(" was incorrect."))
                    && matches!(
                        claim.trim_end_matches(" yet"),
                        "no batch had completed"
                            | "no batch had finished"
                            | "no batches had completed"
                            | "no batches had finished"
                    )
                {
                    replacements.push(offset + end - sentence.len()..offset + end);
                }
                start = end;
            }
        }
        offset += line.len();
    }
    for span in replacements.into_iter().rev() {
        text.replace_range(
            span,
            "When you asked, I couldn’t confirm a completed batch from the output I’d seen.",
        );
    }
}

#[test]
fn casual_batch_recap_keeps_the_result_without_rewriting_history() {
    let mut text="The final batch was 47. My previous message saying no batch had finished was incorrect. Three tests failed.".to_owned();
    reconcile(&mut text);
    assert!(text.starts_with("The final batch was 47. When you asked, I couldn’t confirm"));
    assert!(text.ends_with("Three tests failed."));
    let once = text.clone();
    reconcile(&mut text);
    assert_eq!(text, once);
    for original in [
        "I hadn’t seen a batch finish when you asked.",
        "At 12:01 the log shows no batch had completed.",
        "The earlier reply saying no batch had completed before 11:40 was wrong.",
        "> My earlier reply saying no batch had completed was wrong.",
        "```\nMy earlier reply saying no batch had completed was wrong.\n```",
    ] {
        let mut copy = original.to_owned();
        reconcile(&mut copy);
        assert_eq!(original, copy);
    }
}

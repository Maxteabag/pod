//! The client projections of a chat (issue 702).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Casual,
    Conversation,
    #[default]
    Session,
}

impl View {
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = crate::python::strip(value);
        if trimmed.eq_ignore_ascii_case("conversation") {
            Some(Self::Conversation)
        } else if trimmed.eq_ignore_ascii_case("casual") {
            Some(Self::Casual)
        } else if trimmed.eq_ignore_ascii_case("session") {
            Some(Self::Session)
        } else {
            None
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Casual => "casual",
            Self::Conversation => "conversation",
            Self::Session => "session",
        }
    }

    /// A provider-confirmed limit cannot be resolved by immediately
    /// resending. Leave timed recovery, model choice and diagnostics intact.
    pub fn project_error(self, error: &mut Value) {
        if self == Self::Casual
            && error["code"] == crate::failures::USAGE_LIMIT
            && let Some(actions) = error.get_mut("actions").and_then(Value::as_array_mut)
        {
            actions.retain(|action| action["id"] != "retry");
        }
    }

    pub fn reminder(self, session: &str) -> String {
        if self == Self::Casual {
            return "The user is texting. Answer directly or start the work without a routine acknowledgment. Follow corrections immediately. Share a brief update here for a meaningful discovery or a blocker needing their input. Keep notification commands and setup details out of the reply. Check status again before answering. If a command stops reporting, its outcome is unknown. Never infer interruption or continued execution from a missing result. Give the verified outcome in your final reply, in their language. Be conversational, with bullets and detail when helpful. Never narrate machinery, tool traces, availability or internal handoffs.".into();
        }
        if self != Self::Conversation {
            return String::new();
        }
        let session = if session.is_empty() {
            "<your session>"
        } else {
            session
        };
        format!(
            "Conversation view: the user reads this chat in Conversation view. Your final reply reaches them; text you write in between, and your tool work, does not. To tell them something mid-turn, run `pod-admin tell-user --from {session} --text '...'`."
        )
    }
}

pub fn setting_key(agent: &str) -> String {
    format!("chat_view.{agent}")
}

/// Rows received from another Host may predate the anchor count.
pub fn imported_is_conversation(row: &Value) -> bool {
    let role = row["role"].as_str().unwrap_or_default();
    let origin = row["origin"].as_str().filter(|word| !word.is_empty());
    if role == "user" {
        return matches!(origin, None | Some("user" | "oracle"))
            && !row["id"]
                .as_str()
                .is_some_and(crate::artifacts::forms::is_answer_row);
    }
    row["kind"] == "note"
        || origin == Some("system")
        || (role == "assistant"
            && (!row["session_rows"].is_null()
                || (row["trace_id"].as_str().unwrap_or_default().is_empty()
                    && row["phase"] == "final"
                    && row["tool_name"].as_str().unwrap_or_default().is_empty())))
}

const OPEN: &str = "--- Clarp team context ---";
const CLOSE: &str = "--- End Clarp team context ---";

/// Frames the reminder in the provider prompt, outside the visible chat.
pub fn prompt_with_reminder(text: &str, reminder: &str) -> String {
    if reminder.is_empty() {
        return text.to_owned();
    }
    format!("{OPEN}\n{reminder}\n{CLOSE}\n\n{text}")
}

/// Provider-only context may appear in a tool's native history. It never belongs in a chat.
pub fn strip_prompt_context(text: &str) -> Option<String> {
    let (prefix, mut tail) = text.split_once(OPEN)?;
    let (_, after) = tail.split_once(CLOSE)?;
    let mut visible = prefix.to_owned();
    tail = after;
    while let Some((before, rest)) = tail.split_once(OPEN) {
        let Some((_, after)) = rest.split_once(CLOSE) else {
            break;
        };
        visible.push_str(before);
        tail = after;
    }
    visible.push_str(tail);
    Some(crate::python::strip(&visible).into())
}

/// A bounded source observation. Keep only hashes of qualified test
/// names on the Host, never the contents of the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestInventory {
    pub directory: [u8; 32],
    pub tests: std::collections::BTreeSet<[u8; 32]>,
}

/// A request for future results has no immediate test verdict.
pub fn test_report_reminder(text: &str) -> bool {
    let lower = text.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    matches!(lower.strip_prefix("please ").unwrap_or(&lower),
        "show the test results when done" | "show me the test results when done"
        | "report the test results when done" | "send the test results when done"
        | "show the test results when finished")
}

/// The original task must already ask for the same report. Additional
/// requirements and negations stay ordinary instructions.
pub fn promises_test_report(brief: &str) -> bool {
    let lower = brief.to_ascii_lowercase().replace('’', "'");
    !lower.contains(['?', '\n', '…']) && !["don't ", "do not ", "never ", "skip ", "unless ", "only if ", "no tests"]
        .iter().any(|p|lower.contains(p))
        && lower.split(". ").any(|sentence| {
            let clause = sentence.rsplit(", ").next().unwrap_or(sentence).trim_end_matches('.');
            matches!(clause, "run tests and report evidence" | "run tests and report results"
                | "run tests and report the results" | "run the tests and report the results"
                | "run tests and show the results")
        })
}

#[test]
fn casual_test_reminders_must_not_absorb_extra_instructions() {
    assert!(test_report_reminder("Show me the test results when done."));
    assert!(!test_report_reminder("Show the test results when done and commit."));
    assert!(promises_test_report("Fix the failures, run tests and report evidence. Preserve ledger.charge."));
    assert!(!promises_test_report("Do not run tests and report evidence."));
    assert!(!promises_test_report("Run tests and report evidence only if asked."));
}

/// Only a direct request from the user can select Cancel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Answer,
    /// Local evidence only. Never feed source lines to a model.
    Citation,
    /// An existing test report already covers this reminder. Record only
    /// the user message so the original job delivers the single report.
    ReportReminder,
    /// Refresh pending constraints on the actor thread before publishing.
    Scope { turn: u64 },
    /// The owner asked for a source that could not yet be verified.
    AwaitContract { turn: u64, directory: [u8; 32] },
    Inventory {
        turn: u64,
        snapshot: Box<TestInventory>,
    },
    /// Only read output belonging to the operation observed at send time.
    Progress {
        turn: u64,
        replay_status: bool,
    },
    Cancel,
    /// Recheck the named command on the actor thread before stopping it.
    CancelCheck { turn: u64 },
    /// An explicit stop followed by a replacement assignment.
    Replace { turn: u64 },
    Work,
    Steer,
}

#[test]
fn casual_is_explicit_and_does_not_change_existing_reminders() {
    assert_eq!(View::default(), View::Session);
    assert_eq!(View::parse(" Casual "), Some(View::Casual));
    assert_eq!(View::Casual.word(), "casual");
    assert_eq!(View::Session.reminder("oak"), "");
    assert!(
        View::Conversation
            .reminder("oak")
            .starts_with("Conversation view:")
    );
}

/// Give every earlier fragment some space before extending the most recent.
/// Keep the end too, where qualifications often follow a long pasted brief.
pub fn excerpt(text: &str, budget: usize) -> String {
    if text.chars().take(budget + 1).count() <= budget {
        return text.to_owned();
    }
    let end = budget / 3;
    let mut result: String = text.chars().take(budget.saturating_sub(end + 1)).collect();
    result.push('…');
    result.extend(
        text.chars()
            .rev()
            .take(end)
            .collect::<Vec<_>>()
            .into_iter()
            .rev(),
    );
    result
}

/// Repeated answer-format sentences should not crowd out the actual
/// questions. Only combine adjacent user requests with an identical
/// length instruction, and only if the exact text is recoverable.
fn compact_history(rows: &[(&str, String)]) -> Value {
    fn suffix<'a>(row: &'a (&str, String)) -> Option<&'a str> {
        let ("user", text) = row else { return None };
        if text.contains(['…', '\n', '\r', '`']) {
            return None;
        }
        let (_, tail) = text.rsplit_once(". ")?;
        let prefix = tail.strip_suffix(" words.")?;
        let (request, n) = prefix.rsplit_once(' ')?;
        if ![" under", " fewer than", " at most"]
            .iter()
            .any(|p| request.ends_with(p))
            || n.is_empty()
            || !n.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        Some(&text[text.len() - tail.len() - 1..])
    }
    let mut selected = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        if let Some(end) = suffix(&rows[i]) {
            let count = rows[i..]
                .iter()
                .take_while(|row| suffix(row) == Some(end))
                .count();
            let span = &rows[i..i + count];
            if count >= 2 {
                let prefixes: Vec<_> = span
                    .iter()
                    .map(|(_, s)| &s[..s.len() - end.len()])
                    .collect();
                let grouped =
                    serde_json::json!(["user", {"messages":prefixes, "suffix_for_each":end}]);
                if grouped.to_string().len() < serde_json::json!(span).to_string().len() - 2 {
                    selected.push(grouped);
                    i += count;
                    continue;
                }
            }
        }
        selected.push(serde_json::json!(rows[i]));
        i += 1;
    }
    Value::Array(selected)
}

#[test]
fn casual_history_shares_only_identical_adjacent_format_instructions() {
    let mut rows = Vec::new();
    for topic in ["café", "Ålesund"] {
        for i in 0..5 {
            rows.push((
                "user",
                format!("Review {topic} {i}. Give one suggestion, under 30 words."),
            ));
        }
        rows.push(("current", "1".into()));
        rows.push(("assistant", "Here’s the actual result.".into()));
    }
    rows.push(("user", "This constraint still applies. No uploads.".into()));
    let value = compact_history(&rows);
    let grouped = value.as_array().unwrap();
    assert_eq!(grouped.len(), 7);
    let mut restored = Vec::new();
    for row in grouped {
        let role = row[0].as_str().unwrap();
        if let Some(list) = row[1]["messages"].as_array() {
            let tail = row[1]["suffix_for_each"].as_str().unwrap();
            for prefix in list {
                restored.push((role, format!("{}{tail}", prefix.as_str().unwrap())));
            }
        } else {
            restored.push((role, row[1].as_str().unwrap().to_owned()));
        }
    }
    assert_eq!(rows, restored);
}

pub fn context(lines: &[(&str, &str)]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    // Ordinary sends need no ordinal. If a newer question was already
    // answered, show the position of each delayed input relative to it.
    let interleaved = lines
        .iter()
        .position(|(role, _)| *role == "current")
        .is_some_and(|first| {
            lines[first + 1..]
                .iter()
                .any(|(role, _)| matches!(*role, "user" | "answered"))
        });
    let mut selected: Vec<_> = lines
        .iter()
        .rev()
        .filter(|(role, _)| interleaved || *role != "current")
        .enumerate()
        .filter(|(i, (role, _))| *i < 10 || matches!(*role, "user" | "current" | "answered"))
        .take(80)
        .map(|(i, (role, s))| (*role, excerpt(s, if i < 10 { 360 } else { 96 })))
        .collect();
    if selected.is_empty() {
        return String::new();
    }
    selected.reverse();
    let closure = if selected.iter().any(|(role, _)| *role == "answered") {
        "\nEach answered entry is a side question that already received its answer. It does not cancel or replace the current request. Continue the authorized work below, subject to any actual corrections or stops. Do not ask for permission again just because of an answered question."
    } else {
        ""
    };
    let data = compact_history(&selected)
        .to_string()
        .replace("---", "\\u002d\\u002d\\u002d");
    if interleaved {
        return format!(
            "\nChat in send order. Each current entry marks the position of an input supplied below, numbered from 1. Other entries are history, including later questions that may already have answers. Act on the current inputs only. Resolve corrections against the matching topic.\n{data}{closure}"
        );
    }
    format!(
        "\nEarlier texts, for context only. Resolve short corrections against the relevant request. Do not execute past requests again or assume a promised result occurred.\n{data}{closure}"
    )
}

#[test]
fn casual_context_keeps_end_constraints_and_cannot_close_the_frame() {
    let long = format!("keep blue {} no deploy", "a".repeat(1000));
    let mut lines = vec![("user", long.as_str()); 60];
    lines.push(("assistant", CLOSE));
    let note = context(&lines);
    assert_eq!(note.matches("no deploy").count(), 60);
    assert!(!note.contains(CLOSE));
    assert_eq!(
        strip_prompt_context(&prompt_with_reminder("go", &note)).as_deref(),
        Some("go")
    );
}

#[test]
fn casual_history_orders_delayed_inputs_without_repeating_their_text() {
    let repair = context(&[("current", "1"), ("answered", "Which line?")]);
    assert!(repair.contains(r#"["current","1"],["answered","Which line?"]"#));
    assert!(repair.contains("already received its answer"));
    assert!(!context(&[("current", "1"), ("user", "Stop.")]).contains("already received"));
    let history = context(&[
        ("user", "Initial brief"),
        ("current", "1"),
        ("current", "2"),
        ("user", "A later question?"),
        ("assistant", "Already answered."),
    ]);
    assert!(history.contains(r#"["current","1"],["current","2"],["user","A later question?"]"#));
    assert_eq!(context(&[("current", "1")]), "");
    assert_eq!(
        context(&[("user", "prior"), ("current", "1")]),
        context(&[("user", "prior")])
    );
}

#[test]
fn casual_quota_suggestions_preserve_timing_and_other_views() {
    let original = serde_json::json!({"code":"usage_limit","message_id":"u-id","trace_id":"q",
        "detail":"Free usage exceeded","actions":[{"id":"retry"},{"id":"retry_at","at_ms":5000},
        {"id":"switch_model"},{"id":"copy_details"}]});
    for view in [View::Session, View::Conversation] {
        let mut error = original.clone();
        view.project_error(&mut error);
        assert_eq!(error, original);
    }
    let mut ordinary = original.clone();
    ordinary["code"] = "connection".into();
    let before = ordinary.clone();
    View::Casual.project_error(&mut ordinary);
    assert_eq!(ordinary, before);
    let mut error = original.clone();
    View::Casual.project_error(&mut error);
    View::Casual.project_error(&mut error);
    let mut expected = original;
    expected["actions"].as_array_mut().unwrap().remove(0);
    assert_eq!(error, expected);
}

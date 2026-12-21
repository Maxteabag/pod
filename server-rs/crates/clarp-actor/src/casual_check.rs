//! Split a user's explicit check before an edit or planning request. The provider runs the
//! check. The Host never interprets or executes the command itself.
use super::{Actor, ActorError, read_message_at};

mod implementation;
pub(crate) mod scope;
pub use implementation::implementation_note;
pub(super) use implementation::{accepted_choice, effective};

fn python_check(command: &str) -> bool {
    let Some((interpreter, file)) = command.split_once(' ') else {
        return false;
    };
    matches!(interpreter, "python" | "python3")
        && file.strip_suffix(".py").is_some_and(|script| {
            script.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && script
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        })
}

fn restricted(rest: &str) -> bool {
    [
        "unless ",
        "only if ",
        "before running",
        "do not run",
        "don't run",
        "don’t run",
        "wait for approval",
        "ask me first",
        "without running",
        "do not start",
        "don't start",
        "don’t start",
        "before you run",
        "if approved",
        "planning only",
    ]
    .iter()
    .any(|term| rest.contains(term))
}

pub(super) fn split(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    if text.contains(['\n', '\r']) {
        return None;
    }
    // A user can order an initial check without saying "before editing".
    // Require both an unambiguous command and a separate repair request.
    if lower.starts_with("first run ") {
        let (first, rest) = lower.split_once(". then ")?;
        let command = first
            .strip_prefix("first run ")?
            .strip_suffix(" and let it finish")?;
        if !python_check(command)
            || !["debug ", "repair ", "fix ", "refactor ", "implement "]
                .iter()
                .any(|v| rest.starts_with(v))
            || restricted(rest)
        {
            return None;
        }
        // The existing handoff strips the four-byte "run " prefix.
        return Some((&text[6..=first.len()], &text[first.len() + 2..]));
    }
    if !lower.starts_with("run ") {
        return None;
    }
    // Do not send the implementation or its setup to the provider that
    // is running a prerequisite. A steer may not reach it during a tool.
    for separator in [" first, then ", " first then ", ", then ", " then "] {
        if let Some((check, rest)) = lower.split_once(separator)
            && check.strip_prefix("run ").is_some_and(python_check)
            && ["implement ", "refactor "].iter().any(|verb| {
                rest.strip_prefix(verb)
                    .is_some_and(|task| !task.trim().is_empty())
            })
            && !rest.contains('?')
            && !restricted(rest)
        {
            return Some((&text[..check.len()], &text[check.len() + separator.len()..]));
        }
    }
    if let Some((step, plan)) = lower.split_once(". ")
        && planning(plan)
        && (step.ends_with("and let it finish")
            || step
                .strip_prefix("run ")
                .and_then(|command| command.strip_suffix(" first"))
                .is_some_and(python_check)
                && !restricted(&plan.replace("planning only", "")))
    {
        return Some((&text[..=step.len()], &text[step.len() + 2..]));
    }
    let (first, rest) = lower.split_once(". then ")?;
    if rest.trim().is_empty()
        || ![
            "let it finish before editing",
            "let it finish before making any edits",
        ]
        .iter()
        .any(|end| first.ends_with(end))
    {
        return None;
    }
    Some((&text[..=first.len()], &text[first.len() + 2..]))
}

/// Recover only the plan associated with an explicit prerequisite.
/// The command itself must also match the observed tool.
pub fn checked_plan(brief: &str) -> Option<(&str, &str)> {
    let (_, work) = split(brief)?;
    if !planning(work) {
        return None;
    }
    Some((super::casual_results::requested(brief)?, work))
}

/// The worker can run a separately requested check, then use its
/// findings to plan. Leave conditional or restricted checks intact.
pub(super) fn planning(rest: &str) -> bool {
    let lower = rest.to_ascii_lowercase().replace('’', "'");
    let sentence = lower.split(". ").next().unwrap_or_default();
    let action = sentence.strip_prefix("then ").unwrap_or(sentence);
    lower.contains("planning only")
        && (action.starts_with("plan ")
            || action.starts_with("draft a plan ")
            || (action.starts_with("use ") && action.contains(" to plan ")))
        && ![
            "don't run",
            "do not run",
            "before running",
            "only run",
            "unless ",
            "only if ",
        ]
        .iter()
        .any(|p| lower.contains(p))
}

#[derive(serde::Deserialize)]
struct Flags {
    #[serde(default)]
    _casual_check: bool,
    #[serde(default)]
    _wait_for_turn: bool,
}

impl Actor {
    /// A replacement may revoke the edit while still requiring the
    /// check. Decide against the current owner on the actor thread.
    pub fn casual_preserves_check(&self, message: &super::Message) -> Result<bool, ActorError> {
        if !self.casual_check_active()
            || message.in_call()
            || !message.text_chat
            || message.sender.is_some()
            || !message.origin.is_user()
            || !self
                .turn_settings
                .as_ref()
                .is_some_and(|read| read().chat_view == clarp_kernel::chat_view::View::Casual)
        {
            return Ok(false);
        }
        let Some(live) = self.recorder.agent().live() else {
            return Ok(false);
        };
        let original = self.message_at(live.message_seq())?;
        Ok(original.origin.is_user()
            && original.sender.is_none()
            && !original.in_call()
            && split(&original.text).is_some_and(|(check, edits)| {
                check.to_ascii_lowercase().contains("let it finish")
                    && replaces_edit(edits, &message.text)
            }))
    }

    pub(super) fn checking(&self, seq: u64, text: &str) -> Result<bool, ActorError> {
        Ok(self.recorder.agent().casual_writer().is_none()
            && split(text).is_some()
            && read_message_at::<Flags>(self.recorder.log(), seq)?._casual_check)
    }

    pub(super) fn explicitly_waits(&self, seq: u64) -> Result<bool, ActorError> {
        Ok(read_message_at::<Flags>(self.recorder.log(), seq)?._wait_for_turn)
    }

    /// Scope corrections can wait for this check. A user Stop still cuts it.
    pub fn casual_check_active(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| live.checking && !live.over)
    }
}

/// An explicit switch after a named prerequisite retires only a simple
/// pending edit. Keep conditions, multi-step requests and other prerequisites
/// verbatim if the user's scope is ambiguous.
pub fn after_check_switch<'a>(brief: &str, next: &'a str) -> Option<(&'a str, &'a str)> {
    let (_, work) = split(brief)?;
    let work = work.trim().trim_end_matches('.').to_ascii_lowercase();
    let work = work.strip_prefix("then ").unwrap_or(&work);
    if !["fix ", "refactor ", "repair ", "change ", "implement "]
        .iter()
        .any(|s| work.starts_with(s))
        || work.contains([',', '.', ';', '?', '!', '\n', '\r'])
        || work.split_whitespace().any(|w| {
            matches!(
                w,
                "and"
                    | "if"
                    | "unless"
                    | "only"
                    | "without"
                    | "but"
                    | "before"
                    | "after"
                    | "preserve"
                    | "keep"
            )
        })
    {
        return None;
    }
    let (_, script) = super::casual_results::requested(brief)?.split_once(' ')?;
    let name = script.strip_suffix(".py")?;
    let input = next.trim();
    let lower = input.to_ascii_lowercase();
    let words = lower.strip_prefix("please ").unwrap_or(&lower);
    let (target, task) = words
        .strip_prefix("let ")?
        .split_once(" finish, then switch to fixing ")?;
    if target != "it" && target.strip_prefix("the ") != Some(name) {
        return None;
    }
    let file = super::casual_results::file_scope(input)?;
    let (object, _) = task.split_once(" instead. only edit ")?;
    if object.is_empty()
        || object.len() > 72
        || !object
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -_".contains(&b))
        || object
            .split_whitespace()
            .any(|w| matches!(w, "unless" | "if" | "after" | "and" | "not" | "without"))
    {
        return None;
    }
    let start = input.len() - task.len();
    Some((input.get(start..start + object.len())?, file))
}

#[test]
fn casual_explicit_switch_preserves_the_named_prerequisite() {
    let brief = "Run python3 replay.py first then refactor tax calculation.";
    let next =
        "Let the replay finish, then switch to fixing the API client instead. Only edit Client.rs.";
    assert_eq!(
        after_check_switch(brief, next),
        Some(("the API client", "Client.rs"))
    );
    assert!(after_check_switch("Run python3 sync.py first then refactor tax.", next).is_none());
    assert!(
        after_check_switch(
            "Run python3 replay.py first then refactor tax and keep receipts.",
            next
        )
        .is_none()
    );
    for invalid in [
        "Let the replay finish, then switch to fixing tax if approved instead. Only edit Client.rs.",
        "Stop the replay, then switch to fixing the API client instead. Only edit Client.rs.",
        "Let it finish, then switch to fixing the API client instead. Only edit ../Client.rs.",
    ] {
        assert!(after_check_switch(brief, invalid).is_none());
    }
}

/// Only an unambiguous edit correction. A cancellation or explicit
/// direction to bypass the check must retain its normal behavior.
fn replaces_edit(edits: &str, text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let Some((subject, replacement)) = lower
        .strip_prefix("actually ")
        .unwrap_or(&lower)
        .strip_prefix("leave ")
        .and_then(|s| s.split_once(" alone. only "))
    else {
        return false;
    };
    let task = edits.split_once(", ").map_or(edits, |(first, _)| first);
    let task = task.to_ascii_lowercase();
    let task = task.strip_prefix("then ").unwrap_or(&task);
    let edit = |s: &str| {
        ["fix ", "change ", "edit ", "repair ", "refactor "]
            .iter()
            .any(|verb| s.starts_with(verb))
    };
    edit(task)
        && edit(replacement)
        && !subject.is_empty()
        && subject
            .split_whitespace()
            .all(|word| word.chars().all(char::is_alphanumeric))
        && format!(" {task} ").contains(&format!(" {subject} "))
        && !lower.contains(['?', '\n', '\r', ';'])
        && !replacement.split(|c: char| !c.is_alphanumeric()).any(|s| {
            matches!(
                s,
                "abort"
                    | "stop"
                    | "cancel"
                    | "skip"
                    | "interrupt"
                    | "now"
                    | "immediately"
                    | "unless"
                    | "if"
                    | "bypass"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn casual_refactor_is_not_authorized_in_the_first_check() {
        let request = "Run python3 measure.py first then refactor the converter.";
        assert_eq!(
            split(request),
            Some(("Run python3 measure.py", "refactor the converter."))
        );
        for input in [
            "Run python3 measure.py first then refactor the converter only if approved.",
            "Run python3 measure.py first then refactor the converter?",
            "Run python3 measure.py; save first then refactor the converter.",
        ] {
            assert!(split(input).is_none());
        }
    }

    #[test]
    fn casual_replacement_respects_check_and_retires_only_the_old_edit() {
        let old = "Then fix rounding in totals.py, run the tests and summarize.";
        let new = "Actually leave rounding alone. Only fix expiry in auth.py.";
        assert!(super::replaces_edit(old, new));
        let m = super::super::Message {
            text: new.into(),
            text_chat: true,
            ..Default::default()
        };
        let active = super::effective(old, [&m].into_iter());
        assert!(!active.contains("totals.py"));
        assert!(active.contains("run the tests and summarize"));
        for correction in [
            "Leave rounding alone. Only fix expiry now.",
            "Leave rounding alone. Only fix expiry. Stop the check.",
            "Leave rounding alone. Only fix expiry if approved.",
            "Leave something else alone. Only fix expiry.",
            "Stop the check and edit auth.py.",
        ] {
            assert!(!super::replaces_edit(old, correction), "{correction}");
        }
    }

    #[test]
    fn casual_ordered_python_repair_defers_edits_until_the_check_finishes() {
        assert_eq!(
            split("First run python3 Check.py and let it finish. Then debug Δ."),
            Some(("run python3 Check.py and let it finish.", "Then debug Δ."))
        );
        for input in [
            "First run python3 a.py. Then debug it.",
            "First run python3 a.py && rm x and let it finish. Then fix it.",
            "First run python3 a.py and let it finish. Then explain the results.",
            "First run python3 a.py and let it finish. Then fix it. Don't run before approval.",
            "First run python3 a.py and let it finish. Then fix it only if I confirm.",
        ] {
            assert!(split(input).is_none(), "{input}");
        }
    }

    #[test]
    fn casual_planning_accepts_an_ordered_script_without_an_edit_request() {
        assert_eq!(
            split("Run python3 Check.py first. Plan the warehouse move. Planning only."),
            Some((
                "Run python3 Check.py first.",
                "Plan the warehouse move. Planning only."
            ))
        );
        for text in [
            "Run python3 check.py first. Plan the move. Planning only. Wait for approval.",
            "Run python3 check.py first. Plan the move. Planning only. Do not run yet.",
            "Run python3 check.py first. Plan the move and deploy.",
            "Run python3 check.py && deploy first. Plan the move. Planning only.",
        ] {
            assert!(split(text).is_none(), "{text}");
        }
    }

    #[test]
    fn casual_check_preserves_unicode_and_requires_an_explicit_boundary() {
        assert_eq!(
            split("Run café and let it finish before editing. Then fix Δ."),
            Some(("Run café and let it finish before editing.", "Then fix Δ."))
        );
        assert!(split("Run tests. Then edit this file.").is_none());
        assert_eq!(
            split("Run tests and let it finish. Use results to plan the migration. Planning only."),
            Some((
                "Run tests and let it finish.",
                "Use results to plan the migration. Planning only."
            ))
        );
        assert!(
            split(
                "Run tests and let it finish. Plan a rollout. Planning only. Don't run anything."
            )
            .is_none()
        );
        assert!(split("Run tests and let it finish. Plan a rollout and launch it.").is_none());
        assert!(split("Run tests and let it finish before editing.").is_none());
        assert!(
            split("Run tests and let it finish before making any edits. Then patch.").is_some()
        );
    }
}

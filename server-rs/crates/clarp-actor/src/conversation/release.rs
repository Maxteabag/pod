//! Put an evidenced release decision and remedy before a lengthy diagnostic.
//! Preserve the provider response in the journal and in the other views.
mod payment;

use crate::Message;
use clarp_kernel::conversation::{ToolCall, ToolStatus};

pub(crate) const GUIDANCE: &str = "\nKeep the release decision, observed blocker or uncertainty and one concrete safe recovery action together in the opening paragraph. Identify who can resolve the blocker and what to verify. Put requested evidence afterward. Skip hypothetical fixes and unrelated test audits. A failed import only establishes what happened in the checked environment. Distinguish imports from documentation references. Never infer a successful integration from an import. Install an approved payment adapter only in an isolated test environment. Keep production unchanged. Confirm the vendor sandbox endpoint, test credentials and test payment data before any verification. If any are unavailable, keep capture blocked.";

pub(crate) fn requested(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "can we ship",
        "safe to ship",
        "ready to ship",
        "can we release",
        "can we deploy",
        "ready to deploy",
        "safe to deploy",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    script: String,
    module: Option<String>,
}

impl Check {
    pub(crate) fn new(message: &Message) -> Option<Self> {
        if !message.text_chat
            || !message
                .text
                .trim_start()
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("run "))
            || !message.origin.is_user()
            || message.in_call()
            || message.sender.is_some()
        {
            return None;
        }
        let text = message.text.split('<').next()?;
        let (first, rest) = text.trim().split_once(". ")?;
        if !requested(rest) {
            return None;
        }
        let (_, command) = first
            .split_once(' ')
            .filter(|(verb, _)| verb.eq_ignore_ascii_case("run"))?;
        let script = command.trim_matches('`');
        let (_, file) = script
            .split_once(' ')
            .filter(|(program, _)| matches!(*program, "python" | "python3"))?;
        if file.len() > 90
            || !file.ends_with(".py")
            || file.starts_with(['.', '-'])
            || !file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
        Some(Self {
            script: script.to_owned(),
            module: None,
        })
    }

    /// The caller has matched the original owner turn. A subsequent start
    /// or success of that same command invalidates an earlier failure.
    pub(crate) fn observe(&mut self, call: &ToolCall) {
        if !matches!(
            call.name.to_ascii_lowercase().as_str(),
            "bash" | "shell" | "exec_command" | "command_execution" | "terminal"
        ) || call
            .input
            .get("command")
            .or_else(|| call.input.get("cmd"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            != Some(self.script.as_str())
        {
            return;
        }
        self.module = None;
        if call.status != ToolStatus::Error || call.ended_at_ms.is_none() {
            return;
        }
        self.module = call
            .output
            .as_deref()
            .and_then(missing_module)
            .map(str::to_owned);
    }

    pub(crate) fn present(&self, text: &mut String) {
        // A sandbox requirement belongs to the recovery action even if
        // the provider never supplied a verifiable diagnostic. A new
        // diagnosis, in contrast, requires the matching command result.
        let is_payment = self.script.contains("payment")
            || self
                .module
                .as_ref()
                .is_some_and(|name| name.contains("payment"));
        if is_payment {
            payment::qualify(text);
        }
        let Some(module) = &self.module else { return };
        let error = format!("ModuleNotFoundError: No module named '{module}'");
        // The first diagnostic can follow the decision on the same line.
        // Conflicting import evidence cannot support a new release summary.
        if text.contains("ModuleNotFoundError:") {
            let body = delayed_hold(text).unwrap_or(text);
            if !body.lines().any(|line| line.trim() == error)
                || body
                    .lines()
                    .any(|line| line.contains("ModuleNotFoundError:") && line.trim() != error)
            {
                return;
            }
        }
        let Some(details) = delayed_hold(text) else {
            return;
        };
        if !details.lines().any(|line| line.trim() == error) {
            return;
        }
        let action = if is_payment {
            "Ask the vendor for the approved adapter. Use an isolated test environment connected to the vendor sandbox with test credentials and test payment data."
        } else {
            "Ask the vendor for the supported package and verify the integration in a sandbox before shipping."
        };
        *text = format!(
            "**Hold the release.** `{}` couldn’t import `{module}` here. {action}\n\n**Details**\n\n{details}",
            self.script
        );
    }
}

fn missing_module(output: &str) -> Option<&str> {
    let name = output
        .trim_end()
        .lines()
        .next_back()?
        .trim()
        .strip_prefix("ModuleNotFoundError: No module named '")?
        .strip_suffix('\'')?;
    (name.len() <= 80
        && name.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }))
    .then_some(name)
}

fn delayed_hold(text: &str) -> Option<&str> {
    let (lead, details) = text.trim_start().split_once('.')?;
    let lead = lead
        .trim_matches('*')
        .to_ascii_lowercase()
        .replace('’', "'");
    if !matches!(
        lead.as_str(),
        "no, we can't ship"
            | "no, we cannot ship"
            | "no, we can't ship yet"
            | "no, we cannot ship yet"
            | "hold the release"
            | "don't ship"
    ) {
        return None;
    }
    let details = details.strip_prefix("**").unwrap_or(details).trim_start();
    let (before, action) = details.split_once("**Safest next step")?;
    let action = action
        .trim_start_matches([':', '*', ' ', '\n', '-', '1', '.'])
        .to_ascii_lowercase();
    (before.split_whitespace().take(40).count() == 40
        && (action.starts_with("ask the vendor")
            || action.starts_with("get the real ")
            || action.starts_with("leave the code alone and get the real"))
        && action
            .split_whitespace()
            .take(25)
            .any(|word| word.trim_end_matches(['.', ',', ':', '*']) == "vendor"))
    .then_some(details)
}

#[test]
fn casual_release_requires_current_matching_import_failure() {
    let message = Message {
        text: "Run python3 sync.py. Can we ship?".into(),
        text_chat: true,
        ..Default::default()
    };
    let mut check = Check::new(&message).unwrap();
    let error = "ModuleNotFoundError: No module named 'sync_adapter'";
    let mut call = ToolCall {
        name: "Bash".into(),
        input: serde_json::json!({"command":"python3 sync.py"}),
        output: Some(error.into()),
        ended_at_ms: Some(5),
        status: ToolStatus::Error,
        ..Default::default()
    };
    let answer = format!(
        "No, we can’t ship. {error}\n{}\n**Safest next step:** ask the vendor for a supported package.",
        "Evidence. ".repeat(42)
    );
    let render = |check: &Check, answer: &str| {
        let mut s = answer.to_owned();
        check.present(&mut s);
        s
    };
    assert_eq!(render(&check, &answer), answer);
    check.observe(&call);
    let concise = render(&check, &answer);
    assert!(
        concise.starts_with("**Hold the release.**")
            && concise.contains("sync_adapter")
            && concise.contains("**Details**")
    );
    for changed in [
        answer.replace("can’t", "can"),
        answer.replace("ask the vendor", "don't ask the vendor"),
        answer.replace("sync_adapter", "other"),
        format!("{answer}\nModuleNotFoundError: No module named 'other'"),
    ] {
        assert_eq!(render(&check, &changed), changed);
    }
    for status in [ToolStatus::Running, ToolStatus::Ok, ToolStatus::Interrupted] {
        call.status = ToolStatus::Error;
        check.observe(&call);
        call.status = status;
        check.observe(&call);
        assert_eq!(render(&check, &answer), answer);
    }
}

#[test]
fn casual_payment_recovery_does_not_need_a_diagnosis_to_require_sandbox() {
    let request = Message {
        text: "Run python3 payment.py. Can we ship?".into(),
        text_chat: true,
        ..Default::default()
    };
    let check = Check::new(&request).unwrap();
    let mut text = "Once installed, call `capture(50)` and check for a real result.".to_owned();
    check.present(&mut text);
    assert!(text.contains("vendor sandbox with test credentials and test payment data"));
    assert!(!text.contains("capture(50)") && !text.contains("import"));
}

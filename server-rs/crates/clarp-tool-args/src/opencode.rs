use std::ffi::{OsStr, OsString};

use serde_json::{Value, json};

/// What every OpenCode process is started with, so that opening a project does not hang it.
///
/// The first time OpenCode 1.x opens a project it installs its own plugin package
/// (`@opencode-ai/plugin`) into its configuration folder, with npm's installer inside its own
/// process. npm then audits what it installed. OpenCode publishes many thousands of versions of
/// that package and of the one it depends on, and the audit compares them on the one thread that
/// also runs the turn and sends the heartbeat: a full core and gigabytes of memory for minutes,
/// and no more events (measured on 1.18.33, 27 Dec 2026). A server ended meanwhile leaves the
/// install unfinished, so the next one begins it again.
///
/// The install itself is unchanged. What an agent runs inherits this: its own `npm install`
/// prints no audit summary, and `npm audit` works as always. A user who set the option
/// themselves, either way, keeps what they set (`None`).
pub fn without_audit() -> Option<(&'static str, &'static str)> {
    unless_set(std::env::vars_os().map(|(name, _)| name))
}

fn unless_set(mut names: impl Iterator<Item = OsString>) -> Option<(&'static str, &'static str)> {
    const AUDIT: &str = "npm_config_audit";
    // npm reads its variables in any case.
    let set = names.any(|name| OsStr::eq_ignore_ascii_case(&name, AUDIT));
    (!set).then_some((AUDIT, "false"))
}

/// The arguments after the executable for a run or a single routing question.
pub fn command(session: &str, model: &str, effort: &str, thinking: bool) -> Vec<String> {
    let mut args = ["run", "--format", "json", "--auto"]
        .map(String::from)
        .to_vec();
    if thinking {
        args.push("--thinking".into());
    }
    for (flag, value) in [
        ("--model", model),
        ("--variant", effort),
        ("--session", session),
    ] {
        if !value.is_empty() {
            args.extend([flag.to_owned(), value.to_owned()]);
        }
    }
    args
}

pub fn model_pair(model: &str) -> Option<Value> {
    let (provider, model) = model.split_once('/')?;
    (!provider.is_empty() && !model.is_empty())
        .then(|| json!({"providerID": provider, "modelID": model}))
}

/// Whether an assistant message's `info` is OpenCode's own compaction: the summary of the
/// conversation it writes for itself when it compacts its context (`session/compaction.ts`:
/// `mode` and `agent` `compaction`, `summary: true`). It is no answer to anyone: no reply of the
/// turn, and no reading of a message the turn was given (issue 874).
pub fn compaction(info: &Value) -> bool {
    info["role"] == "assistant"
        && (info["summary"] == true
            || info["mode"] == "compaction"
            || info["agent"] == "compaction")
}

/// A retry OpenCode announces (`session.status` of type `retry`) that no retry gets past: the
/// provider refused the account itself (a free tier's limit, credits, a plan to buy), so OpenCode
/// would retry without end. Answers the provider's words. A retry of a passing trouble (a rate
/// limit, an overloaded provider) is none: OpenCode's own retry gets past it.
///
/// OpenCode 1.18 says such a refusal with an `action` for the user (`free_tier_limit`, measured
/// for issue 721); its words name the usage, the credits or what to subscribe to.
pub fn refused(status: &Value) -> Option<String> {
    if status["type"] != "retry" {
        return None;
    }
    let message = status["message"].as_str().unwrap_or("").trim();
    let lower = message.to_lowercase();
    let about_the_account = [
        "usage",
        "quota",
        "credit",
        "subscribe",
        "billing",
        "payment",
    ]
    .iter()
    .any(|word| lower.contains(word));
    if !status["action"].is_object() && !about_the_account {
        return None;
    }
    let said = if message.is_empty() {
        status["action"]["title"].as_str().unwrap_or("").trim()
    } else {
        message
    };
    Some(if said.is_empty() {
        "OpenCode's provider refused the turn".to_string()
    } else {
        said.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audit_is_off_unless_the_user_said_something_of_it() {
        let with = |names: &[&str]| unless_set(names.iter().map(OsString::from));
        assert_eq!(
            with(&["PATH", "npm_config_registry"]),
            Some(("npm_config_audit", "false"))
        );
        assert_eq!(with(&["PATH", "npm_config_audit"]), None);
        assert_eq!(with(&["NPM_CONFIG_AUDIT"]), None);
    }
}

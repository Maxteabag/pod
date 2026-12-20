//! A failed check can still contain evidence. Read it from the failed
//! turn, never the latest conversation or a different question's output.
use crate::fleet::Member;
use clarp_actor::conversation::{Page, Which};
use clarp_kernel::conversation::{Entry, Notice, ToolCall, ToolStatus};
use serde_json::Value;

fn missing_module(output: &str) -> Option<&str> {
    let line = output.lines().rev().find(|line| !line.trim().is_empty())?;
    let module = line
        .trim()
        .strip_prefix("ModuleNotFoundError: No module named '")?
        .strip_suffix('\'')?;
    (module.len() <= 80
        && module
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')))
    .then_some(module)
}

fn command(tool: &ToolCall) -> Option<&str> {
    if !matches!(
        tool.name.to_ascii_lowercase().as_str(),
        "bash" | "shell" | "exec_command" | "command_execution" | "terminal"
    ) {
        return None;
    }
    let cmd = tool
        .input
        .get("command")
        .or_else(|| tool.input.get("cmd"))?
        .as_str()?
        .trim();
    let mut words = cmd.split_ascii_whitespace();
    if !matches!(words.next()?, "python" | "python3") {
        return None;
    }
    let file = words.next()?;
    (words.next().is_none()
        && file.ends_with(".py")
        && file.len() <= 90
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-. ".contains(&b)))
    .then_some(cmd)
}

fn finding<'a>(page: &'a Page, turn: u64, question: &str) -> Option<&'a str> {
    let mut last = None;
    for row in &page.entries {
        if row.coordination.is_some() || row.live {
            continue;
        }
        let single = match &row.entry {
            Entry::Tool(t) => Some(t),
            _ => None,
        };
        for call in row.tools.iter().chain(single) {
            if call.turn != turn || !call.origin.is_user() {
                continue;
            }
            let Some(cmd) = command(call) else { continue };
            if !question.match_indices(cmd).any(|(i, _)| {
                let delim = |ch: char| {
                    ch.is_whitespace()
                        || matches!(ch, '`' | '“' | '”' | '"' | '?' | '!' | ',' | ';')
                };
                let prefix = &question[..i];
                let suffix = &question[i + cmd.len()..];
                prefix.chars().next_back().is_none_or(delim)
                    && suffix
                        .strip_prefix('.')
                        .unwrap_or(suffix)
                        .chars()
                        .next()
                        .is_none_or(delim)
            }) {
                continue;
            }
            // A later successful or incomplete attempt invalidates the
            // earlier diagnosis. A command name alone proves no result.
            last = match call.status {
                ToolStatus::Error => call.output.as_deref().and_then(missing_module),
                _ => None,
            };
        }
    }
    last
}

fn message(question: &str, module: Option<&str>, kind: Option<&str>, detail: &str) -> String {
    let lower = question.to_lowercase();
    let release = [
        "can we ship",
        "safe to ship",
        "ready to ship",
        "can we release",
        "can we deploy",
        "safe to deploy",
    ]
    .iter()
    .any(|s| lower.contains(s));
    let subject = clarp_kernel::chat_view::excerpt(question.trim(), 220);
    let mut text = if release {
        format!("Hold the release. Readiness is unverified.\n\nYou asked “{subject}”")
    } else if subject.is_empty() {
        "I couldn't finish the check.".to_owned()
    } else {
        format!("I couldn't finish checking “{subject}”")
    };
    if let Some(module) = module {
        text.push_str(&format!(
            "\n\nPython reported that `{module}` is missing in this environment. "
        ));
        if lower.contains("payment") {
            text.push_str("No payment outcome was verified. ");
        }
        text.push_str("Verify with the supplier which package provides it, then restore the approved version in a test environment.");
    } else if lower.contains("payment") {
        text.push_str("\n\nI couldn't confirm a payment result or identify the blocker. Before retrying, check whether any request went through.");
    } else if release {
        text.push_str("\n\nThe reason is still unconfirmed.");
    }
    if kind == Some(clarp_kernel::failures::USAGE_LIMIT) {
        text.push_str("\n\nI've reached the usage limit. I can resume the check when it resets.");
    } else {
        // A request deadline says nothing about whether a payment ran.
        text.push_str("\n\n");
        if kind == Some(clarp_kernel::failures::TIMEOUT)
            || detail
                .trim()
                .eq_ignore_ascii_case("the timeout of the request was reached")
        {
            text.push_str("My request timed out. ");
        }
        text.push_str("I can resume from the last confirmed step without making changes.");
    }
    text
}

pub(super) async fn project(member: &Member, page: &Page, rows: &mut [Value]) {
    let indexed: std::collections::HashMap<_, _> = page
        .entries
        .iter()
        .map(|entry| (entry.entry.id(), entry))
        .collect();
    for row in rows.iter_mut().filter(|row| row["origin"] == "system") {
        let Some(marker) = row["id"].as_str().and_then(|id| indexed.get(id)) else {
            continue;
        };
        let Entry::Notice(notice) = &marker.entry else {
            continue;
        };
        if notice.code != Notice::TURN_FAILED || marker.coordination.is_some() {
            continue;
        }
        let Some(id) = notice.id.strip_prefix("marker-u-") else {
            continue;
        };
        let Some(turn) = notice.turn else { continue };
        let Some(trace) = notice.trace_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if row["trace_id"] != trace {
            continue;
        }
        let key = format!("u-{id}");
        let fetched;
        let original = if let Some(existing) = indexed.get(key.as_str()) {
            *existing
        } else {
            let Ok(Some(stored)) = member.agent.row(key).await else {
                continue;
            };
            fetched = stored;
            &fetched
        };
        if original.coordination.is_some() || original.turn_number != Some(turn) {
            continue;
        }
        let Entry::Message(asked) = &original.entry else {
            continue;
        };
        if !asked.origin.is_user()
            || asked.sender.is_some()
            || asked.trace_id.as_deref() != Some(trace)
        {
            continue;
        }
        let question = clarp_speech::markup::strip_hidden_blocks(&asked.text);
        let history = if question.contains("python") {
            member
                .agent
                .before(
                    notice.id.clone(),
                    64,
                    Which::chat(false).hide_coordination(),
                )
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let module = history.as_ref().and_then(|p| finding(p, turn, &question));
        row["text"] = message(
            &question,
            module,
            notice.kind.as_deref(),
            row["error"]["detail"].as_str().unwrap_or_default(),
        )
        .into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_actor::conversation::Versioned;
    use serde_json::json;

    #[test]
    fn casual_release_failure_needs_matching_tool_output() {
        let request = "Run python3 transfer.py. Can we ship? No changes.";
        let mut page = Page::default();
        let failed = ToolCall {
            name: "Bash".into(),
            turn: 2,
            status: ToolStatus::Error,
            input: json!({"command":"python3 transfer.py"}),
            output: Some("ModuleNotFoundError: No module named 'provider_sdk'".into()),
            ..Default::default()
        };
        page.entries
            .push(Versioned::of(Entry::Tool(failed.clone()), 1, 0));
        assert_eq!(finding(&page, 2, request), Some("provider_sdk"));
        assert!(finding(&page, 3, request).is_none());
        assert!(finding(&page, 2, "Run python3 other.py").is_none());
        assert!(finding(&page, 2, "Run python3 transfer.py.backup").is_none());
        page.entries[0].coordination = Some("private".into());
        assert!(finding(&page, 2, request).is_none());
        page.entries[0].coordination = None;
        page.entries.push(Versioned::of(
            Entry::Tool(ToolCall {
                status: ToolStatus::Ok,
                ..failed
            }),
            2,
            0,
        ));
        assert!(finding(&page, 2, request).is_none());
        assert!(missing_module("ModuleNotFoundError: No module named 'secret: value'").is_none());
        let text = message(request, None, Some("usage_limit"), "");
        assert!(
            text.contains(request)
                && text.contains("Hold the release")
                && text.contains("when it resets")
        );
        let timeout = message(
            "Run python3 payment.py. Can we ship?",
            None,
            Some("unknown"),
            "the timeout of the request was reached",
        );
        assert!(
            timeout.contains("My request timed out.")
                && timeout.contains("couldn't confirm a payment result")
        );
        assert!(!timeout.contains("payment_adapter"));
        assert!(!text.contains("provider_sdk"));
    }
}

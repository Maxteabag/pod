//! A failed check can still contain evidence. Read it from the failed
//! turn, never the latest conversation or a different question's output.
mod checks;
mod plan;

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

fn finding<'a>(page: &'a Page, turn: u64, trace: &str, question: &str) -> Option<&'a str> {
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
            if call.turn != turn
                || !call.origin.is_user()
                || call.trace_id.as_deref().is_some_and(|id| id != trace)
            {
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

// A reply may settle at the same revision as a later failure. Only a
// visible answer for this request can shorten the warning. Never use an
// acknowledgment, a tool preamble or an adjacent conversation as evidence.
fn earlier_reply<'a>(page: &'a Page, turn: u64, trace: &str) -> Option<&'a str> {
    page.entries.iter().rev().find_map(|row| {
        if row.coordination.is_some() || row.live || row.commentary {
            return None;
        }
        let Entry::Reply(reply) = &row.entry else {
            return None;
        };
        (reply.turn == turn
            && reply.origin.is_user()
            && reply.trace_id.as_deref() == Some(trace)
            && row.session_rows.is_some()
            && !clarp_actor::conversation::casual_announcement(&reply.text)
            && !reply.text.trim().is_empty())
        .then_some(reply.text.as_str())
    })
}

// A short reference should identify the request even when the user reads
// just the failure row. Never infer a file, result or cause from a topic.
fn request_name(question: &str) -> Option<String> {
    if let Some(name) = super::source::citation_module(question)
        && super::chatter::clean(&name)
    {
        return Some(format!("the {name} line lookup"));
    }
    if super::contract::asks(question) {
        return Some("the revision and rounding check".into());
    }
    if super::asks_batch(question) {
        return Some("the latest batch update".into());
    }
    let words: Vec<_> = question
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .collect();
    if !words.iter().any(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "debug" | "fix" | "repair"
        )
    }) {
        return None;
    }
    let mut candidates = words.windows(2).filter_map(|pair| {
        let name = pair[0];
        (matches!(
            pair[1].to_ascii_lowercase().as_str(),
            "service" | "module" | "app" | "component" | "project"
        ) && !matches!(
            name.to_ascii_lowercase().as_str(),
            "a" | "an" | "the" | "all" | "this" | "that" | "my" | "your" | "our" | "each" | "every"
        ) && name.len() <= 40
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            && super::chatter::clean(name))
        .then_some(name)
    });
    let first = candidates.next()?;
    candidates
        .all(|other| first.eq_ignore_ascii_case(other))
        .then(|| format!("the {first} repair"))
}

const PAYMENT_CHECK: &str = "Keep production unchanged. Before verifying capture, confirm an isolated test environment connected to the vendor sandbox with test credentials and test payment data. Otherwise keep capture blocked.";

fn unfinished(question: &str, answer: &str, module: Option<&str>) -> String {
    let mut text = request_name(question).map_or_else(
        || "Verification is unfinished.".to_owned(),
        |name| format!("Verification is unfinished for {name}."),
    );
    if let Some(name) = module {
        if answer
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|s| s == name)
        {
            text.push_str(" I confirmed the import error.");
        } else {
            text.push_str(&format!(" Python reported that `{name}` is missing."));
        }
    } else {
        text.push_str(" Treat the earlier answer as preliminary.");
    }
    if question.to_lowercase().contains("payment") {
        text.push_str(
            " The payment outcome is unverified. Check for any prior transaction first. ",
        );
        text.push_str(PAYMENT_CHECK);
    }
    text
}

// Keep short requests intact. For longer ones, stop before the next
// word rather than splicing together unrelated parts of the request.
fn subject(text: &str) -> String {
    let text = text.trim();
    if text.chars().take(81).count() <= 80 {
        return text.to_owned();
    }
    let mut words = Vec::new();
    let mut size = 0;
    for word in text.split_whitespace() {
        size += word.chars().count() + 1;
        if size > 70 {
            break;
        }
        words.push(word);
    }
    if words.is_empty() {
        String::new()
    } else {
        format!("{}…", words.join(" "))
    }
}

// A filename identifies the request even if the failure happened before
// any edit. Do not quote an entire brief or imply an edit already happened.
fn single_file(question: &str) -> Option<&str> {
    let mut files = question
        .split_whitespace()
        .map(|s| {
            s.trim_start_matches('`')
                .trim_end_matches(['`', '.', ',', ';', ':', '!', '?'])
        })
        .filter(|word| {
            let Some((stem, extension)) = word.rsplit_once('.') else {
                return false;
            };
            !stem.is_empty()
                && word.len() <= 80
                && matches!(extension, "py" | "ts" | "js" | "rs" | "go" | "swift" | "kt")
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                && super::chatter::clean(word)
        });
    let first = files.next()?;
    files.all(|other| other == first).then_some(first)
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
    if kind == Some(clarp_kernel::failures::AUTH)
        && !release
        && module.is_none()
        && !lower.contains("payment")
    {
        return "Verification is unfinished. I can pick up from the last confirmed step."
            .to_owned();
    }
    if kind == Some(clarp_kernel::failures::USAGE_LIMIT)
        && !release
        && module.is_none()
        && !lower.contains("payment")
        && let Some(plan) = super::topics::plan_subject(question)
    {
        return format!(
            "I've reached the usage limit. I can resume the {plan} plan when it resets."
        );
    }
    if !release
        && !lower.contains("payment")
        && module.is_none()
        && let Some(name) = request_name(question)
    {
        if kind == Some(clarp_kernel::failures::USAGE_LIMIT) {
            return format!("I've reached the usage limit. I can resume {name} when it resets.");
        }
        let cause = if kind == Some(clarp_kernel::failures::TIMEOUT)
            || detail
                .trim()
                .eq_ignore_ascii_case("the timeout of the request was reached")
        {
            "My request timed out. "
        } else {
            ""
        };
        return format!(
            "{cause}I couldn't finish {name}. I can check where it stopped and resume."
        );
    }
    if kind == Some(clarp_kernel::failures::USAGE_LIMIT)
        && !release
        && !lower.contains("payment")
        && module.is_none()
        && lower.split_whitespace().any(|w| w == "commit")
        && let Some(file) = single_file(question)
    {
        return format!(
            "I've reached the usage limit. When it resets, I can check `{file}` for existing changes before continuing."
        );
    }
    let subject = if (release || lower.contains("payment")) && question.chars().count() <= 160 {
        question.trim().to_owned()
    } else {
        subject(question)
    };
    if lower.contains("payment") {
        let hold = if release {
            "Hold the release. Readiness is unverified. "
        } else {
            ""
        };
        let status = if let Some(module) = module {
            format!(
                "Python reported that `{module}` is missing here. No payment outcome was verified. Ask the supplier for the approved package."
            )
        } else {
            "I couldn't confirm a payment result or identify the blocker. Check whether any request went through first.".to_owned()
        };
        let mut text = format!("{hold}{status} {PAYMENT_CHECK}");
        if !subject.is_empty() {
            text.push_str(&format!("\n\nYou asked “{subject}”"));
        }
        return with_recovery(text, kind, detail);
    }
    let mut text = if release {
        format!("Hold the release. Readiness is unverified.\n\nYou asked “{subject}”")
    } else if subject.is_empty() {
        "I couldn't finish the check.".to_owned()
    } else {
        format!("I couldn't finish checking “{subject}”.")
    };
    if let Some(module) = module {
        text.push_str(&format!(
            "\n\nPython reported that `{module}` is missing in this environment. "
        ));
        text.push_str("Verify with the supplier which package provides it, then restore the approved version in a test environment.");
    } else if release {
        text.push_str("\n\nThe reason is still unconfirmed.");
    }
    with_recovery(text, kind, detail)
}

fn with_recovery(mut text: String, kind: Option<&str>, detail: &str) -> String {
    if kind == Some(clarp_kernel::failures::USAGE_LIMIT) {
        return format!(
            "I've reached the usage limit. {text}\n\nI can resume the check when it resets."
        );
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

// A failed sign-in does not undo earlier writes. Name only a completed
// owner write on this trace, without exposing tool input or absolute paths.
fn last_write<'a>(
    page: &'a Page,
    turn: u64,
    trace: &str,
    cwd: &std::path::Path,
) -> Option<&'a str> {
    page.entries
        .iter()
        .filter(|row| !row.live && row.coordination.is_none())
        .flat_map(|row| {
            row.tools.iter().chain(match &row.entry {
                Entry::Tool(call) => Some(call),
                _ => None,
            })
        })
        .filter(|call| {
            call.turn == turn
                && call.trace_id.as_deref() == Some(trace)
                && call.origin.is_user()
                && call.status == ToolStatus::Ok
                && matches!(call.name.as_str(), "Write" | "Edit" | "MultiEdit")
        })
        .filter_map(|call| {
            let end = call.ended_at_ms.filter(|end| *end >= call.started_at_ms)?;
            let path = std::path::Path::new(call.input["file_path"].as_str()?);
            let relative = if path.is_absolute() {
                path.strip_prefix(cwd).ok()?
            } else {
                path
            };
            let name = relative.to_str()?;
            (!name.is_empty()
                && name.len() <= 120
                && name
                    .split('/')
                    .all(|part| !part.is_empty() && !part.starts_with('.'))
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
                && super::chatter::clean(name))
            .then_some((end, name))
        })
        .max_by_key(|(end, _)| *end)
        .map(|(_, name)| name)
}

fn sign_in_notice(path: Option<&str>, reason: &str) -> String {
    let write = path
        .map(|name| format!("I wrote `{name}`. "))
        .unwrap_or_default();
    let cause = if reason.to_ascii_lowercase().contains("sign-in expired") {
        "Sign-in expired."
    } else {
        "Sign-in failed."
    };
    format!("{write}{cause} Sign in again to continue. ")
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
        let planning = clarp_actor::checked_plan(&question).is_some();
        let view = Which::chat(false).hide_coordination();
        let history = member
            .agent
            .before(
                notice.id.clone(),
                if planning { 96 } else { 64 },
                if planning { view.by_send() } else { view },
            )
            .await
            .ok()
            .flatten()
            .filter(|p| p.begins_after == page.begins_after);
        let module = history
            .as_ref()
            .and_then(|p| finding(p, turn, trace, &question));
        let kind = if row["error"]["code"] == clarp_kernel::failures::USAGE_LIMIT {
            Some(clarp_kernel::failures::USAGE_LIMIT)
        } else if row["error"]["code"] == clarp_kernel::failures::AUTH {
            Some(clarp_kernel::failures::AUTH)
        } else {
            notice.kind.as_deref()
        };
        let detail = row["error"]["detail"].as_str().unwrap_or_default();
        let prefix = if kind == Some(clarp_kernel::failures::AUTH) {
            let path = history
                .as_ref()
                .and_then(|p| last_write(p, turn, trace, std::path::Path::new(&member.record.cwd)));
            sign_in_notice(path, &notice.text)
        } else {
            String::new()
        };
        if planning
            && module.is_none()
            && let Some(report) = history
                .as_ref()
                .and_then(|p| plan::report(p, turn, trace, &question, kind))
        {
            row["text"] = format!("{prefix}{report}").into();
            continue;
        }
        // The provider can exit after a successful edit or a finished
        // test run. Preserve the observed outcome without changing the
        // failure marker, retry target, or prior assistant row.
        if let Some(report) = history
            .as_ref()
            .and_then(|p| checks::confirmed(p, turn, trace, &question))
        {
            row["text"] = if kind == Some(clarp_kernel::failures::USAGE_LIMIT) {
                format!("I've reached the usage limit. {report}").into()
            } else {
                format!("{prefix}{report}").into()
            };
            continue;
        }
        let answer = history.as_ref().and_then(|p| earlier_reply(p, turn, trace));
        let report = match answer {
            Some(answer) => with_recovery(unfinished(&question, answer, module), kind, detail),
            None => message(&question, module, kind, detail),
        };
        row["text"] = format!("{prefix}{report}").into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_actor::conversation::Versioned;
    use serde_json::json;

    #[test]
    fn casual_sign_in_recovery_only_names_this_requests_completed_write() {
        let cwd = std::path::Path::new("/work");
        let mut page = Page::default();
        let write = ToolCall {
            turn: 4,
            trace_id: Some("request".into()),
            name: "Write".into(),
            input: json!({"file_path":"/work/checkout.ts"}),
            status: ToolStatus::Ok,
            ended_at_ms: Some(12),
            ..Default::default()
        };
        page.entries.push(Versioned::of(Entry::Tool(write), 4, 12));
        let path = last_write(&page, 4, "request", cwd);
        assert_eq!(path, Some("checkout.ts"));
        assert_eq!(
            sign_in_notice(path, "Sign-in expired"),
            "I wrote `checkout.ts`. Sign-in expired. Sign in again to continue. "
        );
        assert!(last_write(&page, 5, "request", cwd).is_none());
        assert!(last_write(&page, 4, "other", cwd).is_none());
        assert!(last_write(&page, 4, "request", std::path::Path::new("/other")).is_none());
        if let Entry::Tool(call) = &mut page.entries[0].entry {
            call.status = ToolStatus::Interrupted;
        }
        assert!(last_write(&page, 4, "request", cwd).is_none());
    }

    #[test]
    fn casual_names_failures_from_their_own_questions() {
        let lookup = "what exact file and line is causing the inventory bug? please quote the offending line now";
        let repair =
            "First run the checks. Then debug failures across the shipping service and fix them.";
        for (request, name) in [
            (
                "which revision is current and what's the rounding policy?",
                "revision and rounding check",
            ),
            (
                "what exact file and line is causing the auth bug? quote the offending line now",
                "auth line lookup",
            ),
            (lookup, "inventory line lookup"),
            (repair, "shipping repair"),
        ] {
            let text = message(request, None, Some("runner_exit"), "");
            assert!(text.contains(name) && !text.contains(request));
            assert!(unfinished(request, "partial", None).contains(name));
        }
        assert!(request_name("Fix the shipping service and billing service.").is_none());
        assert!(request_name("Fix the service.").is_none());
    }

    #[test]
    fn casual_quota_identifies_the_request_without_assuming_an_edit() {
        let request = "Fix the date. Commit only dates.py. Run all tests.";
        let response = message(request, None, Some("usage_limit"), "");
        assert!(response.contains("dates.py") && response.contains("resets"));
        assert!(!response.contains("try again") && !response.contains("Commit"));
        assert!(single_file("Edit foo.ts and bar.ts").is_none());
        assert!(single_file("Inspect ../foo.ts").is_none());
    }

    #[test]
    fn casual_quota_names_the_plan_without_repeating_the_brief() {
        let brief = format!(
            "Inspect the evidence. Use it to plan the Birch data migration. {}",
            "Keep a rollback trigger. ".repeat(14)
        );
        let response = message(&brief, None, Some("usage_limit"), "");
        assert_eq!(
            response,
            "I've reached the usage limit. I can resume the Birch data migration plan when it resets."
        );
        let example = format!("Check the dependency {}", "long-word ".repeat(30));
        let shortened = subject(&example);
        assert!(shortened.ends_with("long-word…"));
        assert_eq!(subject("Can we ship?"), "Can we ship?");
    }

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
        assert_eq!(finding(&page, 2, "a", request), Some("provider_sdk"));
        assert!(finding(&page, 3, "a", request).is_none());
        assert!(finding(&page, 2, "a", "Run python3 other.py").is_none());
        assert!(finding(&page, 2, "a", "Run python3 transfer.py.backup").is_none());
        page.entries[0].coordination = Some("private".into());
        assert!(finding(&page, 2, "a", request).is_none());
        page.entries[0].coordination = None;
        page.entries.push(Versioned::of(
            Entry::Tool(ToolCall {
                status: ToolStatus::Ok,
                ..failed
            }),
            2,
            0,
        ));
        assert!(finding(&page, 2, "a", request).is_none());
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
        assert!(timeout.contains(PAYMENT_CHECK));
        assert!(!timeout.contains("payment_adapter"));
        assert!(!text.contains("provider_sdk"));
    }

    #[test]
    fn casual_late_failure_never_credits_another_turn_or_a_hidden_reply() {
        use clarp_kernel::conversation::Reply;
        let mut row = Versioned::of(
            Entry::Reply(Reply {
                turn: 4,
                trace_id: Some("request".into()),
                text: "Check with the supplier.".into(),
                ..Default::default()
            }),
            4,
            10,
        );
        row.session_rows = Some(0);
        let mut history = Page::default();
        history.entries.push(row);
        assert_eq!(
            earlier_reply(&history, 4, "request"),
            Some("Check with the supplier.")
        );
        assert!(earlier_reply(&history, 4, "different").is_none());
        assert!(earlier_reply(&history, 5, "request").is_none());
        let mut preamble = history.entries[0].clone();
        if let Entry::Reply(reply) = &mut preamble.entry {
            reply.text = "I’ll run the replay first.".into();
        }
        history.entries.push(preamble);
        assert_eq!(
            earlier_reply(&history, 4, "request"),
            Some("Check with the supplier.")
        );
        history.entries[0].commentary = true;
        assert!(earlier_reply(&history, 4, "request").is_none());
        history.entries[0].commentary = false;
        history.entries[0].coordination = Some("internal".into());
        assert!(earlier_reply(&history, 4, "request").is_none());
        let text = unfinished("Verify payment", "The adapter is missing.", None);
        assert!(text.contains("preliminary") && !text.contains("confirmed the import"));
        assert!(text.contains(PAYMENT_CHECK));
    }
}

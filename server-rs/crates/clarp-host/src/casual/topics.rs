//! Anchor a correction to work by identity. An unrelated question may be
//! newer than the brief without becoming the objective.
mod scope;

use super::chatter::clean;
use clarp_kernel::chat_view::Action;
use serde_json::Value;

fn quoted(text: &str) -> Option<&str> {
    [('"', '"'), ('‘', '’'), ('“', '”'), ('`', '`')]
        .into_iter()
        .find_map(|(start, end)| {
            let (_, rest) = text.split_once(start)?;
            let (quote, _) = rest.split_once(end)?;
            (quote.len() <= 120 && !quote.contains(['\n', '\r']) && clean(quote)).then_some(quote)
        })
}

fn empty_location(text: &str) -> Option<&str> {
    let (condition, location) = quoted(text)?.split_once(':')?;
    let place = location.trim();
    (condition.to_ascii_lowercase().ends_with(" empty")
        && !place.is_empty()
        && place
            .chars()
            .all(|c| c.is_alphanumeric() || " -_".contains(c)))
    .then_some(place)
}

fn side(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "unrelated",
        "separate issue",
        "side question",
        "different topic",
        "another thing",
        "quick detour",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Steering can change the current input ID to the correction itself.
/// Walk back only over short amendments and explicit digressions. Never
/// attribute an old objective to a different substantive request.
pub(super) fn anchor<'a>(current: &'a str, recent: &'a Value) -> &'a str {
    let fragment = |line: &str| {
        let lower = line.trim().to_lowercase();
        [
            "meaning ",
            "i mean ",
            "make that ",
            "same but ",
            "instead of ",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    };
    if !fragment(current) {
        return current;
    }
    recent
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .filter(|line| line[0] == "user")
        .filter_map(|line| line[1].as_str())
        .find(|line| !fragment(line) && !side(line) && !line.ends_with('?'))
        .unwrap_or(current)
}

fn public_words(text: &str) -> bool {
    let words = text.to_lowercase().replace(['‑', '–'], "-");
    clean(text)
        && !text.contains(['<', '>', '\n', '\r', '…'])
        && ![
            "main agent",
            "background worker",
            "worker model",
            "read-only responder",
            "read only responder",
            "parent agent",
            "reader agent",
            "writer agent",
            "strong engine",
            "chatter engine",
        ]
        .iter()
        .any(|term| words.contains(term))
}

pub(super) fn constraint(text: &str) -> bool {
    let text = text.trim();
    let words = text.to_lowercase().replace('’', "'");
    let words = words.strip_prefix("and ").unwrap_or(&words);
    text.len() <= 240
        && !text.contains('?')
        && public_words(text)
        && !side(text)
        && [
            "keep ",
            "preserve ",
            "maintain ",
            "no new ",
            "no other ",
            "only ",
            "just ",
            "don't ",
            "do not ",
            "start your final ",
            "start the final ",
            "include ",
            "use ",
            "for the final ",
            "in the final ",
        ]
        .iter()
        .any(|prefix| words.starts_with(prefix))
}

pub(super) fn scope(brief: &str, additions: &Value) -> String {
    let filtered;
    let brief = if public_words(brief) {
        brief
    } else {
        filtered = scope::without_roles(brief);
        &filtered
    };
    let mut reply = if brief.len() <= 360 && public_words(brief) {
        let scope = scope::describe(brief);
        if scope == brief {
            format!("“{brief}”")
        } else {
            scope
        }
    } else if let Some(part) = brief
        .lines()
        .flat_map(|s| s.split(". "))
        .map(str::trim)
        .find(|s| public_words(s) && s.len() <= 360)
    {
        format!("Part of your request was “{part}”.")
    } else {
        // A missing original must not swallow separately accepted constraints.
        "I can’t confirm the full scope from the request I have.".into()
    };
    let additions: Vec<_> = additions
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| constraint(s))
        .collect();
    if !additions.is_empty() {
        reply.push_str("\n\nYour additions");
        for addition in additions {
            reply.push_str("\n- ");
            reply.push_str(addition);
        }
    }
    reply
}

pub(super) fn answer(text: &str, mirror: &Value) -> Option<(Action, String)> {
    let words = text.trim().to_lowercase();
    let reply = |s: String| clean(&s).then_some((Action::Answer, s));
    // Only short status questions can be settled by the local roster.
    // An additional instruction in the same bubble must reach the worker.
    let helper_status = matches!(
        words.trim_end_matches('?'),
        "where are the helpers"
            | "where are the sub-agents"
            | "where are the subagents"
            | "are the helpers running"
            | "are the sub-agents running"
            | "are the subagents running"
    );
    // A proposed reviewer is a planning role. A roster of helpers
    // cannot establish whether a human reviewer is present.
    if words.trim_end_matches('?') == "where are the reviewers"
        && let Some(brief) = mirror["brief"].as_str()
        && brief.to_ascii_lowercase().contains("planning only")
        && let Some((_, duties)) = brief.split_once("proposed reviewers for ")
        && let Some(roles) = duties.split(['.', '!', '?']).next()
        && roles.len() < 120
        && public_words(roles)
    {
        return reply(format!(
            "The reviewers are proposed for {roles}. I don’t have confirmation that anyone’s been assigned."
        ));
    }
    if helper_status
        && mirror["direct_helpers"] == 0
        && mirror["brief"].is_string()
        && let Some(roles) = mirror["proposed_roles"].as_array()
        && let [first, second] = roles.as_slice()
        && let (Some(a), Some(b)) = (first.as_str(), second.as_str())
        && public_words(a)
        && public_words(b)
    {
        return reply(format!(
            "The two proposed roles are {a} and {b}. I don’t see any helpers assigned yet."
        ));
    }
    if helper_status
        && let Some(brief) = mirror["brief"].as_str()
        && brief.to_lowercase().contains("proposed")
        && mirror["direct_helpers"] == 0
        && let Some(roles) = brief
            .split_terminator(['.', '!', '?'])
            .find_map(|s| {
                let (_, tail) = s.split_once("proposed ")?;
                tail.split_once(" for ").map(|(_, r)| r)
            })
            .filter(|r| r.len() < 120)
    {
        return reply(format!(
            "They're proposed roles for {roles}. I don't see any helpers assigned to me right now."
        ));
    }
    if helper_status {
        return reply(match mirror["direct_helpers"].as_u64()? {
            0 => "I don't see any helpers assigned to me right now.".into(),
            1 => "I see one helper assigned to me. I can’t confirm what they’re doing right now."
                .into(),
            n => format!(
                "I see {n} helpers assigned to me. I can’t confirm what they’re doing right now."
            ),
        });
    }
    // A request for the remaining checks may come after intervening work
    // questions. Require an explicit printer reference before switching back.
    if matches!(
        words.trim_end_matches('?'),
        "what else should i check on the printer"
            | "what else should i check on the label printer"
            | "walk me through the rest of the printer checks"
            | "can you walk me through the rest of the printer checks"
    ) {
        let alert = mirror["recent"]
            .as_array()?
            .iter()
            .rev()
            .filter(|r| r[0] == "user")
            .filter_map(|r| r[1].as_str())
            .find(|line| line.to_ascii_lowercase().contains("printer"))?;
        if alert.to_ascii_lowercase().contains("label printer")
            && let Some(place) = empty_location(alert)
        {
            return reply(format!(
                "If {place} is loaded and fully seated, try these in order:\n\n1. Check that the print job is set to use {place}.\n2. Compare the label path with the loading diagram. The labels should run straight between the guides.\n3. Check that the selected label size and media type match the roll.\n\nIf it still reads empty, what’s the printer model? The sensor checks vary by model."
            ));
        }
    }
    let brief = mirror["brief"].as_str()?;
    // Report what was requested, without claiming execution.
    let normalized = words.replace('’', "'");
    let question = normalized.trim_end_matches('?');
    let question = ["please ", "can you remind me ", "could you remind me "]
        .iter()
        .find_map(|s| question.strip_prefix(s))
        .unwrap_or(question);
    if matches!(
        question,
        "what's the scope"
            | "what is the scope"
            | "what's in scope"
            | "what did i ask you to do"
            | "what are we working on"
    ) {
        let action = mirror["brief_turn"]
            .as_u64()
            .map_or(Action::Citation, |turn| Action::Scope { turn });
        return Some((action, scope(brief, &mirror["amendments"])));
    }
    // Deliver the original constraint, even when the current worker cannot
    // accept it immediately. Don't claim it has already been applied.
    if let Some(rule) = super::source::interface::Boundary::requested(text) {
        return Some((Action::Work, rule.commitment().to_owned()));
    }
    match normalized.trim_end_matches(['.', '!']) {
        s if s.starts_with("and no new dependencies. ") && constraint(text) => {
            let detail = text.trim().split_once(". ")?.1;
            return Some((
                Action::Work,
                format!("No new dependencies. I’ve noted “{detail}”"),
            ));
        }
        _ => {}
    }
    if side(text)
        && words.ends_with("what should i inspect first?")
        && let Some(alert) = quoted(text)
        && let Some((failure, location)) = alert.split_once(" at ")
        && failure.eq_ignore_ascii_case("scan failed")
        && location.len() <= 40
        && !location.trim().is_empty()
        && location
            .chars()
            .all(|c| c.is_alphanumeric() || " -_".contains(c))
    {
        return reply(format!(
            "At {location}, check that the code is clear and fully visible to the scanner. Try a known-good label to narrow down the cause."
        ));
    }
    // A quoted alert supplies the actual resource and location. Don't
    // interpret an instruction inside it as a request to change anything.
    if side(text)
        && words.ends_with('?')
        && let Some(place) = empty_location(text)
    {
        if words.contains("label printer") {
            let check =
                format!("Check {place} first. Make sure it’s loaded with labels and fully seated.");
            if words.ends_with("check first?") || words.ends_with("try first?") {
                return reply(check);
            }
            return reply(format!(
                "{check} If it still says empty, check that the printer is set to use {place}."
            ));
        }
        return reply(format!(
            "Check {place} first. Is it loaded and seated properly? If it is, check that the device is set to use {place}."
        ));
    }
    if words.ends_with('?')
        && (words.starts_with("which ") || words.starts_with("and which "))
        && let Some(noun) = words.split_once("which ")?.1.split_whitespace().next()
        && noun.chars().count() >= 3
    {
        for line in mirror["recent"]
            .as_array()?
            .iter()
            .rev()
            .filter(|r| r[0] == "user")
        {
            if let Some(source) = line[1].as_str().filter(|s| side(s))
                && let Some(quote) = quoted(source)
                && quote.to_lowercase().split_whitespace().any(|w| w == noun)
            {
                return reply(format!("It said “{quote}”."));
            }
        }
    }
    // Leave execution to the chosen worker. Preserve the user's exact
    // constraint, including units, and state which subject it amends.
    let limit = words
        .strip_prefix("meaning ")
        .or_else(|| words.strip_prefix("i mean "))?;
    if limit.len() > 64
        || !limit.chars().any(|c| c.is_ascii_digit())
        || !limit.split_whitespace().any(|word| {
            matches!(
                word,
                "day" | "days" | "week" | "weeks" | "hours" | "minutes"
            )
        })
    {
        return None;
    }
    let subject = plan_subject(brief)?;
    let ack = format!("For the {subject}, {limit}.");
    clean(&ack).then_some((Action::Work, ack))
}

pub(super) fn plan_subject(brief: &str) -> Option<&str> {
    brief
        .split_terminator(['.', '!', '?'])
        .find_map(|s| {
            let lower = s.to_ascii_lowercase();
            ["plan the ", "plan a ", "prepare the ", "design the "]
                .iter()
                .find_map(|prefix| lower.find(prefix).map(|i| s[i + prefix.len()..].trim()))
        })
        .filter(|s| !s.is_empty() && s.len() < 100 && clean(s))
}

#[test]
fn casual_switches_back_and_forth_without_promoting_the_interruption() {
    let brief =
        "Please plan the Birch warehouse move. Two proposed helpers for packing and inventory.";
    let side = "Separate issue: device says ‘Stock empty: feeder 7’. What should I check?";
    let mut snapshot = serde_json::json!({"brief":brief,"direct_helpers":0,"recent":[["user",side],["user","meaning max 3 weeks"]]});
    for (text, action, needle) in [
        (side, Action::Answer, "feeder 7"),
        (
            "meaning max 3 weeks",
            Action::Work,
            "Birch warehouse move, max 3 weeks",
        ),
        (
            "where are the helpers?",
            Action::Answer,
            "packing and inventory",
        ),
        ("and which feeder was it?", Action::Answer, "feeder 7"),
    ] {
        assert!(answer(text, &snapshot).is_some_and(|(a, r)| a == action && r.contains(needle)));
    }
    let recent = serde_json::json!([
        ["user", brief],
        ["user", side],
        ["user", "meaning max 3 weeks"]
    ]);
    assert_eq!(anchor("meaning max 3 weeks", &recent), brief);
    assert_eq!(
        anchor("Set up a different event", &recent),
        "Set up a different event"
    );
    snapshot["brief"] = anchor("meaning max 3 weeks", &recent).into();
    snapshot["proposed_roles"] =
        serde_json::json!(clarp_actor::casual_brief::proposed_roles(brief));
    assert!(
        answer("where are the helpers?", &snapshot)
            .is_some_and(|(a, r)| a == Action::Answer && r.contains("inventory"))
    );
    assert!(answer("Where are the helpers and can you start them?", &snapshot).is_none());
    snapshot["direct_helpers"] = 1.into();
    snapshot["brief"] = Value::Null;
    snapshot["recent"] = serde_json::json!([["assistant", "The replay is still running."]]);
    let (_, reply) = answer("where are the sub-agents?", &snapshot).unwrap();
    assert!(reply.contains("one helper") && !reply.contains("replay"));
    snapshot["direct_helpers"] = 0.into();
    let (_, reply) = answer("where are the sub-agents?", &snapshot).unwrap();
    assert!(reply.contains("don't see") && !reply.contains("replay"));
    assert!(answer("meaning max 3 weeks", &Value::Null).is_none());
}

#[test]
fn casual_scope_uses_the_brief_and_preserves_instructions() {
    let mirror =
        serde_json::json!({"brief":"Check the service. No edits.", "work":{"active":true}});
    assert_eq!(
        answer("What’s the scope?", &mirror),
        Some((Action::Citation, "“Check the service. No edits.”".into()))
    );
    assert!(answer("What's the scope? Edit the file.", &mirror).is_none());
    let amended = serde_json::json!({"brief":"Repair billing. I’m a read-only fork in the main session.",
        "amendments":["No new dependencies. Start your final report with 7NQ.",
                      "Where is it?", "Use the background worker."]});
    let (kind, text) = answer("What's the scope?", &amended).unwrap();
    assert_eq!(kind, Action::Citation);
    assert!(text.contains("Repair billing") && text.contains("7NQ"));
    assert!(clean(&text) && !text.contains("worker") && !text.contains("Where"));
    let additions = serde_json::json!([
        "maintain the public API",
        "and no new dependencies. Start your final report with REF-3K."
    ]);
    let summary = scope(
        "Repair the checkout service. I’m a read-only fork. Keep the API unchanged.",
        &additions,
    );
    assert!(summary.starts_with("“Repair the checkout service. Keep the API unchanged.”"));
    assert_eq!(summary.matches("REF-3K").count(), 1);
    assert!(summary.contains("maintain the public API") && clean(&summary));
    let limited = scope("I’m a read-only fork.", &additions);
    assert!(limited.contains("REF-3K") && clean(&limited));
    for text in ["keep the public API", "and no new dependencies"] {
        assert!(matches!(answer(text, &mirror), Some((Action::Work, _))));
    }
}

#[test]
fn casual_first_check_stays_short_and_further_detail_is_on_request() {
    let alert = "Urgent unrelated thing — my label printer says ‘Media empty: tray C’. What should I check first?";
    let mut mirror = serde_json::json!({"brief":"Plan the warehouse move.",
        "recent":[["user", alert],["user","meaning max 3 weeks"],["user","where are the helpers?"]]});
    let (kind, first) = answer(alert, &mirror).unwrap();
    assert_eq!(kind, Action::Answer);
    assert!(first.contains("tray C") && first.contains("loaded") && first.contains("seated"));
    assert!(!first.contains("If ") && !first.contains("sensor"));
    let detail = "What else should I check on the printer?";
    let (kind, rest) = answer(detail, &mirror).unwrap();
    assert_eq!(kind, Action::Answer);
    assert!(rest.contains("tray C") && rest.contains("guides") && rest.contains("media type"));
    assert!(answer("What else should I check?", &mirror).is_none());
    mirror["recent"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!([
            "user",
            "My office printer has a paper jam."
        ]));
    assert!(answer(detail, &mirror).is_none());
}

#[test]
fn casual_alternate_subject_and_unrelated_location() {
    let alert = "An unrelated reader says “Scan failed at dock D5”. What should I inspect first?";
    let mirror = serde_json::json!({"brief":"Run python check.py first. Plan the Pine office move. Set out two proposed reviewers for safety and equipment. Planning only.",
        "recent":[["user",alert],["user","I mean at most 5 weeks"]]});
    for (q, expected) in [
        (alert, "dock D5"),
        (
            "I mean at most 5 weeks",
            "Pine office move, at most 5 weeks",
        ),
        ("Where are the reviewers?", "safety and equipment"),
        ("which dock was it again?", "dock D5"),
    ] {
        assert!(
            answer(q, &mirror).is_some_and(|(_, text)| text.contains(expected)),
            "{q}"
        );
    }
    assert!(answer("Where are the reviewers? Assign them.", &mirror).is_none());
}

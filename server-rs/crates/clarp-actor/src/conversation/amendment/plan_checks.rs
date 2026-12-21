//! Keep an expiry observation separate from a claim about repeat use.
//! An accepted rollout limit also applies when a prerequisite is late.
use super::super::deadline::amount;

pub(super) fn reuse_candidate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("expir") && lower.contains("code") && lower.contains("reused")
}

fn markdown_path(file: &str) -> bool {
    file.ends_with(".md") && !file.contains(['`', ' ', '|'])
}

fn qualify_reuse(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let start = [
        "that's how ",
        "that’s how ",
        "that's also how ",
        "that’s also how ",
        "this also matches the incident note about ",
        "this is also why ",
        "this is why ",
        "this was also why ",
        "this was the cause of ",
        "this also explains ",
        "this also fixes ",
        "this also covers ",
        "this also stops ",
        "which also stops ",
    ]
    .iter()
    .filter_map(|prefix| lower.find(prefix))
    .min()?;
    let head = &lower[..start];
    if !(head.ends_with(". ") || head.ends_with(", "))
        || !head.contains("expir")
        || !["credential", "token", "auth."]
            .iter()
            .any(|s| head.contains(s))
        || head.matches('`').count() % 2 != 0
    {
        return None;
    }
    let (claim, end) = statement(&lower[start..]);
    // Keep a trailing Markdown incident reference attached to the
    // reported symptom. A period in its filename is not a sentence end.
    let body = claim
        .rsplit_once(" (`")
        .filter(|(_, path)| path.strip_suffix("`)").is_some_and(markdown_path))
        .or_else(|| {
            claim
                .rsplit_once(" in `")
                .filter(|(_, path)| path.strip_suffix('`').is_some_and(markdown_path))
        })
        .map_or(claim, |(body, _)| body);
    let reference = &line[start + body.len()..start + claim.len()];
    // A reference to an incident report is not a reproduction. Keep
    // conditional statements and evidence-bearing suffixes intact.
    let assertion = body.strip_suffix(" in the incident").unwrap_or(body);
    let quoted = assertion
        .strip_suffix(" incident")
        .unwrap_or(assertion)
        .split_once('"')
        .and_then(|(_, symptom)| symptom.strip_suffix('"'))
        .filter(|symptom| !symptom.contains('"'));
    let symptom = quoted.unwrap_or(assertion);
    let repeat = (symptom.ends_with("reused") && symptom.contains("codes "))
        || (symptom.contains("reused ") && symptom.ends_with(" gift codes"));
    if !repeat
        || symptom.contains(['|', '`', '"', '“', '”', '?'])
        || [" not ", " never ", " might ", " possibly ", " maybe "]
            .iter()
            .any(|word| claim.contains(word))
        || [
            "verified",
            "reproduced",
            "redemption test",
            " unless ",
            " if ",
        ]
        .iter()
        .any(|word| lower.contains(word))
    {
        return None;
    }
    let keep = &line[..start - 2];
    let tail = &line[start + end..];
    Some(format!(
        "{keep}. The reported reuse{reference} remains unverified. Test the first redemption and a second attempt with the same code.{tail}"
    ))
}

// A provider can finish a line without a full stop. Preserve the original
// suffix and newline, including any independent action after the statement.
fn statement(text: &str) -> (&str, usize) {
    match text.match_indices('.').find(|(at, _)| {
        let tail = &text[*at + 1..];
        tail.is_empty() || tail.starts_with(char::is_whitespace)
    }) {
        Some((at, _)) => (&text[..at], at + 1),
        None => (text.trim_end(), text.trim_end().len()),
    }
}

fn defer_extension(line: &str, limit: &(u32, String)) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let (condition, consequence) = lower.split_once(", ")?;
    let trigger = condition.trim_start_matches([' ', '-', '*']);
    if !trigger.starts_with("if ")
        || trigger.contains(['.', '?', '"', '`'])
        || !["gate", "check", "verification", "approval", "sign-off"]
            .iter()
            .any(|subject| trigger.contains(subject))
    {
        return None;
    }
    let (action, used) = statement(consequence);
    let action_words = action.strip_prefix("the ").unwrap_or(action);
    let rest = [
        "rollout ",
        "cutover ",
        "migration ",
        "deployment ",
        "sign-off ",
    ]
    .iter()
    .find_map(|prefix| action_words.strip_prefix(prefix))?;
    let duration = [
        "moves past ",
        "moves beyond ",
        "extends beyond ",
        "runs past ",
        "will exceed ",
    ]
    .iter()
    .find_map(|prefix| rest.strip_prefix(prefix))?;
    let duration = duration.strip_prefix("the ").unwrap_or(duration);
    let bound = duration.strip_suffix(" limit").unwrap_or(duration);
    let (number, unit) = bound.split_once([' ', '-'])?;
    if amount(number)? != limit.0 || unit.strip_suffix('s').unwrap_or(unit) != limit.1 {
        return None;
    }
    let end = condition.len() + 2 + used;
    let (prefix, suffix) = (&line[..condition.len()], &line[end..]);
    Some(format!(
        "{prefix}, stop at the agreed limit and defer cutover. Get a new decision before rescheduling.{suffix}"
    ))
}

pub(super) fn guard(text: &mut String, limit: Option<&(u32, String)>) {
    let reuse = reuse_candidate(text);
    if !reuse && (limit.is_none() || !text.contains(", ")) {
        return;
    }
    let mut fenced = false;
    let mut offset = 0;
    let mut edits = Vec::new();
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let trim = line.trim_start();
        if trim.starts_with("```") || trim.starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced
            && !trim.starts_with('>')
            && !line.starts_with("    ")
            && let Some(revised) = limit
                .and_then(|bound| defer_extension(line, bound))
                .or_else(|| if reuse { qualify_reuse(line) } else { None })
        {
            edits.push((start..offset, revised));
        }
    }
    for (range, revised) in edits.into_iter().rev() {
        text.replace_range(range, &revised);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_at_the_accepted_limit_even_if_the_gate_slips() {
        let limit = (2, "day".to_owned());
        let mut text =
            "If a gate misses its window, rollout moves past the 2 days. Keep exports offline."
                .to_owned();
        guard(&mut text, Some(&limit));
        assert!(text.contains("defer cutover") && text.contains("new decision"));
        assert!(text.ends_with("Keep exports offline."));
        let once = text.clone();
        guard(&mut text, Some(&limit));
        assert_eq!(text, once);
        let mut later = "If verification slips, the migration extends beyond the three-week limit\nWait for approval.".to_owned();
        guard(&mut later, Some(&(3, "week".to_owned())));
        assert!(later.ends_with("new decision before rescheduling.\nWait for approval."));
        for original in [
            "If checks slip, rollout moves past the 3 weeks.",
            "If approval is late, deployment moves past the 2 days only with new approval.",
            "If a gate misses its window, rollout moves past the 2 days?",
            "If checks slip, log retention extends beyond the 2 days.",
            "> If checks slip, rollout moves past the 2 days.",
            "```\nIf checks slip, rollout moves past the 2 days.\n```",
        ] {
            let mut text = original.to_owned();
            guard(&mut text, Some(&limit));
            assert_eq!(text, original);
        }
    }

    #[test]
    fn an_expiry_test_cannot_prove_redemption_behavior() {
        let fact = "The token was valid at expiry.";
        let claim = "This is also why expired gift codes can be reused.";
        let mut text = format!("| {fact} {claim} | Reject equality. |");
        guard(&mut text, None);
        assert!(text.contains(fact) && text.ends_with("| Reject equality. |"));
        assert!(
            text.contains("unverified") && text.contains("redemption") && !text.contains(claim)
        );
        let once = text.clone();
        guard(&mut text, None);
        assert_eq!(text, once);
        for attribution in [
            "That's how expired gift codes could be reused.",
            "This was the cause of reused expired gift codes.",
            "This also covers \"expired gift codes can be reused\" in `docs/incident.md`.",
            "This also fixes the \"expired gift codes can be reused\" incident.",
            "This also matches the incident note about expired gift codes being reused.",
            "That's also how expired gift codes were being reused (`docs/incident.md`).",
        ] {
            let mut report = format!("{fact} {attribution} Keep the API.");
            guard(&mut report, None);
            assert!(report.starts_with(fact) && report.contains("unverified"));
            assert_eq!(
                report.contains("docs/incident.md"),
                attribution.contains("docs/incident.md")
            );
            assert!(report.ends_with("Keep the API."));
        }
        for original in [
            format!("> {fact} {claim}"),
            format!("```\n{fact} {claim}\n```"),
            format!("{fact} {claim} We reproduced the failure in a redemption test."),
            format!("{fact} Check whether expired codes can be reused."),
            format!("The expiry report quotes \"{claim}\""),
        ] {
            let mut text = original.clone();
            guard(&mut text, None);
            assert_eq!(text, original);
        }
    }
}

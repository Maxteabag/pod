// The side model only sees a snapshot. It cannot establish current
// progress, a missing exit or the need to repeat a command.
fn stale_claim(part: &str, removed: bool) -> bool {
    let words = part.to_ascii_lowercase().replace('’', "'");
    let sentence = words.trim_start();
    let sentence = sentence
        .strip_prefix("- ")
        .or_else(|| sentence.strip_prefix("* "))
        .unwrap_or(sentence);
    let follows_check = removed
        && [
            "the run ",
            "that run ",
            "it ",
            "step one ",
            "`.git/batches`",
            "i couldn't check whether it",
            "i don't know whether it",
            "i haven't seen it",
        ]
        .iter()
        .any(|prefix| sentence.starts_with(prefix));
    // An unqualified run reference on a replay follow-up can also be
    // the first status sentence. "The print run" is a different subject.
    let about_check = follows_check
        || ["the run ", "that run ", "this run "]
            .iter()
            .any(|s| sentence.starts_with(s))
        || ["replay", "earlier run", "previous run", "original run"]
            .iter()
            .any(|subject| words.contains(subject));
    let status = [
        "cut off",
        "interrupted",
        "stopped",
        "cancelled",
        "canceled",
        "still running",
        "is running",
        "is in progress",
        "still active",
        "still going",
        "didn't complete",
        "did not complete",
        "has not finished",
        "returned no output",
        "needs a clean run",
        "still underway",
        "still missing",
        "finish yet",
        "plan doesn't exist yet",
        "don't have a result",
        "don't know whether it finished",
        "hasn't finished",
        "has finished",
        "ran to completion",
        "completed",
        "still need the replay results",
        "didn't finish",
        "ended without",
        "never finished",
        "never reached",
        "never got to",
        "did not finish",
        "couldn't start",
    ]
    .iter()
    .any(|claim| words.contains(claim));
    let repeat = [
        "re-run",
        "rerun",
        "run it again",
        "restart it",
        "run it all the way",
    ]
    .iter()
    .any(|claim| words.contains(claim));
    // A second sentence can refer back to the discarded status without
    // repeating the name of the command. Missing evidence from a reader
    // does not establish what the writer has or hasn't done.
    let unsupported_followup = removed
        && [
            "i haven't started the plan",
            "i don't have a result from it",
            "i don't know if it finished",
            "i don't know whether it finished",
            "it also never reached",
            "it didn't complete",
            "it did not complete",
            "nothing confirms it finished",
            "nothing confirms it completed",
            "there's no evidence it finished",
            "there is no evidence it finished",
            "none of the fixes or tests have been done",
            "no tests have been run yet",
            "no fixes have been made yet",
        ]
        .iter()
        .any(|prefix| sentence.starts_with(prefix));
    let conditional = sentence.starts_with("if ")
        || sentence.starts_with("unless ")
        || sentence.starts_with("whether ")
        || sentence.starts_with("check whether ")
        || sentence.starts_with("check if ")
        || sentence.ends_with('?');
    !conditional
        && (unsupported_followup || (about_check && status) || ((removed || about_check) && repeat))
}

// Split only at prose separators outside inline code and quotations.
// Keep all independent clauses if an unsupported aside lies between them.
fn clauses(sentence: &str) -> Vec<std::ops::Range<usize>> {
    let mut parts = Vec::new();
    let mut quote = None;
    let mut start = 0;
    for (i, ch) in sentence.char_indices() {
        if i < start {
            continue;
        }
        if let Some(end) = quote {
            if ch == end {
                quote = None;
            }
            continue;
        }
        if matches!(ch, '`' | '"' | '“' | '‘') {
            quote = Some(match ch {
                '“' => '”',
                '‘' => '’',
                _ => ch,
            });
            continue;
        }
        if let Some(sep) = ["—", " – ", "; ", ", and ", ", but ", " but "]
            .into_iter()
            .find(|s| sentence[i..].starts_with(s))
        {
            parts.push(start..i);
            start = i + sep.len();
        }
    }
    parts.push(start..sentence.len());
    parts
}

fn advice(part: &str, removed: &mut bool) -> Option<String> {
    let trimmed = part.trim();
    if trimmed.is_empty() {
        return Some(part.to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("if ")
        || lower.starts_with("unless ")
        || trimmed.ends_with('?')
        || (trimmed.starts_with('"') && trimmed.ends_with('"'))
        || (trimmed.starts_with('“') && trimmed.ends_with('”'))
    {
        *removed = false;
        return Some(part.to_owned());
    }
    // Test leading dependent sentences before splitting off advice.
    // For example, the time estimate and the missing-result qualification
    // form one thought, even when joined by a comma.
    if *removed
        && lower.starts_with("it takes ")
        && lower.contains("i don't have a result")
        && !trimmed.contains(['—', '–', ';'])
    {
        return None;
    }
    let mut kept = Vec::new();
    let mut changed = false;
    let mut group: Option<(usize, usize)> = None;
    for span in clauses(trimmed) {
        let clause = trimmed[span.clone()].trim();
        if stale_claim(clause, *removed) {
            changed = true;
            *removed = true;
            if let Some((start, end)) = group.take() {
                kept.push(trimmed[start..end].trim());
            }
        } else if !clause.is_empty() {
            group = Some((group.map_or(span.start, |(start, _)| start), span.end));
            *removed = false;
        }
    }
    if let Some((start, end)) = group {
        kept.push(trimmed[start..end].trim());
    }
    if !changed {
        return Some(part.to_owned());
    }
    if kept.is_empty() {
        return None;
    }
    let mut result = String::from(&part[..part.len() - part.trim_start().len()]);
    for (i, clause) in kept.into_iter().enumerate() {
        if i > 0 {
            result.push(' ');
        }
        let mut chars = clause.chars();
        if let Some(first) = chars.next() {
            result.push(first.to_ascii_uppercase());
            result.push_str(chars.as_str());
        }
        if !clause.ends_with(['.', '!', '?', ':']) {
            result.push('.');
        }
    }
    Some(result)
}

pub(super) fn side_answer(text: &str) -> String {
    let mut out = String::new();
    let mut removed = false;
    let mut fence = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let delimiter = ["```", "~~~"].into_iter().find(|s| trimmed.starts_with(s));
        if fence.is_some()
            || delimiter.is_some()
            || trimmed.starts_with('>')
            || line.starts_with("    ")
        {
            if delimiter.is_some() && (fence.is_none() || fence == delimiter) {
                fence = if fence.is_none() { delimiter } else { None };
            }
            out.push_str(line);
            removed = false;
            continue;
        }
        let body = line.trim_end_matches('\n');
        let mut start = 0;
        let mut rendered = String::new();
        for end in body
            .match_indices(['.', '!', '?'])
            .map(|(i, _)| i + 1)
            .filter(|&end| body[end..].starts_with(char::is_whitespace))
            .chain(std::iter::once(body.len()))
        {
            let part = &body[start..end];
            start = end;
            if let Some(kept) = advice(part, &mut removed) {
                if rendered.is_empty() && !body.starts_with(char::is_whitespace) {
                    rendered.push_str(kept.trim_start());
                } else {
                    rendered.push_str(&kept);
                }
            }
        }
        if rendered.is_empty() && !body.is_empty() {
            continue;
        }
        if removed && rendered.is_empty() && out.ends_with("\n\n") {
            continue;
        }
        out.push_str(&rendered);
        if line.ends_with('\n') {
            out.push('\n');
        }
    }
    let kept = out.trim();
    // Drop a now-incorrect count only for a trailing two-item caveat
    // list. Leave the remaining evidence and any code blocks intact.
    if kept != text.trim()
        && let Some((body, single)) = kept.rsplit_once("\nTwo caveats:\n- ")
        && !single.contains('\n')
        && let Some((_, original)) = text.trim().rsplit_once("\nTwo caveats:\n- ")
        && original.lines().count() == 2
        && original
            .lines()
            .nth(1)
            .is_some_and(|line| line.starts_with("- "))
    {
        return format!("{body}\n{single}");
    }
    kept.to_owned()
}

#[cfg(test)]
mod tests {
    use super::side_answer;

    #[test]
    fn casual_advice_survives_status_asides_in_either_order() {
        for (source, expected) in [
            (
                "Check the paper in tray D. That run was cut off before it returned any output. Keep the guides snug.",
                "Check the paper in tray D. Keep the guides snug.",
            ),
            (
                "Check the latch, and close the tray—the replay is still running.",
                "Check the latch, and close the tray.",
            ),
            (
                "The replay was interrupted, and I haven't started the plan. Keep the guides snug.",
                "Keep the guides snug.",
            ),
            (
                "Check tray B first — the replay is still running.",
                "Check tray B first.",
            ),
            (
                "Check tray C first, but the replay is still active.",
                "Check tray C first.",
            ),
            (
                "The replay didn’t finish—check the paper size.",
                "Check the paper size.",
            ),
            (
                "Reload the roll—the replay is still running—then close the cover.",
                "Reload the roll. Then close the cover.",
            ),
            (
                "Use the 8–22 mm setting – the replay is running.",
                "Use the 8–22 mm setting.",
            ),
            (
                "Check the guides; the replay didn't finish. It also never reached the unit tests. Close the cover.",
                "Check the guides. Close the cover.",
            ),
            (
                "The replay is still running. Check the tray and guides.",
                "Check the tray and guides.",
            ),
            (
                "- Check the roll, and the replay is still underway.",
                "- Check the roll.",
            ),
            (
                "Use `a—b` for the label—replay was interrupted.",
                "Use `a—b` for the label.",
            ),
        ] {
            assert_eq!(side_answer(source), expected, "{source}");
        }
    }

    #[test]
    fn casual_replay_evidence_preserves_quoted_diagnostics_and_instructions() {
        for source in [
            "> The replay is still running.",
            "~~~text\nThe replay was cut off.\n~~~",
            "```text\nThe replay didn’t finish.\n```",
            "If the replay didn’t finish, save the log.",
            "Check whether the replay was interrupted.",
            "Is the replay still running?",
            "The printer stopped. It never reached the second label.",
            "Turn the dial 8–22 mm and follow the guide.",
        ] {
            assert_eq!(side_answer(source), source);
        }
    }
}

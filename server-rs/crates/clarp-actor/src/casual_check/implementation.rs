//! A named replacement removes the stale implementation directive from
//! the active request. The original message and ordered corrections stay
//! in history. Only rewrite a complete, unqualified instruction.
use crate::Message;

fn name(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= 64
        && word
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

struct Choice<'a> {
    subject: &'a str,
    technology: &'a str,
}

fn choice(edits: &str) -> Option<Choice<'_>> {
    let text = edits.trim_end_matches('.');
    let lower = text.to_ascii_lowercase();
    let offset = ["implement ", "then implement "]
        .iter()
        .find(|s| lower.starts_with(**s))?
        .len();
    let words = &text[offset..];
    let (subject, technology) = if let Some(i) = lower[offset..].rfind(" with ") {
        (&words[..i], &words[i + 6..])
    } else {
        let (technology, subject) = words.split_once(' ')?;
        if !name(subject) || !technology.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        (subject, technology)
    };
    if !name(technology) || subject.is_empty() || !subject.split_whitespace().all(name) {
        return None;
    }
    Some(Choice {
        subject,
        technology,
    })
}

enum Update<'a> {
    Replace(&'a str, Option<&'a str>),
    Withdraw,
}

fn update<'a>(choice: &Choice<'_>, text: &'a str) -> Option<Update<'a>> {
    let text = text.trim().trim_end_matches('.');
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("scratch that, no ")
        && let Some((what, only)) = rest.split_once(". only ")
        && !only.is_empty()
        && !only.contains('?')
        && name(what)
        && choice
            .subject
            .split_whitespace()
            .any(|s| s.eq_ignore_ascii_case(what))
    {
        return Some(Update::Withdraw);
    }
    let directive = lower.strip_prefix("actually ").unwrap_or(&lower);
    let directive = if let Some(rest) = directive.strip_prefix("ditch ") {
        let (old, replace) = rest.split_once(" and ")?;
        if !old.eq_ignore_ascii_case(choice.technology) {
            return None;
        }
        replace
    } else {
        directive
    };
    let rest = directive.strip_prefix("use ")?;
    let (tech, tail) = rest.split_once(" instead")?;
    if !name(tech) || tech.eq_ignore_ascii_case(choice.technology) {
        return None;
    }
    let file = if tail.is_empty() {
        None
    } else {
        let file = tail.strip_prefix(", persist it in ")?;
        if !file.split('.').all(name) || file.len() > 90 {
            return None;
        }
        Some(&text[text.len() - file.len()..])
    };
    let start = text.len() - rest.len();
    Some(Update::Replace(&text[start..start + tech.len()], file))
}

/// A choice displayed as settled must explicitly name both the
/// superseded technology and the replacement, including the target.
pub(crate) fn accepted_choice(work: &str, correction: &str) -> Option<(String, String, String)> {
    let choice = choice(work)?;
    let lower = correction.trim().to_ascii_lowercase();
    if !lower
        .strip_prefix("actually ")
        .unwrap_or(&lower)
        .starts_with("ditch ")
    {
        return None;
    }
    let Update::Replace(new, Some(file)) = update(&choice, correction)? else {
        return None;
    };
    Some((
        choice.technology.to_owned(),
        new.to_owned(),
        file.to_owned(),
    ))
}

pub fn implementation_note(brief: &str, text: &str) -> Option<String> {
    let choice = choice(super::split(brief)?.1)?;
    Some(match update(&choice, text)? {
        Update::Replace(tech, Some(file)) => {
            format!(
                "The {} plan now uses {tech} instead of {}. I’ll check that a fresh process can read the data from `{file}`.",
                choice.subject, choice.technology
            )
        }
        Update::Replace(tech, None) => format!("I’ll use {tech} instead."),
        Update::Withdraw => format!(
            "I’ll drop the {} work and follow the new scope.",
            choice.subject
        ),
    })
}

pub(crate) fn effective<'a>(edits: &str, inputs: impl Iterator<Item = &'a Message>) -> String {
    let choice = choice(edits);
    let mut current = edits.to_owned();
    for input in inputs {
        if !input.origin.is_user() || input.sender.is_some() || input.in_call() || !input.text_chat
        {
            continue;
        }
        // Retire only a simple withdrawn edit. Leave any qualifying
        // conditions and unrelated clauses intact for the writer.
        let first = edits.split_once(", ").map_or(edits, |(first, _)| first);
        if super::replaces_edit(edits, &input.text)
            && !first.contains(". ")
            && !first.contains([';', ':', '?', '!'])
            && !first.split_whitespace().any(|word| {
                matches!(
                    word.to_ascii_lowercase().as_str(),
                    "and" | "but" | "if" | "only" | "unless" | "without" | "after" | "before"
                )
            })
        {
            let mut task =
                "The earlier edit was withdrawn. Apply only the replacement edit below.".to_owned();
            if let Some((_, rest)) = edits.split_once(", ") {
                task.push_str("\nRemaining instructions: ");
                task.push_str(rest);
            }
            return task;
        }
        let Some(choice) = &choice else { continue };
        match update(choice, &input.text) {
            Some(Update::Withdraw) => {
                return "The implementation was withdrawn. Follow only the replacement task below."
                    .into();
            }
            Some(Update::Replace(tech, file)) => {
                let location = file
                    .map(|s| format!(" and persist it in `{s}`"))
                    .unwrap_or_default();
                current = format!(
                    "Implement {} with {tech}{location}. The user already selected this implementation. Do not ask them to choose again. If the actual path differs, report that discrepancy and verify the requested path before claiming success.",
                    choice.subject
                );
            }
            None => {}
        }
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_implementation_resolves_only_an_explicit_replacement() {
        let text = "Run python3 preflight.py first, then implement the storage layer with Alpha.";
        let (check, work) = super::super::split(text).unwrap();
        assert_eq!(check, "Run python3 preflight.py");
        let input = |s: &str| Message {
            text: s.into(),
            text_chat: true,
            ..Default::default()
        };
        let swap = input("actually ditch Alpha and use Beta instead, persist it in Store.db");
        let resolved = effective(work, [&swap].into_iter());
        assert!(
            !resolved.contains("Alpha")
                && resolved.contains("Beta")
                && resolved.contains("Store.db")
        );
        let stop = input("scratch that, no storage. Only update the docs.");
        let cancelled = effective(work, [&swap, &stop].into_iter());
        assert!(!cancelled.contains("Beta") && !cancelled.contains("Alpha"));
        for s in [
            "ditch Gamma and use Beta instead",
            "use Beta instead?",
            "use Beta instead if possible",
        ] {
            assert_eq!(effective(work, [&input(s)].into_iter()), work);
        }
        for s in [
            "Run python3 check.py && cleanup first, then implement storage.",
            "Run python3 check.py then implement storage only if approved.",
            "Run python3 check.py then implement storage. Don't run before approval.",
            "Run python3 check.py and then implement storage?",
        ] {
            assert!(super::super::split(s).is_none());
        }
    }
}

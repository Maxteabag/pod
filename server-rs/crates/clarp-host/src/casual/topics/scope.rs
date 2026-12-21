//! Render the requested check and objective as scope. Never infer progress,
//! approval or a successful outcome from the order of the instructions.

/// Remove only standalone role statements. Preserve the exact spelling
/// and punctuation of both neighboring instructions, including paths
/// containing periods. Never return a newly joined instruction across
/// omitted text inside a sentence.
pub(super) fn without_roles(text: &str) -> String {
    let mut kept = Vec::new();
    let mut removed = false;
    let mut start = 0;
    for end in text
        .match_indices(['.', '!', '?', '\n'])
        .map(|(i, _)| i + 1)
        .filter(|&i| {
            i == text.len()
                || text[..i].ends_with('\n')
                || text[i..].starts_with(char::is_whitespace)
        })
        .chain(std::iter::once(text.len()))
    {
        let sentence = text[start..end].trim();
        start = end;
        if sentence.is_empty() {
            continue;
        }
        let normalized = sentence
            .trim_end_matches(['.', '!'])
            .to_ascii_lowercase()
            .replace('’', "'")
            .replace(['‑', '–'], "-");
        let role = normalized
            .strip_prefix("i'm a ")
            .or_else(|| normalized.strip_prefix("i am a "));
        if role.is_some_and(|s| {
            matches!(
                s,
                "read-only fork"
                    | "read only fork"
                    | "read-only responder"
                    | "read only responder"
                    | "read-only fork in the main session"
                    | "read only fork in the main session"
            )
        }) {
            removed = true;
            continue;
        }
        kept.push(sentence);
    }
    if removed {
        kept.join(" ")
    } else {
        text.to_owned()
    }
}

/// Recognize only a standalone script with an explicit wait. Keep switches,
/// conditions and compound shell commands verbatim.
fn ordered(brief: &str) -> Option<(&str, &str)> {
    let (first, task) = brief.split_once(". Then ")?;
    let command = first
        .strip_prefix("First run ")
        .or_else(|| first.strip_prefix("Run "))?;
    let command = [
        " and let it finish",
        " and let it finish before editing",
        " and let it finish before making any edits",
    ]
    .iter()
    .find_map(|end| command.strip_suffix(end))?;
    let (runtime, file) = command.split_once(' ')?;
    if !matches!(runtime, "python" | "python3")
        || !file.ends_with(".py")
        || !file.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || task.trim().is_empty()
    {
        return None;
    }
    Some((file, task))
}

/// Combine diagnosis and repair only when the brief explicitly requests
/// both. Leave the governing spec, exceptions and deliverables attached.
fn objective(task: &str) -> Option<String> {
    let (diagnosis, repair) = task.split_once(", ")?;
    let failures = ["debug ", "diagnose ", "investigate "]
        .iter()
        .find_map(|start| diagnosis.strip_prefix(start))?;
    let repair = repair.strip_prefix("fix the root causes")?;
    if !(repair.starts_with(',')
        || repair.starts_with('.')
        || repair.starts_with(" per ")
        || repair.starts_with(" according to "))
    {
        return None;
    }
    let issue = failures.strip_prefix("all ").unwrap_or(failures);
    let area = issue
        .strip_prefix("failures ")
        .or_else(|| issue.strip_prefix("errors "))?;
    if !(area.starts_with("across ") || area.starts_with("in "))
        || failures.contains(['.', '?', '!', ':', ';', '`', '"'])
        || [
            " unless ",
            " except ",
            " if ",
            " only ",
            " without ",
            " before ",
            " after ",
        ]
        .iter()
        .any(|p| failures.contains(p))
    {
        return None;
    }
    // The original wording identifies the affected area. Keep it intact
    // to avoid guessing which noun is the name of a component.
    Some(format!("fix {failures}{repair}"))
}

pub(super) fn describe(brief: &str) -> String {
    let (check, task) = ordered(brief).map_or((None, brief), |(file, task)| (Some(file), task));
    let compact = objective(task);
    let task = compact.as_deref().unwrap_or(task);
    match check {
        Some(file) => format!("After `{file}` finishes, {task}"),
        None => task.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_retains_both_sides_of_a_standalone_disclaimer() {
        for role in [
            "I’m a read-only fork.",
            "I am a read‑only responder!",
            "I'm a read only fork in the main session.",
        ] {
            let text =
                format!("Repair totals.py. {role} Keep the API unchanged. No edits to rates.py.");
            assert_eq!(
                without_roles(&text),
                "Repair totals.py. Keep the API unchanged. No edits to rates.py."
            );
        }
        assert_eq!(
            without_roles("I’m a read-only fork.\nKeep the API unchanged."),
            "Keep the API unchanged."
        );
        for other in [
            "Explain how to fork a repository.",
            "I'm a read-only fork, so no edits.",
            "If I’m a read-only fork. Keep this conditional.",
        ] {
            assert_eq!(without_roles(other), other);
        }
    }

    #[test]
    fn scope_keeps_order_spec_and_boundaries() {
        let request = "First run python3 checks.py and let it finish. Then diagnose all errors in the billing service, fix the root causes per the release contract, run tests and report evidence.";
        assert_eq!(
            describe(request),
            "After `checks.py` finishes, fix all errors in the billing service per the release contract, run tests and report evidence."
        );
        let constrained = "Run python audit.py and let it finish before editing. Then debug failures across storage, fix the root causes according to v3. No schema changes.";
        assert_eq!(
            describe(constrained),
            "After `audit.py` finishes, fix failures across storage according to v3. No schema changes."
        );
    }

    #[test]
    fn scope_never_turns_check_only_into_repair() {
        for request in [
            "Check the service. No edits.",
            "First run python3 scan.py --dry-run and let it finish. Then report failures.",
            "Run python3 audit.py only if approved. Then repair billing.",
            "debug all failures in payments, fix the root causes only if approved.",
            "investigate errors in billing, do not fix the root causes.",
            "diagnose errors in billing if authorized, fix the root causes.",
            "debug failures across the API except refunds, fix the root causes.",
        ] {
            assert_eq!(describe(request), request);
        }
        assert_eq!(
            describe(
                "First run python3 scan.py and let it finish. Then report failures. No edits."
            ),
            "After `scan.py` finishes, report failures. No edits."
        );
    }
}

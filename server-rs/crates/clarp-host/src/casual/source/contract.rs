//! Only quote an explicit current policy identified by the workspace README.
//! Ambiguous wording or competing references go to the normal reader.
use super::Path;
#[cfg(target_os = "linux")]
use super::read_source;
use clarp_kernel::conversation::ToolCall;
use sha2::{Digest, Sha256};

pub(crate) fn directory(cwd: &Path) -> [u8; 32] {
    Sha256::digest(cwd.as_os_str().as_encoded_bytes()).into()
}

pub(crate) fn asks(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase().replace('’', "'");
    let lower = lower.strip_prefix("please ").unwrap_or(&lower);
    let Some((revision, rounding)) = lower.trim_end_matches('?').split_once(" and ") else {
        return false;
    };
    matches!(
        revision,
        "which revision is current"
            | "what's the current revision"
            | "what is the current revision"
            | "which is the current revision"
    ) && matches!(
        rounding,
        "what's the rounding policy"
            | "what is the rounding policy"
            | "what's the rounding rule"
            | "what is the rounding rule"
    )
}

fn reference(readme: &str) -> Option<&str> {
    let mut refs = readme
        .split_whitespace()
        .filter(|word| word.contains(".md"));
    let path = refs.next()?.trim_end_matches('.');
    if readme.to_ascii_lowercase().contains("obsolete")
        || readme.to_ascii_lowercase().contains("superseded")
        || refs.next().is_some()
        || readme.contains("```")
        || readme.contains("<!--")
        || !readme.lines().any(|line| {
            let sentence = line
                .trim()
                .rsplit_once(". ")
                .map_or(line.trim(), |(_, s)| s);
            sentence.trim_end_matches('.') == format!("See {path}")
        })
    {
        return None;
    }
    let filename = path.strip_prefix("docs/")?;
    (filename.ends_with(".md")
        && filename.len() < 90
        && !filename.starts_with('.')
        && filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    .then_some(filename)
}

fn policy(doc: &str, file: &str) -> Option<String> {
    let lower = doc.to_ascii_lowercase();
    if doc.contains("```")
        || doc.contains("<!--")
        || doc.contains('\r')
        || [
            "not current",
            "revoked",
            "withdrawn",
            "ignore ",
            "no longer",
            "unless ",
            "override",
            "do not",
            "outdated",
            "replaced by",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return None;
    }
    let first = doc.lines().next()?.strip_prefix("Revision ")?;
    let (number, _) = first.split_once(", current.")?;
    if number.is_empty()
        || number.len() > 8
        || !number.bytes().all(|b| b.is_ascii_digit())
        || lower.matches("revision").count() != 1
        || lower.matches("current").count() != 1
        || lower.matches("round").count() != 1
        || [
            "obsolete",
            "superseded",
            "except ",
            "instead ",
            "draft",
            "truncate",
            "deprecated",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return None;
    }
    let (line, sentence) = doc.lines().enumerate().find_map(|(i, line)| {
        line.split(". ")
            .find(|s| s.to_ascii_lowercase().contains("round"))
            .map(|s| (i + 1, s.trim_end_matches('.')))
    })?;
    let (prefix, rule) = sentence
        .split_once("round ")
        .or_else(|| sentence.strip_prefix("Round ").map(|rule| ("", rule)))?;
    if !matches!(
        prefix,
        "" | "Store amounts as integer cents and " | "Store amounts as cents and "
    ) {
        return None;
    }
    let (subject, how) = rule.split_once(' ')?;
    let (method, unit) = how.split_once(" per ")?;
    if !matches!(subject, "tax" | "fees" | "amounts" | "totals")
        || !matches!(
            method,
            "half up" | "half down" | "half to even" | "up" | "down"
        )
        || !matches!(
            unit,
            "order" | "invoice" | "item" | "line item" | "transaction"
        )
    {
        return None;
    }
    Some(format!(
        "Revision {number} is current. {sentence}. See `docs/{file}:1` and `docs/{file}:{line}`."
    ))
}

/// Only re-check a pending question on an observed successful document
/// read. A command that merely prints the path cannot stand in for a read.
#[cfg(target_os = "linux")]
pub(crate) fn lookup(cwd: &Path, read: Option<&ToolCall>) -> Option<String> {
    let path = if let Some(call) = read {
        let relative = match call.name.to_ascii_lowercase().as_str() {
            "read" | "read_file" => call
                .input
                .get("file_path")
                .or_else(|| call.input.get("path"))?
                .as_str()?,
            "bash" | "shell" | "command_execution" | "exec_command" => call
                .input
                .get("command")
                .or_else(|| call.input.get("cmd"))?
                .as_str()?
                .trim()
                .strip_prefix("cat ")?,
            _ => return None,
        };
        Some(Path::new(relative))
    } else {
        None
    };
    let readme = read_source(cwd, "README.md")?;
    let file = reference(&readme)?;
    let docs = cwd.join("docs");
    let contract = Path::new("docs").join(file);
    if let Some(path) = path
        && path != contract
        && path != cwd.join(&contract)
    {
        return None;
    }
    let doc = read_source(&docs, file)?;
    if let Some(call) = read
        && call.output.as_deref()?.trim() != doc.trim()
    {
        return None;
    }
    let answer = policy(&doc, file)?;
    if read_source(&docs, file)? != doc
        || read_source(cwd, "README.md")? != readme
        || !crate::casual::chatter::clean(&answer)
    {
        return None;
    }
    Some(answer)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn lookup(_: &Path, _: Option<&ToolCall>) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casual_policy_uses_the_declared_revision_and_declines_conflicts() {
        assert!(asks(
            "Which revision is current and what’s the rounding policy?"
        ));
        assert!(!asks(
            "Which revision is current and what's the rounding policy? fix it"
        ));
        assert_eq!(reference("See docs/billing.md."), Some("billing.md"));
        for r in [
            "See docs/../notes.md.",
            "See docs/a.md. See docs/b.md.",
            "Do not see docs/a.md.",
        ] {
            assert!(reference(r).is_none());
        }
        let valid = "Revision 19, current.\nRound fees half to even per invoice.";
        let answer = policy(valid, "billing.md").unwrap();
        assert!(
            answer.contains("19")
                && answer.contains("half to even per invoice")
                && answer.contains("billing.md:2")
        );
        for other in [
            "Revision 1, current.",
            "Round fees half up per order.",
            "Except on weekends.",
            "Obsolete.",
            "This was replaced by the billing guide.",
            "Unless specifically exempted.",
        ] {
            assert!(policy(&format!("{valid}\n{other}"), "billing.md").is_none());
        }
        assert!(
            policy(
                "Revision 4, current.\nDo not round tax up per order.",
                "a.md"
            )
            .is_none()
        );
    }
}

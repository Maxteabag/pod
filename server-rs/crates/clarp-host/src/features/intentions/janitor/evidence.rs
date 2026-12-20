//! Evidence must occur in a committed reply. Inspect the surrounding sentence
//! too so quoting just a build number cannot turn a promise into a receipt.
use super::Row;
use regex::Regex;
use std::sync::LazyLock;

#[allow(clippy::expect_used)]
fn pattern(s: &str) -> Regex {
    Regex::new(s).expect("constant receipt pattern")
}

pub(super) fn supporting_reply<'a>(quote: &str, rows: &'a [Row]) -> Option<&'a Row> {
    static DEFER: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?i)\b(i|we)(['’]ll| will| can| intend to| need to| am going to| are going to)\b|\b(will (?:run|create|check|deploy|send|publish|build|update|be ready)|would|going to|plan to|still waiting|not finished|on hold|in the meantime|waiting for|not completed|not available yet|not started|cannot|later today|tomorrow i|let me|give me|working on|in progress|still running|is running|queued|pending|not yet|not (done|ready|finished|deployed|merged|updated)|get back to you|once i|haven['’]t|hasn['’]t|couldn['’]t|didn['’]t|unable to|failed to)\b",
        )
    });
    if quote.trim().is_empty() || quote.len() > 2000 {
        return None;
    }
    if matches!(
        quote
            .trim()
            .trim_end_matches(['.', '!'])
            .to_lowercase()
            .as_str(),
        "ok" | "okay"
            | "sure"
            | "noted"
            | "got it"
            | "acknowledged"
            | "on it"
            | "working on it"
            | "done"
            | "thanks"
    ) {
        return None;
    }
    rows.iter().rev().find(|row| {
        !row.user
            && row.text.match_indices(quote).any(|(start, _)| {
                let prefix = row.text[..start]
                    .rsplit(['.', '!', '?', '\n'])
                    .next()
                    .unwrap_or_default();
                let suffix = row.text[start + quote.len()..]
                    .split(['.', '!', '?', '\n'])
                    .next()
                    .unwrap_or_default();
                !DEFER.is_match(&format!("{prefix}{quote}{suffix}"))
            })
    })
}

pub(super) fn concrete(evidence: &str, rows: &[Row]) -> bool {
    static RECEIPT: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?i)\b(build\s*#?\d+|\d+\s+(?:tests?\s+)?passed|passed\s*:?\s*\d+|exit code 0|(?:merged|deployed|dismissed|updated|published|created|wrote|saved|uploaded|attached)\s+(?:the\s+)?(?:#?\d+|pr\s+#?\d+|[\w./~-]{3,}))\b|(?:^|\s|[\x60(])(?:[.~]?/|[\w.-]+/)[\w./-]+\.[a-z0-9]+",
        )
    });
    if supporting_reply(evidence, rows).is_none() {
        return false;
    }
    let sha = evidence.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        (7..=64).contains(&word.len())
            && word.bytes().all(|b| b.is_ascii_hexdigit())
            && word.bytes().any(|b| b.is_ascii_digit())
    });
    // A model judges relevance. Require enough of the actual deliverable
    // to review independently, even when no external artifact exists.
    let words = evidence
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphabetic))
        .count();
    let prose = words >= 16
        && evidence.chars().count() >= 90
        && (evidence.matches(['.', ':', '\n', '!', '。']).count() >= 2 || words >= 25)
        && !evidence.trim_end().ends_with('?');
    let receipt = RECEIPT.find_iter(evidence).any(|m| {
        !matches!(
            m.as_str()
                .split_whitespace()
                .next_back()
                .unwrap_or("")
                .to_lowercase()
                .as_str(),
            "the"
                | "that"
                | "this"
                | "everything"
                | "something"
                | "nothing"
                | "all"
                | "successfully"
                | "your"
        )
    });
    sha || receipt || prose
}

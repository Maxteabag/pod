//! What is taken out of text before it leaves this computer for a room or an organization.

use std::sync::LazyLock;

use regex::Regex;

/// Result of running the outbound Egress DLP scrubber before posting to a Room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressDlpResult {
    pub scrubbed: String,
    pub redactions_count: usize,
    pub redacted_categories: Vec<String>,
}

static EGRESS_DLP_RULES: LazyLock<Vec<(&'static str, Regex, &'static str)>> = LazyLock::new(|| {
    let specs: &[(&str, &str, &str)] = &[
        (
            "private_key",
            r"-{5}BEGIN [A-Z0-9 ]*PRIVATE KEY-{5}[\s\S]*?-{5}END [A-Z0-9 ]*PRIVATE KEY-{5}",
            "[REDACTED:PRIVATE_KEY]",
        ),
        (
            "bearer_token",
            r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{8,}",
            "Bearer [REDACTED:TOKEN]",
        ),
        // The organization's own sign-ins, and an invitation that still opens one.
        (
            "org_token",
            r"\bpod_(?:at|rt|ht)_[A-Za-z0-9_-]{8,}",
            "[REDACTED:ORG_TOKEN]",
        ),
        (
            "org_invitation",
            r"\bpod://org-join\?[^\s\x22'`<>)]+",
            "[REDACTED:ORG_INVITATION]",
        ),
        (
            "api_secret_key",
            r"\bsk-[A-Za-z0-9_-]{12,}\b",
            "[REDACTED:API_KEY]",
        ),
        (
            "github_token",
            r"\bgh[oprsu]_[A-Za-z0-9]{16,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}\b",
            "[REDACTED:GITHUB_TOKEN]",
        ),
        (
            "slack_token",
            r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b",
            "[REDACTED:SLACK_TOKEN]",
        ),
        (
            "aws_access_key",
            r"\bAKIA[0-9A-Z]{16}\b",
            "[REDACTED:AWS_KEY]",
        ),
        (
            "email_address",
            r"(?i)\b[\w.+%-]+@[\w-]+(?:\.[\w-]+)+\b",
            "[REDACTED:EMAIL]",
        ),
        (
            "international_phone",
            r"\+[1-9](?:[ -]?[0-9]){7,14}\b",
            "[REDACTED:PHONE]",
        ),
        (
            "local_home_path",
            r"(?:/home/[A-Za-z0-9._-]+|/Users/[A-Za-z0-9._-]+)(?:/[^\s\x22'`<>|;)]*)?",
            "[REDACTED:LOCAL_PATH]",
        ),
    ];
    let mut compiled = Vec::with_capacity(specs.len());
    for (category, pattern, replacement) in specs {
        if let Ok(re) = Regex::new(pattern) {
            compiled.push((*category, re, *replacement));
        }
    }
    compiled
});

/// Redacts secrets, tokens, private keys, and local user paths from outbound text.
pub fn scrub_egress(text: &str) -> EgressDlpResult {
    let mut current = text.to_string();
    let mut redactions_count = 0usize;
    let mut redacted_categories = Vec::new();
    for (category, re, replacement) in EGRESS_DLP_RULES.iter() {
        let count = re.find_iter(&current).count();
        if count > 0 {
            redactions_count += count;
            redacted_categories.push((*category).to_string());
            current = re.replace_all(&current, *replacement).into_owned();
        }
    }
    EgressDlpResult {
        scrubbed: current,
        redactions_count,
        redacted_categories,
    }
}

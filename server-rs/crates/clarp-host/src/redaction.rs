//! What is plainly a secret, taken out of words before a model of the Host's reads them or the
//! Host keeps a copy of them: private keys, tokens and keys by the shape their issuer gives them,
//! what stands after a word such as `password` or `api_key`, and the login in an address.
//!
//! A hard boundary, not a judgement of what matters: it errs toward taking out a word too many.
//! Commit ids, numbers of pull requests, paths and names are left as they are.

use std::sync::LazyLock;

use regex::Regex;

const TAKEN_OUT: &str = "[redacted]";

fn pattern(text: &str) -> Regex {
    Regex::new(text).unwrap_or_else(|why| panic!("secret pattern: {why}"))
}

static SHAPES: LazyLock<[(Regex, &str); 5]> = LazyLock::new(|| {
    [
        // The login in an address: `scheme://user:password@host`.
        (pattern(r"(://[^\s/:@]*):[^\s/@]+@"), "${1}:[redacted]@"),
        // GitHub, GitLab, Slack, AWS, Google, Stripe, npm, and any JSON web token.
        (
            pattern(concat!(
                r"\b(?:gh[opusr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{20,}",
                r"|glpat-[A-Za-z0-9_-]{16,}|xox[a-z]-[A-Za-z0-9-]{10,}|A(?:KIA|SIA)[0-9A-Z]{16}",
                r"|AIza[A-Za-z0-9_-]{30,}|[rs]k_(?:live|test)_[A-Za-z0-9]{10,}|npm_[A-Za-z0-9]{20,}",
                r"|eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]*)",
            )),
            TAKEN_OUT,
        ),
        // The token an agent's turn is told, which this Host signed.
        (
            pattern(r"\b1\.[0-9A-Fa-f]+\.[0-9]+\.[0-9A-Fa-f]{16,}\b"),
            TAKEN_OUT,
        ),
        // `password: …`, `"api_key": "…"`, `CLIENT_SECRET=…`, quoted values whole.
        (
            pattern(concat!(
                r"(?i)((?:password|passwd|passphrase|passcode|passord(?:et)?|secret|token|credentials?",
                r#"|(?:api|access|private|account)[ _-]?key)\\?["']?\s*[:=]\s*)"#,
                r#"(?:\\?"[^"\n]*"|'[^'\n]*'|[^\s"',;}]+)"#,
            )),
            "${1}[redacted]",
        ),
        // The same said in words: "the password is …", "passordet er …".
        (
            pattern(r"(?i)\b((?:password|passphrase|passcode|passord(?:et)?)\s+(?:is|er)\s+)\S+"),
            "${1}[redacted]",
        ),
    ]
});

/// `text` with what is plainly a secret taken out. Done before any cut, so that no cut leaves
/// half of one that is no longer recognised.
pub(crate) fn without_secrets(text: &str) -> String {
    let text = clarp_kernel::janitors::runs::redact(text);
    let mut text = crate::client_events::redact_text(&text);
    for (shape, instead) in SHAPES.iter() {
        if let std::borrow::Cow::Owned(without) = shape.replace_all(&text, *instead) {
            text = without;
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::without_secrets;

    /// Private keys are the kernel's part, and are held to its own vectors.
    #[test]
    fn a_secret_is_taken_out_whatever_way_it_was_written() {
        for (said, secret) in [
            ("Authorization: Bearer abc.def-123", "abc.def"),
            ("curl -H 'Authorization: Basic dXNlcjpw'", "dXNlcjpw"),
            ("use sk-ant-abcdef0123456789", "abcdef0123"),
            ("ghp_abcdefghijklmnop1234 is mine", "abcdefghijkl"),
            ("github_pat_11ABCDEFG0123456789_abc", "11ABCDEFG"),
            ("AKIAIOSFODNN7EXAMPLE", "IOSFODNN7"),
            ("eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl", "c2lnbmF0"),
            ("1.0a1b2c.42.0123456789abcdef0123", "0123456789abcdef"),
            ("DB_PASSWORD=hunter2", "hunter2"),
            ("password: hunter2", "hunter2"),
            ("{\"api_key\": \"two words\"}", "two words"),
            ("{\\\"client_secret\\\":\\\"hunter2\\\"}", "hunter2"),
            ("the password is hunter2.", "hunter2"),
            ("Passordet er hunter2", "hunter2"),
            ("postgres://app:hunter2@db/main", "hunter2"),
            ("cld_abcdef0123", "abcdef0123"),
        ] {
            let kept = without_secrets(said);
            assert!(!kept.contains(secret), "{said} -> {kept}");
            assert!(kept.to_lowercase().contains("redacted"), "{kept}");
        }
    }

    #[test]
    fn what_shows_that_work_was_done_is_left_as_it_is() {
        for said in [
            "Merged PR #412 as 6ff3ebd09c1f2a3b4c5d6e7f8091a2b3c4d5e6f7; CI green in 12:40.",
            "Tokens used: 48210. See https://github.com/x/y/actions/runs/123 and src/key.rs:41.",
            "Migrated 12 of 12 tables; the keyboard shortcut works.",
        ] {
            assert_eq!(without_secrets(said), said);
        }
    }
}

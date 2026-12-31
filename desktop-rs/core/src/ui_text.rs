//! The visual rubric's text rules, as code: words a reader of the app should
//! never meet.
//!
//! `breaks` names what a piece of screen text does wrong; the source check
//! (`core/tests/ui_text.rs`) runs it over every string the desktop draws, in
//! the `.slint` files and in the Rust that builds screen text. A string that
//! must keep such a word (a settings search alias, a protocol header) carries
//! `ui-text: allow (<why>)` on its line or the line above; an allow without a
//! reason fails the check.
//!
//! What the rules come from (the error catalogue): internal jargon in a row
//! after Stop ("Stop acknowledged · Actor: user (verified)", CL-078); the
//! agent's name said again beside its own header ("Theo is working", CL-070);
//! thinking text cut into the header ("Thinking: We need to…", CL-079); a
//! zero-length thought as a row ("Thought for 0s", CL-071); an em dash in
//! copy (CL-077). A string on today's screen that breaks a rule and waits
//! for its fix to be approved is named in the check's allow-list.

use std::sync::LazyLock;

use regex::Regex;

/// Words of the Host's and the client's insides: the reader never needs them.
const INTERNAL: &[&str] = &[
    "lane", "lanes", "spool", "lseq", "epoch", "harness", "trace", "traces", "shim", "stdin", "stdout", "stderr", "pid", "actor", "payload", "sse",
];

static INTERNAL_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)\b({})\b", INTERNAL.join("|"))).expect("static pattern"));
/// A raw id: a field name (`turn_id`), a long hex id or a UUID.
static RAW_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b[a-z]+_id\b|\b[0-9a-f]{12,}\b|\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-").expect("static pattern"));
/// An HTTP status, written or about to be filled in ("HTTP 404", "HTTP {status}").
static HTTP_STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bHTTP\s*(\d{3}\b|\{)|\b(status|answered)\s+[1-5]\d\d\b").expect("static pattern"));
/// The catalogue's phrasing.
static PHRASING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)thought for 0s|\backnowledged\b|no active goals|refresh pending|used: unknown|\(verified\)|\}\s+is working|\bthinking:").expect("static pattern"));
/// A placeholder a format string fills in (`{name}`, Slint's `\{expr}`).
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\?\{[^{}]*\}").expect("static pattern"));

/// Words of the code's insides that reached translated copy before.
static CODE_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(backend|debounce|hook|slug|upstream|zero-token)s?\b")
        .expect("static pattern")
});
/// Pod runs on a computer, and the person has agents. Copy says so and never
/// "Host", "client", "server" or "contact". "MCP server" is a name of its own,
/// so it is matched whole and left out.
static MACHINE_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(MCP )?\b(host|client|server|contact)s?\b").expect("static pattern")
});
/// Four or more capitals: shouted, unless it is a real acronym.
static CAPITALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Z]{4,}\b").expect("static pattern"));
const ACRONYMS: &[&str] = &[
    "HTML", "HTTP", "HTTPS", "JPEG", "JSON", "JWKS", "OIDC", "SCIM", "TOML", "YYYY",
];

/// What translated copy does wrong on top of [`breaks`]: capitals for
/// emphasis, facts strung together with dots, words of the code, and other
/// names for a computer or an agent.
pub fn breaks_copy(text: &str) -> Vec<String> {
    let bare = PLACEHOLDER.replace_all(text, " ");
    let mut found = Vec::new();
    for word in CODE_WORD.find_iter(&bare) {
        found.push(format!("internal word '{}'", word.as_str()));
    }
    for word in MACHINE_WORD.find_iter(&bare).filter(|w| !w.as_str().to_ascii_lowercase().starts_with("mcp ")) {
        found.push(format!(
            "'{}': say computer (this computer, or its name) or agent",
            word.as_str()
        ));
    }
    for word in CAPITALS
        .find_iter(&bare)
        .filter(|w| !ACRONYMS.contains(&w.as_str()))
    {
        found.push(format!("capitals '{}'", word.as_str()));
    }
    if text.contains(" \u{b7} ") || text.contains(" \u{2022} ") {
        found.push("a dot between facts: use a comma, a label or a column".to_owned());
    }
    found
}

/// Whether an error can be shown as it is. A bare code such as "not found"
/// says nothing to a reader; scripts without capitals or spaces are read too.
pub fn is_sentence(message: &str) -> bool {
    // "Gateway Timeout" and "404 Not Found" are statuses in title case, not
    // sentences.
    let words = message
        .split_once(' ')
        .filter(|(code, _)| code.len() == 3 && code.chars().all(|c| c.is_ascii_digit()))
        .map_or(message, |(_, reason)| reason);
    let title = words.is_ascii()
        && words
            .split(' ')
            .all(|word| word.chars().all(char::is_alphabetic) && word.starts_with(char::is_uppercase));
    !title
        && message
        .chars()
        .next()
        .is_some_and(|c| !c.is_ascii_lowercase() && !"{[<".contains(c))
        && (message.contains(' ') || !message.is_ascii())
        && breaks(message).is_empty()
}

/// What `text` does against the rubric, one short reason each; empty when
/// nothing. Placeholders are not read as words, but a placeholder standing
/// right before "is working" (a name said again) is.
pub fn breaks(text: &str) -> Vec<String> {
    let bare = PLACEHOLDER.replace_all(text, " ");
    let mut found = Vec::new();
    for word in INTERNAL_WORD.find_iter(&bare) {
        found.push(format!("internal word '{}'", word.as_str()));
    }
    for id in RAW_ID.find_iter(&bare).filter(|m| m.as_str().contains(['_', '-']) || m.as_str().contains(|c: char| c.is_ascii_digit())) {
        found.push(format!("raw id '{}'", id.as_str()));
    }
    if let Some(status) = HTTP_STATUS.find(text) {
        found.push(format!("HTTP status '{}'", status.as_str()));
    }
    if let Some(phrase) = PHRASING.find(text) {
        found.push(format!("catalogue phrasing '{}'", phrase.as_str()));
    }
    // A dash between two thoughts: say it as two, or with a colon (CL-077).
    // A lone dash for an empty value is not prose and is not read here.
    if text.contains('\u{2014}') || text.contains("\\u{2014}") {
        found.push("an em dash".to_owned());
    }
    found
}

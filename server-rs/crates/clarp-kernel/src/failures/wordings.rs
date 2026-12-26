//! The wordings a tool's failure is read by. Which one is looked for first, and what each is
//! read as, is [`super::classify_error`]'s to say.

use std::sync::LazyLock;

use regex::Regex;

// A usage window: the account's allowance is spent until its window resets. Nothing to do
// but wait, or use another account.
const USAGE_WINDOW: &str = r"out of usage|usage (limit|cap|quota|exhausted|exceeded|reached)|session limit|hit your .*limit.*resets";
// Everything else of the kind: credits, billing, payment, a suspended account, a monthly or
// hard limit, a trial, a model that refuses this client. No reset clears these.
const USAGE_OTHER: &str = concat!(
    r"out of credits?|workspace is out of credits?|",
    r"(quota|credits?|(?:usage|credit|account) balance) (exceeded|exhausted|depleted|reached|used up)|",
    r"insufficient (quota|credits?|credit balance)|",
    r"exceeded your current quota|monthly limit|billing hard limit|",
    r"monthly spending limit|monthly included credits|",
    r"free tier can only be used from within opencode|",
    r"payment required|status(?: code)? 402\b|\b402 payment\b|",
    r"resource[_ ]exhausted|no credits? remaining|trial quota|",
    r"credits? balance is too low",
);

fn pattern(source: &str) -> Regex {
    // The wordings are written here, not read from anywhere: one that does not compile is a
    // mistake in this file, which the tests of this module would not get past.
    #[allow(clippy::expect_used)]
    Regex::new(&format!("(?i){source}")).expect("a pattern of this module compiles")
}

pub(super) static TIMEOUT_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"turn timed out|watchdog|idle timeout|no output for|timeout waiting for response")
});
pub(super) static INTERRUPTED_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"turn[_ ]aborted|deliberately interrupted|user interrupted|",
        r"sigterm|sigint|killed by signal|aborted by user|interrupted the previous|",
        r"operation was aborted",
    ))
});
pub(super) static CONNECTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"socket connection was closed|socket hang ?up|connection closed|",
        r"econnreset|epipe|etimedout|enetunreach|econnrefused|",
        r"getaddrinfo|eai_again|enotfound|",
        r"fetch failed|network (error|timeout)|stream (disconnected|interrupted)|",
        r"connection error|connection reset|premature close|terminated unexpectedly",
    ))
});
pub(super) static TRANSIENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"overloaded|rate[ _]?limit|too many requests|\b429\b|",
        r"\b5\d{2}\b|internal server error|service unavailable|bad gateway|",
        r"gateway time-?out|api (error|timeout).*(retry|temporar)|temporarily unavailable|",
        r"temporarily limiting|",
        r"upstream request failed|endpoint is unavailable",
    ))
});
pub(super) static USAGE_LIMIT_RE: LazyLock<Regex> =
    LazyLock::new(|| pattern(&format!("{USAGE_WINDOW}|{USAGE_OTHER}")));
// A usage limit named only to be denied: Claude Code 2.1.321 says "(not your usage limit)"
// when its provider's servers hold requests back for a moment.
pub(super) static DENIED_USAGE_LIMIT_RE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bnot (?:your |an? |the )?usage (?:limit|cap|quota)"));
pub(super) static USAGE_WINDOW_RE: LazyLock<Regex> = LazyLock::new(|| pattern(USAGE_WINDOW));
pub(super) static USAGE_OTHER_RE: LazyLock<Regex> = LazyLock::new(|| pattern(USAGE_OTHER));
pub(super) static STATES_ITS_RESET_RE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bresets\b|\breset (?:at|in|on)\b|\bwill reset\b"));
pub(super) static NO_RESET_CLEARS_RE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bcredits?\b|payment|suspend|billing|\btrial\b|free tier"));
pub(super) static AUTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"failed to authenticate|oauth session expired|could not be refreshed|",
        r"not logged in|invalid_grant|token (has )?expired|",
        r"\b401\b.*unauthori[sz]ed|unauthori[sz]ed.*\b401\b|",
        r"please run /login|run `?claude login`?|",
        r"insufficient authentication scopes|log back in \(/login\)",
    ))
});
pub(super) static ACCOUNT_PLAN_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"model is not supported when using codex with a chatgpt account|",
        r"not (?:available|supported|included) (?:on|in|with|for) your (?:current )?plan|",
        r"your (?:current )?plan does not (?:include|support|have access)",
    ))
});
// A request the provider refused as malformed: "API Error: 400 messages.125.content.1.tool_result:
// content cannot be empty if `is_error` is true" (Claude Code), "Invalid response.create payload:
// Invalid 'input[29].call_id': string too long" (Codex).
pub(super) static INVALID_REQUEST_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Narrow on purpose: a bare 400 or `invalid_request_error` is also a context that is too
    // long, a sign-in or a plan, and a call id in a tail of tool events says nothing.
    pattern(concat!(
        r"invalid [\w.]+ payload|invalid '?input\[\d+\]|input\[\d+\]\.call_id|",
        r"\bcall_id\b.{0,40}(?:too long|not found|invalid|missing)|no tool (?:call|output) found|",
        r"\btool_use_id\b.{0,60}(?:not found|invalid|unexpected|without|must|does not)|",
        r"\btool_result\b.{0,40}(?:empty|must|cannot|invalid)|messages\.\d+\.content|",
        r"expected a string with maximum length",
    ))
});
// A model's answer blocked by a safety filter.
pub(super) static REFUSED_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"content safety filters?|blocked by (?:the )?(?:content|safety) (?:filter|polic)|",
        r"prohibited use policy|stop_reason\W{0,4}refusal|",
        r"appears to violate our usage policy|unable to respond to this request",
    ))
});
// A session another process holds: Codex's "thread-store conflict: thread ... already has an
// active writer".
pub(super) static SESSION_LOCKED_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"already has an active writer|thread-store conflict|session is locked")
});
// Claude Code 2.1.321: "Prompt is too long · the request is ~1050000 tokens (limit 1000000)
// ...", with `terminal_reason` `prompt_too_long` on its result.
pub(super) static PROMPT_TOO_LONG_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\bprompt is too long\b|context_length_exceeded|exceeds the context window|maximum context length",
    )
});
pub(super) static RUNNER_EXIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\b(codex|clarp|agy|claude|agent|opencode)\s+exited\s+rc=\d+|",
        r"\b(exit status|exited with code)\s+\d+|",
        r"\bprocess exited\b.*\b(rc|code)=?\s*\d+",
    ))
});
pub(super) static ACCOUNT_WAIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used)]
    Regex::new(concat!(
        r"\AWaiting for an? \S+ account (?:with available usage|",
        r"that serves .+?; the active one does not right now)\z",
    ))
    .expect("a pattern of this module compiles")
});
pub(super) static PROVIDER_MESSAGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used)]
    Regex::new(r#""message"\s*:\s*"((?:[^"\\]|\\.)*)""#).expect("a pattern of this module compiles")
});
pub(super) static OPENCODE_FREE_RE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"free tier can only be used from within opencode"));
pub(super) static PROVIDER_DOWN_RE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"upstream request failed|endpoint is unavailable"));
// A provider that turned a request away for a moment, in its own words or by its status.
// Narrower than the transient kind, which also takes any number of the 500s in a text.
pub(super) static PROVIDER_BUSY_RE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"overloaded|rate[ _]?limit|too many requests|\b429\b|\b529\b|",
        r"temporarily (?:limiting|unavailable)|service unavailable|bad gateway|",
        r"gateway time-?out|internal server error|api error:? 5\d\d\b",
    ))
});

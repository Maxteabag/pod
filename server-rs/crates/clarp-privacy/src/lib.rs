//! Pure privacy domain of bound agents and of organizations: reader access policy, route table,
//! JSON/SSE redaction engine, owner-approval cards, and wire/config types.
//!
//! Zero `clarp-host`, `axum`, or `tokio` dependencies so privacy policy and redaction
//! tests compile and run in milliseconds.

pub mod access;
pub mod kept_out;
pub mod policy;
pub mod redact;
pub mod routes;

pub use access::{
    AgentPrivacy, AsAgentPrivacy, OTHER_ORG, OWNER_ONLY_MESSAGE, REFUSED, Reader, TOOL_REFUSED,
    across_words, may_be_let_in, may_prompt, may_read, other_org_words, read_with, reads_about,
    refusal_words, turn_not_shown_words, withheld_message,
};
pub use policy::{
    ASKED, Asked, Binding, Change, OrgMove, ReadersChange, apply_reader_list, binding_card,
    must_ask, org_card, org_move, reader_card,
};
pub use redact::{CARRIED, NAME_KEYS, WHOSE, Withheld, is_token, kept_key, names_of};
pub use routes::{
    About, CLASSES, Class, Names, class_of, effective_class, evaluate_named, path_segments,
    percent_decode_segment,
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

//! Whom a dictated message is for where the app does not say.
//!
//! It is for the agent that is open, then for the one the message names as its session, then for
//! the Host's default, and it is given to that agent word for word. Until 26 Dec 2026 a name at the
//! beginning of the words, or a word much like one, sent the message to that agent without it: "Will
//! it rain tomorrow?" went to an agent called Will as "it rain tomorrow?". Whether a sentence calls
//! somebody is read by a model: the router of spoken messages, where the owner has it on, and
//! otherwise the agent that is given the message, which can pass it on.

/// The agent a message without any other is for: the Python Host's default of its setting
/// `default_session`.
pub const DEFAULT_SESSION: &str = "claude";

/// The session a message goes to: the open agent's (`open`), then the one it names
/// (`requested`), then the Host's default; and the default when that is no agent.
pub fn target<'a>(
    (requested, open, default): (&'a str, &'a str, &'a str),
    is_agent: impl Fn(&str) -> bool,
) -> &'a str {
    let first = [open, requested, default]
        .into_iter()
        .find(|session| !session.is_empty())
        .map_or("", crate::python::strip);
    if !first.is_empty() && is_agent(first) {
        first
    } else {
        default
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_for_the_open_agent_then_the_one_asked_for_then_the_default() {
        let is_agent = |session: &str| ["claire", "mike"].contains(&session);
        for (requested, open, default, goes_to) in [
            ("mike", "claire", "claude", "claire"),
            ("mike", "", "claude", "mike"),
            ("  mike  ", "", "claude", "mike"),
            ("", "", "claire", "claire"),
            ("   ", "", "claire", "claire"),
            // The first that is named stands, also where it is no agent: then the default.
            ("nobody", "", "claire", "claire"),
            ("mike", "gone", "claire", "claire"),
            ("mike", "  ", "claude", "claude"),
            ("nobody", "", "nobody-either", "nobody-either"),
        ] {
            assert_eq!(
                target((requested, open, default), is_agent),
                goes_to,
                "{requested:?}, {open:?}, {default:?}"
            );
        }
    }
}

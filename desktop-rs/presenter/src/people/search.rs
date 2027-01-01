//! What a search says of a teammate's message.

use clarp_core::chat_find;
use clarp_core::chat_key::UserId;
use clarp_core::message_search::{Segment, snippet};
use clarp_core::people::agents_name;
use clarp_core::tr;
use clarp_engine::people::Hit;

// i18n-screen: message search

/// So much of a message is shown around what was found.
const WIDTH: usize = 160;

/// Whose chat it is in, who wrote it and when. `several`: there are more
/// organizations, and this one is named.
pub fn hit_line(hit: &Hit, me: Option<&UserId>, when: &str, several: bool) -> String {
    let who = match hit.message.agent.as_ref().or(hit.message.written_by.as_ref()) {
        Some(agent) => agents_name(&hit.message.from_name, agent),
        // i18n: search page, a found message's line: written by the user (pronoun, "you" as in "you wrote it")
        None if me == Some(&hit.message.from) => tr!("search.hit_you" => "you"),
        None => String::new(),
    };
    let organization = if several { hit.organization.as_str() } else { "" };
    [hit.name.as_str(), &who, when, organization].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

pub fn hit_snippet(hit: &Hit, words: &str) -> Vec<Segment> {
    snippet(&hit.message.body, &chat_find::terms(words), WIDTH)
}

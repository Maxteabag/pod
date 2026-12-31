//! People in New chat, where they stand among the agents.

use clarp_core::chat_key::ChatKey;
use clarp_engine::people::{Found, FoundPerson};

use crate::launch::HubRow;

/// The people that were found and fit `query`, which may be ahead of what was
/// asked for. `key` is what the window calls somebody, and `chatting` whether
/// there is a chat with them.
pub fn listed(found: &Found, query: &str, key: impl Fn(&ChatKey) -> String, chatting: impl Fn(&ChatKey) -> bool) -> Vec<HubRow> {
    let needle = query.trim().to_lowercase();
    let organization = found.people.first().map(|person| &person.organization);
    let several = found.people.iter().any(|person| Some(&person.organization) != organization);
    let fit = found.people.iter().filter(|person| person.member.name.to_lowercase().contains(&needle));
    fit.map(|person| HubRow {
        key: key(&person.chat),
        name: person.member.name.clone(),
        session: String::new(),
        subtitle: about(person, several),
        in_chat: chatting(&person.chat),
        team: true,
    }).collect()
}

/// Two people can have one name. The organization tells them apart, and what
/// they say about themselves.
fn about(person: &FoundPerson, several: bool) -> String {
    let bio = person.member.bio.lines().next().unwrap_or_default().trim();
    let organization = if several || bio.is_empty() { person.organization.as_str() } else { "" };
    [organization, bio].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

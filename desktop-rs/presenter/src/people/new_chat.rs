//! People in New chat, where they stand among the agents.

use std::collections::HashMap;

use clarp_core::chat_key::ChatKey;
use clarp_engine::people::{Found, FoundPerson};

use crate::launch::HubRow;
use crate::org_governance::readable_slug;

/// The people that were found and fit `query`, which may be ahead of what was
/// asked for. `key` is what the window calls somebody, and `chatting` whether
/// there is a chat with them.
pub fn listed(found: &Found, query: &str, key: impl Fn(&ChatKey) -> String, chatting: impl Fn(&ChatKey) -> bool) -> Vec<HubRow> {
    let organization = found.people.first().map(|person| &person.organization);
    let several = found.people.iter().any(|person| Some(&person.organization) != organization);
    let fit: Vec<&FoundPerson> = found.people.iter().filter(|person| super::is_called(&person.member.name, query)).collect();
    let mut called: HashMap<String, usize> = HashMap::new();
    for person in &fit {
        *called.entry(folded(&person.member.name)).or_default() += 1;
    }
    let mut rows: Vec<HubRow> = fit.iter().map(|person| HubRow {
        key: key(&person.chat),
        name: person.member.name.clone(),
        session: String::new(),
        subtitle: about(person, several, called[&folded(&person.member.name)] > 1),
        in_chat: chatting(&person.chat),
        team: true,
    }).collect();
    number(&mut rows, &fit);
    rows
}

fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Two people can have one name. The organization tells them apart, what they
/// say about themselves, and for `namesakes` the groups they are in.
fn about(person: &FoundPerson, several: bool, namesakes: bool) -> String {
    let bio = person.member.bio.lines().next().unwrap_or_default().trim();
    let organization = if several || bio.is_empty() { person.organization.as_str() } else { "" };
    let groups = person.member.groups.iter().filter(|_| namesakes).map(|group| readable_slug(group));
    let parts = [organization.to_owned()].into_iter().chain(groups).chain([bio.to_owned()]);
    parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

/// Those of one name who are alike even then get a number, and each keeps its
/// own, whoever was found first.
fn number(rows: &mut [HubRow], people: &[&FoundPerson]) {
    let mut alike: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (at, row) in rows.iter().enumerate() {
        alike.entry((folded(&row.name), row.subtitle.clone())).or_default().push(at);
    }
    for mut all in alike.into_values().filter(|all| all.len() > 1) {
        all.sort_by(|one, other| people[*one].chat.cmp(&people[*other].chat));
        for (before, at) in all.into_iter().enumerate() {
            rows[at].name = format!("{} ({})", rows[at].name, before + 1);
        }
    }
}

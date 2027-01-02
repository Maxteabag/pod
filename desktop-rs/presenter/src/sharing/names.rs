//! What people and groups are called where somebody gives them something. Two
//! can have one name, and then more is said of both, so that nobody gives it
//! to the other one.

use std::collections::{BTreeMap, HashMap};

use clarp_core::chat_key::UserId;
use clarp_core::org_client::OrgMember;
use clarp_core::tr;

use super::Sheet;
use crate::org_governance::readable_slug;

// i18n-screen: sharing an artifact

/// So much of what somebody says about themselves stands beside their name.
const ABOUT: usize = 40;

/// What a group is called. `groups`: those it could be mistaken for.
pub(super) fn group_name(group: &str, groups: &[String]) -> String {
    let name = readable_slug(group);
    let twice = groups.iter().any(|other| other != group && readable_slug(other) == name);
    if twice { format!("{name} ({group})") } else { name }
}

/// Everybody on the sheet of whom only the name is known.
fn only_named(sheet: &Sheet, found: &[OrgMember]) -> Vec<OrgMember> {
    let added = sheet.people().into_iter().filter(|reader| !reader.me && !found.iter().any(|known| known.user == reader.user));
    added.map(|reader| OrgMember { name: reader.name, ..OrgMember::nobody(reader.user) }).collect()
}

/// Those who share a name, by what it is.
fn of_one_name<'a>(people: impl Iterator<Item = &'a OrgMember>) -> impl Iterator<Item = Vec<&'a OrgMember>> {
    let mut named: BTreeMap<String, Vec<&OrgMember>> = BTreeMap::new();
    for member in people {
        named.entry(member.name.trim().to_lowercase()).or_default().push(member);
    }
    named.into_values().filter(|all| all.len() > 1)
}

/// Those on the sheet whose name somebody else has too, as far as nothing
/// else is known of them.
pub fn namesakes(sheet: &Sheet, found: &[OrgMember]) -> Vec<UserId> {
    let added = only_named(sheet, found);
    let all = of_one_name(found.iter().chain(&added)).flatten();
    all.filter(|member| added.iter().any(|one| one.user == member.user)).map(|member| member.user.clone()).collect()
}

/// What each of them is called, on the sheet or `found`, who has the name of
/// somebody else there. `talks`: those the person talks to.
pub(super) fn told_apart(sheet: &Sheet, found: &[OrgMember], talks: &[UserId]) -> HashMap<UserId, String> {
    let added = only_named(sheet, found);
    of_one_name(found.iter().chain(&added)).flat_map(|mut all| {
        // Each keeps its number, whoever was found first.
        all.sort_by(|one, other| one.user.cmp(&other.user));
        let more: Vec<String> = all.iter().map(|member| about(member, talks)).collect();
        let called = |(at, member): (usize, &&OrgMember)| {
            let same = more.iter().filter(|other| **other == more[at]).count() > 1;
            let number = if same || more[at].is_empty() { format!(" ({})", at + 1) } else { String::new() };
            let more = if more[at].is_empty() { String::new() } else { format!(", {}", more[at]) };
            (member.user.clone(), format!("{}{number}{more}", member.name))
        };
        all.iter().enumerate().map(called).collect::<Vec<_>>()
    }).collect()
}

fn about(member: &OrgMember, talks: &[UserId]) -> String {
    // i18n: sharing an artifact, behind the name of somebody who is called the same as another member: you have a chat with this one; part of a list
    let chat = talks.contains(&member.user).then(|| tr!("in your chats"));
    let groups = member.groups.iter().map(|group| readable_slug(group));
    let bio = member.bio.lines().next().unwrap_or_default().trim();
    let bio = match bio.char_indices().nth(ABOUT) {
        Some((end, _)) => format!("{}…", bio[..end].trim_end()),
        None => bio.to_owned(),
    };
    chat.into_iter().chain(groups).chain([bio]).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

//! What this window calls the artifacts of an organization. One can have the
//! same ID as a computer's, or as another organization's, so a name says
//! nothing and is only good here. What somebody reads or plays has another
//! name than its card: it stays the version it is when a newer one arrives.

use std::cell::RefCell;

use clarp_core::chat_key::SHARED;
use clarp_core::org_client::OrgKey;

#[derive(Clone, PartialEq)]
struct Named {
    org: OrgKey,
    id: String,
    /// None for the artifact as it is now.
    version: Option<u64>,
}

thread_local! {
    static NAMES: RefCell<Vec<Named>> = const { RefCell::new(Vec::new()) };
}

fn give(named: Named) -> String {
    NAMES.with_borrow_mut(|names| {
        let at = names.iter().position(|known| *known == named).unwrap_or_else(|| {
            names.push(named);
            names.len() - 1
        });
        format!("{SHARED}{at}")
    })
}

fn look(text: &str) -> Option<Named> {
    let at: usize = text.strip_prefix(SHARED)?.parse().ok()?;
    NAMES.with_borrow(|names| names.get(at).cloned())
}

/// What the window calls artifact `id` of `org`.
pub(crate) fn name(org: &OrgKey, id: &str) -> String {
    give(Named { org: org.clone(), id: id.to_owned(), version: None })
}

/// What it calls one version of it.
pub(super) fn version(org: &OrgKey, id: &str, number: u64) -> String {
    give(Named { org: org.clone(), id: id.to_owned(), version: Some(number) })
}

/// Every name that artifact `id` was ever given, those of its versions too.
pub(super) fn all(org: &OrgKey, id: &str) -> Vec<String> {
    NAMES.with_borrow(|names| {
        let its = names.iter().enumerate().filter(|(_, known)| known.org == *org && known.id == id);
        its.map(|(at, _)| format!("{SHARED}{at}")).collect()
    })
}

/// The artifact the window means by `text`, whichever version it is.
pub(crate) fn named(text: &str) -> Option<(OrgKey, String)> {
    look(text).map(|named| (named.org, named.id))
}

/// The version `text` stands for, unless that is the newest one.
pub(super) fn number(text: &str) -> Option<u64> {
    look(text)?.version
}

/// The card's name for what is read or played as `text`.
pub(crate) fn of_card(text: &str) -> Option<String> {
    named(text).map(|(org, id)| name(&org, &id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_id_in_two_organizations_is_two_artifacts() {
        let (alpha, beta) = (OrgKey::new("org-alpha", "https://alpha.example.test"), OrgKey::new("org-beta", "https://beta.example.test"));
        let (one, other) = (name(&alpha, "art_plan"), name(&beta, "art_plan"));
        assert_ne!(one, other);
        assert_eq!(name(&alpha, "art_plan"), one, "it keeps its name");
        assert_eq!(named(&other), Some((beta, "art_plan".into())));
        for text in ["", "art_plan", "shared:", "shared:x", "shared:9999"] {
            assert_eq!(named(text), None, "{text}");
        }
        assert!(!one.contains("art_plan"), "whoever hears the name learns nothing");
    }

    #[test]
    fn what_is_read_has_another_name_than_its_card() {
        let org = OrgKey::new("org-gamma", "https://gamma.example.test");
        let (card, second, third) = (name(&org, "art_plan"), version(&org, "art_plan", 2), version(&org, "art_plan", 3));
        assert!(card != second && second != third);
        assert_eq!(version(&org, "art_plan", 2), second);
        assert_eq!((number(&card), number(&second), number(&third)), (None, Some(2), Some(3)));
        assert_eq!(named(&third), named(&card));
        assert_eq!(of_card(&third), Some(card.clone()));
        assert_eq!(of_card("art_plan"), None);
        assert_eq!(all(&org, "art_plan"), [card, second, third]);
        assert!(all(&org, "art_other").is_empty());
    }
}

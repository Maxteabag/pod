//! People in New chat.

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{OrgKey, OrgMember};
use clarp_engine::people::{Found, FoundPerson};
use clarp_presenter::people::listed;

fn person(org: &str, name: &str, bio: &str) -> FoundPerson {
    let user = UserId::new(&format!("usr_{}", name.replace(' ', "_"))).unwrap();
    FoundPerson {
        chat: ChatKey::Teammate { org: OrgKey::new(org, &format!("https://{org}.example.test")), user: user.clone() },
        organization: org.into(),
        member: OrgMember { user, name: name.into(), bio: bio.into(), role: "member".into(), groups: Vec::new(), active: true, person: true, picture: None, revision: 1 },
    }
}

fn names(found: &Found, query: &str) -> Vec<(String, String, bool)> {
    let key = |chat: &ChatKey| format!("{chat:?}");
    let rows = listed(found, query, key, |chat| matches!(chat, ChatKey::Teammate { org, .. } if org.org_id == "org-beta"));
    assert!(rows.iter().all(|row| row.team && row.session.is_empty()));
    rows.into_iter().map(|row| (row.name, row.subtitle, row.in_chat)).collect()
}

#[test]
fn the_same_name_in_two_organizations_is_told_apart() {
    let found = Found { people: vec![person("org-alpha", "bob", "Release planning\nand more"), person("org-beta", "bob", "")], ..Found::default() };
    assert_eq!(names(&found, ""), [
        ("bob".into(), "org-alpha, Release planning".into(), false),
        ("bob".into(), "org-beta".into(), true),
    ]);
    let found = Found { people: vec![person("org-alpha", "bob", "Release planning"), person("org-alpha", "carol", "")], ..Found::default() };
    assert_eq!(names(&found, "")[0].1, "Release planning", "there is one organization");
    assert_eq!(names(&found, "")[1].1, "org-alpha");
}

/// Whoever is chosen here is written to, so the list says who each of them is.
#[test]
fn the_same_name_in_one_organization_is_told_apart() {
    let in_groups = |name: &str, groups: &[&str], bio: &str| {
        let mut found = person("org-alpha", name, bio);
        found.member.groups = groups.iter().map(|group| (*group).into()).collect();
        found
    };
    let rows = |people: Vec<FoundPerson>| {
        let found = Found { people, ..Found::default() };
        names(&found, "").into_iter().map(|(name, about, _)| (name, about)).collect::<Vec<_>>()
    };
    assert_eq!(rows(vec![
        in_groups("bob", &["field-team"], "Counts herons"),
        in_groups("Bob", &["design"], ""),
        in_groups("carol", &["design"], ""),
    ]), [
        ("bob".into(), "Field team, Counts herons".into()),
        ("Bob".into(), "org-alpha, Design".into()),
        ("carol".into(), "org-alpha".into()),
    ], "there is one carol");

    // Nothing is known that tells these two apart. Each keeps its number.
    let twins = || vec![in_groups("Bob", &["design"], ""), in_groups("bob", &["design"], "")];
    let mut numbered = ["Bob (1)", "bob (2)"].map(|name| (name.to_owned(), "org-alpha, Design".to_owned()));
    assert_eq!(rows(twins()), numbered);
    numbered.reverse();
    assert_eq!(rows(twins().into_iter().rev().collect()), numbered);
}

/// The answer to a shorter word is still there while the longer one is asked.
#[test]
fn nobody_is_listed_who_does_not_fit_what_is_written_now() {
    let found = Found { people: vec![person("org-alpha", "bob", ""), person("org-alpha", "carol", "")], loading: true, ..Found::default() };
    assert_eq!(names(&found, " CAR ").iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["carol"]);
    // The organization finds the words in any order, and so they are listed.
    let found = Found { people: vec![person("org-alpha", "Design Team", ""), person("org-alpha", "Design", "")], ..Found::default() };
    assert_eq!(names(&found, "team des").iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["Design Team"]);
}

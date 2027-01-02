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

/// The answer to a shorter word is still there while the longer one is asked.
#[test]
fn nobody_is_listed_who_does_not_fit_what_is_written_now() {
    let found = Found { people: vec![person("org-alpha", "bob", ""), person("org-alpha", "carol", "")], loading: true, ..Found::default() };
    assert_eq!(names(&found, " CAR ").iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["carol"]);
    // The organization finds the words in any order, and so they are listed.
    let found = Found { people: vec![person("org-alpha", "Design Team", ""), person("org-alpha", "Design", "")], ..Found::default() };
    assert_eq!(names(&found, "team des").iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["Design Team"]);
}

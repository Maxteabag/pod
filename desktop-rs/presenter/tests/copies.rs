//! A copy for others of something that lies in a chat of two people: the sheet
//! where it is made, and what is said of where it came from.

use chrono::{DateTime, TimeZone, Utc};
use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, Audience, CopiedFrom, OrgMember, Sharing};
use clarp_core::versions::{Author, Version, VersionPage};
use clarp_engine::sharing::{Outcome, Shared, SharingProblem};
use clarp_presenter::history;
use clarp_presenter::sharing::{self, Next, Note, Page, Reach, Say, Seen, Sheet};

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).expect("an ID")
}

fn member(name: &str) -> OrgMember {
    OrgMember { name: name.into(), role: "member".into(), active: true, ..OrgMember::nobody(user(name)) }
}

/// What alice lets these people read.
fn mine(audience: Audience) -> Sharing {
    Sharing {
        artifact_id: "art_1".into(),
        owner: Some(user("alice")),
        audience,
        audience_role: ArtifactRole::View,
        readers: Vec::new(),
        revision: 1,
        can_manage: true,
        my_role: Some(ArtifactRole::Owner),
    }
}

/// alice shares something from their chat with bob.
fn sheet() -> Sheet {
    clarp_core::i18n::set_current("en");
    Sheet::copy(&user("alice"), &user("bob"))
}

fn seen<'a>(sheet: &'a Sheet, found: &'a [OrgMember]) -> Seen<'a> {
    Seen { title: "Field guide", organization: "org-alpha", copy_with: Some("bob"), sheet: Some(sheet), found, members: Some(24), ..Seen::default() }
}

fn offered(page: &Page) -> Vec<&str> {
    page.offered.iter().map(|one| one.name.as_str()).collect()
}

// ---- before it is made

#[test]
fn what_lies_in_a_chat_is_shared_as_a_copy() {
    clarp_core::i18n::set_current("en");
    assert_eq!(Say::Copy.label(), "Share a copy…");
    assert_eq!(Say::of(Some(&mine(Audience::Room))), Say::Nothing, "the chat itself is opened to nobody");
}

/// Who it will be from, and who is told, is said before it is done.
#[test]
fn the_sheet_says_that_it_is_a_copy_and_who_hears_of_it() {
    let sheet = sheet();
    let page = seen(&sheet, &[]).page();
    assert_eq!(page.title, "Share a copy of “Field guide”");
    assert_eq!(page.earlier, "The copy has only the newest version. It says that it’s from your chat with bob, and bob sees in the chat that you shared it.");
    assert_eq!(page.note, Note::default(), "nothing is wrong, and nothing waits");
    assert_eq!((page.people.len(), page.people[0].name.as_str(), page.people[0].said.as_str()), (1, "You", "Owner"), "the copy belongs to whoever makes it");
    assert_eq!((page.done.as_str(), page.ready, page.stop.as_str()), ("Share", false, ""), "nobody was chosen");
    assert!(page.can_add);
}

/// Whoever is in the chat can read it there, so they are not in the way. They
/// can be given the copy all the same.
#[test]
fn the_other_one_of_the_chat_is_not_suggested_and_can_be_found() {
    let (mut sheet, found) = (sheet(), [member("bob"), member("carol"), member("dave")]);
    let talks = [user("bob"), user("dave")];
    let look = |sheet: &Sheet, typed: &'static str| {
        let page = Seen { typed, talks: &talks, ..seen(sheet, &found) }.page();
        offered(&page).into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(look(&sheet, ""), ["dave", "carol"]);
    assert_eq!(look(&sheet, "bo"), ["bob"]);
    sheet.add(&found[0]);
    let change = sheet.change().expect("somebody was chosen");
    assert_eq!((change.audience, change.readers, change.expected), (Audience::Named, vec![(user("bob"), ArtifactRole::View)], 0));
}

#[test]
fn it_says_who_can_open_the_copy_and_speaks_of_no_earlier_versions() {
    let mut sheet = sheet();
    assert_eq!(sheet.reach(), Reach::All);
    sheet.open_to(Audience::Everyone);
    let groups = ["sales".to_owned()];
    let page = Seen { groups: &groups, ..seen(&sheet, &[]) }.page();
    assert_eq!((page.widening.as_str(), page.ready), ("All 24 members of org-alpha can open the copy.", true));
    assert_eq!(page.audiences, ["Only people added", "Everyone in org-alpha", "Sales"]);
    assert_eq!(sheet.widening("org-alpha", None, &[]).as_deref(), Some("Everyone in org-alpha can open the copy."));
    assert_eq!(sheet.widening("", None, &[]).as_deref(), Some("Everyone in the organization can open the copy."));
    assert!(matches!(sheet.done(), Some(Next::Write(change)) if change.audience == Audience::Everyone && change.audience_role == ArtifactRole::View));
    sheet.open_to(Audience::Group("sales".into()));
    assert_eq!(sheet.widening("org-alpha", Some(24), &[]).as_deref(), Some("Everyone in Sales can open the copy."));
}

/// A copy of a copy, and a sheet that was opened for something else, stay what
/// they are.
#[test]
fn only_a_copy_is_called_one() {
    clarp_core::i18n::set_current("en");
    let plain = Sheet::new(&user("alice"), None);
    let page = Seen { copy_with: None, ..seen(&plain, &[]) }.page();
    assert_eq!((page.title.as_str(), page.earlier.as_str()), ("Share “Field guide”", "People can see earlier versions."));
}

// ---- what became of it

/// Nobody shares what they have not seen.
#[test]
fn a_newer_version_is_looked_at_first() {
    clarp_core::i18n::set_current("en");
    let told = sharing::told(&Outcome::Failed(SharingProblem::Newer), "org-alpha");
    assert_eq!(told, Note { text: "There is a newer version, so this wasn’t shared. Look at it first.".into(), trouble: true, again: false });
}

#[test]
fn that_it_was_shared_is_told_as_of_anything_else() {
    clarp_core::i18n::set_current("en");
    let told = sharing::told(&Outcome::Shared(Shared { sharing: Some(mine(Audience::Everyone)), ..Shared::default() }), "org-alpha");
    assert_eq!((told.text.as_str(), told.trouble), ("Shared with everyone in org-alpha", false));
}

// ---- where it came from

fn from(by: &str, with: Option<&str>, changed: bool) -> CopiedFrom {
    CopiedFrom { by: user(by), with: with.map(user), agent: None, changed, ts_ms: 1 }
}

fn said(from: &CopiedFrom, me: &str) -> String {
    clarp_core::i18n::set_current("en");
    let names = ["alice", "bob", "carol"];
    sharing::copied(from, &user(me), |who| names.iter().find(|name| user(name) == *who).map(|name| (*name).to_owned()).unwrap_or_default())
}

#[test]
fn a_copy_names_the_chat_it_came_from() {
    assert_eq!(said(&from("bob", Some("alice"), false), "alice"), "Copied from your chat with bob");
    assert_eq!(said(&from("alice", Some("bob"), false), "alice"), "Copied from your chat with bob", "whoever of the two made it");
    assert_eq!(said(&from("bob", Some("alice"), false), "carol"), "Copied from bob’s chat with alice");
    assert_eq!(said(&from("bob", Some("alice"), true), "carol"), "Copied from bob’s chat with alice\nParts were changed or left out");
}

/// Nobody is made up: a name that is not known yet, or any more, is not said.
#[test]
fn who_it_was_between_is_only_said_where_it_is_known() {
    for (from, me) in [(from("erin", Some("bob"), false), "carol"), (from("bob", Some("erin"), false), "carol"), (from("bob", None, false), "carol"), (from("alice", Some("erin"), false), "alice")] {
        assert_eq!(said(&from, me), "Copied from a chat", "{me}");
    }
}

/// The version that it began with says it in the list, and to whoever is read
/// to.
#[test]
fn its_first_version_says_where_it_came_from() {
    clarp_core::i18n::set_current("en");
    let now: DateTime<Utc> = Utc.with_ymd_and_hms(2026, 12, 24, 18, 0, 0).unwrap();
    let version = |number: u64, note: Option<u64>| Version { number, author: Author::Member("bob".into()), at_ms: 0, restored_from: note, ..Version::default() };
    let list = |versions: Vec<Version>, copied: &str| {
        let page = VersionPage { current: versions[0].number, versions, more: false };
        let rows = history::told_where_from(history::rows(&page, 0, true, &now), copied);
        rows.into_iter().map(|row| (row.note, row.spoken)).collect::<Vec<_>>()
    };
    let rows = list(vec![version(3, Some(1)), version(2, None), version(1, None)], "Copied from bob’s chat with alice\nParts were changed or left out");
    assert_eq!(rows.iter().map(|(note, _)| note.as_str()).collect::<Vec<_>>(), ["Restored from version 1", "", "Copied from bob’s chat with alice\nParts were changed or left out"]);
    assert!(rows[2].1.ends_with("Copied from bob’s chat with alice, Parts were changed or left out"), "{}", rows[2].1);
    assert!(!rows[1].1.contains("Copied"));
    // What is no copy says nothing, and the first version may not be read yet.
    assert_eq!(list(vec![version(1, None)], "")[0].0, "");
    assert!(list(vec![version(3, None), version(2, None)], "Copied from a chat").iter().all(|(note, _)| note.is_empty()));
}

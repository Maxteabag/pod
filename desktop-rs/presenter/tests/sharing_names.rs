//! Nobody is given something by mistake: people and groups of one name are
//! told apart, and the sheet says who can do more than the names on it say.

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactReader, ArtifactRole, Audience, OrgMember, Sharing};
use clarp_presenter::sharing::{self, Page, Seen, Sheet};

use ArtifactRole::{Edit, Owner, View};

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).expect("an ID")
}

/// Somebody called `name`, who is `id` to the organization.
fn member(id: &str, name: &str, groups: &[&str], bio: &str) -> OrgMember {
    let groups = groups.iter().map(|group| (*group).to_owned()).collect();
    OrgMember { name: name.into(), role: "member".into(), groups, bio: bio.into(), active: true, ..OrgMember::nobody(user(id)) }
}

/// What alice shares with these people, each with their ID and name.
fn shared(audience: Audience, audience_role: ArtifactRole, named: &[(&str, &str, ArtifactRole)]) -> Sheet {
    clarp_core::i18n::set_current("en");
    let readers = named.iter().map(|(id, name, role)| ArtifactReader { user: user(id), name: (*name).to_owned(), role: *role });
    let now = Sharing {
        artifact_id: "art_1".into(),
        owner: Some(user("alice")),
        audience,
        audience_role,
        readers: readers.collect(),
        revision: 1,
        can_manage: true,
        my_role: Some(Owner),
    };
    Sheet::new(&user("alice"), Some(now))
}

fn page(sheet: &Sheet, found: &[OrgMember], talks: &[UserId], typed: &str) -> Page {
    Seen { title: "Field guide", organization: "org-alpha", sheet: Some(sheet), found, talks, typed, members: Some(24), ..Seen::default() }.page()
}

fn offered(page: &Page) -> Vec<&str> {
    page.offered.iter().map(|one| one.name.as_str()).collect()
}

fn people(page: &Page) -> Vec<&str> {
    page.people.iter().map(|one| one.name.as_str()).collect()
}

// ---- people of one name

/// Return adds whoever is marked, so what is marked says who it is.
#[test]
fn two_people_of_one_name_are_told_apart() {
    let found = [
        member("bob_1", "bob", &["field-team"], "Counts herons\nand owls"),
        member("bob_2", "Bob", &["design"], ""),
        member("carol", "carol", &["design"], "Draws maps"),
    ];
    let mut sheet = shared(Audience::Named, View, &[]);
    assert_eq!(offered(&page(&sheet, &found, &[], "")), ["bob, Field team, Counts herons", "Bob, Design", "carol"], "carol is the only one");
    assert_eq!(offered(&page(&sheet, &found, &[user("bob_2")], "bo")), ["Bob, in your chats, Design", "bob, Field team, Counts herons"]);

    // On the sheet they are called as they were offered, also when the other
    // one is added too.
    sheet.add(&found[0]);
    assert_eq!(people(&page(&sheet, &found, &[], "")), ["You", "bob, Field team, Counts herons"]);
    assert_eq!(offered(&page(&sheet, &found, &[], "")), ["Bob, Design", "carol"]);
    sheet.add(&found[1]);
    assert_eq!(people(&page(&sheet, &found, &[], "")), ["You", "Bob, Design", "bob, Field team, Counts herons"]);
}

#[test]
fn who_says_nothing_about_themselves_is_numbered() {
    let twins = [member("bob_2", "bob", &["design"], "Draws maps"), member("bob_1", "bob", &["design"], "Draws maps")];
    let quiet = [member("bob_2", "bob", &[], ""), member("bob_1", "bob", &[], "Draws maps")];
    let sheet = shared(Audience::Named, View, &[]);
    assert_eq!(offered(&page(&sheet, &twins, &[], "")), ["bob (2), Design, Draws maps", "bob (1), Design, Draws maps"]);
    assert_eq!(offered(&page(&sheet, &quiet, &[], "")), ["bob (2)", "bob, Draws maps"]);
    // Whoever is found first, each keeps the number.
    let turned = [twins[1].clone(), twins[0].clone()];
    assert_eq!(offered(&page(&sheet, &turned, &[], "")), ["bob (1), Design, Draws maps", "bob (2), Design, Draws maps"]);
    let wordy = [member("bob_1", "bob", &[], "Counts every heron between the pier and the old mill"), quiet[0].clone()];
    assert_eq!(offered(&page(&sheet, &wordy, &[], ""))[0], "bob, Counts every heron between the pier and…");
}

/// The organization gives the names of those who can read it, and nothing
/// else of them. Then it is asked for more.
#[test]
fn whoever_was_on_the_sheet_before_is_looked_at_more_closely() {
    let sheet = shared(Audience::Named, View, &[("bob_1", "bob", View), ("carol", "carol", View)]);
    let others = [member("bob_2", "bob", &["design"], ""), member("dave", "dave", &[], "")];
    assert_eq!(sharing::namesakes(&sheet, &others), [user("bob_1")]);
    assert_eq!(people(&page(&sheet, &others, &[], "")), ["You", "bob (1)", "carol"]);
    let known = [others[0].clone(), member("bob_1", "bob", &["field-team"], "")];
    assert!(sharing::namesakes(&sheet, &known).is_empty(), "it is known already");
    assert_eq!(people(&page(&sheet, &known, &[], "")), ["You", "bob, Field team", "carol"]);
    assert!(sharing::namesakes(&sheet, &others[1..]).is_empty(), "there is only one of that name");
    let both = shared(Audience::Named, View, &[("bob_1", "bob", View), ("bob_2", "bob", View)]);
    assert_eq!(sharing::namesakes(&both, &[]), [user("bob_1"), user("bob_2")]);
}

// ---- groups of one name

#[test]
fn two_groups_of_one_name_are_told_apart() {
    let mut sheet = shared(Audience::Named, View, &[("bob", "bob", View)]);
    let groups = ["design-team", "design_team", "sales_team"].map(str::to_owned);
    let look = |sheet: &Sheet| Seen { groups: &groups, members: Some(24), organization: "org-alpha", sheet: Some(sheet), ..Seen::default() }.page();
    let page = look(&sheet);
    assert_eq!(page.audiences[2..], ["Design team (design-team)", "Design team (design_team)", "Sales team"]);
    sheet.open_to(Audience::Group("design_team".into()));
    assert!(look(&sheet).widening.starts_with("Everyone in Design team (design_team) can open this and its earlier versions."), "{}", look(&sheet).widening);
    sheet.open_to(Audience::Group("sales_team".into()));
    assert!(look(&sheet).widening.starts_with("Everyone in Sales team can open this"), "{}", look(&sheet).widening);
}

// ---- what a name alone doesn't say

const ADMINISTRATORS: &str = "The organization’s administrators have the same access as “Design”.";

/// An organization lets its administrators read what one of its groups can.
#[test]
fn a_group_is_never_alone_with_it() {
    let design = || Audience::Group("design".into());
    let mut sheet = shared(Audience::Named, View, &[]);
    assert!(sheet.beyond("org-alpha", &[]).is_empty());
    sheet.open_to(design());
    assert_eq!(page(&sheet, &[], &[], "").widening, format!("Everyone in Design can open this and its earlier versions. {ADMINISTRATORS}"), "before it is sent");
    assert_eq!(page(&shared(design(), View, &[]), &[], &[], "").widening, ADMINISTRATORS, "and whenever it is looked at");
    let mut copy = Sheet::copy(&user("alice"), &user("bob"));
    copy.open_to(design());
    assert_eq!(page(&copy, &[], &[], "").widening, format!("Everyone in Design can open the copy. {ADMINISTRATORS}"));
    // Everybody there is everybody.
    assert!(shared(Audience::Everyone, View, &[]).beyond("org-alpha", &[]).is_empty());
}

/// What somebody can do is the most of what they were given.
#[test]
fn a_name_takes_nothing_away_from_what_everybody_can_do() {
    let mut sheet = shared(Audience::Everyone, Edit, &[("bob", "bob", Edit), ("carol", "carol", Edit)]);
    assert_eq!(page(&sheet, &[], &[], "").widening, "");
    sheet.set_role(&user("bob"), View);
    assert_eq!(page(&sheet, &[], &[], "").widening, "“Everyone in org-alpha” can edit this, also where “Can view” stands beside a name.");
    sheet.set_role(&user("bob"), Edit);
    sheet.remove(&user("carol"));
    assert_eq!(page(&sheet, &[], &[], "").widening, "Whoever you remove can still open this if they belong to “Everyone in org-alpha”.");
    // Where nobody is let in without a name, a name says it all.
    sheet.open_to(Audience::Named);
    sheet.set_role(&user("bob"), View);
    assert_eq!(page(&sheet, &[], &[], "").widening, "");
    let mut viewed = shared(Audience::Everyone, View, &[("bob", "bob", View)]);
    assert_eq!(page(&viewed, &[], &[], "").widening, "");
    viewed.audience_may(Edit);
    assert_eq!(page(&viewed, &[], &[], "").widening, "“Everyone in org-alpha” can edit this, also where “Can view” stands beside a name.");
}

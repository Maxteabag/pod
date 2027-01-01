//! Who can read an artifact: the small sign on its card, and the sheet where
//! its owner decides.

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactReader, ArtifactRole, Audience, OrgMember, Sharing};
use clarp_core::own_sharing::{OwnShare, ShareState, TakenOut};
use clarp_presenter::sharing::{self, Mark, Reach, Sheet};

use ArtifactRole::{Edit, Owner, View};

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).expect("an ID")
}

/// What alice shares with these people.
fn shared(named: &[(&str, ArtifactRole)]) -> Sharing {
    let readers = named.iter().map(|(name, role)| ArtifactReader { user: user(name), name: (*name).to_owned(), role: *role });
    Sharing {
        artifact_id: "art_1".into(),
        owner: Some(user("alice")),
        audience: Audience::Named,
        audience_role: View,
        readers: readers.collect(),
        revision: 1,
        can_manage: true,
        my_role: Some(Owner),
    }
}

fn open_to(audience: Audience) -> Sharing {
    Sharing { audience, ..shared(&[]) }
}

fn member(name: &str, role: &str) -> OrgMember {
    OrgMember { name: name.into(), role: role.into(), active: true, ..OrgMember::nobody(user(name)) }
}

fn label(sharing: &Sharing) -> Option<String> {
    sharing::mark("org-alpha", &user("alice"), sharing, "bob").map(|mark| mark.label)
}

// ---- the sign

#[test]
fn the_sign_says_who_can_read_it() {
    clarp_core::i18n::set_current("en");
    assert_eq!(label(&shared(&[])), None, "nobody else can");
    assert_eq!(label(&shared(&[("bob", View)])).as_deref(), Some("Shared with bob in org-alpha"));
    assert_eq!(label(&shared(&[("bob", View), ("carol", View), ("dave", Edit)])).as_deref(), Some("Shared with 3 people in org-alpha"));
    assert_eq!(label(&open_to(Audience::Everyone)).as_deref(), Some("Shared with everyone in org-alpha"));
    assert_eq!(label(&Sharing { audience: Audience::Everyone, ..shared(&[("bob", Edit)]) }).as_deref(), Some("Shared with everyone in org-alpha"));
    let group = Audience::Group("engineering".into());
    assert_eq!(label(&open_to(group.clone())).as_deref(), Some("Shared with engineering in org-alpha"));
    let more = Sharing { audience: group.clone(), ..shared(&[("bob", View)]) };
    assert_eq!(label(&more).as_deref(), Some("Shared with engineering and 1 more person in org-alpha"));
    let more = Sharing { audience: group, ..shared(&[("bob", View), ("dave", View)]) };
    assert_eq!(label(&more).as_deref(), Some("Shared with engineering and 2 more people in org-alpha"));
}

/// Nobody is told who else can read what is somebody else's, so it says whose
/// it is. The people of a chat can see who reads what stands in it.
#[test]
fn what_is_somebody_elses_says_whose_it_is() {
    clarp_core::i18n::set_current("en");
    let bobs = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(View), ..shared(&[]) };
    assert_eq!(label(&bobs).as_deref(), Some("Shared by bob in org-alpha"));
    let unknown = sharing::mark("org-alpha", &user("alice"), &bobs, "").expect("it is shared");
    assert_eq!(unknown.label, "Shared in org-alpha");
    assert_eq!(label(&open_to(Audience::Room)), None);
    assert!(sharing::mark("org-alpha", &user("alice"), &bobs, "bob").is_some_and(|mark| mark.words.is_empty()), "a sign alone");
}

fn own(state: ShareState) -> OwnShare {
    OwnShare { org_id: "org_alpha".into(), artifact_id: "art_1".into(), role: Owner, sharing_revision: 1, state, taken_out: TakenOut::default() }
}

fn own_mark(share: &OwnShare, other: &str) -> Option<Mark> {
    sharing::own_mark("org-alpha", &user("alice"), share, Some(&shared(&[("bob", View)])), other)
}

#[test]
fn ones_own_artifact_says_what_the_person_has_to_know() {
    clarp_core::i18n::set_current("en");
    let quiet = Mark { label: "Shared with bob in org-alpha".into(), words: String::new() };
    assert_eq!(own_mark(&own(ShareState::Live), ""), Some(quiet.clone()));
    // A change on its way is nothing to know about, one that cannot get through is.
    assert_eq!(own_mark(&own(ShareState::Sending { failed: false }), ""), Some(quiet));
    let words = |state: ShareState, other: &str| own_mark(&own(state), other).map(|mark| mark.words);
    assert_eq!(words(ShareState::Sending { failed: true }, "").as_deref(), Some("Not sent yet"));
    assert_eq!(words(ShareState::Conflict { revision: 4 }, "bob").as_deref(), Some("Changed by bob too"));
    assert_eq!(words(ShareState::Conflict { revision: 4 }, "").as_deref(), Some("Changed by somebody else too"));
    assert_eq!(words(ShareState::Stopping, "").as_deref(), Some("Still shared, will stop when connected"));
    assert_eq!(words(ShareState::Revoked, "").as_deref(), Some("No longer shared with you"));
    // As long as nobody said with whom, it is not made up.
    let unknown = sharing::own_mark("org-alpha", &user("alice"), &own(ShareState::Live), None, "");
    assert_eq!(unknown.map(|mark| mark.label).as_deref(), Some("Shared in org-alpha"));
}

/// Nothing says that it is shared before the organization has it.
#[test]
fn what_is_not_there_yet_is_not_called_shared() {
    clarp_core::i18n::set_current("en");
    let begun = |failed: bool| OwnShare { artifact_id: String::new(), ..own(ShareState::Sending { failed }) };
    let mark = |share: &OwnShare| sharing::own_mark("org-alpha", &user("alice"), share, None, "");
    assert_eq!(mark(&begun(false)), None);
    let waits = mark(&begun(true)).expect("it waits");
    assert_eq!((waits.words.as_str(), waits.label.as_str()), ("Not sent yet", "Not sent yet"));
}

// ---- the sheet

fn sheet(now: Option<Sharing>) -> Sheet {
    Sheet::new(&user("alice"), now)
}

fn people(sheet: &Sheet) -> Vec<(String, ArtifactRole)> {
    sheet.people().into_iter().map(|reader| (reader.name, reader.role)).collect()
}

fn named(rows: &[(&str, ArtifactRole)]) -> Vec<(String, ArtifactRole)> {
    rows.iter().map(|(name, role)| ((*name).to_owned(), *role)).collect()
}

#[test]
fn somebody_new_can_view_it_until_the_person_says_more() {
    let mut sheet = sheet(None);
    assert!(!sheet.is_shared());
    assert_eq!(sheet.change(), None, "nobody was chosen, so nothing is sent");
    sheet.add(&member("bob", "member"));
    sheet.add(&member("carol", "org_owner"));
    sheet.set_role(&user("carol"), Edit);
    // Whoever was added last is where the person looks.
    assert_eq!(people(&sheet), named(&[("carol", Edit), ("bob", View)]));
    let change = sheet.change().expect("two were chosen");
    assert_eq!((change.audience, change.audience_role, change.expected), (Audience::Named, View, 0));
    assert_eq!(change.readers, [(user("carol"), Edit), (user("bob"), View)]);
    sheet.add(&member("bob", "member"));
    assert_eq!(people(&sheet).len(), 2, "nobody is there twice");
}

/// Only its differences are kept, so what was done and undone sends nothing.
#[test]
fn what_was_undone_changes_nothing() {
    let mut sheet = sheet(Some(shared(&[("bob", Edit), ("dave", View)])));
    assert!(sheet.is_shared());
    sheet.set_role(&user("bob"), View);
    sheet.remove(&user("dave"));
    assert_eq!(people(&sheet), named(&[("bob", View)]));
    assert_eq!(sheet.change().map(|change| (change.readers, change.expected)), Some((vec![(user("bob"), View)], 1)));
    sheet.set_role(&user("bob"), Edit);
    sheet.add(&member("dave", "member"));
    assert_eq!(people(&sheet), named(&[("bob", Edit), ("dave", View)]), "each is where they were");
    assert_eq!(sheet.change(), None);
    sheet.add(&member("carol", "member"));
    sheet.remove(&user("carol"));
    assert_eq!(sheet.change(), None);
}

#[test]
fn it_can_be_opened_to_everybody() {
    clarp_core::i18n::set_current("en");
    let mut sheet = sheet(Some(shared(&[("bob", Edit)])));
    assert_eq!(sheet.audience(), (Audience::Named, View));
    assert_eq!(sheet.widening("org-alpha", Some(24)), None);
    sheet.open_to(Audience::Everyone);
    assert_eq!(sheet.audience(), (Audience::Everyone, View));
    assert_eq!(sheet.widening("org-alpha", Some(24)).as_deref(), Some("All 24 members of org-alpha can open this and its earlier versions."));
    assert_eq!(sheet.widening("org-alpha", None).as_deref(), Some("Everyone in org-alpha can open this and its earlier versions."));
    sheet.audience_may(Edit);
    let change = sheet.change().expect("it was opened");
    assert_eq!((change.audience, change.audience_role, change.readers), (Audience::Everyone, Edit, vec![(user("bob"), Edit)]));
    sheet.open_to(Audience::Named);
    assert_eq!(sheet.change(), None, "what everybody could do says nothing where nobody is let in");
    assert!(!sheet.ends_it(), "bob still reads it");
    sheet.open_to(Audience::Group("engineering".into()));
    assert_eq!(sheet.widening("org-alpha", Some(24)).as_deref(), Some("Everyone in engineering can open this and its earlier versions."));
    // What everybody could do while nobody was let in is not what the person chose.
    let mut closed = self::sheet(Some(Sharing { audience_role: Edit, ..shared(&[]) }));
    closed.open_to(Audience::Everyone);
    assert_eq!(closed.audience(), (Audience::Everyone, View));
    // It was open to them before, so nobody new is let in.
    let open = self::sheet(Some(open_to(Audience::Everyone)));
    assert_eq!(open.widening("org-alpha", Some(24)), None);
}

#[test]
fn it_says_to_whom_it_can_be_opened() {
    clarp_core::i18n::set_current("en");
    let labels = |sheet: &Sheet, groups: &[&str]| {
        let groups: Vec<String> = groups.iter().map(|group| (*group).to_owned()).collect();
        sheet.audiences("org-alpha", &groups).into_iter().map(|(_, label)| label).collect::<Vec<_>>()
    };
    assert_eq!(labels(&sheet(None), &["design", "engineering"]), ["Only people added", "Everyone in org-alpha", "design", "engineering"]);
    // It is open to a group that the person is not in.
    let open = sheet(Some(open_to(Audience::Group("sales".into()))));
    assert_eq!(labels(&open, &["design"]), ["Only people added", "Everyone in org-alpha", "design", "sales"]);
}

/// Somebody else changed it first: that is shown, and what the person chose
/// stays and goes on top of it.
#[test]
fn what_the_person_chose_outlives_what_somebody_else_did() {
    let mut sheet = sheet(Some(shared(&[("bob", View), ("dave", View)])));
    sheet.add(&member("carol", "member"));
    sheet.set_role(&user("bob"), Edit);
    sheet.remove(&user("dave"));
    // Elsewhere bob was taken out, and erin came in.
    let now = Sharing { revision: 2, audience: Audience::Everyone, ..shared(&[("dave", Edit), ("erin", View)]) };
    sheet.outrun(now);
    assert_eq!(people(&sheet), named(&[("carol", View), ("bob", Edit), ("erin", View)]));
    assert_eq!(sheet.audience().0, Audience::Everyone);
    let change = sheet.change().expect("the choices stay");
    assert_eq!(change.expected, 2);
    assert_eq!(change.readers, [(user("carol"), View), (user("bob"), Edit), (user("erin"), View)]);
}

/// After it was done the same people stand where they stood.
#[test]
fn nobody_jumps_when_it_is_done() {
    let mut sheet = sheet(Some(shared(&[("bob", View)])));
    sheet.add(&member("carol", "member"));
    sheet.add(&member("dave", "member"));
    sheet.settled(Some(Sharing { revision: 2, ..shared(&[("bob", View), ("carol", View), ("dave", View)]) }));
    assert_eq!(people(&sheet), named(&[("dave", View), ("carol", View), ("bob", View)]));
    assert_eq!(sheet.change(), None);
    sheet.settled(None);
    assert!(!sheet.is_shared() && sheet.people().is_empty());
}

/// To take everybody out is to stop sharing it, and is asked about like that.
#[test]
fn the_last_one_out_ends_it() {
    let mut sheet = sheet(Some(shared(&[("bob", View)])));
    sheet.remove(&user("bob"));
    assert!(sheet.ends_it());
    sheet.add(&member("carol", "member"));
    assert!(!sheet.ends_it());
    let mut fresh = self::sheet(None);
    fresh.add(&member("bob", "member"));
    fresh.remove(&user("bob"));
    assert!(!fresh.ends_it() && fresh.change().is_none(), "nobody could read it before");
}

/// Whose owner has left: an administrator takes access away, and gives none.
#[test]
fn an_administrator_can_only_take_away() {
    let now = Sharing { my_role: Some(Edit), audience: Audience::Everyone, audience_role: Edit, ..shared(&[("bob", Edit), ("dave", View)]) };
    let mut sheet = sheet(Some(now));
    assert_eq!(sheet.reach(), Reach::Less);
    sheet.add(&member("carol", "member"));
    sheet.set_role(&user("dave"), Edit);
    sheet.open_to(Audience::Group("engineering".into()));
    assert_eq!(sheet.change(), None, "none of this is theirs to do");
    assert_eq!(sheet.people().iter().map(|reader| reader.roles.clone()).collect::<Vec<_>>(), [vec![View, Edit], vec![View]]);
    let audiences: Vec<Audience> = sheet.audiences("org-alpha", &["engineering".to_owned()]).into_iter().map(|(audience, _)| audience).collect();
    assert_eq!(audiences, [Audience::Named, Audience::Everyone]);
    sheet.set_role(&user("bob"), View);
    sheet.remove(&user("dave"));
    sheet.audience_may(View);
    sheet.open_to(Audience::Named);
    let change = sheet.change().expect("all of it takes away");
    assert_eq!((change.audience, change.readers), (Audience::Named, vec![(user("bob"), View)]));
    // Each step back to what it was is no gift either.
    sheet.open_to(Audience::Everyone);
    sheet.audience_may(Edit);
    sheet.set_role(&user("bob"), Edit);
    sheet.add(&member("dave", "member"));
    assert_eq!(sheet.change(), None);
}

/// Somebody who may only read it is told whose it is. There is nothing to
/// change.
#[test]
fn what_is_somebody_elses_is_not_theirs_to_change() {
    let now = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(Edit), ..shared(&[("alice", Edit)]) };
    let mut sheet = sheet(Some(now));
    assert_eq!(sheet.reach(), Reach::Nothing);
    sheet.add(&member("carol", "member"));
    sheet.remove(&user("alice"));
    sheet.open_to(Audience::Everyone);
    assert_eq!(sheet.change(), None);
    assert!(sheet.people()[0].me);
    assert_eq!(sheet.audiences("org-alpha", &[]).len(), 1);
}

// ---- who can be added

#[test]
fn who_the_person_talks_to_comes_first() {
    let found = [member("bob", "member"), member("carol", "org_owner"), member("dave", "member"), member("erin", "member")];
    let talks = [user("erin"), user("carol")];
    let mut sheet = sheet(Some(shared(&[("bob", View)])));
    let names = |sheet: &Sheet, typed: &str| {
        sharing::suggestions(sheet, typed, &found, &talks).iter().map(|member| member.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(names(&sheet, ""), ["erin", "carol", "dave"], "bob has it already");
    // What is typed is looked for at once, before the organization has answered.
    assert_eq!(names(&sheet, " CAR"), ["carol"]);
    assert_eq!(names(&sheet, "a"), ["carol", "dave"]);
    assert!(names(&sheet, "bob").is_empty());
    sheet.add(&found[3]);
    sheet.remove(&user("bob"));
    assert_eq!(names(&sheet, ""), ["carol", "bob", "dave"]);
}

// ---- what is said

#[test]
fn what_was_left_out_is_told_by_what_it_was() {
    clarp_core::i18n::set_current("en");
    let told = |count: u64, kinds: &[(&str, Option<u64>)]| {
        let kinds = kinds.iter().map(|(kind, of)| ((*kind).to_owned(), *of)).collect();
        sharing::left_out(&TakenOut { count, kinds })
    };
    assert_eq!(told(0, &[]), None, "nothing left out, nothing said");
    assert_eq!(
        told(3, &[("email_address", Some(2)), ("org_token", Some(1))]).as_deref(),
        Some("2 email addresses and 1 key were left out of the shared version. Your own copy is unchanged.")
    );
    assert_eq!(told(1, &[("github_token", Some(1))]).as_deref(), Some("1 key was left out of the shared version. Your own copy is unchanged."));
    // Every kind of key is a key to the person.
    let keys = [("private_key", Some(1)), ("bearer_token", Some(1)), ("aws_access_key", Some(1)), ("local_home_path", Some(1)), ("international_phone", Some(2))];
    assert_eq!(
        told(6, &keys).as_deref(),
        Some("2 phone numbers, 3 keys and 1 path on your computer were left out of the shared version. Your own copy is unchanged.")
    );
    assert_eq!(told(2, &[("org_invitation", Some(1)), ("a kind from later", Some(1))]).as_deref(), Some("1 invitation and 1 other private detail were left out of the shared version. Your own copy is unchanged."));
    // A computer from before says what, and not how many of each.
    assert_eq!(
        told(3, &[("email_address", None), ("org_token", None)]).as_deref(),
        Some("3 private details were left out of the shared version: email addresses and keys. Your own copy is unchanged.")
    );
    assert_eq!(told(1, &[]).as_deref(), Some("1 private detail was left out of the shared version. Your own copy is unchanged."));
}

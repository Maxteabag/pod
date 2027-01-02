//! Who can read an artifact: the small sign on its card, and the sheet where
//! its owner decides.

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactReader, ArtifactRole, Audience, OrgMember, Sharing};
use clarp_core::own_sharing::{OwnShare, ShareState, TakenOut};
use clarp_core::versions::Author;
use clarp_engine::sharing::{Outcome, Shared, SharingProblem};
use clarp_presenter::sharing::{self, Mark, Next, Note, Page, Reach, Say, Seen, Sheet};

use ArtifactRole::{Edit, Owner, View};

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{}", name.replace(' ', "_"))).expect("an ID")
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
    sharing::mark("org-alpha", sharing, "bob").map(|mark| mark.label)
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
    assert_eq!(label(&open_to(group.clone())).as_deref(), Some("Shared with Engineering in org-alpha"));
    let more = Sharing { audience: group.clone(), ..shared(&[("bob", View)]) };
    assert_eq!(label(&more).as_deref(), Some("Shared with Engineering and 1 more person in org-alpha"));
    let more = Sharing { audience: group, ..shared(&[("bob", View), ("dave", View)]) };
    assert_eq!(label(&more).as_deref(), Some("Shared with Engineering and 2 more people in org-alpha"));
}

/// Nobody is told who else can read what is somebody else's, so it says whose
/// it is. The people of a chat can see who reads what stands in it.
#[test]
fn what_is_somebody_elses_says_whose_it_is() {
    clarp_core::i18n::set_current("en");
    let bobs = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(View), ..shared(&[]) };
    assert_eq!(label(&bobs).as_deref(), Some("Shared by bob in org-alpha"));
    let unknown = sharing::mark("org-alpha", &bobs, "").expect("it is shared");
    assert_eq!(unknown.label, "Shared in org-alpha");
    assert_eq!(label(&open_to(Audience::Room)), None);
    // This app is not signed in where it is shared.
    let elsewhere = |sharing: &Sharing| sharing::mark("", sharing, "").map(|mark| mark.label);
    assert_eq!(elsewhere(&shared(&[("bob", View)])).as_deref(), Some("Shared in an organization"));
    assert_eq!(elsewhere(&shared(&[])), None);
    assert!(sharing::mark("org-alpha", &bobs, "bob").is_some_and(|mark| mark.words.is_empty()), "a sign alone");
}

/// An organization that cannot name people yet says for whom something is,
/// and not what the person may do. What is private there is theirs alone.
#[test]
fn an_older_organization_says_for_whom_it_is() {
    clarp_core::i18n::set_current("en");
    let older = |audience: Audience| sharing::mark("org-alpha", &Sharing { can_manage: false, my_role: None, ..open_to(audience) }, "");
    assert_eq!(older(Audience::Named), None);
    assert_eq!(older(Audience::Everyone).map(|mark| mark.label).as_deref(), Some("Shared with everyone in org-alpha"));
    assert_eq!(older(Audience::Group("design".into())).map(|mark| mark.label).as_deref(), Some("Shared with Design in org-alpha"));
}

fn own(state: ShareState) -> OwnShare {
    OwnShare { org_id: "org_alpha".into(), artifact_id: "art_1".into(), role: Owner, sharing_revision: 1, state, base: 1, taken_out: TakenOut::default() }
}

fn own_mark(share: &OwnShare, other: Option<&Author>) -> Option<Mark> {
    sharing::own_mark("org-alpha", share, Some(&shared(&[("bob", View)])), "", other)
}

#[test]
fn ones_own_artifact_says_what_the_person_has_to_know() {
    clarp_core::i18n::set_current("en");
    let quiet = Mark { label: "Shared with bob in org-alpha".into(), words: String::new() };
    assert_eq!(own_mark(&own(ShareState::Live), None), Some(quiet.clone()));
    // A change on its way is nothing to know about, one that cannot get through is.
    assert_eq!(own_mark(&own(ShareState::Sending { failed: false }), None), Some(quiet));
    let words = |state: ShareState| own_mark(&own(state), None).expect("there is something to know").words;
    assert_eq!(words(ShareState::Sending { failed: true }), "Not sent yet");
    assert_eq!(words(ShareState::Stopping), "Still shared, will stop when connected");
    // Nobody reads it there, so there is no sign, only what became of it.
    let over = own_mark(&own(ShareState::Revoked), None);
    assert_eq!(over, Some(Mark { label: String::new(), words: "No longer shared with you".into() }));
    // As long as nobody said with whom, it is not made up.
    let unknown = sharing::own_mark("org-alpha", &own(ShareState::Live), None, "", None);
    assert_eq!(unknown.map(|mark| mark.label).as_deref(), Some("Shared in org-alpha"));
}

/// Only who was really faster is named.
#[test]
fn whoever_changed_it_too_is_named() {
    clarp_core::i18n::set_current("en");
    let words = |other: Option<Author>| own_mark(&own(ShareState::Conflict { revision: 4 }), other.as_ref()).expect("there is something to know").words;
    assert_eq!(words(Some(Author::Member("bob".into()))), "Changed by bob too");
    assert_eq!(words(Some(Author::Agent { name: "agent-bob".into(), owner: Some("bob".into()) })), "Changed by agent-bob (bob’s agent) too");
    assert_eq!(words(Some(Author::Me)), "Changed elsewhere too", "from another of the person's devices");
    for unknown in [None, Some(Author::Unknown), Some(Author::Member(String::new()))] {
        assert_eq!(words(unknown), "Changed by somebody else too");
    }
}

/// One's own computer keeps a copy of what somebody else shares. Whose it is
/// and who changed it at the same time can be two people.
#[test]
fn a_copy_of_somebody_elses_says_whose_it_is_and_who_was_faster() {
    clarp_core::i18n::set_current("en");
    let bobs = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(Edit), ..shared(&[("alice", Edit)]) };
    let copy = OwnShare { role: Edit, ..own(ShareState::Conflict { revision: 4 }) };
    let mark = sharing::own_mark("org-alpha", &copy, Some(&bobs), "bob", Some(&Author::Member("carol".into()))).expect("it is shared");
    assert_eq!((mark.label.as_str(), mark.words.as_str()), ("Shared by bob in org-alpha", "Changed by carol too"));
}

/// Nothing says that it is shared before the organization has it.
#[test]
fn what_is_not_there_yet_is_not_called_shared() {
    clarp_core::i18n::set_current("en");
    let begun = |failed: bool| OwnShare { artifact_id: String::new(), ..own(ShareState::Sending { failed }) };
    let mark = |share: &OwnShare| sharing::own_mark("org-alpha", share, None, "", None);
    assert_eq!(mark(&begun(false)), None);
    let waits = mark(&begun(true)).expect("it waits");
    assert_eq!((waits.words.as_str(), waits.label.as_str()), ("Not sent yet", "Not sent yet"));
}

/// What is offered leads somewhere, and says where.
#[test]
fn whoever_decides_shares_it_and_everybody_else_can_look() {
    clarp_core::i18n::set_current("en");
    let bobs = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(View), ..shared(&[]) };
    assert_eq!(Say::of(Some(&shared(&[("bob", View)]))), Say::Decide);
    assert_eq!(Say::of(Some(&shared(&[]))), Say::Decide, "nobody else reads it yet");
    assert_eq!(Say::of(Some(&bobs)), Say::Look);
    assert_eq!(Say::of(Some(&open_to(Audience::Room))), Say::Nothing, "its chat says who reads it");
    assert_eq!(Say::of(None), Say::Nothing);

    let share = own(ShareState::Live);
    assert_eq!((Say::of_own(None, true), Say::of_own(None, false)), (Say::Decide, Say::Nothing), "only where there is somebody to share it with");
    assert_eq!(Say::of_own(Some(&share), false), Say::Decide, "its computer can still be told");
    assert_eq!(Say::of_own(Some(&OwnShare { role: Edit, ..share }), true), Say::Look);
    assert_eq!([Say::Nothing, Say::Look, Say::Decide].map(Say::label), ["", "Who can read this", "Share…"]);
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
    assert_eq!(sheet.widening("org-alpha", Some(24), &[]), None);
    sheet.open_to(Audience::Everyone);
    assert_eq!(sheet.audience(), (Audience::Everyone, View));
    assert_eq!(sheet.widening("org-alpha", Some(24), &[]).as_deref(), Some("All 24 members of org-alpha can open this and its earlier versions."));
    assert_eq!(sheet.widening("org-alpha", None, &[]).as_deref(), Some("Everyone in org-alpha can open this and its earlier versions."));
    sheet.audience_may(Edit);
    let change = sheet.change().expect("it was opened");
    assert_eq!((change.audience, change.audience_role, change.readers), (Audience::Everyone, Edit, vec![(user("bob"), Edit)]));
    sheet.open_to(Audience::Named);
    assert_eq!(sheet.change(), None, "what everybody could do says nothing where nobody is let in");
    assert_eq!(sheet.done(), Some(Next::Close), "bob still reads it");
    sheet.open_to(Audience::Group("engineering".into()));
    assert_eq!(sheet.widening("org-alpha", Some(24), &[]).as_deref(), Some("Everyone in Engineering can open this and its earlier versions."));
    // What everybody could do while nobody was let in is not what the person chose.
    let mut closed = self::sheet(Some(Sharing { audience_role: Edit, ..shared(&[]) }));
    closed.open_to(Audience::Everyone);
    assert_eq!(closed.audience(), (Audience::Everyone, View));
    // It was open to them before, so nobody new is let in.
    let open = self::sheet(Some(open_to(Audience::Everyone)));
    assert_eq!(open.widening("org-alpha", Some(24), &[]), None);
}

#[test]
fn it_says_to_whom_it_can_be_opened() {
    clarp_core::i18n::set_current("en");
    let labels = |sheet: &Sheet, groups: &[&str]| {
        let groups: Vec<String> = groups.iter().map(|group| (*group).to_owned()).collect();
        sheet.audiences("org-alpha", &groups).into_iter().map(|(_, label)| label).collect::<Vec<_>>()
    };
    assert_eq!(labels(&sheet(None), &["design", "engineering"]), ["Only people added", "Everyone in org-alpha", "Design", "Engineering"]);
    // It is open to a group that the person is not in.
    let open = sheet(Some(open_to(Audience::Group("sales".into()))));
    assert_eq!(labels(&open, &["design"]), ["Only people added", "Everyone in org-alpha", "Design", "Sales"]);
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
    sheet.outrun(Some(now));
    assert_eq!(people(&sheet), named(&[("carol", View), ("bob", Edit), ("erin", View)]));
    assert_eq!(sheet.audience().0, Audience::Everyone);
    let change = sheet.change().expect("the choices stay");
    assert_eq!(change.expected, 2);
    assert_eq!(change.readers, [(user("carol"), View), (user("bob"), Edit), (user("erin"), View)]);
}

/// It was ended from somewhere else: what the person chose can still be done.
#[test]
fn what_the_person_chose_outlives_that_somebody_ended_it() {
    let mut sheet = sheet(Some(shared(&[("bob", View)])));
    sheet.add(&member("carol", "member"));
    sheet.outrun(None);
    assert_eq!((people(&sheet), sheet.is_shared()), (named(&[("carol", View)]), false));
    let change = sheet.change().expect("the choice stays");
    assert_eq!((change.expected, change.readers), (0, vec![(user("carol"), View)]));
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
    assert_eq!(sheet.done(), Some(Next::Ask));
    sheet.add(&member("carol", "member"));
    assert_eq!(sheet.done(), sheet.change().map(Next::Write));
    let mut fresh = self::sheet(None);
    fresh.add(&member("bob", "member"));
    fresh.remove(&user("bob"));
    assert_eq!(fresh.done(), None, "nobody could read it before");
}

/// Each button leads to what there is to do, and to nothing where there is
/// nothing.
#[test]
fn a_button_leads_to_what_there_is_to_do() {
    let mut sheet = sheet(None);
    assert_eq!((sheet.done(), sheet.stop(false)), (None, None), "nobody was chosen");
    assert_eq!(sheet.stop(true), Some(Next::Stop), "it is on its way, and nobody could read it yet");
    sheet.add(&member("bob", "member"));
    assert!(matches!(sheet.done(), Some(Next::Write(change)) if change.readers == [(user("bob"), View)]));
    sheet.settled(Some(shared(&[("bob", View)])));
    assert_eq!((sheet.done(), sheet.stop(false)), (Some(Next::Close), Some(Next::Ask)));
    let theirs = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(View), ..shared(&[("alice", View)]) };
    let theirs = self::sheet(Some(theirs));
    assert_eq!((theirs.done(), theirs.stop(false)), (None, None));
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
    // Each word counts by itself, as it does where the organization looks.
    let teams = [member("Design Team Oslo", "member"), member("Team Lead", "member")];
    let words = |typed: &str| sharing::suggestions(&sheet, typed, &teams, &talks).iter().map(|member| member.name.clone()).collect::<Vec<_>>();
    assert_eq!((words("team  design"), words("TEAM").len(), words("team bergen").len()), (vec!["Design Team Oslo".to_owned()], 2, 0));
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

// ---- the sheet as it is drawn

/// What is known of alice's artifact, where alice is in one organization.
fn seen<'a>(sheet: Option<&'a Sheet>) -> Seen<'a> {
    Seen { title: "Field guide", organization: "org-alpha", sheet, ..Seen::default() }
}

fn drawn(page: &Page) -> Vec<(&str, &str)> {
    page.people.iter().map(|person| (person.name.as_str(), person.said.as_str())).collect()
}

fn offered(page: &Page) -> Vec<(&str, &str)> {
    page.offered.iter().map(|person| (person.name.as_str(), person.note.as_str())).collect()
}

#[test]
fn a_sheet_begins_with_its_owner_alone() {
    clarp_core::i18n::set_current("en");
    let found = [member("bob", "member"), member("carol", "org_owner"), member("dave", "member")];
    let talks = [user("carol")];
    let mut sheet = sheet(None);
    let look = |sheet: &Sheet| Seen { found: &found, talks: &talks, ..seen(Some(sheet)) }.page();
    let page = look(&sheet);
    assert_eq!(page.title, "Share “Field guide”");
    assert_eq!(page.organization, "", "there is only one it could be");
    assert_eq!(drawn(&page), [("You", "Owner")]);
    assert_eq!(offered(&page), [("carol", "Owner of org-alpha"), ("bob", "Member"), ("dave", "Member")]);
    assert!(page.can_add && page.note.text.is_empty() && page.stop.is_empty());
    assert_eq!((page.audiences.as_slice(), page.audience), (&["Only people added".to_owned(), "Everyone in org-alpha".to_owned()][..], 0));
    assert!(page.audience_roles.is_empty(), "nobody is let in who could do anything");
    assert_eq!(page.earlier, "People can see earlier versions.");
    assert_eq!((page.done.as_str(), page.ready), ("Share", false), "nobody was chosen");

    sheet.add(&found[0]);
    let page = look(&sheet);
    assert_eq!(drawn(&page), [("You", "Owner"), ("bob", "Can view")]);
    assert_eq!(page.people[1].choices, ["Can view", "Can edit", "Remove"]);
    assert_eq!((page.people[1].choice, page.people[1].user.as_ref()), (0, Some(&found[0].user)));
    assert!(page.people[0].choices.is_empty(), "whose it is stays");
    assert_eq!(offered(&page).len(), 2);
    assert!(page.ready);
}

#[test]
fn a_choice_beside_a_person_does_what_it_says() {
    let mut sheet = sheet(Some(shared(&[("bob", Edit), ("dave", View)])));
    sheet.choose_for(&user("bob"), 0);
    sheet.choose_for(&user("dave"), 2);
    assert_eq!(people(&sheet), named(&[("bob", View)]));
    sheet.choose_for(&user("bob"), 1);
    sheet.choose_for(&user("bob"), 7);
    assert_eq!(people(&sheet), named(&[("bob", Edit)]), "there is no such choice");
}

#[test]
fn what_is_shared_already_is_changed_all_together() {
    clarp_core::i18n::set_current("en");
    let mut sheet = sheet(Some(shared(&[("bob", Edit)])));
    let groups = ["engineering".to_owned()];
    let page = Seen { groups: &groups, members: Some(24), one_of_several: true, ..seen(Some(&sheet)) }.page();
    assert_eq!(page.organization, "org-alpha");
    assert_eq!(page.people[1].choice, 1);
    assert_eq!((page.done.as_str(), page.ready, page.stop.as_str()), ("Done", true, "Stop sharing"));
    sheet.open_to(Audience::Everyone);
    sheet.audience_may(Edit);
    let page = Seen { groups: &groups, members: Some(24), ..seen(Some(&sheet)) }.page();
    assert_eq!((page.audiences.len(), page.audience), (3, 1));
    assert_eq!((page.audience_roles.as_slice(), page.audience_role), (&["Can view".to_owned(), "Can edit".to_owned()][..], 1));
    assert_eq!(page.widening, "All 24 members of org-alpha can open this and its earlier versions.");
}

/// While something is typed the list is the answer to it, and nothing else
/// stands in between.
#[test]
fn what_is_typed_is_answered_in_the_same_place() {
    let both = sheet(Some(shared(&[("bob", View), ("bobby", View)])));
    assert_eq!(Seen { typed: "bob", ..seen(Some(&both)) }.page().found_note, "Everybody with this name can read this already");
    clarp_core::i18n::set_current("en");
    let found: Vec<OrgMember> = (0..9).map(|n| member(&format!("bird-{n}"), "member")).collect();
    let sheet = sheet(Some(shared(&[("bob", View)])));
    let look = |typed: &str, looking: bool| {
        let page = Seen { found: &found, typed, looking, ..seen(Some(&sheet)) }.page();
        (page.people.len(), page.offered.len(), page.found_note, page.more)
    };
    assert_eq!(look("", false), (2, 6, String::new(), false), "only some are suggested");
    assert_eq!(look("bird", false), (0, 9, String::new(), false));
    assert_eq!(look("owl", true), (0, 0, "Looking for people…".into(), false));
    assert_eq!(look("owl", false), (0, 0, "Nobody found".into(), false));
    assert_eq!(look("Bob", false).2, "bob can read this already");
    assert_eq!(look("b", false), (0, 9, String::new(), false), "others are found");
    let more = Seen { found: &found, typed: "bird", more: true, ..seen(Some(&sheet)) }.page();
    assert!(more.more);
    let away = Seen { found: &found, typed: "owl", look_problem: "org-alpha couldn’t be reached", ..seen(Some(&sheet)) }.page();
    assert_eq!(away.found_note, "org-alpha couldn’t be reached");
}

/// Before it is known who can read it there is nothing to choose, and the
/// person is told why.
#[test]
fn what_is_not_known_yet_offers_nothing() {
    clarp_core::i18n::set_current("en");
    let empty = |page: &Page| page.people.is_empty() && page.offered.is_empty() && page.audiences.is_empty() && !page.can_add && page.done.is_empty() && page.stop.is_empty();
    let quick = Seen { reading: true, ..seen(None) }.page();
    assert!(empty(&quick) && quick.note == Note::default(), "what takes a moment says nothing");
    let slow = Seen { reading: true, waited: true, ..seen(None) }.page();
    assert!(empty(&slow) && slow.note.text == "Loading…" && !slow.note.again);

    let nowhere = Seen { organization: "", ..seen(None) }.page();
    assert!(empty(&nowhere));
    assert_eq!(nowhere.note.text, "The computer that keeps this isn’t in an organization you are signed in to.");

    let why = |problem: &SharingProblem| {
        let page = Seen { problem: Some(problem), ..seen(None) }.page();
        assert!(empty(&page) && page.note.trouble, "{problem:?}");
        (page.note.text, page.note.again)
    };
    assert_eq!(why(&SharingProblem::Unreachable), ("Your organization couldn’t be reached. Check your connection and try again.".into(), true));
    assert_eq!(why(&SharingProblem::Away), ("The computer that keeps this didn’t answer.".into(), true));
    assert_eq!(why(&SharingProblem::Closed), ("This isn’t shared with you any more.".into(), false));
    assert_eq!(why(&SharingProblem::Outdated), ("Your organization needs an update before you can share this with people you choose.".into(), false));
    assert_eq!(why(&SharingProblem::Said("No.".into())), ("No.".into(), true));
}

/// Somebody who may only read it sees whose it is, and no control that does
/// nothing.
#[test]
fn what_is_somebody_elses_is_only_looked_at() {
    clarp_core::i18n::set_current("en");
    let now = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(View), audience: Audience::Everyone, ..shared(&[("alice", View)]) };
    let sheet = sheet(Some(now));
    let found = [member("carol", "member")];
    let page = Seen { owner: "bob", found: &found, ..seen(Some(&sheet)) }.page();
    assert_eq!(page.title, "Who can read “Field guide”", "there is nothing to share");
    assert_eq!(Seen { looks_only: true, reading: true, ..seen(None) }.page().title, page.title, "from the first moment on");
    assert_eq!(drawn(&page), [("bob", "Owner"), ("You", "Can view")]);
    assert!(page.people.iter().all(|person| person.choices.is_empty()));
    assert_eq!(page.audiences, ["Everyone in org-alpha"]);
    assert_eq!(page.audience_roles, ["Can view"]);
    assert_eq!(page.note, Note { text: "Only bob can change who can read this.".into(), ..Note::default() });
    assert!(!page.can_add && page.offered.is_empty() && page.done.is_empty() && page.stop.is_empty());
    let unknown = Seen { owner: "", ..seen(Some(&sheet)) }.page();
    assert_eq!(unknown.note.text, "Only its owner can change who can read this.");
    assert_eq!(drawn(&unknown)[0], ("Somebody else", "Owner"));
}

/// What was sent in a chat is the chat's, also for whoever sent it.
#[test]
fn what_belongs_to_a_chat_is_only_looked_at() {
    clarp_core::i18n::set_current("en");
    let sheet = sheet(Some(open_to(Audience::Room)));
    let page = seen(Some(&sheet)).page();
    assert_eq!(page.note.text, "This belongs to a chat. Only the people in it can read it.");
    assert_eq!((page.audiences, page.audience_roles), (vec!["Only the people in its chat".to_owned()], Vec::new()));
    assert!(!page.can_add && page.done.is_empty() && page.stop.is_empty());
}

/// What its organization does not have yet was read by nobody, so taking it
/// back asks nothing.
#[test]
fn what_is_still_on_its_way_can_be_taken_back() {
    clarp_core::i18n::set_current("en");
    let sheet = sheet(None);
    let page = Seen { waits: true, ..seen(Some(&sheet)) }.page();
    assert_eq!(page.note, Note { text: "This will be shared when org-alpha can be reached.".into(), ..Note::default() });
    assert_eq!((page.stop.as_str(), page.done.as_str(), page.ready), ("Don’t share", "Share", false));
    let taken_back = OwnShare { artifact_id: String::new(), ..own(ShareState::Stopping) };
    assert_eq!(sharing::own_mark("org-alpha", &taken_back, None, "", None), None);
}

/// Its organization is away. What was known before is there, and the computer
/// that keeps it ends it by itself later, whoever reads it.
#[test]
fn it_can_be_stopped_while_its_organization_is_away() {
    clarp_core::i18n::set_current("en");
    let away = SharingProblem::Unreachable;
    let known = sheet(Some(shared(&[("bob", View)])));
    let page = Seen { problem: Some(&away), ..seen(Some(&known)) }.page();
    assert!(page.note.trouble && page.note.again, "{:?}", page.note);
    assert_eq!((page.stop.as_str(), drawn(&page)), ("Stop sharing", vec![("You", "Owner"), ("bob", "Can view")]));

    let unknown = Seen { problem: Some(&away), can_end: true, ..seen(None) };
    let page = unknown.page();
    assert_eq!((page.stop.as_str(), page.question.as_str()), ("Stop sharing", ""));
    assert!(page.people.is_empty() && page.audiences.is_empty() && page.done.is_empty() && !page.can_add, "nothing else is made up");
    let page = Seen { asks: true, ..unknown }.page();
    let question = "Your copy stays with you. Others lose access once this has reached your organization. What they already saved or read can’t be taken back.";
    assert_eq!((page.stop.as_str(), page.question.as_str()), ("Stop sharing", question));
}

/// The person took it back, and its organization has not heard of it. Nothing
/// that is chosen now would last.
#[test]
fn what_is_being_taken_back_is_only_looked_at() {
    clarp_core::i18n::set_current("en");
    let known = sheet(Some(shared(&[("bob", View)])));
    for problem in [None, Some(&SharingProblem::Unreachable)] {
        let page = Seen { ends: true, problem, ..seen(Some(&known)) }.page();
        assert_eq!(page.title, "Who can read “Field guide”");
        assert_eq!(page.note, Note { text: "Still shared, will stop when connected".into(), ..Note::default() });
        assert_eq!(drawn(&page), [("You", "Owner"), ("bob", "Can view")]);
        assert!(page.people.iter().all(|person| person.choices.is_empty()) && !page.can_add && page.offered.is_empty());
        assert_eq!((page.done.as_str(), page.ready, page.stop.as_str()), ("", false, ""));
        let page = Seen { ends: true, problem, ..seen(None) }.page();
        assert_eq!((page.note.text.as_str(), page.stop.as_str()), ("Still shared, will stop when connected", ""));
    }
}

/// What was chosen on the sheet before comes to nothing, so it only says who
/// can read it now, and offers nobody else.
#[test]
fn what_is_being_taken_back_shows_nothing_that_was_chosen() {
    clarp_core::i18n::set_current("en");
    let mut chosen = sheet(Some(Sharing { audience: Audience::Everyone, ..shared(&[("bob", View)]) }));
    chosen.add(&member("carol", "member"));
    chosen.set_role(&user("bob"), Edit);
    chosen.open_to(Audience::Named);
    let page = Seen { ends: true, groups: &["engineering".to_owned()], ..seen(Some(&chosen)) }.page();
    assert_eq!(drawn(&page), [("You", "Owner"), ("bob", "Can view")]);
    assert_eq!((page.audiences.as_slice(), page.audience), (["Everyone in org-alpha".to_owned()].as_slice(), 0));
    assert_eq!((page.audience_roles.as_slice(), page.audience_role), (["Can view".to_owned()].as_slice(), 0));
    // Once it goes on being shared, the choices are there again.
    let page = seen(Some(&chosen)).page();
    assert_eq!(drawn(&page), [("You", "Owner"), ("carol", "Can view"), ("bob", "Can edit")]);
    assert_eq!(page.audiences[page.audience], "Only people added");
}

/// Its owner has left, and an administrator sees to who can read it.
#[test]
fn an_administrator_is_told_what_they_can_do() {
    clarp_core::i18n::set_current("en");
    let now = Sharing { owner: Some(user("bob")), my_role: Some(Edit), ..shared(&[("carol", Edit), ("dave", View)]) };
    let sheet = sheet(Some(now));
    let page = Seen { owner: "bob", ..seen(Some(&sheet)) }.page();
    assert_eq!(page.note.text, "bob has left. You can take access away, but you can’t give it.");
    assert_eq!(page.people.iter().map(|person| person.choices.len()).collect::<Vec<_>>(), [0, 3, 2]);
    assert!(!page.can_add && page.stop == "Stop sharing" && page.ready && page.done == "Done");
    let asked = Seen { owner: "bob", asks: true, ..seen(Some(&sheet)) }.page();
    assert_eq!(asked.question, "Nobody can open it then, and you can’t either. What they already saved or read can’t be taken back.");
}

#[test]
fn nothing_else_can_be_done_while_something_is_done() {
    clarp_core::i18n::set_current("en");
    let mut fresh = sheet(None);
    fresh.add(&member("bob", "member"));
    let page = Seen { busy: true, ..seen(Some(&fresh)) }.page();
    assert_eq!((page.done.as_str(), page.ready, page.busy), ("Sharing…", false, true));
    let shared = sheet(Some(shared(&[("bob", View)])));
    let page = Seen { busy: true, ..seen(Some(&shared)) }.page();
    assert_eq!((page.done.as_str(), page.ready), ("Saving…", false));
}

/// To stop is asked about once, and says what it does and what it can't do.
#[test]
fn to_stop_asks_once() {
    clarp_core::i18n::set_current("en");
    let shared = sheet(Some(shared(&[("bob", View)])));
    assert_eq!(seen(Some(&shared)).page().question, "");
    let page = Seen { asks: true, ..seen(Some(&shared)) }.page();
    assert_eq!(page.question, "Your copy stays with you. Others lose access now. What they already saved or read can’t be taken back.");
    // Nobody is promised what has to wait, whatever it waits for.
    for problem in [SharingProblem::Unreachable, SharingProblem::Outdated, SharingProblem::Away] {
        let later = Seen { asks: true, problem: Some(&problem), ..seen(Some(&shared)) }.page();
        assert_eq!(later.question, "Your copy stays with you. Others lose access once this has reached your organization. What they already saved or read can’t be taken back.");
    }
}

/// What went wrong stands beside what the person chose, which is still there.
#[test]
fn what_went_wrong_is_told_beside_the_choices() {
    clarp_core::i18n::set_current("en");
    let mut sheet = sheet(Some(shared(&[("bob", View)])));
    sheet.add(&member("carol", "member"));
    let outrun = sharing::told(&Outcome::Outrun, "org-alpha");
    assert_eq!(outrun, Note { text: "Who can read this was changed at the same time. What you chose is still here.".into(), trouble: true, again: false });
    let page = Seen { told: Some(&outrun), ..seen(Some(&sheet)) }.page();
    assert_eq!(page.note, outrun);
    assert!(page.ready && page.people.len() == 3);
}

/// What others do not see is told where it is decided who they are, also when
/// the sheet is opened again.
#[test]
fn the_sheet_tells_what_others_do_not_see() {
    clarp_core::i18n::set_current("en");
    let sheet = sheet(Some(shared(&[("bob", View)])));
    let taken = TakenOut { count: 1, kinds: vec![("email_address".into(), Some(1))] };
    let page = Seen { taken_out: Some(&taken), ..seen(Some(&sheet)) }.page();
    assert_eq!(page.left_out, "1 email address was left out of the shared version. Your own copy is unchanged.");
    assert_eq!(seen(Some(&sheet)).page().left_out, "");
    // That it was done stands beside it, and is no trouble.
    let told = Note { text: "Shared with bob in org-alpha".into(), ..Note::default() };
    assert_eq!(Seen { told: Some(&told), ..seen(Some(&sheet)) }.page().note, told);
}

/// Nothing is called done before it is.
#[test]
fn what_became_of_it_is_told_in_a_few_words() {
    clarp_core::i18n::set_current("en");
    let now = shared(&[("bob", View)]);
    let told = |outcome: &Outcome| {
        let note = sharing::told(outcome, "org-alpha");
        assert!(!note.trouble && !note.again, "{outcome:?}");
        note.text
    };
    let waits = Outcome::Shared(Shared { waits: true, ..Shared::default() });
    assert_eq!(told(&Outcome::Shared(Shared { sharing: Some(now), ..Shared::default() })), "Shared with bob in org-alpha");
    assert_eq!(told(&waits), "This will be shared when org-alpha can be reached.");
    assert_eq!(sharing::told(&waits, "").text, "This will be shared when the organization can be reached.");
    assert_eq!(told(&Outcome::Shared(Shared::default())), "Shared in org-alpha", "nobody said who can read it");
    assert_eq!(told(&Outcome::Shared(Shared { sharing: Some(shared(&[])), ..Shared::default() })), "Nobody else can read this any more.");
    assert_eq!(told(&Outcome::Stopped), "Nobody else can read this any more.");
    assert_eq!(told(&Outcome::WillStop), "Still shared, will stop when connected");
    assert_eq!(told(&Outcome::Unsent), "This won’t be shared.");
    let failed = sharing::told(&Outcome::Failed(SharingProblem::Away), "org-alpha");
    assert_eq!(failed, Note { text: "The computer that keeps this didn’t answer.".into(), trouble: true, again: false });
}

#[test]
fn the_person_chooses_the_organization_while_they_can() {
    clarp_core::i18n::set_current("en");
    let sheet = sheet(None);
    let places = ["org-alpha".to_owned(), "org-beta".to_owned()];
    let page = Seen { places: &places, one_of_several: true, ..seen(Some(&sheet)) }.page();
    assert_eq!((page.places.as_slice(), page.place), (&places[..], 0));
    assert_eq!(page.organization, "", "the choice says it");
    let page = Seen { places: &places, place: 1, organization: "org-beta", one_of_several: true, ..seen(Some(&sheet)) }.page();
    assert_eq!(page.place, 1);
    // There is one it can be in, though the person belongs to more of them.
    let page = Seen { places: &places[..1], one_of_several: true, ..seen(Some(&sheet)) }.page();
    assert!(page.places.is_empty() && page.organization == "org-alpha");
}

/// The app is not signed in there, so only the answer says who looks at it.
#[test]
fn whoever_looks_at_it_is_found_in_the_answer() {
    let mine = shared(&[("bob", View), ("carol", View)]);
    assert_eq!(sharing::whoever_looks(&mine), Some(&user("alice")));
    let theirs = Sharing { owner: Some(user("bob")), can_manage: false, my_role: Some(View), ..shared(&[("alice", View)]) };
    assert_eq!(sharing::whoever_looks(&theirs), Some(&user("alice")));
    let open = Sharing { audience: Audience::Everyone, readers: Vec::new(), ..theirs };
    assert_eq!(sharing::whoever_looks(&open), None, "nobody says who that is");
}

/// Its computer shares it with an organization that this app is not signed in
/// to: what is there can be taken back, and nobody can be found to add.
#[test]
fn without_a_sign_in_nobody_can_be_added() {
    clarp_core::i18n::set_current("en");
    let sheet = sheet(Some(shared(&[("bob", View)])));
    let page = Seen { organization: "", ..seen(Some(&sheet)) }.page();
    assert!(!page.can_add && page.stop == "Stop sharing" && page.people.len() == 2);
    assert_eq!(page.note, Note { text: "Sign in to this organization to add people.".into(), ..Note::default() });
    assert_eq!(page.audiences, ["Only people added", "Everyone in the organization"]);
    let mut open = sheet;
    open.choose_audience(&[], 1);
    open.choose_audience_role(1);
    assert_eq!(open.audience(), (Audience::Everyone, Edit));
    let page = Seen { organization: "", members: Some(24), ..seen(Some(&open)) }.page();
    let warned = "Everyone in the organization can open this and its earlier versions. \
        “Everyone in the organization” can edit this, also where “Can view” stands beside a name.";
    assert_eq!(page.widening, warned);
}

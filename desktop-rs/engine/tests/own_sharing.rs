//! An artifact of one's own and who else can read it, all the way from the
//! computer that keeps it to the organization where others do: both are the
//! fakes, and they talk to each other.

mod common;
#[path = "common/people.rs"]
mod desk;
#[path = "common/sheet.rs"]
mod sheet;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, Audience, OrgKey, SharingChange};
use clarp_core::own_sharing::{OwnShare, ShareState};
use clarp_engine::Engine;
use clarp_engine::sharing::{Outcome, Place};
use clarp_net::sharing::SharingProblem;
use common::{Driver, Host};
use desk::{connection, org};
use serde_json::{Value, json};
use sheet::Desk;

const SHARES: &str = "/__control/artifact-sharing";

/// Where alice is signed in.
fn place(org: &Host, name: &str) -> Place {
    Place { org: connection(org, name).key(), me: UserId::new("usr_alice").unwrap() }
}

/// A computer of alice that works for these organizations. Nobody else reads
/// its plan, and one of its agents asks alice something.
fn computer(name: &str, orgs: &[(&Host, &str)]) -> (Host, Driver) {
    let host = Host::start(name);
    let row = |(org, name): &(&Host, &str)| json!({"org_id": name.replace('-', "_"), "name": name, "url": org.base, "user_id": "usr_alice", "host_id": "hst_alice", "agents": []});
    host.control("/__control/orgs", json!({"rows": orgs.iter().map(row).collect::<Vec<_>>()}));
    host.control(SHARES, json!({"on": true, "hears_agents": true}));
    host.control("/__control/artifact-history", json!({"on": true}));
    let made = |id: &str, kind: &str, more: Value| {
        let mut row = json!({"artifact_id": id, "type": kind, "title": "Plan", "session": "rachel", "agent_id": "a1", "created_at": 1000, "updated_at": 1000, "status": "ready"});
        row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        row
    };
    host.control("/__control/artifacts", json!({"artifacts": [
        made("plan", "document", json!({"content": "One boat.", "summary": "For Friday"})),
        made("ask", "decision", json!({"options": ["Yes", "No"]})),
    ]}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_updates();
    d.until("the plan", |engine| engine.artifact_row("plan").is_some() && engine.host_mode_info().org_sharing);
    (host, d)
}

/// The sheet of the plan, for somebody who is signed in to `mine`.
fn opened(d: &Driver, mine: &[Place]) -> Desk {
    let mut desk = Desk::new();
    desk.readers.open_own(d.engine.own_artifact("plan").expect("it can be shared"), mine.to_vec());
    desk.until("it was read", |open| !open.reading);
    desk
}

fn share(engine: &Engine) -> Option<OwnShare> {
    let row = engine.artifact_row("plan")?;
    OwnShare::of(&row)
}

fn to(audience: Audience, readers: &[(&str, ArtifactRole)], expected: u64) -> SharingChange {
    let readers = readers.iter().map(|(name, role)| (UserId::new(&format!("usr_{name}")).unwrap(), *role)).collect();
    SharingChange { audience, audience_role: ArtifactRole::View, readers, expected }
}

/// Title, text, who of everybody can read it, and who by name.
fn there(org: &Host) -> Vec<(String, String, String, Vec<String>)> {
    let state = org.control_json("/__control/state", json!({}));
    let text = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_owned();
    let named = |row: &Value| row["members"].as_array().unwrap().iter().map(|member| format!("{} {}", text(member, "display_name"), text(member, "role"))).collect();
    state["artifacts"].as_array().unwrap().iter().map(|row| (text(row, "title"), text(row, "content"), text(row, "scope"), named(row))).collect()
}

fn names(desk: &Desk) -> Vec<String> {
    desk.open().now.iter().flat_map(|now| now.readers.iter().map(|reader| reader.name.clone())).collect()
}

#[test]
fn ones_own_artifact_is_shared_changed_and_closed_again() {
    let org = org("own-sharing-org", &[]);
    let alpha = place(&org, "org-alpha");
    let (host, mut d) = computer("own-sharing", &[(&org, "org-alpha")]);
    assert!(d.engine.own_artifact("plan").unwrap().share.is_none());
    let mut sheet = opened(&d, std::slice::from_ref(&alpha));
    assert_eq!((sheet.open().place.as_ref(), sheet.number(), sheet.open().places.len()), (Some(&alpha), None, 1));

    host.control(SHARES, json!({"taken_out": {"count": 2, "kinds": ["email_address"], "by_kind": {"email_address": 2}}}));
    let Outcome::Shared(shared) = sheet.writes(to(Audience::Named, &[("bob", ArtifactRole::View)], 0)) else { panic!("it is shared") };
    assert_eq!(shared.taken_out.count, 2);
    assert_eq!((names(&sheet), sheet.number()), (vec!["bob".to_owned()], Some(1)));
    assert_eq!(there(&org), [("Plan".into(), "One boat.".into(), "private".into(), vec!["bob view".to_owned()])]);
    d.until("the row says so", |engine| share(engine).is_some_and(|share| share.state == ShareState::Live));
    let row = share(&d.engine).unwrap();
    assert_eq!((row.org_id.as_str(), row.role, row.sharing_revision, row.taken_out.count), ("org_alpha", ArtifactRole::Owner, 1, 2));
    assert_eq!(d.engine.own_artifact_at(&alpha.org, &row.artifact_id).as_deref(), Some("plan"), "what the organization shows is the same artifact");
    assert_eq!(d.engine.own_artifact_at(&alpha.org, "art_99"), None);
    assert_eq!(d.engine.own_artifact_at(&OrgKey::new("org_beta", &org.base), &row.artifact_id), None);

    // In the same sheet, and in one that is opened later.
    assert!(matches!(sheet.writes(to(Audience::Everyone, &[("bob", ArtifactRole::Edit)], 1)), Outcome::Shared(_)));
    assert_eq!(there(&org)[0].2, "org");
    d.until("the row counts it", |engine| share(engine).is_some_and(|share| share.sharing_revision == 2));
    let mut later = opened(&d, &[alpha]);
    assert_eq!((names(&later), later.number(), later.open().now.as_ref().unwrap().audience.clone()), (vec!["bob".to_owned()], Some(2), Audience::Everyone));

    later.readers.stop();
    assert_eq!((later.told(), later.number()), (Outcome::Stopped, None));
    d.until("nobody else reads it", |engine| share(engine).is_none());
    assert!(there(&org).is_empty());
    later.readers.write(to(Audience::Everyone, &[], 0));
    assert!(!later.open().busy, "whoever shares it again opens it again");
    assert!(org.log().iter().all(|line| !line["path"].as_str().unwrap_or_default().starts_with("/v1/artifacts")), "its computer does all of it");
}

/// It is filled in like any other sheet. Its computer asks the person before
/// it does anything, and they can press the same button themselves.
#[test]
fn what_an_agent_presses_waits_for_the_person() {
    let org = org("own-sharing-agent-org", &[]);
    let alpha = place(&org, "org-alpha");
    let (host, d) = computer("own-sharing-agent", &[(&org, "org-alpha")]);
    let waits = || Outcome::Failed(SharingProblem::Said("This waits for your answer in your agent’s chat.".to_owned()));
    let mut sheet = opened(&d, &[alpha]);
    sheet.readers.asked_by(true);
    assert_eq!(sheet.writes(to(Audience::Everyone, &[], 0)), waits());
    assert!(there(&org).is_empty() && !sheet.open().busy && sheet.open().places.len() == 1, "nobody reads it, and the sheet is as it was");

    sheet.readers.asked_by(false);
    assert!(matches!(sheet.writes(to(Audience::Everyone, &[], 0)), Outcome::Shared(_)));
    sheet.readers.asked_by(true);
    sheet.readers.stop();
    assert_eq!((sheet.told(), sheet.number()), (waits(), Some(1)));
    assert_eq!(there(&org)[0].2, "org", "everybody reads it as before");
    let marks = |path: &str| host.requests("POST", path).iter().map(|request| request["agent_action"].clone()).collect::<Vec<_>>();
    assert_eq!((marks("/artifacts/plan/share-to-org"), marks("/artifacts/plan/org-sync")), (vec![json!("1"), json!(null)], vec![json!("1")]));
}

#[test]
fn whoever_was_slower_sees_what_the_other_chose() {
    let org = org("own-sharing-race-org", &[]);
    let alpha = place(&org, "org-alpha");
    let (_host, mut d) = computer("own-sharing-race", &[(&org, "org-alpha")]);
    opened(&d, std::slice::from_ref(&alpha)).writes(to(Audience::Named, &[("bob", ArtifactRole::View)], 0));
    d.until("the row says so", |engine| share(engine).is_some_and(|share| !share.artifact_id.is_empty()));
    let (mut here, mut phone) = (opened(&d, std::slice::from_ref(&alpha)), opened(&d, &[alpha]));
    assert!(matches!(phone.writes(to(Audience::Everyone, &[], 1)), Outcome::Shared(_)));
    assert_eq!(here.writes(to(Audience::Named, &[("carol", ArtifactRole::View)], 1)), Outcome::Outrun);
    assert_eq!((here.number(), here.open().now.as_ref().unwrap().audience.clone()), (Some(2), Audience::Everyone));
    assert!(matches!(here.writes(to(Audience::Named, &[("carol", ArtifactRole::View)], 2)), Outcome::Shared(_)));
    assert_eq!(there(&org)[0].3, ["carol view"]);
}

/// Nothing is refused because an organization is away, and nothing says that
/// it is done before it is.
#[test]
fn what_an_organization_that_is_away_has_to_do_waits() {
    let org = org("own-sharing-away-org", &[]);
    let alpha = place(&org, "org-alpha");
    let (_host, mut d) = computer("own-sharing-away", &[(&org, "org-alpha")]);
    let mut sheet = opened(&d, std::slice::from_ref(&alpha));
    org.control("/__control/offline", json!({}));
    let Outcome::Shared(shared) = sheet.writes(to(Audience::Named, &[("bob", ArtifactRole::View)], 0)) else { panic!("it waits") };
    assert_eq!((shared.sharing, shared.waits, sheet.number()), (None, true, None));
    d.until("it waits", |engine| share(engine).is_some_and(|share| share.state == ShareState::Sending { failed: true }));
    // What nobody has read yet can be taken back, and given once more.
    let mut again = opened(&d, std::slice::from_ref(&alpha));
    assert!(again.open().waits && again.open().now.is_none());
    again.readers.stop();
    assert_eq!(again.told(), Outcome::Unsent);
    assert!(!again.open().waits);
    d.until("nothing is shared", |engine| share(engine).is_none_or(|share| share.state == ShareState::Stopping));
    org.control("/__control/online", json!({}));
    d.until("and it stays so", |engine| share(engine).is_none());
    assert!(there(&org).is_empty());

    org.control("/__control/offline", json!({}));
    let mut sheet = opened(&d, std::slice::from_ref(&alpha));
    assert!(matches!(sheet.writes(to(Audience::Named, &[("bob", ArtifactRole::View)], 0)), Outcome::Shared(shared) if shared.waits));
    org.control("/__control/online", json!({}));
    d.until("it is there", |engine| share(engine).is_some_and(|share| share.state == ShareState::Live));
    assert_eq!(there(&org)[0].3, ["bob view"]);

    let mut before = opened(&d, std::slice::from_ref(&alpha));
    org.control("/__control/offline", json!({}));
    before.readers.stop();
    assert_eq!((before.told(), names(&before)), (Outcome::WillStop, vec!["bob".to_owned()]));
    // Nobody has to say first who reads it.
    let mut since = opened(&d, &[alpha]);
    assert_eq!((&since.open().problem, since.number()), (&Some(SharingProblem::Unreachable), None));
    since.readers.stop();
    assert_eq!(since.told(), Outcome::WillStop);
    d.until("it is still shared", |engine| share(engine).is_some_and(|share| share.state == ShareState::Stopping));
    org.control("/__control/online", json!({}));
    d.until("nobody else reads it", |engine| share(engine).is_none());
    assert!(there(&org).is_empty());
}

#[test]
fn the_person_chooses_the_organization_once() {
    let (alpha, beta) = (org("own-sharing-alpha", &[]), org("own-sharing-beta", &["--org", "org-beta"]));
    let (here, other) = (place(&alpha, "org-alpha"), place(&beta, "org-beta"));
    let (_host, d) = computer("own-sharing-both", &[(&alpha, "org-alpha"), (&beta, "org-beta")]);
    let mut sheet = opened(&d, &[here.clone(), other.clone()]);
    assert_eq!((sheet.open().places.as_slice(), sheet.open().place.as_ref()), ([here.clone(), other.clone()].as_slice(), Some(&here)));
    sheet.readers.choose(&other.org);
    assert_eq!(sheet.open().place.as_ref(), Some(&other));
    assert!(matches!(sheet.writes(to(Audience::Everyone, &[], 0)), Outcome::Shared(_)));
    assert!(there(&alpha).is_empty() && there(&beta).len() == 1);
    // An artifact is in one organization at a time.
    sheet.readers.choose(&here.org);
    assert_eq!((sheet.open().place.as_ref(), sheet.open().places.as_slice()), (Some(&other), [other.clone()].as_slice()));
}

/// Two copies of one server have one ID, and that is all a computer says of
/// where it shares something. Nobody is told then that it is the other one.
#[test]
fn an_organization_is_not_taken_for_another_one_with_its_id() {
    let org = org("own-sharing-twins", &[]);
    let alpha = place(&org, "org-alpha");
    let twin = Place { org: OrgKey::new(&alpha.org.org_id, "https://twin.example.test"), ..alpha.clone() };
    let (_host, mut d) = computer("own-sharing-twin", &[(&org, "org-alpha")]);
    let both = [[twin.clone(), alpha.clone()], [alpha.clone(), twin]];
    let mut sheet = opened(&d, &both[0]);
    assert_eq!(sheet.open().place.as_ref(), Some(&alpha), "where it works its computer says with the address");
    assert!(matches!(sheet.writes(to(Audience::Named, &[("bob", ArtifactRole::View)], 0)), Outcome::Shared(_)));
    d.until("the row says so", |engine| share(engine).is_some_and(|share| !share.artifact_id.is_empty()));
    for mine in &both {
        assert!(opened(&d, mine).open().place.is_none());
    }
    assert_eq!(opened(&d, std::slice::from_ref(&alpha)).open().place.as_ref(), Some(&alpha));
}

#[test]
fn it_is_shared_only_where_its_computer_works_for_the_same_person() {
    let (alpha, beta) = (org("own-sharing-there", &[]), org("own-sharing-elsewhere", &["--org", "org-beta"]));
    let (host, d) = computer("own-sharing-where", &[(&alpha, "org-alpha")]);
    let somebody_else = Place { me: UserId::new("usr_carol").unwrap(), ..place(&alpha, "org-alpha") };
    let sheet = opened(&d, &[place(&beta, "org-beta"), somebody_else]);
    let open = sheet.open();
    assert!(open.place.is_none() && open.places.is_empty() && open.problem.is_none());

    host.control("/__control/outage", json!({"seconds": 30}));
    let mut sheet = opened(&d, &[place(&alpha, "org-alpha")]);
    assert_eq!(sheet.open().problem, Some(SharingProblem::Away));
    host.control("/__control/outage", json!({"seconds": 0}));
    sheet.readers.again();
    sheet.until("its computer is back", |open| open.place.is_some());
    assert_eq!(sheet.open().problem, None);
}

/// Its computer can still be asked, and told to stop.
#[test]
fn it_is_closed_without_being_signed_in_where_it_is_shared() {
    let org = org("own-sharing-signed-out-org", &[]);
    let (_host, mut d) = computer("own-sharing-signed-out", &[(&org, "org-alpha")]);
    opened(&d, &[place(&org, "org-alpha")]).writes(to(Audience::Named, &[("bob", ArtifactRole::View)], 0));
    d.until("the row says so", |engine| share(engine).is_some_and(|share| !share.artifact_id.is_empty()));
    let mut sheet = opened(&d, &[]);
    assert_eq!((sheet.open().place.as_ref(), names(&sheet)), (None, vec!["bob".to_owned()]));
    sheet.readers.stop();
    assert_eq!(sheet.told(), Outcome::Stopped);
    assert!(there(&org).is_empty());
}

/// What nobody can read there any more can be shared once more, by whoever it
/// belongs to. What somebody else took back is not the person's to hand on.
#[test]
fn what_is_over_there_is_begun_anew_by_its_owner_alone() {
    let org = org("own-sharing-over-org", &[]);
    let (host, mut d) = computer("own-sharing-over", &[(&org, "org-alpha")]);
    let mut ended = |role: ArtifactRole| {
        let word = if role == ArtifactRole::Owner { "owner" } else { "view" };
        host.control(SHARES, json!({"id": "plan", "link": {"org_id": "org_alpha", "org_artifact_id": "art_99", "role": word, "sharing_revision": 3, "state": "revoked"}}));
        d.until("it is over", |engine| share(engine).is_some_and(|share| share.state == ShareState::Revoked && share.role == role));
        d.engine.own_artifact("plan")
    };
    assert!(ended(ArtifactRole::View).is_none());
    assert!(ended(ArtifactRole::Owner).is_some_and(|plan| plan.share.is_none()));
    let mut sheet = opened(&d, &[place(&org, "org-alpha")]);
    assert_eq!((sheet.number(), sheet.open().places.len()), (None, 1), "nobody else reads it");
    assert!(matches!(sheet.writes(to(Audience::Named, &[("bob", ArtifactRole::View)], 0)), Outcome::Shared(_)));
    assert_eq!(there(&org).len(), 1);
}

#[test]
fn what_cannot_be_shared_has_no_sheet() {
    let org = org("own-sharing-kinds-org", &[]);
    let (host, d) = computer("own-sharing-kinds", &[(&org, "org-alpha")]);
    assert!(d.engine.own_artifact("plan").is_some());
    assert!(d.engine.own_artifact("ask").is_none(), "it asks its owner");
    assert!(d.engine.own_artifact("nothing").is_none());

    // A computer from before says nothing of sharing.
    host.control(SHARES, json!({"on": false}));
    let mut old = Driver::new(&host.base);
    old.connect();
    old.engine.load_updates();
    old.until("the plan", |engine| engine.artifact_row("plan").is_some());
    assert!(!old.engine.host_mode_info().org_sharing && old.engine.own_artifact("plan").is_none());
}

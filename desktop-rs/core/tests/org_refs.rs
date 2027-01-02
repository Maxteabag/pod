//! Artifacts an organization keeps for everybody: their versions, who can
//! read them, and writing on top of one. Against the examples the
//! organization's server checks itself with (`fixtures/org/artifact-refs-v1`).

use clarp_core::chat_key::UserId;
use clarp_core::json::Object;
use clarp_core::org_client::{
    ArtifactEdit, ArtifactList, ArtifactRole, Audience, EditOutcome, OrgApiBuilder, OrgApiRequest, OrgEvent, OrgFailure,
    OrgPublishArtifact, Sharing, SharingChange, artifact_to_json, parse_artifact_detail, parse_artifact_summary,
    parse_artifacts_list, parse_edit_outcome, parse_org_event, parse_sharing, sharing_after_conflict,
};
use clarp_core::sse::SseMessage;
use clarp_core::ui_text::is_sentence;
use clarp_core::versions::{Author, Version, VersionPage};
use serde_json::{Value, json};
use url::Url;

const BASE: &str = "https://alpha.example.test";
const THEN: i64 = 1_767_225_600_000;

fn directory() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/org/artifact-refs-v1")
}

fn example(name: &str) -> Value {
    let path = directory().join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

fn answer(name: &str) -> Object {
    example(name)["response"]["body"].as_object().unwrap().clone()
}

fn refusal(name: &str) -> OrgFailure {
    let example = example(name);
    let status = example["response"]["status"].as_u64().unwrap();
    OrgFailure::read(status as u16, &example["response"]["body"].to_string())
}

fn event(name: &str) -> Option<OrgEvent> {
    let example = example(name);
    let message = SseMessage {
        id: "7".into(),
        event: example["event"].as_str().unwrap().into(),
        data: example["data"].as_object().unwrap().clone(),
    };
    parse_org_event(&message, "org_alpha")
}

fn api() -> OrgApiBuilder {
    OrgApiBuilder::new(BASE, "pod_at_example")
}

fn user(id: &str) -> UserId {
    UserId::new(id).unwrap()
}

fn address(url: &str) -> (String, Vec<(String, String)>) {
    let url = Url::parse(url).unwrap();
    (url.path().to_owned(), url.query_pairs().into_owned().collect())
}

#[track_caller]
fn same(name: &str, request: &OrgApiRequest) {
    let example = example(name);
    let wanted = &example["request"];
    assert_eq!(request.method, wanted["method"], "{name}: method");
    let path = format!("{BASE}{}", wanted["path"].as_str().unwrap());
    assert_eq!(address(&request.url), address(&path), "{name}: address");
    assert_eq!(request.body.as_ref(), wanted.get("body"), "{name}: body");
    assert!(request.headers.iter().any(|(name, _)| name == "Authorization"), "{name}: access");
}

/// For those who are named, and for everybody as well.
fn wish(audience: Audience, audience_role: ArtifactRole, named: &[(&str, ArtifactRole)], expected: u64) -> SharingChange {
    let readers = named.iter().map(|(name, role)| (user(name), *role)).collect();
    SharingChange { audience, audience_role, readers, expected }
}

/// That much an agent may do with what it sees to for its owner. To give more
/// away is another question.
#[test]
fn a_change_says_whether_it_only_takes_something_away() {
    use ArtifactRole::{Edit, View};
    let told = |name: &str| parse_sharing(&answer(name)).unwrap();
    let design = || Audience::Group("design".into());
    // bob may change each of them.
    let named = told("sharing");
    let (all_read, all_change) = (told("sharing-put-org"), told("sharing-put-scope-edit"));
    let group = Sharing { audience: design(), ..all_read.clone() };
    for (now, audience, role, readers, takes) in [
        (&named, Audience::Named, View, vec![], true),
        (&named, Audience::Named, View, vec![("usr_bob", View)], true),
        (&named, Audience::Named, View, vec![("usr_bob", Edit)], true),
        (&named, Audience::Named, View, vec![("usr_bob", View), ("usr_dave", View)], false),
        (&named, Audience::Everyone, View, vec![], false),
        (&named, design(), View, vec![], false),
        (&all_read, Audience::Everyone, View, vec![], true),
        (&all_read, Audience::Everyone, Edit, vec![("usr_bob", Edit)], false),
        (&all_read, design(), View, vec![("usr_bob", Edit)], true),
        (&all_read, design(), Edit, vec![("usr_bob", Edit)], false),
        (&all_read, Audience::Named, View, vec![("usr_bob", Edit)], true),
        (&all_change, Audience::Everyone, View, vec![("usr_bob", Edit)], true),
        (&all_change, design(), Edit, vec![("usr_bob", Edit)], true),
        (&group, design(), View, vec![("usr_bob", View)], true),
        (&group, Audience::Group("sales".into()), View, vec![], false),
        (&group, Audience::Everyone, View, vec![], false),
        (&group, Audience::Named, View, vec![], true),
    ] {
        let change = wish(audience, role, &readers, 1);
        assert_eq!(change.only_takes_away(now), takes, "{:?} {:?} to {change:?}", now.audience, now.audience_role);
    }
}

// ---- requests

#[test]
fn every_request_is_one_of_the_wire() {
    let api = api();
    let (podcast, plan) = ("art_podcast", "art_plan");
    let edit = |days: &str| ArtifactEdit { content: Some(format!("# Release plan\n\n{days}\n\nShip on Friday.\n")), ..ArtifactEdit::on(1) };
    let everyone = |role, expected| wish(Audience::Everyone, role, &[("usr_bob", ArtifactRole::Edit)], expected);
    for (name, request) in [
        ("artifact", api.get_artifact(podcast)),
        ("artifact-update-text", api.change_artifact(plan, &edit("Freeze on Wednesday.\n\nTest on Thursday and Friday morning."))),
        ("artifact-merge", api.change_artifact(plan, &edit("Freeze on Tuesday.\n\nTest on Thursday."))),
        ("revisions-page", api.artifact_versions(podcast, None, 1)),
        ("revisions-next-page", api.artifact_versions(podcast, Some(3), 2)),
        ("revisions", api.artifact_versions(podcast, None, 0)),
        ("revision", api.artifact_version(podcast, 2)),
        ("restore-same", api.restore_artifact(podcast, 1, 3)),
        ("restore-stale", api.restore_artifact(podcast, 1, 2)),
        ("artifact-delete", api.delete_artifact(plan)),
        ("sharing", api.sharing(podcast)),
        ("sharing-put", api.set_sharing(podcast, &wish(
            Audience::Named, ArtifactRole::View, &[("usr_bob", ArtifactRole::Edit), ("usr_dave", ArtifactRole::View)], 1,
        ))),
        ("sharing-put-org", api.set_sharing(podcast, &everyone(ArtifactRole::View, 2))),
        ("sharing-put-scope-edit", api.set_sharing(podcast, &everyone(ArtifactRole::Edit, 3))),
        ("sharing-stop", api.set_sharing(podcast, &wish(Audience::Named, ArtifactRole::View, &[], 4))),
    ] {
        same(name, &request);
    }
    let mut saved = OrgPublishArtifact {
        title: "Release plan".into(),
        content_type: "text/markdown".into(),
        content: "# Release plan\n\nFreeze on Wednesday.\n\nTest on Thursday.\n\nShip on Friday.\n".into(),
        scope: "group:engineering".into(),
        kind: "document".into(),
        turn: "first".into(),
        ..Default::default()
    };
    let sent = api.publish_artifact(&saved);
    let mut wanted = example("artifact-create-for-group");
    // What it is called is the sender's own.
    wanted["request"]["body"].as_object_mut().unwrap().remove("client_artifact_id").unwrap();
    let name = |artifact: &OrgPublishArtifact| api.publish_artifact(artifact).body.unwrap().get("client_artifact_id").cloned();
    assert!((1..=64).contains(&name(&saved).unwrap().as_str().unwrap().len()) && name(&saved) == name(&saved));
    for other in [OrgPublishArtifact { turn: "second".into(), ..saved.clone() }, OrgPublishArtifact { content: "Ship.".into(), ..saved.clone() }] {
        assert_ne!(name(&other), name(&saved));
    }
    assert!(name(&OrgPublishArtifact { turn: String::new(), ..saved.clone() }).is_none());
    assert_eq!((sent.method, address(&sent.url).0.as_str()), ("POST", wanted["request"]["path"].as_str().unwrap()));
    // It also says what the example leaves to the server.
    for (field, value) in wanted["request"]["body"].as_object().unwrap() {
        assert_eq!(sent.body.as_ref().unwrap()[field], *value, "{field}");
    }
    // An older server does not know the field, so it is only said where there is something to say.
    saved.kind.clear();
    assert!(api.publish_artifact(&saved).body.unwrap().get("artifact_kind").is_none());
}

#[test]
fn an_agents_name_is_never_told_by_a_person() {
    let edit = ArtifactEdit { content: Some("x".into()), ..ArtifactEdit::on(1) };
    for request in [api().change_artifact("art_note", &edit), api().restore_artifact("art_note", 1, 2)] {
        assert!(request.body.unwrap().get("updated_by_agent").is_none());
    }
}

#[test]
fn a_name_in_an_address_stays_one_segment() {
    let api = api();
    for request in [api.sharing("a/../b"), api.artifact_version("a/../b", 2), api.delete_artifact("a/../b")] {
        assert!(request.url.contains("/v1/artifacts/a%2F..%2Fb"), "{}", request.url);
    }
}

// ---- an artifact

#[test]
fn an_artifact_says_what_it_is_and_what_is_in_it() {
    let podcast = parse_artifact_summary(&answer("artifact"));
    assert_eq!((podcast.kind.as_str(), podcast.version_label.as_str(), podcast.size_bytes), ("audio", "v1", Some(4_000)));
    assert_eq!(podcast.payload["chapters"][0]["thumbnail_url"], "/v1/media/med_picture");
    assert_eq!((podcast.updated_by_agent.as_deref(), podcast.restored_from), (Some("agent-alice"), None));

    let restored = parse_artifact_summary(&answer("restore"));
    assert_eq!((restored.restored_from, restored.revision, restored.updated_by_agent), (Some(1), 3, None));

    let plan = parse_artifact_detail(&answer("artifact-create-for-group"));
    assert!(plan.content.starts_with("# Release plan"));
    assert_eq!(parse_artifact_detail(&answer("artifact-create-again")), plan, "sent again, it is the one that is there");
    // What is not there is said as nothing.
    assert_eq!((plan.summary.size_bytes, plan.summary.media_id, plan.summary.version_label.as_str()), (None, None, ""));
    assert!(plan.summary.payload.is_empty());

    let listed = parse_artifacts_list(&answer("artifacts"));
    assert_eq!(listed.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), ["audio"]);
}

/// A long list comes in parts, without what only the artifact itself has to
/// say.
#[test]
fn a_list_goes_on_where_its_part_ended() {
    let mut list = ArtifactList::default();
    let asks = |list: &ArtifactList| address(&api().list_artifacts(None, None, list.goes_on()).url).1;
    let wanted = |more: &[(&str, &str)]| [("payload", "none"), ("limit", "200")].iter().chain(more).map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect::<Vec<_>>();
    assert_eq!(asks(&list), wanted(&[]));
    assert!(list.take(&answer("artifacts-page")), "there is more");
    assert_eq!(asks(&list), wanted(&[("before", "before_plan")]));
    assert!(!list.take(&answer("artifacts-next-page")), "and then there is not");
    let all = list.artifacts();
    assert_eq!(all.iter().map(|one| one.title.as_str()).collect::<Vec<_>>(), ["Release plan", "Weekly update"]);
    assert!(all.iter().all(|one| one.payload.is_empty()));
}

/// Whoever may decide who reads it is told of everybody, and anybody else of
/// themselves.
#[test]
fn an_artifact_says_for_whom_it_is_and_what_one_may_do() {
    let told = |name: &str| parse_artifact_summary(&answer(name));
    let alices = told("artifact-create");
    assert_eq!((alices.my_role, alices.can_manage, alices.sharing_revision), (Some(ArtifactRole::Owner), true, 1));
    assert_eq!(alices.readers.iter().map(|r| (r.name.as_str(), r.role)).collect::<Vec<_>>(), [("bob", ArtifactRole::Edit)]);
    let as_bob = told("artifact");
    assert_eq!((as_bob.my_role, as_bob.can_manage), (Some(ArtifactRole::Edit), false));
    assert_eq!(as_bob.audience_role, ArtifactRole::View, "the others would only read it");
    let of_the_group = told("artifact-update-text");
    assert_eq!((of_the_group.scope.as_str(), of_the_group.audience_role), ("group:engineering", ArtifactRole::Edit));
}

#[test]
fn a_saved_artifact_is_read_as_it_was() {
    for name in ["artifact", "artifact-create", "artifact-create-for-group", "artifact-update-text", "revision", "restore"] {
        let read = parse_artifact_summary(&answer(name));
        let saved = artifact_to_json(&read);
        assert_eq!(parse_artifact_summary(saved.as_object().unwrap()), read, "{name}");
    }
}

#[test]
fn an_older_server_says_nothing_of_it() {
    let older = json!({"artifact_id": "plan", "title": "Plan", "content_type": "text/plain", "scope": "org", "artifact_kind": null});
    let older = parse_artifact_summary(older.as_object().unwrap());
    assert_eq!((older.kind.as_str(), older.version_label.as_str(), older.size_bytes), ("", "", None));
    assert!(older.payload.is_empty() && older.readers.is_empty());
    // Everybody it is open to could change it there.
    assert_eq!((older.audience_role, older.my_role, older.can_manage), (ArtifactRole::Edit, None, false));
}

// ---- versions

#[test]
fn versions_say_who_made_them_and_what_they_brought_back() {
    let page = VersionPage::of_organization(&answer("revisions"), &user("usr_alice"));
    assert!(!page.more);
    let told: Vec<_> = page.versions.iter().map(|v| (v.number, v.label.as_str(), v.author.clone(), v.restored_from)).collect();
    let agent = |owner: Option<&str>| Author::Agent { name: "agent-alice".into(), owner: owner.map(str::to_owned) };
    assert_eq!(told, [(3, "v1", Author::Member("bob".into()), Some(1)), (2, "v2", agent(None), None), (1, "v1", agent(None), None)]);
    assert_eq!((page.versions[1].summary.as_str(), page.versions[1].at_ms), ("The release is on Monday now", THEN));
    let as_bob = VersionPage::of_organization(&answer("revisions"), &user("usr_bob"));
    assert_eq!((&as_bob.versions[0].author, &as_bob.versions[1].author), (&Author::Me, &agent(Some("alice"))));
    // Behind an agent stands the person it works for: it is their picture.
    let behind = |page: &VersionPage| page.versions.iter().map(|v| v.by.clone()).collect::<Vec<_>>();
    let (alice, bob) = (Some(user("usr_alice")), Some(user("usr_bob")));
    assert_eq!((behind(&page), behind(&as_bob)), (vec![bob.clone(), alice.clone(), alice.clone()], vec![bob, alice.clone(), alice]));
    // Page by page, it is the same.
    let mut paged = VersionPage::of_organization(&answer("revisions-page"), &user("usr_alice"));
    assert!(paged.more && paged.versions.len() == 1);
    paged.join(VersionPage::of_organization(&answer("revisions-next-page"), &user("usr_alice")));
    assert_eq!(paged, page);
}

#[test]
fn a_server_without_names_still_lists_its_versions() {
    let older = json!({"artifact_id": "plan", "revisions": [
        {"revision": 2, "sha256": "ab", "updated_at": THEN, "updated_by": "usr_bob", "summary": "Dates"},
        {"revision": 1, "sha256": "cd", "updated_at": THEN, "updated_by": "usr_alice", "summary": ""},
        {"sha256": "ef"},
    ]});
    let page = VersionPage::of_organization(older.as_object().unwrap(), &user("usr_alice"));
    assert_eq!(page.versions.iter().map(|v| (v.number, v.author.clone())).collect::<Vec<_>>(), [
        (2, Author::Unknown),
        (1, Author::Me),
    ]);
    assert!(!page.more);
}

/// What one's own computer answers for an artifact of its own
/// (`GET /artifacts/{id}/revisions`), shared with an organization or not.
#[test]
fn ones_own_computer_tells_the_same_of_its_artifacts() {
    let row = |number: u64, author: &str| json!({
        "type": "html_form", "version": number.to_string(), "title": "Plan", "summary": "", "created_at": THEN + number as i64,
        "revision": number, "version_label": null, "author": author, "restored_from": null, "size": 120,
    });
    let mut named = row(4, "unknown");
    for (field, value) in [("updated_by", "usr_bob"), ("updated_by_name", "bob"), ("updated_by_agent", "")] {
        named[field] = json!(value);
    }
    named["org_revision"] = json!(9);
    let mut by_agent = named.clone();
    by_agent["revision"] = json!(5);
    by_agent["updated_by_agent"] = json!("agent-bob");
    let mut here = row(2, "human");
    here["local_only"] = json!(true);
    let mut back = row(3, "agent:agent-alice");
    back["restored_from"] = json!(1);
    back["version_label"] = json!("v2");
    let told = json!({"revisions": [by_agent, named, back, here, row(1, "unknown")], "current_revision": 5, "has_more": true});
    let page = VersionPage::of_host(told.as_object().unwrap());
    assert_eq!((page.current, page.more), (5, true));
    assert_eq!(page.versions.iter().map(|v| (v.number, v.author.clone())).collect::<Vec<_>>(), [
        (5, Author::Agent { name: "agent-bob".into(), owner: Some("bob".into()) }),
        (4, Author::Member("bob".into())),
        (3, Author::Agent { name: "agent-alice".into(), owner: None }),
        (2, Author::Me),
        (1, Author::Unknown),
    ]);
    assert_eq!((page.versions[2].restored_from, page.versions[2].label.as_str()), (Some(1), "v2"));
    assert_eq!(page.versions.iter().map(|v| v.only_here).collect::<Vec<_>>(), [false, false, false, true, false]);
    // Of what was made on this computer, nobody in an organization is told.
    assert!(page.versions.iter().all(|v| v.by.is_none() || !matches!(v.author, Author::Me)));
}

#[test]
fn pages_of_versions_join_without_doubles_and_in_order() {
    let version = |number| Version { number, ..Default::default() };
    let page = |numbers: &[u64], more| VersionPage { versions: numbers.iter().copied().map(version).collect(), current: 0, more };
    let numbers = |page: &VersionPage| page.versions.iter().map(|v| v.number).collect::<Vec<_>>();
    let mut known = page(&[8, 7, 6], true);
    known.join(page(&[5, 4], true));
    assert_eq!((numbers(&known), known.more), (vec![8, 7, 6, 5, 4], true));
    known.join(page(&[4, 1], false));
    assert_eq!((numbers(&known), known.more), (vec![8, 7, 6, 5, 4, 1], false));
    // The newest ones, read again: what is older stays, and so does whether there is more.
    known.join(page(&[10, 9, 8], true));
    assert_eq!((numbers(&known), known.more), (vec![10, 9, 8, 7, 6, 5, 4, 1], false));
    // There is a hole between the two: only what hangs together is shown.
    known.join(page(&[40, 39], true));
    assert_eq!((numbers(&known), known.more), (vec![40, 39], true));
}

// ---- writing on top of a version

#[test]
fn a_change_says_whether_it_met_somebody_elses() {
    let outcome = |name: &str| parse_edit_outcome(&answer(name));
    let EditOutcome { detail, merged_from, replaced } = outcome("artifact-merge");
    assert!(detail.content.contains("Freeze on Tuesday") && detail.content.contains("Friday morning"));
    assert_eq!((merged_from, replaced), (vec![1, 2], None));
    assert_eq!(outcome("artifact-merge-replaced").replaced, Some(3));
    let plain = outcome("artifact-update-text");
    assert_eq!((plain.merged_from, plain.replaced, plain.detail.summary.revision), (Vec::new(), None, 2));
}

#[test]
fn two_changes_in_the_same_place_are_a_question_and_not_a_loss() {
    let refused = refusal("artifact-merge-conflict");
    let conflict = refused.conflict().unwrap();
    assert_eq!((conflict.current, conflict.places), (3, vec!["content".to_owned()]));
    let outrun = refusal("restore-stale").conflict().unwrap();
    assert_eq!((outrun.current, outrun.places.len()), (3, 0));
    assert!(refusal("restore-unknown").conflict().is_none());
    assert!(OrgFailure::Unreachable.conflict().is_none());
}

// ---- who can read it

#[test]
fn sharing_names_the_people_and_what_everybody_may_do() {
    let told = |name: &str| parse_sharing(&answer(name)).unwrap();
    let mine = told("sharing");
    assert_eq!((mine.audience.clone(), mine.audience_role, mine.revision), (Audience::Named, ArtifactRole::View, 1));
    assert!(mine.can_manage && mine.my_role == Some(ArtifactRole::Owner) && mine.owner == Some(user("usr_alice")));
    assert_eq!(mine.readers.iter().map(|r| (r.user.clone(), r.name.as_str(), r.role)).collect::<Vec<_>>(), [
        (user("usr_bob"), "bob", ArtifactRole::Edit),
    ]);
    let as_bob = told("sharing-member");
    assert!(!as_bob.can_manage && as_bob.my_role == Some(ArtifactRole::Edit));
    let of_a_chat = told("sharing-in-room");
    assert_eq!((of_a_chat.audience, of_a_chat.can_manage), (Audience::Room, false));
    let everyone = told("sharing-put-scope-edit");
    assert_eq!((everyone.audience, everyone.audience_role, everyone.revision), (Audience::Everyone, ArtifactRole::Edit, 4));
    let two = told("sharing-put");
    assert_eq!((two.audience, two.readers.len(), two.revision), (Audience::Named, 2, 2));
    let stopped = told("sharing-stop");
    assert_eq!((stopped.audience, stopped.readers.len()), (Audience::Named, 0));
}

/// What an artifact says of its readers is what its organization answers when
/// it is asked for them, so nobody has to ask about what is there already.
#[test]
fn an_artifact_says_as_much_as_its_sharing() {
    let of = |name: &str| Sharing::of(&parse_artifact_summary(&answer(name)));
    assert_eq!(of("artifact-create"), parse_sharing(&answer("sharing")));
    assert_eq!(of("artifact"), parse_sharing(&answer("sharing-member")), "bob hears of bob");
    let of_the_group = of("artifact-update-text").unwrap();
    assert_eq!(of_the_group.audience, Audience::Group("engineering".into()));
    // Nothing is said of what nobody can tell.
    let mut odd = parse_artifact_summary(&answer("artifact"));
    odd.scope = "galaxy".into();
    assert!(Sharing::of(&odd).is_none());
}

/// Its owner has left. An administrator who could read it takes access away,
/// also their own, and then may do nothing with it any more.
#[test]
fn an_artifact_without_its_owner_is_in_the_hands_of_an_administrator() {
    let told = |name: &str| parse_sharing(&answer(name)).unwrap();
    let before = told("sharing-owner-left");
    assert_eq!((before.can_manage, before.my_role, before.readers.len()), (true, Some(ArtifactRole::Edit), 1));
    let after = told("sharing-admin-narrows");
    assert_eq!((after.can_manage, after.my_role), (false, None));
    let change = wish(Audience::Named, ArtifactRole::View, &[("usr_bob", ArtifactRole::View)], 1);
    same("sharing-admin-narrows", &api().set_sharing("art_handbook", &change));
}

/// The owner is no reader of their own artifact, and a word nobody knows
/// lets nobody do more than read.
#[test]
fn what_is_not_known_gives_no_more_than_reading() {
    let mut told = answer("sharing");
    told["members"] = json!([
        {"user_id": "usr_alice", "display_name": "alice", "role": "owner"},
        {"user_id": "usr_dave", "display_name": "dave", "role": "admin"},
        {"user_id": "", "display_name": "nobody", "role": "view"},
    ]);
    told["scope_role"] = json!("everything");
    told["my_role"] = json!("king");
    told.remove("can_manage");
    let sharing = parse_sharing(&told).unwrap();
    assert_eq!(sharing.readers.iter().map(|r| (r.name.as_str(), r.role)).collect::<Vec<_>>(), [("dave", ArtifactRole::View)]);
    assert_eq!((sharing.audience_role, sharing.my_role, sharing.can_manage), (ArtifactRole::View, Some(ArtifactRole::View), false));
    told["scope"] = json!("galaxy");
    assert!(parse_sharing(&told).is_none(), "nobody could say who can read it");
}

#[test]
fn a_change_of_readers_begins_at_what_was_read() {
    let mine = parse_sharing(&answer("sharing")).unwrap();
    let change = SharingChange::of(&mine);
    assert_eq!(change, wish(Audience::Named, ArtifactRole::View, &[("usr_bob", ArtifactRole::Edit)], 1));
    assert!(!change.differs(&mine));
    let two = [("usr_bob", ArtifactRole::Edit), ("usr_dave", ArtifactRole::View)];
    let more = wish(Audience::Named, ArtifactRole::View, &two, 2);
    assert!(more.differs(&mine));
    // The order of the names says nothing.
    let mut shared = parse_sharing(&answer("sharing-put")).unwrap();
    shared.readers.reverse();
    assert!(!more.differs(&shared));
    assert!(wish(Audience::Everyone, ArtifactRole::View, &two, 2).differs(&shared));
}

#[test]
fn somebody_else_changed_the_readers_meanwhile() {
    let now: Sharing = sharing_after_conflict(&refusal("sharing-conflict")).unwrap();
    assert_eq!((now.audience, now.readers.len(), now.revision), (Audience::Named, 2, 2));
    assert!(sharing_after_conflict(&refusal("sharing-unknown-member")).is_none());
}

/// One's own computer is asked with the same words: its request goes on from
/// there to the organization.
#[test]
fn the_own_computer_is_told_the_same_readers() {
    let named = [("usr_bob", ArtifactRole::Edit), ("usr_carol", ArtifactRole::View)];
    assert_eq!(wish(Audience::Group("release".into()), ArtifactRole::View, &named, 4).fields(), json!({
        "scope": "group:release", "scope_role": "view",
        "members": [{"user_id": "usr_bob", "role": "edit"}, {"user_id": "usr_carol", "role": "view"}],
    }).as_object().unwrap().clone());
}

// ---- what is heard

#[test]
fn an_event_says_that_access_ended_or_began() {
    let access = |name: &str| match event(name) {
        Some(OrgEvent::ArtifactAccess(change)) => (change.artifact_id, change.role, change.sharing_revision),
        other => panic!("{other:?}"),
    };
    assert_eq!(access("event-access-none"), ("art_podcast".into(), None, 3));
    assert_eq!(access("event-access-stopped"), ("art_podcast".into(), None, 5));
    assert_eq!(access("event-access-view"), ("art_podcast".into(), Some(ArtifactRole::View), 2));
    assert_eq!(access("event-access-edit"), ("art_podcast".into(), Some(ArtifactRole::Edit), 4));
    assert_eq!(access("event-access-by-message"), ("art_podcast".into(), Some(ArtifactRole::View), 6), "its owner sent it to somebody");
    assert_eq!(event("event-artifact-deleted"), Some(OrgEvent::ArtifactGone("art_plan".into())));
    let changed = |name: &str| match event(name) {
        Some(OrgEvent::Artifact(change)) => (change.updated_by_agent, change.restored_from, change.revision),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(changed("event-artifact-created"), (Some("agent-alice".into()), None, 1));
    assert_eq!(changed("event-artifact-updated"), (Some("agent-alice".into()), None, 2));
    assert_eq!(changed("event-artifact-restored"), (None, Some(1), 3));
}

/// A word for access that nobody knows takes it away: what is held of it is
/// read again before it is shown.
#[test]
fn an_unknown_access_is_none() {
    let told = json!({"org_id": "org_alpha", "artifact_id": "art_podcast", "access": "maybe", "sharing_revision": 6});
    let message = SseMessage { id: "7".into(), event: "artifact_access_changed".into(), data: told.as_object().unwrap().clone() };
    let Some(OrgEvent::ArtifactAccess(change)) = parse_org_event(&message, "org_alpha") else { panic!() };
    assert_eq!(change.role, None);
    assert!(parse_org_event(&message, "org_beta").is_none());
}

#[test]
fn both_ends_of_access_take_the_saved_copy_away() {
    for name in ["artifact-forbidden", "artifact-deleted"] {
        assert!(refusal(name).closes_artifact(), "{name}");
    }
}

#[test]
fn every_refusal_is_said_in_words() {
    let mut said = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(directory()).unwrap() {
        let name = entry.unwrap().path().file_stem().unwrap().to_str().unwrap().to_owned();
        let response = example(&name)["response"].clone();
        if response["status"].as_u64().is_none_or(|status| status < 400) {
            continue;
        }
        let (words, code) = (refusal(&name).sentence(), response["body"]["error"].as_str().unwrap().to_owned());
        assert!(is_sentence(&words) && !words.contains(&code) && !words.contains("usr_"), "{name}: {words}");
        said.insert(code, words);
    }
    // What a person can do something about is told apart.
    let told: std::collections::HashSet<_> = [
        "revision_conflict", "revision_not_found", "sharing_conflict", "not_artifact_owner", "unknown_member", "guest_view_only",
        "dm_scope_fixed", "transcript_fixed", "artifact_not_found", "media_too_large",
    ].map(|code| said[code].as_str()).into();
    assert_eq!(told.len(), 10, "{said:?}");
}

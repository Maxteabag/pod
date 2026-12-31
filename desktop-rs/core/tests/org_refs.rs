//! Artifacts an organization keeps for everybody: their versions, who can
//! read them, and writing on top of one. Against the examples of the wire
//! (`fixtures/org/artifact-refs-v1`).

use clarp_core::chat_key::UserId;
use clarp_core::json::Object;
use clarp_core::org_client::{
    ArtifactEdit, ArtifactRole, Audience, EditOutcome, OrgApiBuilder, OrgApiRequest, OrgEvent, OrgFailure,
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

fn example(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/org/artifact-refs-v1")
        .join(format!("{name}.json"));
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

fn wish() -> SharingChange {
    SharingChange {
        audience: Audience::Group("release".into()),
        audience_role: ArtifactRole::View,
        readers: vec![(user("usr_bob"), ArtifactRole::Edit), (user("usr_carol"), ArtifactRole::View)],
        expected: 4,
    }
}

// ---- requests

#[test]
fn every_request_is_one_of_the_wire() {
    let api = api();
    let (podcast, note) = ("art_podcast", "art_note");
    let edit = ArtifactEdit { content: Some("# Plan\n\nShip on Friday at noon.\n".into()), ..ArtifactEdit::on(7) };
    let title = ArtifactEdit { title: Some("Release podcast".into()), ..ArtifactEdit::on(7) };
    for (name, request) in [
        ("artifact-get", api.get_artifact(podcast)),
        ("artifacts-list", api.list_artifacts(None, None)),
        ("artifact-change", api.change_artifact(note, &edit)),
        ("artifact-change-replaced", api.change_artifact(podcast, &title)),
        ("artifact-revisions", api.artifact_versions(podcast, None)),
        ("artifact-revisions-older", api.artifact_versions(podcast, Some(6))),
        ("artifact-revision", api.artifact_version(podcast, 3)),
        ("artifact-restore", api.restore_artifact(podcast, 3, 7)),
        ("artifact-restore-same", api.restore_artifact(podcast, 7, 7)),
        ("artifact-delete", api.delete_artifact(podcast)),
        ("sharing-get", api.sharing(podcast)),
        ("sharing-put", api.set_sharing(podcast, &wish())),
        (
            "sharing-put-everyone",
            api.set_sharing(podcast, &SharingChange {
                audience: Audience::Everyone,
                audience_role: ArtifactRole::Edit,
                readers: Vec::new(),
                expected: 4,
            }),
        ),
    ] {
        same(name, &request);
    }
    let mut saved = OrgPublishArtifact {
        title: "Notes from bob".into(),
        content_type: "text/markdown".into(),
        content: "Shall we ship on Friday?".into(),
        scope: "private".into(),
        kind: "document".into(),
        ..Default::default()
    };
    same("artifact-create", &api.publish_artifact(&saved));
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
    let podcast = parse_artifact_summary(&answer("artifact-get"));
    assert_eq!((podcast.kind.as_str(), podcast.version_label.as_str(), podcast.size_bytes), ("audio", "v2", Some(1_520_640)));
    assert_eq!(podcast.payload["chapters"][1]["thumbnail_url"], "/v1/media/med_pic2");
    assert_eq!((podcast.updated_by_agent, podcast.restored_from), (None, None));
    assert_eq!(podcast.readers.len(), 1);
    assert_eq!((podcast.readers[0].name.as_str(), podcast.readers[0].role), ("bob", ArtifactRole::Edit));
    assert_eq!(podcast.audience_role, ArtifactRole::View);

    let note = parse_artifact_detail(&answer("artifact-get-by-agent"));
    assert_eq!(note.content, "# Plan\n\nShip on Friday.\n");
    assert_eq!(note.summary.updated_by_agent.as_deref(), Some("agent-bob"));
    assert_eq!((note.summary.restored_from, note.summary.revision), (Some(3), 9));
    assert_eq!(note.summary.size_bytes, None);

    let listed = parse_artifacts_list(&answer("artifacts-list"));
    assert_eq!(listed.iter().map(|a| a.kind.as_str()).collect::<Vec<_>>(), ["audio", "document"]);
}

#[test]
fn a_saved_artifact_is_read_as_it_was() {
    for name in ["artifact-get", "artifact-get-by-agent", "artifact-revision"] {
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
    assert_eq!(older.audience_role, ArtifactRole::Edit);
}

// ---- versions

#[test]
fn versions_say_who_made_them_and_what_they_brought_back() {
    let page = VersionPage::of_organization(&answer("artifact-revisions"), &user("usr_alice"));
    assert!(page.more);
    let told: Vec<_> = page.versions.iter().map(|v| (v.number, v.label.as_str(), v.author.clone(), v.restored_from)).collect();
    assert_eq!(told, [
        (8, "", Author::Me, Some(3)),
        (7, "v2", Author::Agent { name: "agent-alice".into(), owner: None }, None),
        (6, "", Author::Member("bob".into()), None),
    ]);
    assert_eq!((page.versions[1].summary.as_str(), page.versions[1].at_ms), ("Chapters with pictures", THEN + 7000));
    let as_bob = VersionPage::of_organization(&answer("artifact-revisions"), &user("usr_bob"));
    assert_eq!(as_bob.versions[1].author, Author::Agent { name: "agent-alice".into(), owner: Some("alice".into()) });
    assert_eq!(as_bob.versions[2].author, Author::Me);
    let older = VersionPage::of_organization(&answer("artifact-revisions-older"), &user("usr_alice"));
    assert!(!older.more);
    assert_eq!(older.versions.iter().map(|v| v.number).collect::<Vec<_>>(), [3, 1]);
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
    let EditOutcome { detail, merged_from, replaced } = outcome("artifact-change-merged");
    assert!(detail.content.contains("noon") && detail.content.contains("cake"));
    assert_eq!((merged_from, replaced), (vec![7, 8], None));
    assert_eq!(outcome("artifact-change-replaced").replaced, Some(8));
    let plain = outcome("artifact-change");
    assert_eq!((plain.merged_from, plain.replaced, plain.detail.summary.revision), (Vec::new(), None, 8));
}

#[test]
fn two_changes_in_the_same_place_are_a_question_and_not_a_loss() {
    let refused = refusal("artifact-change-conflict");
    let conflict = refused.conflict().unwrap();
    assert_eq!((conflict.current, conflict.places), (8, vec!["content".to_owned()]));
    let outrun = refusal("artifact-restore-conflict").conflict().unwrap();
    assert_eq!((outrun.current, outrun.places.len()), (8, 0));
    assert!(refusal("artifact-restore-missing").conflict().is_none());
    assert!(OrgFailure::Unreachable.conflict().is_none());
}

// ---- who can read it

#[test]
fn sharing_names_the_people_and_what_everybody_may_do() {
    let mine = parse_sharing(&answer("sharing-get")).unwrap();
    assert_eq!((mine.audience.clone(), mine.audience_role, mine.revision), (Audience::Named, ArtifactRole::View, 4));
    assert!(mine.can_manage && mine.my_role == ArtifactRole::Owner && mine.owner == Some(user("usr_alice")));
    assert_eq!(mine.readers.iter().map(|r| (r.user.clone(), r.name.as_str(), r.role)).collect::<Vec<_>>(), [
        (user("usr_bob"), "bob", ArtifactRole::Edit),
    ]);
    let as_bob = parse_sharing(&answer("sharing-get-as-reader")).unwrap();
    assert!(!as_bob.can_manage && as_bob.my_role == ArtifactRole::Edit);
    let of_a_chat = parse_sharing(&answer("sharing-get-room")).unwrap();
    assert_eq!(of_a_chat.audience, Audience::Room);
    let everyone = parse_sharing(&answer("sharing-put-everyone")).unwrap();
    assert_eq!((everyone.audience, everyone.audience_role), (Audience::Everyone, ArtifactRole::Edit));
    let group = parse_sharing(&answer("sharing-put")).unwrap();
    assert_eq!((group.audience, group.readers.len(), group.revision), (Audience::Group("release".into()), 2, 5));
}

/// The owner is no reader of their own artifact, and a word nobody knows
/// lets nobody do more than read.
#[test]
fn what_is_not_known_gives_no_more_than_reading() {
    let mut told = answer("sharing-get");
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
    assert_eq!((sharing.audience_role, sharing.my_role, sharing.can_manage), (ArtifactRole::View, ArtifactRole::View, false));
    told["scope"] = json!("galaxy");
    assert!(parse_sharing(&told).is_none(), "nobody could say who can read it");
}

#[test]
fn a_change_of_readers_begins_at_what_was_read() {
    let mine = parse_sharing(&answer("sharing-get")).unwrap();
    let change = SharingChange::of(&mine);
    assert_eq!(change, SharingChange {
        audience: Audience::Named,
        audience_role: ArtifactRole::View,
        readers: vec![(user("usr_bob"), ArtifactRole::Edit)],
        expected: 4,
    });
    assert!(!change.differs(&mine));
    assert!(wish().differs(&mine));
    // The order of the names says nothing.
    let mut group = parse_sharing(&answer("sharing-put")).unwrap();
    group.readers.reverse();
    assert!(!SharingChange { expected: 5, ..wish() }.differs(&group));
}

#[test]
fn somebody_else_changed_the_readers_meanwhile() {
    let now: Sharing = sharing_after_conflict(&refusal("sharing-conflict")).unwrap();
    assert_eq!((now.audience, now.revision), (Audience::Everyone, 5));
    assert!(sharing_after_conflict(&refusal("sharing-unknown-member")).is_none());
}

/// One's own computer is asked with the same words: its request goes on from
/// there to the organization.
#[test]
fn the_own_computer_is_told_the_same_readers() {
    assert_eq!(wish().fields(), json!({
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
    assert_eq!(access("event-artifact-access-changed"), ("art_podcast".into(), None, 5));
    assert_eq!(access("event-artifact-access-given"), ("art_podcast".into(), Some(ArtifactRole::View), 5));
    assert_eq!(event("event-artifact-deleted"), Some(OrgEvent::ArtifactGone("art_podcast".into())));
    let Some(OrgEvent::Artifact(change)) = event("event-artifact-updated") else { panic!() };
    assert_eq!((change.updated_by_agent.as_deref(), change.restored_from, change.revision), (Some("agent-alice"), Some(3), 8));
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
    for name in ["artifact-forbidden", "artifact-not-found"] {
        assert!(refusal(name).closes_artifact(), "{name}");
    }
}

#[test]
fn every_refusal_is_said_in_words() {
    let mut said = std::collections::HashSet::new();
    for name in [
        "artifact-change-conflict", "artifact-restore-missing", "sharing-conflict", "sharing-not-owner",
        "sharing-unknown-member", "sharing-guest-view-only", "sharing-room-fixed", "sharing-transcript-fixed",
        "artifact-not-found",
    ] {
        let words = refusal(name).sentence();
        assert!(is_sentence(&words) && !words.contains("Example of"), "{name}: {words}");
        assert!(said.insert(words.clone()), "{name}: {words}");
    }
}

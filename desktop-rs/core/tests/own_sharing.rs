//! What one's own computer says of an artifact that others can read too.

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, Audience, OrgKey, SharingChange};
use clarp_core::own_sharing::{LeftThere, OwnShare, ShareRequest, ShareState, TakenOut, can_share};
use serde_json::{Value, json};

/// An artifact in the list of one's own computer, with how it stands.
fn shared(how: Value) -> Value {
    let mut link = json!({
        "org_id": "org_alpha", "org_artifact_id": "art_1", "auto_push": true, "revision": 4, "last_pushed_revision": 4,
        "role": "owner", "sharing_revision": 2, "state": "live", "taken_out": {"count": 0, "kinds": [], "by_kind": {}},
    });
    for (name, value) in how.as_object().into_iter().flatten() {
        link[name] = value.clone();
    }
    json!({"artifact_id": "plan", "type": "document", "org_sync": link})
}

fn state(how: Value) -> ShareState {
    OwnShare::of(&shared(how)).expect("it is shared").state
}

#[test]
fn an_artifact_says_where_it_is_shared_and_what_the_person_may_do_there() {
    let share = OwnShare::of(&shared(json!({}))).expect("it is shared");
    assert_eq!((share.org_id.as_str(), share.artifact_id.as_str()), ("org_alpha", "art_1"));
    assert_eq!((share.role, share.sharing_revision, share.state), (ArtifactRole::Owner, 2, ShareState::Live));
    assert!(share.taken_out.is_nothing());
    let share = OwnShare::of(&shared(json!({"role": "view"}))).expect("it is shared");
    assert_eq!(share.role, ArtifactRole::View);
}

/// A computer from before says nothing of it, and one whose artifact nobody
/// else can read any more says null.
#[test]
fn what_nobody_else_reads_is_not_shared() {
    assert_eq!(OwnShare::of(&json!({"artifact_id": "plan"})), None);
    assert_eq!(OwnShare::of(&json!({"artifact_id": "plan", "org_sync": null})), None);
    assert_eq!(OwnShare::of(&json!({"artifact_id": "plan", "org_sync": {"state": "live"}})), None, "without an organization it says nothing");
}

#[test]
fn it_says_how_it_stands() {
    let pending = json!({"base_revision": 4, "author": "human", "since": 1_767_225_600_000_i64});
    assert_eq!(state(json!({"state": "sending", "pending": pending})), ShareState::Sending { failed: false });
    assert_eq!(state(json!({"state": "sending", "pending": pending, "failed": "org_unreachable"})), ShareState::Sending { failed: true });
    // The last try did not get through, and nothing waits: everybody reads what is here.
    assert_eq!(state(json!({"state": "unreachable", "failed": "org_unreachable"})), ShareState::Live);
    let conflict = json!({"state": "conflict", "conflict": {"org_revision": 6, "places": ["content"]}});
    assert_eq!(state(conflict), ShareState::Conflict { revision: 6 });
    assert_eq!(state(json!({"state": "stopping"})), ShareState::Stopping);
    assert_eq!(state(json!({"state": "revoked"})), ShareState::Revoked);
    assert_eq!(state(json!({"state": "a word from later"})), ShareState::Live);
}

/// To throw it away here is not to end that others read it.
#[test]
fn what_is_thrown_away_here_stays_with_whoever_reads_it() {
    for state in ["live", "sending", "conflict", "unreachable", "revoked", "a word from later"] {
        assert_eq!(LeftThere::of(&shared(json!({"state": state}))), LeftThere::Stays, "{state}");
    }
    assert_eq!(LeftThere::of(&shared(json!({"state": "stopping"}))), LeftThere::Goes);
    assert_eq!(LeftThere::of(&shared(json!({"state": "sending", "org_artifact_id": null}))), LeftThere::Goes, "it never got there");
    assert_eq!(LeftThere::of(&json!({"artifact_id": "plan", "org_sync": null})), LeftThere::Nothing);
}

/// What somebody wrote here while others wrote there began with an older
/// version of theirs than the one they have now.
#[test]
fn it_says_which_version_both_began_with() {
    let base = |how: Value| OwnShare::of(&shared(how)).expect("it is shared").base;
    assert_eq!(base(json!({})), 4);
    let pending = json!({"base_revision": 3, "author": "agent:Rachel", "since": 1_767_225_600_000_i64});
    assert_eq!(base(json!({"state": "sending", "pending": pending})), 3);
    let conflict = json!({"org_revision": 6, "places": ["content"]});
    assert_eq!(base(json!({"state": "conflict", "pending": pending, "conflict": conflict})), 3);
    assert_eq!(base(json!({"state": "conflict", "conflict": conflict})), 4);
}

/// While it is being shared it has no name there yet.
#[test]
fn what_is_just_being_shared_is_told_too() {
    let share = OwnShare::of(&shared(json!({"org_artifact_id": "", "state": "sending"}))).expect("it is being shared");
    assert_eq!(share.artifact_id, "");
    assert_eq!(share.state, ShareState::Sending { failed: false });
}

#[test]
fn what_was_taken_out_is_told_by_kind() {
    let row = json!({"count": 3, "kinds": ["email_address", "org_token"], "by_kind": {"email_address": 2, "org_token": 1}});
    let taken = TakenOut::read(&row);
    assert_eq!(taken.count, 3);
    assert_eq!(taken.kinds, [("email_address".to_owned(), Some(2)), ("org_token".to_owned(), Some(1))]);
    // An older computer does not know how many there were of each.
    let taken = TakenOut::read(&json!({"count": 3, "kinds": ["email_address", "org_token"]}));
    assert_eq!(taken.kinds, [("email_address".to_owned(), None), ("org_token".to_owned(), None)]);
    assert!(TakenOut::read(&Value::Null).is_nothing());
    assert!(TakenOut::read(&json!({"count": 0, "kinds": []})).is_nothing());
}

/// What asks its owner something, and what the apps draw themselves, is for
/// nobody else. A computer that says it is asked; of one from before the kind
/// decides.
#[test]
fn a_row_says_whether_it_can_be_shared() {
    assert!(can_share(&json!({"artifact_id": "a", "type": "document", "can_share": true})));
    assert!(!can_share(&json!({"artifact_id": "a", "type": "document", "can_share": false})));
    for kind in ["audio", "code_change", "countdown", "data", "directory", "document", "file", "html_form", "release", "research", "story", "video", "workflow_run"] {
        assert!(can_share(&json!({"artifact_id": "a", "type": kind})), "{kind}");
    }
    for kind in ["decision", "question", "plan", "widget", "browser_handoff", "render_spec", "native_ui"] {
        assert!(!can_share(&json!({"artifact_id": "a", "type": kind})), "{kind}");
    }
    assert!(!can_share(&json!({"type": "document"})), "it has no name to be shared by");
    assert!(!can_share(&json!({"artifact_id": "a"})));
}

fn change() -> SharingChange {
    let bob = UserId::new("usr_bob").expect("an ID");
    SharingChange { audience: Audience::Named, audience_role: ArtifactRole::View, readers: vec![(bob, ArtifactRole::Edit)], expected: 2 }
}

/// The computer hears for whom it is, and that its own changes go there by
/// themselves from then on.
#[test]
fn a_computer_is_asked_to_share() {
    let org = OrgKey::new("org_alpha", "https://org.example.test");
    let asked = ShareRequest::begin("a/b", &org, &change());
    assert_eq!((asked.method(), asked.path()), ("POST", "/artifacts/a%2Fb/share-to-org"));
    assert_eq!(asked.body(), Some(json!({
        "org_id": "org_alpha", "auto_push": true, "scope": "private", "scope_role": "view", "members": [{"user_id": "usr_bob", "role": "edit"}],
    })));
}

#[test]
fn it_is_asked_who_can_read_it_and_told_who_shall() {
    let org = OrgKey::new("org/alpha", "https://org.example.test");
    let asked = ShareRequest::read(&org, "art_1");
    assert_eq!((asked.method(), asked.path(), asked.body()), ("GET", "/orgs/org%2Falpha/artifacts/art_1/sharing", None));
    let asked = ShareRequest::change(&org, "art_1", &change());
    assert_eq!((asked.method(), asked.path()), ("PUT", "/orgs/org%2Falpha/artifacts/art_1/sharing"));
    assert_eq!(asked.body(), Some(json!({
        "scope": "private", "scope_role": "view", "members": [{"user_id": "usr_bob", "role": "edit"}], "expected_sharing_revision": 2,
    })));
}

#[test]
fn it_is_asked_to_end_it_and_which_text_stands() {
    let org = OrgKey::new("org_alpha", "https://org.example.test");
    let asked = ShareRequest::stop("plan", &org);
    assert_eq!((asked.method(), asked.path()), ("POST", "/artifacts/plan/org-sync"));
    assert_eq!(asked.body(), Some(json!({"org_id": "org_alpha", "stop": true})));
    let asked = ShareRequest::decide("a/b", "org_alpha", true);
    assert_eq!((asked.method(), asked.path()), ("POST", "/artifacts/a%2Fb/org-sync"));
    assert_eq!(asked.body(), Some(json!({"org_id": "org_alpha", "over": true})));
    assert_eq!(ShareRequest::decide("plan", "org_alpha", false).body(), Some(json!({"org_id": "org_alpha", "theirs": true})));
}

/// A request names members, so nothing of it is ever written to a log.
#[test]
fn a_request_says_nothing_of_itself() {
    let org = OrgKey::new("org_alpha", "https://org.example.test");
    let told = format!("{:?}", ShareRequest::begin("plan", &org, &change()));
    assert!(!told.contains("usr_bob") && !told.contains("plan"), "{told}");
}

//! What an artifact was before: read where it is kept, told the same whoever
//! keeps it, and brought back only over what the person saw.
mod common;

use std::path::Path;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactEdit, OrgFailure};
use clarp_core::versions::{Author, VersionPage};
use clarp_net::history::{Decided, HistoryProblem, HistorySource, OwnHistory, Restored, Saved, SharedHistory};
use clarp_net::org::OrgHttpClient;
use clarp_net::{ApiClient, OwnHost};
use common::{Org, Reply, Request, hex};
use serde_json::{Value, json};

const NAME: &str = "shared:7:2";

/// What the organization's own server answers.
fn example(name: &str) -> Reply {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../core/tests/fixtures/org/artifact-refs-v1/{name}.json"));
    let told: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let answer = &told["response"];
    Reply::new(answer["status"].as_u64().unwrap() as u16, "application/json", answer["body"].to_string())
}

fn refused(status: u16, body: Value) -> Reply {
    Reply::new(status, "application/json", body.to_string())
}

/// The history of `id`, for bob.
fn shared(org: &Org, id: &str) -> Box<dyn HistorySource> {
    Box::new(SharedHistory::new(OrgHttpClient::new(org.base.clone(), "access-bob"), UserId::new("usr_bob").unwrap(), id))
}

fn own_host(host: &Org) -> OwnHost {
    let client = ApiClient::new(tokio::runtime::Handle::current(), |_| {});
    client.set_endpoint(host.base.parse().unwrap(), "device-token");
    client.own_host().unwrap()
}

fn own(host: &Org, id: &str) -> Box<dyn HistorySource> {
    Box::new(OwnHistory::new(own_host(host), id))
}

fn lines(org: &Org) -> Vec<String> {
    org.seen.lock().unwrap().iter().map(|request| request.line.trim_end_matches(" HTTP/1.1").to_owned()).collect()
}

fn sent(org: &Org) -> Value {
    serde_json::from_str(&org.seen.lock().unwrap().last().unwrap().body).unwrap()
}

fn numbers(page: &VersionPage) -> Vec<u64> {
    page.versions.iter().map(|version| version.number).collect()
}

fn asks(request: &Request, what: &str) -> bool {
    request.line.contains(what)
}

// ---- an organization

#[tokio::test]
async fn an_organizations_versions_are_read_page_by_page() {
    let org = Org::start(|request, _| if asks(request, "before=") { example("revisions-next-page") } else { example("revisions-page") }).await;
    let history = shared(&org, "art podcast");
    let mut known = history.versions(None).await.unwrap();
    assert_eq!((numbers(&known), known.more), (vec![3], true));
    let older = history.versions(Some(&known)).await.unwrap();
    assert_eq!((numbers(&older), older.more), (vec![2, 1], false));
    known.join(older);
    assert_eq!(known.versions[0].author, Author::Me);
    assert_eq!(known.versions[2].author, Author::Agent { name: "agent-alice".into(), owner: Some("alice".into()) });
    assert_eq!(lines(&org), [
        "GET /v1/artifacts/art%20podcast/revisions?limit=50",
        "GET /v1/artifacts/art%20podcast/revisions?before=3&limit=50",
    ]);
    assert_eq!(org.header("authorization"), [Some("Bearer access-bob".to_owned()), Some("Bearer access-bob".to_owned())]);
}

#[tokio::test]
async fn one_version_comes_with_the_files_it_had() {
    let org = Org::start(|_, _| example("revision")).await;
    let row = shared(&org, "art_podcast").version(2, NAME).await.unwrap();
    assert_eq!(lines(&org), ["GET /v1/artifacts/art_podcast/revisions/2"]);
    assert_eq!((&row["artifact_id"], &row["session"], &row["type"]), (&json!(NAME), &json!(NAME), &json!("audio")));
    assert_eq!((&row["url"], &row["thumbnail_url"]), (&json!("/v1/media/med_episode_two"), &json!("/v1/media/med_cover")));
    assert_eq!((&row["chapters"][1]["url"], &row["version_label"]), (&json!("/v1/media/med_plans"), &json!("v2")));
}

/// A long text lies in a file beside the version, and is read with it or not
/// shown at all: half a version would look like what it was.
#[tokio::test]
async fn a_long_text_is_read_with_its_version() {
    let text = "# Lake plan\n\nTwo boats.\n";
    let kept = json!({"artifact_id": "plan", "title": "Lake plan", "artifact_kind": "document", "content_type": "text/markdown",
        "media_id": "med_text", "content": "", "revision": 2});
    let whole = kept.clone();
    let org = Org::start(move |request, _| match asks(request, "/v1/media/med_text") {
        true => Reply::new(200, "text/markdown", text).header("ETag", &format!("\"{}\"", hex(text.as_bytes()))),
        false => Reply::json(whole.clone()),
    })
    .await;
    let row = shared(&org, "plan").version(2, NAME).await.unwrap();
    assert_eq!((&row["content"], &row["type"]), (&json!(text), &json!("document")));

    let org = Org::start(move |request, _| match asks(request, "/v1/media/med_text") {
        true => refused(404, json!({"error": "media_not_found"})),
        false => Reply::json(kept.clone()),
    })
    .await;
    assert!(matches!(shared(&org, "plan").version(2, NAME).await, Err(HistoryProblem::Said(why)) if !why.is_empty()));
}

#[tokio::test]
async fn a_version_is_brought_back_over_the_one_that_was_seen() {
    let org = Org::start(|_, before| if before == 0 { example("restore") } else { example("restore-same") }).await;
    let history = shared(&org, "art_podcast");
    assert_eq!(history.restore(1, 2).await, Ok(Restored { current: 3, changed: true }));
    assert_eq!(sent(&org), json!({"revision": 1, "expected_revision": 2}));
    assert_eq!(lines(&org), ["POST /v1/artifacts/art_podcast/restore"]);
    // What it says already is no new version.
    assert_eq!(history.restore(1, 3).await, Ok(Restored { current: 3, changed: false }));
}

#[tokio::test]
async fn an_organization_says_why_not() {
    let after = |name: &'static str| async move {
        let org = Org::start(move |_, _| example(name)).await;
        shared(&org, "art_podcast").restore(1, 2).await.unwrap_err()
    };
    assert_eq!(after("restore-stale").await, HistoryProblem::Outrun { current: 3, places: Vec::new() });
    assert_eq!(after("restore-unknown").await, HistoryProblem::Lost);
    assert!(matches!(after("restore-transcript").await, HistoryProblem::Said(why) if !why.is_empty()));
    // Somebody who may only view it still may: nothing was taken from them.
    assert!(matches!(after("artifact-update-forbidden").await, HistoryProblem::Said(why) if !why.is_empty()));

    let read = |status: u16, code: &'static str| async move {
        let org = Org::start(move |_, _| refused(status, json!({"error": code}))).await;
        shared(&org, "art_podcast").versions(None).await.unwrap_err()
    };
    assert_eq!(read(403, "forbidden").await, HistoryProblem::Closed);
    assert_eq!(read(404, "artifact_not_found").await, HistoryProblem::Closed);
    assert_eq!(read(503, "").await, HistoryProblem::Unreachable);
    assert_eq!(read(403, "device_not_approved").await, HistoryProblem::Said(OrgFailure::read(403, r#"{"error":"device_not_approved"}"#).sentence()));
}

#[tokio::test]
async fn two_changes_are_put_together_by_the_organization_or_asked_about() {
    let org = Org::start(|_, before| if before == 0 { example("artifact-merge") } else { example("artifact-merge-conflict") }).await;
    let history = shared(&org, "art_plan");
    let edit = ArtifactEdit { content: Some("# Release plan\n".into()), ..ArtifactEdit::on(1) };
    assert_eq!(history.save(&edit).await, Ok(Saved { current: 3, merged_from: vec![1, 2] }));
    assert_eq!(sent(&org), json!({"content": "# Release plan\n", "expected_revision": 1, "on_conflict": "merge"}));
    assert_eq!(history.save(&edit).await, Err(HistoryProblem::Outrun { current: 3, places: vec!["content".into()] }));
}

// ---- one's own computer

fn told(revision: u64) -> Value {
    json!({"revision": revision, "version": "", "version_label": null, "title": "Plan", "summary": "", "created_at": 1_767_225_600_000_i64,
        "author": "human", "restored_from": null, "size": 12, "type": "document"})
}

#[tokio::test]
async fn a_computers_versions_are_read_page_by_page() {
    let host = Org::start(|request, _| {
        let older = asks(request, "offset=2");
        let rows = if older { vec![told(1)] } else { vec![told(3), told(2)] };
        Reply::json(json!({"revisions": rows, "current_revision": 3, "has_more": !older}))
    })
    .await;
    let history = own(&host, "lake/plan");
    let mut known = history.versions(None).await.unwrap();
    assert_eq!((numbers(&known), known.current, known.more), (vec![3, 2], 3, true));
    known.join(history.versions(Some(&known)).await.unwrap());
    assert_eq!((numbers(&known), known.more), (vec![3, 2, 1], false));
    assert_eq!(lines(&host), [
        "GET /artifacts/lake%2Fplan/revisions?limit=50&offset=0",
        "GET /artifacts/lake%2Fplan/revisions?limit=50&offset=2",
    ]);
}

#[tokio::test]
async fn a_computers_version_is_read_whole_and_brought_back() {
    let host = Org::start(|request, _| {
        if asks(request, "POST") {
            return Reply::json(json!({"artifact": {"artifact_id": "plan"}, "changed": !request.body.contains("\"revision\":4"), "current_revision": 4}));
        }
        let mut row = told(2);
        row["artifact_id"] = json!("plan");
        row["payload"] = json!({"content": "Two boats."});
        Reply::json(json!({"revision": row}))
    })
    .await;
    let history = own(&host, "plan");
    let row = history.version(2, NAME).await.unwrap();
    assert_eq!((&row["artifact_id"], &row["content"], &row["history_revision"]), (&json!(NAME), &json!("Two boats."), &json!(2)));
    assert_eq!(history.restore(2, 3).await, Ok(Restored { current: 4, changed: true }));
    assert_eq!(sent(&host), json!({"revision": 2, "expected_revision": 3}));
    assert_eq!(history.restore(4, 4).await, Ok(Restored { current: 4, changed: false }));
    assert_eq!(lines(&host), ["GET /artifacts/plan/revisions?revision=2", "POST /artifacts/plan/restore", "POST /artifacts/plan/restore"]);
}

#[tokio::test]
async fn a_computer_takes_a_change_over_the_version_it_was_made_from() {
    let host = Org::start(|_, before| match before {
        0 => Reply::json(json!({"artifact": {}, "changed": true, "current_revision": 3})),
        _ => refused(409, json!({"error": "it was changed", "code": "revision_conflict", "current_revision": 5})),
    })
    .await;
    let history = own(&host, "plan");
    let edit = ArtifactEdit { title: Some("Lake plan".into()), content: Some("One boat.".into()), ..ArtifactEdit::on(2) };
    assert_eq!(history.save(&edit).await, Ok(Saved { current: 3, merged_from: Vec::new() }));
    assert_eq!(lines(&host), ["PATCH /artifacts/plan"]);
    assert_eq!(sent(&host), json!({"title": "Lake plan", "payload": {"content": "One boat."}, "expected_revision": 2}));
    assert_eq!(history.save(&edit).await, Err(HistoryProblem::Outrun { current: 5, places: Vec::new() }));
}

#[tokio::test]
async fn a_computer_says_why_not() {
    let after = |status: u16, body: Value| async move {
        let host = Org::start(move |_, _| refused(status, body.clone())).await;
        own(&host, "plan").version(2, NAME).await.unwrap_err()
    };
    assert_eq!(after(404, json!({"error": "no such revision", "code": "revision_not_found"})).await, HistoryProblem::Lost);
    assert_eq!(after(410, json!({"error": "not kept", "code": "revision_not_kept"})).await, HistoryProblem::Lost);
    assert_eq!(after(404, json!({"error": "artifact not found"})).await, HistoryProblem::Closed);
    assert_eq!(after(403, json!({"error": "Only the owner may read it.", "code": "owner_only"})).await, HistoryProblem::Said("Only the owner may read it.".into()));
    assert_eq!(after(503, json!({})).await, HistoryProblem::Unreachable);
    // An answer that says nothing of a version is none.
    let host = Org::start(|_, _| Reply::json(json!({}))).await;
    assert_eq!(own(&host, "plan").version(2, NAME).await, Err(HistoryProblem::Unreachable));
}

/// Others changed the same words in what is shared of it. Its computer has
/// both, and is told which of them stands.
#[tokio::test]
async fn a_computer_is_told_whose_version_stands() {
    let link = |state: &str| json!({"ok": true, "artifact_id": "plan", "sent": state == "live", "org_sync": {"org_id": "org_alpha", "org_artifact_id": "art_1", "state": state}});
    let after = |status: u16, body: Value| async move {
        let host = Org::start(move |_, _| refused(status, body.clone())).await;
        let history = OwnHistory::new(own_host(&host), "plan").shared_with("org_alpha");
        let told = history.decide(true).await;
        assert_eq!(lines(&host), ["POST /artifacts/plan/org-sync"]);
        assert_eq!(sent(&host), json!({"org_id": "org_alpha", "over": true}));
        told
    };
    assert_eq!(after(200, link("live")).await, Ok(Decided { waits: false }));
    assert_eq!(after(200, link("sending")).await, Ok(Decided { waits: true }));
    // It is not refused while its organization is away, and it is not done.
    assert_eq!(after(200, link("conflict")).await, Err(HistoryProblem::Said(OrgFailure::Unreachable.sentence())));
    // Somebody ended the sharing meanwhile, so there is nothing left to choose.
    assert_eq!(after(409, json!({"error": "not_shared", "message": "pod-admin org artifact share"})).await, Ok(Decided { waits: false }));
    assert_eq!(after(503, json!({})).await, Err(HistoryProblem::Unreachable));
    let HistoryProblem::Said(why) = after(409, json!({"error": "org_sign_in_refused", "message": "Run pod-admin org join."})).await.unwrap_err() else { panic!("it says why") };
    assert!(!why.contains("pod-admin"), "its words are for a terminal: {why}");

    let host = Org::start(move |_, _| Reply::json(link("live"))).await;
    let history = OwnHistory::new(own_host(&host), "plan").shared_with("org_alpha");
    assert_eq!(history.decide(false).await, Ok(Decided { waits: false }));
    assert_eq!(sent(&host), json!({"org_id": "org_alpha", "theirs": true}));
}

/// What nobody else has is never shared by bringing it back, and its
/// computer's words for that are for a terminal.
#[tokio::test]
async fn what_only_a_computer_has_is_not_brought_back_over_what_others_read() {
    let host = Org::start(|_, _| refused(409, json!({"error": "Revision 2 is only on this computer: pod-admin org artifact unshare.", "code": "revision_local_only"}))).await;
    let HistoryProblem::Said(why) = own(&host, "plan").restore(2, 5).await.unwrap_err() else { panic!("it says why") };
    assert!(!why.contains("pod-admin") && !why.contains("evision"), "{why}");
}

/// A device that is paired with another computer meanwhile asks it nothing
/// about the artifacts of the one before.
#[tokio::test]
async fn another_computer_is_not_asked() {
    let host = Org::start(|_, _| Reply::json(json!({"revisions": [told(1)], "current_revision": 1, "has_more": false}))).await;
    let client = ApiClient::new(tokio::runtime::Handle::current(), |_| {});
    client.set_endpoint(host.base.parse().unwrap(), "device-token");
    let history = OwnHistory::new(client.own_host().unwrap(), "plan");
    client.set_endpoint("http://127.0.0.1:9".parse().unwrap(), "other-token");
    assert_eq!(history.versions(None).await, Err(HistoryProblem::Unreachable));
    assert!(lines(&host).is_empty());
}

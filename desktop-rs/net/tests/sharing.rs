//! Who can read an artifact: asked and changed where that is decided, by its
//! organization or by one's own computer, and told the same of both.
mod common;

use std::path::Path;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, Audience, OrgKey, SharingChange, Turn};
use clarp_net::org::OrgHttpClient;
use clarp_net::sharing::{ChatCopy, Ended, OrganizationSharing, OwnSharing, Shared, SharingProblem, SharingSource};
use clarp_net::{ApiClient, OwnHost};
use common::{Org, Reply, Request};
use serde_json::{Value, json};

/// What the organization's own server answers.
fn example(name: &str) -> Reply {
    answered("artifact-refs-v1", name)
}

fn answered(of: &str, name: &str) -> Reply {
    let (status, body) = said(of, name);
    Reply::new(status, "application/json", body.to_string())
}

fn told(name: &str) -> (u16, Value) {
    said("artifact-refs-v1", name)
}

fn said(of: &str, name: &str) -> (u16, Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../core/tests/fixtures/org/{of}/{name}.json"));
    let told: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    (told["response"]["status"].as_u64().unwrap() as u16, told["response"]["body"].clone())
}

fn refused(status: u16, code: &str) -> Reply {
    Reply::new(status, "application/json", json!({"error": code, "message": "pod-admin says why, with org_alpha in it"}).to_string())
}

fn shared(org: &Org) -> OrganizationSharing {
    OrganizationSharing::new(OrgHttpClient::new(org.base.clone(), "access-alice"), "art_podcast")
}

fn own_host(base: &str) -> OwnHost {
    let client = ApiClient::new(tokio::runtime::Handle::current(), |_| {});
    client.set_endpoint(base.parse().unwrap(), "device-token");
    client.own_host().unwrap()
}

/// What one's own computer has as "round", and `there` the organization.
fn own(host: &Org, there: &str) -> OwnSharing {
    OwnSharing::new(own_host(&host.base), "round", &OrgKey::new("org_alpha", "https://org.example.test"), there)
}

fn lines(org: &Org) -> Vec<String> {
    org.seen.lock().unwrap().iter().map(|request| request.line.trim_end_matches(" HTTP/1.1").to_owned()).collect()
}

fn sent(org: &Org) -> Value {
    serde_json::from_str(&org.seen.lock().unwrap().last().unwrap().body).unwrap()
}

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

/// bob may change it and dave may view it, on top of `expected`.
fn wish(expected: u64) -> SharingChange {
    let readers = vec![(user("bob"), ArtifactRole::Edit), (user("dave"), ArtifactRole::View)];
    SharingChange { audience: Audience::Named, audience_role: ArtifactRole::View, readers, expected }
}

/// The names of those who can read it, and the number that this has.
fn readers(shared: &Shared) -> Option<(Vec<&str>, u64)> {
    let sharing = shared.sharing.as_ref()?;
    Some((sharing.readers.iter().map(|reader| reader.name.as_str()).collect(), sharing.revision))
}

// ---- what only an organization has

#[tokio::test]
async fn an_organization_says_who_can_read_an_artifact() {
    let org = Org::start(|_, _| example("sharing")).await;
    let now = shared(&org).read().await.unwrap().expect("it says so");
    assert_eq!((now.revision, now.can_manage, now.my_role), (1, true, Some(ArtifactRole::Owner)));
    assert_eq!(now.readers.iter().map(|reader| (reader.name.as_str(), reader.role)).collect::<Vec<_>>(), [("bob", ArtifactRole::Edit)]);
    assert_eq!(lines(&org), ["GET /v1/artifacts/art_podcast/sharing"]);
    assert_eq!(org.header("authorization"), [Some("Bearer access-alice".to_owned())]);
}

#[tokio::test]
async fn everybody_who_can_read_it_is_written_at_once() {
    let org = Org::start(|_, _| example("sharing-put")).await;
    let made = shared(&org).write(&wish(1)).await.unwrap();
    assert_eq!(readers(&made), Some((vec!["bob", "dave"], 2)));
    assert!(made.taken_out.is_nothing(), "nothing of it was sent anew");
    assert_eq!(lines(&org), ["PUT /v1/artifacts/art_podcast/sharing"]);
    assert_eq!(sent(&org), json!({
        "scope": "private", "scope_role": "view", "expected_sharing_revision": 1,
        "members": [{"user_id": "usr_bob", "role": "edit"}, {"user_id": "usr_dave", "role": "view"}],
    }));
}

/// Two people never undo each other without knowing.
#[tokio::test]
async fn somebody_else_was_faster() {
    let org = Org::start(|_, _| example("sharing-conflict")).await;
    let Err(SharingProblem::Outrun(now)) = shared(&org).write(&wish(1)).await else { panic!("it was written over") };
    assert_eq!((now.revision, now.readers.len()), (2, 2));
}

/// Whatever somebody else changed meanwhile: nobody shall read it any more.
#[tokio::test]
async fn nobody_else_reads_it_any_more() {
    let org = Org::start(|request, before| match (request.line.starts_with("GET"), before) {
        (true, _) => example("sharing"),
        (_, 1) => example("sharing-conflict"),
        _ => example("sharing-stop"),
    })
    .await;
    assert_eq!(shared(&org).stop().await, Ok(Ended::Now));
    let asked = ["GET /v1/artifacts/art_podcast/sharing", "PUT /v1/artifacts/art_podcast/sharing", "PUT /v1/artifacts/art_podcast/sharing"];
    assert_eq!(lines(&org), asked);
    assert_eq!(sent(&org), json!({"scope": "private", "scope_role": "view", "members": [], "expected_sharing_revision": 2}));
}

/// Somebody who changes it again and again is not fought for ever.
#[tokio::test]
async fn it_is_not_tried_for_ever() {
    let org = Org::start(|request, _| if request.line.starts_with("GET") { example("sharing") } else { example("sharing-conflict") }).await;
    assert!(matches!(shared(&org).stop().await, Err(SharingProblem::Outrun(_))));
    assert!(lines(&org).len() < 8, "{:?}", lines(&org));
}

#[tokio::test]
async fn an_organization_says_why_not() {
    let after = |reply: fn() -> Reply| async move {
        let org = Org::start(move |_, _| reply()).await;
        shared(&org).write(&wish(1)).await.unwrap_err()
    };
    let words = |problem: SharingProblem| match problem {
        SharingProblem::Said(why) => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(words(after(|| example("sharing-not-owner")).await), "Only its owner can change who can read this.");
    assert_eq!(words(after(|| example("sharing-unknown-member")).await), "Somebody you chose isn’t in the organization any more.");
    assert_eq!(after(|| example("sharing-forbidden")).await, SharingProblem::Closed);
    assert_eq!(after(|| refused(404, "artifact_not_found")).await, SharingProblem::Closed);
    assert_eq!(after(|| refused(503, "starting")).await, SharingProblem::Unreachable);
    // Access is never read out of silence.
    let gone = OrganizationSharing::new(OrgHttpClient::new("http://127.0.0.1:1".to_owned(), "access-alice"), "art_podcast");
    assert_eq!(gone.read().await, Err(SharingProblem::Unreachable));
}

// ---- what lies in a chat of two people

/// Version 3 of what somebody shared in a chat, as `org` has it.
fn in_a_chat(org: &Org) -> ChatCopy {
    ChatCopy::new(OrgHttpClient::new(org.base.clone(), "access-alice"), "art_notes", 3, "first")
}

fn for_everybody() -> SharingChange {
    SharingChange { audience: Audience::Everyone, audience_role: ArtifactRole::View, readers: Vec::new(), expected: 0 }
}

#[tokio::test]
async fn others_get_a_copy_of_what_lies_in_a_chat() {
    let org = Org::start(|_, _| answered("people-v1", "artifact-copy")).await;
    let copy = in_a_chat(&org);
    assert_eq!(copy.read().await, Ok(None), "nobody reads what is not made yet");
    assert_eq!(copy.stop().await, Ok(Ended::Unsent));
    assert!(lines(&org).is_empty(), "and nobody is asked for that");
    let made = copy.write(&for_everybody()).await.unwrap();
    let sharing = made.sharing.expect("it says who can read it");
    assert_eq!((sharing.artifact_id.as_str(), sharing.audience), ("art_copy", Audience::Everyone), "the copy, and not what lies in the chat");
    assert!(sharing.can_manage && !made.waits && made.taken_out.is_nothing());
    assert_eq!(lines(&org), ["POST /v1/artifacts/art_notes/copies"]);
    let mut asked = sent(&org);
    let name = asked.as_object_mut().unwrap().remove("client_artifact_id").expect("it has a name");
    assert_eq!(asked, json!({"scope": "org", "scope_role": "view", "members": [], "expected_revision": 3}));
    copy.write(&for_everybody()).await.unwrap();
    assert_eq!(sent(&org)["client_artifact_id"], name, "asked for again, it is the same one");
}

/// The organization writes down that an agent did it, and for whom.
#[tokio::test]
async fn an_agent_that_makes_one_is_named() {
    let org = Org::start(|_, _| answered("people-v1", "artifact-copy-for-owner")).await;
    let client = OrgHttpClient::new(org.base.clone(), "access-alice").signed("agent-alice", Turn::Owner);
    ChatCopy::new(client, "art_notes", 1, "first").write(&for_everybody()).await.unwrap();
    assert_eq!((org.header("pod-by-agent"), org.header("pod-turn")), (vec![Some("agent-alice".to_owned())], vec![Some("owner".to_owned())]));
}

#[tokio::test]
async fn a_copy_is_not_made_of_what_nobody_looked_at() {
    for (name, problem) in [
        ("artifact-copy-stale", Some(SharingProblem::Newer)),
        ("artifact-copy-may-not", None),
        ("artifact-copy-not-from-a-chat", None),
    ] {
        let org = Org::start(move |_, _| answered("people-v1", name)).await;
        let why = in_a_chat(&org).write(&for_everybody()).await.expect_err("it was made");
        match problem {
            Some(problem) => assert_eq!(why, problem),
            None => assert!(matches!(&why, SharingProblem::Said(said) if !said.is_empty() && !said.contains("art_")), "{name}: {why:?}"),
        }
        assert_eq!(lines(&org).len(), 1, "{name}: it is not tried again");
    }
    for (status, code, problem) in [(404, "artifact_not_found", SharingProblem::Closed), (503, "unavailable", SharingProblem::Unreachable)] {
        let org = Org::start(move |_, _| refused(status, code)).await;
        assert_eq!(in_a_chat(&org).write(&for_everybody()).await, Err(problem), "{code}");
    }
}

// ---- what one's own computer has

/// What it answers once the organization has the artifact.
fn sent_there(taken_out: Value) -> Value {
    json!({
        "ok": true, "artifact_id": "round", "sent": true, "taken_out": taken_out.clone(),
        "org_sync": {"org_id": "org_alpha", "org_artifact_id": "art_podcast", "state": "live", "revision": 1, "role": "owner",
            "sharing_revision": 1, "auto_push": true, "taken_out": taken_out},
    })
}

/// A Host puts who can read it now beside what it did.
fn done(name: &str) -> Reply {
    let (_, sharing) = told(name);
    Reply::json(json!({"ok": true, "changed": true, "sharing": sharing}))
}

fn asks(request: &Request, what: &str) -> bool {
    request.line.starts_with(what)
}

#[tokio::test]
async fn ones_own_artifact_is_shared_by_its_computer() {
    let taken = json!({"count": 3, "kinds": ["email_address", "org_token"], "by_kind": {"email_address": 2, "org_token": 1}});
    let host = Org::start(move |request, _| match asks(request, "POST") {
        true => Reply::json(sent_there(taken.clone())),
        false => example("sharing-put"),
    })
    .await;
    // So far nobody else can read it, and nobody has to be asked for that.
    let sharing = own(&host, "");
    assert_eq!(sharing.read().await, Ok(None));
    assert!(lines(&host).is_empty());
    let made = sharing.write(&wish(0)).await.unwrap();
    assert_eq!(lines(&host), ["POST /artifacts/round/share-to-org", "GET /orgs/org_alpha/artifacts/art_podcast/sharing"]);
    let asked: Value = serde_json::from_str(&host.seen.lock().unwrap()[0].body).unwrap();
    assert_eq!(asked, json!({
        "org_id": "org_alpha", "auto_push": true, "scope": "private", "scope_role": "view",
        "members": [{"user_id": "usr_bob", "role": "edit"}, {"user_id": "usr_dave", "role": "view"}],
    }));
    assert_eq!(readers(&made), Some((vec!["bob", "dave"], 2)));
    assert_eq!(made.taken_out.count, 3);
}

/// Whoever changes it once more changes what is there by then, and does not
/// share it a second time.
#[tokio::test]
async fn what_was_shared_is_changed_where_it_is() {
    let host = Org::start(|request, _| match () {
        () if asks(request, "POST /artifacts/round/share-to-org") => Reply::new(200, "application/json", sent_there(json!(null)).to_string()),
        () if asks(request, "GET ") => example("sharing"),
        () => done("sharing-put"),
    })
    .await;
    let round = own(&host, "");
    round.write(&wish(0)).await.unwrap();
    let made = round.write(&wish(1)).await.unwrap();
    assert_eq!(readers(&made), Some((vec!["bob", "dave"], 2)));
    assert_eq!(round.read().await.unwrap().map(|now| now.revision), Some(1));
    assert_eq!(lines(&host), [
        "POST /artifacts/round/share-to-org",
        "GET /orgs/org_alpha/artifacts/art_podcast/sharing",
        "PUT /orgs/org_alpha/artifacts/art_podcast/sharing",
        "GET /orgs/org_alpha/artifacts/art_podcast/sharing",
    ]);
}

/// Nothing says that it is shared before the organization has it.
#[tokio::test]
async fn while_its_organization_is_away_it_waits() {
    let host = Org::start(|_, _| Reply::json(json!({
        "ok": true, "artifact_id": "round", "sent": false, "taken_out": {"count": 0, "kinds": []}, "note": "Not sent yet.",
        "org_sync": {"org_id": "org_alpha", "org_artifact_id": "", "state": "sending", "pending": {"base_revision": 0, "author": "human", "since": 5},
            "role": "owner", "sharing_revision": 0, "auto_push": true, "taken_out": {"count": 0, "kinds": []}},
    })))
    .await;
    let made = own(&host, "").write(&wish(0)).await.unwrap();
    assert_eq!((made.sharing, made.waits, lines(&host).len()), (None, true, 1));
}

/// That it is shared is known, though not who can read it just now.
#[tokio::test]
async fn it_was_shared_though_nobody_says_with_whom() {
    let host = Org::start(|request, _| match asks(request, "POST") {
        true => Reply::json(sent_there(json!({"count": 1, "kinds": ["email_address"]}))),
        false => refused(502, "org_unreachable"),
    })
    .await;
    let made = own(&host, "").write(&wish(0)).await.unwrap();
    assert_eq!((made.sharing, made.waits, made.taken_out.count), (None, false, 1));
}

#[tokio::test]
async fn its_computer_is_asked_who_can_read_it_and_told_who_shall() {
    let host = Org::start(|request, _| if asks(request, "GET") { example("sharing") } else { done("sharing-put") }).await;
    let sharing = own(&host, "art_podcast");
    assert_eq!(sharing.read().await.unwrap().map(|now| now.revision), Some(1));
    let made = sharing.write(&wish(1)).await.unwrap();
    assert_eq!(readers(&made), Some((vec!["bob", "dave"], 2)));
    assert_eq!(lines(&host), ["GET /orgs/org_alpha/artifacts/art_podcast/sharing", "PUT /orgs/org_alpha/artifacts/art_podcast/sharing"]);
    assert_eq!(sent(&host)["expected_sharing_revision"], json!(1));
    assert_eq!(host.header("authorization"), [Some("Bearer device-token".to_owned()), Some("Bearer device-token".to_owned())]);
}

#[tokio::test]
async fn its_computer_ends_it_or_says_that_it_will() {
    let stopped_as = |there: &'static str, reply: fn() -> Reply| async move {
        let host = Org::start(move |_, _| reply()).await;
        let ended = own(&host, there).stop().await;
        assert_eq!(lines(&host), ["POST /artifacts/round/org-sync"]);
        assert_eq!(sent(&host), json!({"org_id": "org_alpha", "stop": true}));
        ended
    };
    let stopped = |reply: fn() -> Reply| stopped_as("art_podcast", reply);
    let done = || Reply::json(json!({"ok": true, "artifact_id": "round", "org_sync": null, "sent": true}));
    assert_eq!(stopped(done).await, Ok(Ended::Now));
    // It is still shared, until the organization can be reached.
    let waits = || Reply::json(json!({"ok": true, "org_sync": {"org_id": "org_alpha", "org_artifact_id": "art_podcast", "state": "stopping"}, "sent": false}));
    assert_eq!(stopped(waits).await, Ok(Ended::Later));
    // Somebody did it meanwhile.
    assert_eq!(stopped(|| refused(409, "not_shared")).await, Ok(Ended::Now));
    // The organization does not have it yet, and nobody has read it.
    let unsent = || Reply::json(json!({"ok": true, "org_sync": {"org_id": "org_alpha", "org_artifact_id": "", "state": "stopping"}, "sent": false}));
    assert_eq!(stopped_as("", done).await, Ok(Ended::Unsent));
    assert_eq!(stopped_as("", unsent).await, Ok(Ended::Unsent));
    // Another device opened it again. It was not ended.
    assert!(matches!(stopped(|| refused(409, "shared_again")).await, Err(SharingProblem::Said(why)) if !why.contains("pod-admin")));
}

/// The person is asked before an agent of theirs opens something of their own
/// to others, or closes it. Until then it is as it was, and nothing says that
/// it was done.
#[tokio::test]
async fn a_computer_hears_that_an_agent_asks() {
    let card = || Reply::json(json!({"ok": true, "asked": {"org_id": "org_alpha", "org_artifact_id": "art_podcast", "changed": false}, "note": "pod-admin says so"}));
    let host = Org::start(move |request, _| if asks(request, "GET") { example("sharing") } else { card() }).await;
    let round = |there: &str| OwnSharing::new(own_host(&host.base).hearing_agents(true), "round", &OrgKey::new("org_alpha", "https://org.example.test"), there);
    let waits = || SharingProblem::Said("This waits for your answer in your agent’s chat.".to_owned());
    let agents = round("art_podcast").asked_by(true).expect("its computer can be told");
    assert_eq!(agents.read().await.unwrap().map(|now| now.revision), Some(1), "to look is no act");
    assert_eq!(agents.write(&wish(1)).await, Err(waits()));
    assert_eq!(agents.stop().await, Err(waits()));
    assert_eq!(round("").asked_by(true).unwrap().write(&wish(0)).await, Err(waits()), "nor is it shared for the first time");
    let (marked, unmarked) = (|| Some("1".to_owned()), None::<String>);
    assert_eq!(host.header("x-pod-agent-action"), [unmarked.clone(), marked(), marked(), marked()]);
    // The same sheet, and the person presses the button.
    let theirs = agents.asked_by(false).unwrap();
    assert_eq!(theirs.write(&wish(1)).await, Err(waits()), "a computer that asks all the same has not done it");
    assert_eq!(host.header("x-pod-agent-action").last(), Some(&unmarked));
}

/// A computer from before would take an agent for the person.
#[tokio::test]
async fn a_computer_that_hears_of_no_agents_is_asked_for_nothing_by_one() {
    let host = Org::start(|_, _| example("sharing")).await;
    let agents = own(&host, "art_podcast").asked_by(true).unwrap();
    assert!(agents.read().await.is_ok());
    let theirs = SharingProblem::Said("Only the owner of this computer can do this.".to_owned());
    assert_eq!((agents.write(&wish(1)).await, agents.stop().await), (Err(theirs.clone()), Err(theirs)));
    assert_eq!(lines(&host), ["GET /orgs/org_alpha/artifacts/art_podcast/sharing"]);
}

/// What a computer says about itself is for a terminal. The person reads it
/// in the same words as from an organization, without names of commands.
#[tokio::test]
async fn a_computer_says_why_not() {
    let after = |reply: fn() -> Reply| async move {
        let host = Org::start(move |_, _| reply()).await;
        own(&host, "art_podcast").write(&wish(1)).await.unwrap_err()
    };
    let conflict = || {
        let (status, body) = told("sharing-conflict");
        Reply::new(status, "application/json", body.to_string())
    };
    assert!(matches!(after(conflict).await, SharingProblem::Outrun(now) if now.revision == 2));
    assert_eq!(after(|| refused(502, "org_unreachable")).await, SharingProblem::Unreachable);
    assert_eq!(after(|| refused(409, "org_server_outdated")).await, SharingProblem::Outdated);
    for code in ["already_shared", "not_shareable", "file_gone", "file_of_another", "content_too_long", "media_too_large", "org_not_joined", "org_sign_in_refused", "owner_only", "device_unconfirmed"] {
        let host = Org::start(move |_, _| refused(409, code)).await;
        let why = own(&host, "").write(&wish(0)).await.unwrap_err();
        assert!(matches!(&why, SharingProblem::Said(why) if !why.contains("pod-admin") && !why.contains("org_alpha")), "{code}: {why:?}");
    }
    // Its own computer is not its organization: another sentence, and something else to do.
    let away = OwnSharing::new(own_host("http://127.0.0.1:1"), "round", &OrgKey::new("org_alpha", "https://org.example.test"), "");
    assert_eq!(away.write(&wish(0)).await.unwrap_err(), SharingProblem::Away);
    assert_eq!(after(|| refused(401, "unauthorized")).await, SharingProblem::Away);
}

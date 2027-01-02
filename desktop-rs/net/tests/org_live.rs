//! Two organizations on loopback ports at the same time: their sessions, their
//! event streams and their files never meet.
mod common;

use clarp_core::org_client::{DirectPost, OrgArtifactSummary, OrgConnection, OrgEvent, OrgFailure, RoomId};
use clarp_net::credentials::Backend;
use clarp_net::org::{OrgAccess, OrgEventSignal, OrgHttpClient, OrgRoomStreamSignal, Watch};
use clarp_net::org_credentials;
use clarp_net::org_media::{MAX_MEDIA_BYTES, OrgMediaError};
use common::{Org, Reply, Request, hex};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinHandle;

/// An organization with one room and one artifact, open to one session only.
async fn workspace(org: &'static str, token: &'static str) -> Org {
    Org::start(move |request, _| {
        if request.headers.get("authorization").map(String::as_str) != Some(&format!("Bearer {token}")) {
            return Reply::new(401, "application/json", "{}");
        }
        match request.line.as_str() {
            "GET /v1/rooms HTTP/1.1" => {
                Reply::json(json!({"rooms": [{"id": "room-shared", "name": format!("{org} room")}]}))
            }
            line if line.starts_with("GET /v1/artifacts?") => Reply::json(json!({"artifacts": [
                {"id": "plan", "org_id": org, "title": format!("{org} plan"), "revision": 1}
            ]})),
            "GET /v1/artifacts/plan HTTP/1.1" => Reply::json(json!({
                "id": "plan", "org_id": org, "title": format!("{org} plan"), "content": org, "revision": 1
            })),
            line => panic!("{line}"),
        }
    })
    .await
}

/// A list of three, of which two fit into one answer. The one that the first
/// part ends with comes once more in the second.
fn in_parts(request: &Request) -> Reply {
    let rows = |ids: &[&str]| ids.iter().map(|id| json!({"id": id, "org_id": "org-alpha", "title": id, "revision": 1})).collect::<Vec<_>>();
    match request.line.contains("before=after_second") {
        false => Reply::json(json!({"artifacts": rows(&["third", "second"]), "has_more": true, "next": "after_second"})),
        true => Reply::json(json!({"artifacts": rows(&["second", "first"]), "has_more": false, "next": null})),
    }
}

fn names(list: &[OrgArtifactSummary]) -> Vec<&str> {
    list.iter().map(|artifact| artifact.artifact_id.as_str()).collect()
}

/// What an organization shares can be a lot. Whoever only wants to know what
/// there is does not ask for what is in it.
#[tokio::test]
async fn a_list_is_read_to_its_end_part_by_part() {
    let org = Org::start(|request, _| in_parts(request)).await;
    let client = OrgHttpClient::new(org.base.clone(), "access-alice");
    assert_eq!(names(&client.list_artifacts(Some("org"), Some("plan")).await.unwrap()), ["third", "second", "first"]);
    let asked = org.lines();
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|line| ["payload=none", "limit=200", "scope=org", "q=plan"].iter().all(|part| line.contains(part))), "{asked:?}");

    let room = RoomId::new("room_alice_bob").unwrap();
    assert_eq!(names(&client.direct_artifacts(&room, "").await.unwrap()), ["third", "second", "first"]);
    let asked = org.lines().split_off(2);
    assert_eq!(asked.len(), 2);
    // A chat shows what is in them, as in the card of a recording.
    assert!(asked.iter().all(|line| line.contains("limit=200") && !line.contains("payload")), "{asked:?}");
}

#[tokio::test]
async fn a_list_ends_where_it_does_not_go_on() {
    // An older organization gives all of it at once, and says nothing of parts.
    let older = Org::start(|_, _| Reply::json(json!({"artifacts": [{"id": "plan", "org_id": "org-alpha", "title": "Plan"}]}))).await;
    let client = OrgHttpClient::new(older.base.clone(), "access-alice");
    assert_eq!((names(&client.list_artifacts(None, None).await.unwrap()), older.lines().len()), (vec!["plan"], 1));
    // One that always names the same place would be read for ever.
    let lost = Org::start(|_, _| Reply::json(json!({"artifacts": [{"id": "plan", "org_id": "org-alpha"}], "has_more": true, "next": "here"}))).await;
    let client = OrgHttpClient::new(lost.base.clone(), "access-alice");
    assert_eq!((names(&client.list_artifacts(None, None).await.unwrap()), lost.lines().len()), (vec!["plan"], 2));
}

fn changed(org: &str, revision: u64) -> Value {
    json!({"artifact_id": "plan", "org_id": org, "revision": revision, "title": "Plan"})
}

async fn next(signals: &mut UnboundedReceiver<OrgEventSignal>) -> OrgEventSignal {
    tokio::time::timeout(Duration::from_secs(10), signals.recv())
        .await
        .expect("a signal in time")
        .expect("the stream is still there")
}

async fn next_revision(signals: &mut UnboundedReceiver<OrgEventSignal>) -> u64 {
    loop {
        if let OrgEventSignal::Event(OrgEvent::Artifact(change)) = next(signals).await {
            return change.revision;
        }
    }
}

/// Alice's stream in org-alpha, which goes on from `place` and keeps it.
fn listen(org: &Org, place: &Arc<Mutex<String>>) -> (JoinHandle<()>, UnboundedReceiver<OrgEventSignal>) {
    let (sender, signals) = unbounded_channel();
    let client = OrgHttpClient::new(org.base.clone(), "access-alice");
    let runtime = tokio::runtime::Handle::current();
    let stream = client.spawn_events_stream(&runtime, "org-alpha".into(), place.clone(), move |signal| {
        let _ = sender.send(signal);
    });
    (stream, signals)
}

#[tokio::test]
async fn two_organizations_at_once_never_see_each_others_session() {
    let alpha = workspace("org-alpha", "access-alice").await;
    let beta = workspace("org-beta", "access-bob").await;
    let clients = [
        (OrgHttpClient::new(alpha.base.clone(), "access-alice"), "org-alpha"),
        (OrgHttpClient::new(beta.base.clone(), "access-bob"), "org-beta"),
    ];
    let mut work = tokio::task::JoinSet::new();
    for _ in 0..8 {
        for (client, org) in clients.clone() {
            work.spawn(async move {
                let (rooms, artifacts, artifact) = tokio::join!(
                    client.list_rooms(),
                    client.list_artifacts(None, None),
                    client.get_artifact("plan"),
                );
                // The same IDs in both, and each answer is its own.
                assert_eq!(rooms.unwrap()[0].name, format!("{org} room"));
                assert_eq!(artifacts.unwrap()[0].org_id, org);
                assert_eq!(artifact.unwrap().content, org);
            });
        }
    }
    while let Some(done) = work.join_next().await {
        done.unwrap();
    }
    for (server, token) in [(&alpha, "Bearer access-alice"), (&beta, "Bearer access-bob")] {
        let tokens = server.header("authorization");
        assert_eq!(tokens.len(), 24);
        assert!(tokens.iter().all(|sent| sent.as_deref() == Some(token)));
    }
}

#[tokio::test]
async fn an_event_stream_goes_on_from_where_it_was_cut_off() {
    let org = Org::start(|_, before| match before {
        // Cut off before the first event. The server had said where it begins.
        0 => Reply::stream("id: a-10\n\n"),
        1 => Reply::events(&[
            ("a-11", "artifact_updated", changed("org-alpha", 2)),
            // Meant for another organization: its number counts, its news does not.
            ("a-12", "artifact_updated", changed("org-beta", 9)),
        ]),
        2 => Reply::new(503, "application/json", "{}"),
        _ => Reply::events(&[("a-13", "artifact_updated", changed("org-alpha", 3))]),
    })
    .await;
    let place = Arc::default();
    let (stream, mut signals) = listen(&org, &place);
    assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(true));
    assert_eq!(next_revision(&mut signals).await, 2);
    assert_eq!(next_revision(&mut signals).await, 3);
    stream.abort();
    let places = org.header("last-event-id");
    let places: Vec<_> = places[..4].iter().map(|place| place.as_deref().unwrap_or("")).collect();
    assert_eq!(places, ["", "a-10", "a-12", "a-12"], "a refusal in between loses nothing");
    assert!(org.header("authorization").iter().all(|sent| sent.as_deref() == Some("Bearer access-alice")));

    // The next stream of the same member, as after the session was renewed.
    assert_eq!(*place.lock().unwrap(), "a-13");
    let before = org.seen.lock().unwrap().len();
    let (stream, mut signals) = listen(&org, &place);
    assert_eq!(next_revision(&mut signals).await, 3);
    stream.abort();
    assert_eq!(org.header("last-event-id")[before].as_deref(), Some("a-13"));
}

/// Nobody says so when a line is dead: the computer was asleep, or is in
/// another network now.
fn silent(text: &str) -> Reply {
    Reply { falls_silent: true, ..Reply::stream(text) }
}

fn watching(silence: Duration, network: &Arc<Mutex<&'static str>>) -> Watch {
    let network = network.clone();
    Watch { silence, every: Duration::from_millis(10), network: Arc::new(move || (*network.lock().unwrap()).to_owned()) }
}

#[tokio::test]
async fn a_stream_that_fell_silent_is_opened_again() {
    let org = Org::start(|request, _| {
        if request.line.contains("/rooms/") { silent(": open\n\n") } else { silent("id: a-10\n\n") }
    })
    .await;
    let runtime = tokio::runtime::Handle::current();
    let network = Arc::new(Mutex::new("home"));
    let client = OrgHttpClient::new(org.base.clone(), "access-alice").watching(watching(Duration::from_millis(200), &network));

    let (sender, mut signals) = unbounded_channel();
    let stream = client.spawn_events_stream(&runtime, "org-alpha".into(), Arc::default(), move |signal| {
        let _ = sender.send(signal);
    });
    for connected in [true, false, true] {
        assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(connected));
    }
    stream.abort();
    assert_eq!(org.header("last-event-id")[..2], [None, Some("a-10".to_owned())], "it goes on from there");

    // The stream of one room has the same line.
    let (sender, mut signals) = unbounded_channel();
    let stream = client.spawn_room_events_stream(&runtime, "room-shared".into(), 0, move |signal| {
        let _ = sender.send(signal);
    });
    for connected in [true, false, true] {
        let signal = tokio::time::timeout(Duration::from_secs(10), signals.recv()).await.unwrap().unwrap();
        assert!(matches!(signal, OrgRoomStreamSignal::Connected(now) if now == connected), "{signal:?}");
    }
    stream.abort();
}

#[tokio::test]
async fn another_network_opens_the_stream_again_at_once() {
    let org = Org::start(|_, before| if before == 2 { Reply::new(503, "application/json", "{}") } else { silent("id: a-10\n\n") }).await;
    let runtime = tokio::runtime::Handle::current();
    let network = Arc::new(Mutex::new("home"));
    let client = OrgHttpClient::new(org.base.clone(), "access-alice").watching(watching(Duration::from_secs(60), &network));
    let (sender, mut signals) = unbounded_channel();
    let stream = client.spawn_events_stream(&runtime, "org-alpha".into(), Arc::default(), move |signal| {
        let _ = sender.send(signal);
    });
    assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(true));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(signals.try_recv().is_err(), "a quiet line in the same network is left alone");

    let moved = std::time::Instant::now();
    *network.lock().unwrap() = "office";
    assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(false));
    assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(true));
    assert!(moved.elapsed() < Duration::from_millis(400), "without waiting first: {:?}", moved.elapsed());

    // The next network is not ready yet. Waiting for it ends when there is another one.
    *network.lock().unwrap() = "none";
    assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(false));
    while org.seen.lock().unwrap().len() < 3 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let refused = std::time::Instant::now();
    *network.lock().unwrap() = "home";
    assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(true));
    assert!(refused.elapsed() < Duration::from_millis(400), "{:?}", refused.elapsed());
    stream.abort();
}

#[tokio::test]
async fn a_stream_ends_when_the_session_does_or_when_the_server_has_none() {
    // Whoever may not listen is still signed in.
    for (status, ended) in [
        (401, OrgEventSignal::SignedOut),
        (403, OrgEventSignal::Unsupported),
        (404, OrgEventSignal::Unsupported),
        (405, OrgEventSignal::Unsupported),
    ] {
        let org = Org::start(move |_, _| Reply::new(status, "application/json", "{}")).await;
        let (stream, mut signals) = listen(&org, &Arc::default());
        assert_eq!(next(&mut signals).await, ended, "{status}");
        stream.await.unwrap();
        assert!(signals.recv().await.is_none(), "{status} is said once");
        assert_eq!(org.seen.lock().unwrap().len(), 1, "{status} is not asked again");
    }
}

/// An older version of this app took any address. 0.0.0.0 leads to this
/// computer too, and is none of those where nobody else can listen.
#[tokio::test]
async fn nothing_secret_goes_where_others_can_read_it() {
    let org = Org::start(|_, _| Reply::json(json!({"ok": true}))).await;
    let base = org.base.replace("127.0.0.1", "0.0.0.0");
    let client = OrgHttpClient::new(base.clone(), "access-alice");
    let room = RoomId::new("room_alice_bob").unwrap();
    let post = DirectPost { body: "Shall we ship on Friday?", agents: &[], artifacts: &[], client_id: "example-1", written_by: None };
    assert!(client.list_rooms().await.is_err());
    assert_eq!(client.post_direct(&room, &post).await, Err(OrgFailure::Unreachable));
    assert!(matches!(client.renew("refresh-alice").await, Err(OrgAccess::Failed(_))));
    assert!(client.join_invite("code-alice", "Laptop", None, None).await.is_err());
    assert!(client.media("med_plan").await.is_err());
    let nobody: clarp_net::org_people::Sent = Arc::new(|_| {});
    assert!(client.upload_direct_file(&room, "text/plain", std::path::Path::new(file!()), nobody).await.is_err());
    let stream = client.spawn_events_stream(&tokio::runtime::Handle::current(), "org-alpha".into(), Arc::default(), |_| {});
    tokio::time::sleep(Duration::from_millis(300)).await;
    stream.abort();
    assert!(org.lines().is_empty(), "{:?}", org.lines());

    // Who is there is no secret, so that the person can be told.
    assert!(client.healthz().await.is_ok());
    assert_eq!(org.header("authorization"), [None]);
}

#[tokio::test]
async fn expired_access_is_told_from_an_organization_that_is_away() {
    let org = Org::start(|request, before| match (request.line.as_str(), before) {
        ("GET /v1/me HTTP/1.1", 0) => Reply::json(json!({"id": "alice", "role": "member", "active": true})),
        ("GET /v1/me HTTP/1.1", 1) => Reply::new(401, "application/json", "{}"),
        ("GET /v1/me HTTP/1.1", _) => Reply::new(503, "application/json", "{}"),
        ("POST /v1/auth/refresh HTTP/1.1", 3) => Reply::json(json!({"access_token": "a2", "refresh_token": "r2"})),
        ("POST /v1/auth/refresh HTTP/1.1", 4) => Reply::new(401, "application/json", "{}"),
        // Without both tokens the session cannot go on.
        ("POST /v1/auth/refresh HTTP/1.1", 5) => Reply::json(json!({"access_token": "a3"})),
        ("POST /v1/auth/refresh HTTP/1.1", _) => Reply::new(502, "text/html", "<h1>Bad gateway</h1>"),
        (line, _) => panic!("{line}"),
    })
    .await;
    let client = OrgHttpClient::new(org.base.clone(), "access-alice");
    assert_eq!(client.member().await.unwrap().id, "alice");
    assert_eq!(client.member().await.unwrap_err(), OrgAccess::Expired);
    assert!(matches!(client.member().await.unwrap_err(), OrgAccess::Failed(_)));
    assert_eq!(client.renew("r1").await.unwrap().refresh_token, "r2");
    assert_eq!(client.renew("r1").await.unwrap_err(), OrgAccess::Expired);
    assert!(matches!(client.renew("r2").await.unwrap_err(), OrgAccess::Failed(_)));
    assert!(matches!(client.renew("r2").await.unwrap_err(), OrgAccess::Failed(_)));
    assert_eq!(org.header("authorization")[3], None, "the expired access is not sent along");
}

/// An organization that takes renewed access and nothing else.
async fn after_an_hour() -> Org {
    Org::start(|request, _| {
        if request.headers.get("authorization").map(String::as_str) != Some("Bearer access-new") {
            return Reply::new(401, "application/json", "{}");
        }
        match request.line.as_str() {
            "GET /v1/rooms HTTP/1.1" => Reply::json(json!({"rooms": [{"id": "room-shared", "name": "Shared"}]})),
            "GET /v1/media/photo HTTP/1.1" => Reply::new(200, "image/png", "photo").header("ETag", &format!("\"{}\"", hex(b"photo"))),
            line if line.contains("/events") => Reply::events(&[]),
            line => panic!("{line}"),
        }
    })
    .await
}

/// Alice's client, which gets these answers when it asks for new access, and
/// the tokens it asked with.
fn renewing(org: &Org, answers: Vec<Result<&'static str, OrgAccess>>) -> (OrgHttpClient, Arc<Mutex<Vec<String>>>) {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let (record, answers) = (asked.clone(), Mutex::new(VecDeque::from(answers)));
    let client = OrgHttpClient::new(org.base.clone(), "access-alice").renewing(Arc::new(move |refused| {
        record.lock().unwrap().push(refused);
        let answer = answers.lock().unwrap().pop_front().expect("not asked that often");
        Box::pin(async move { answer.map(str::to_owned) })
    }));
    (client, asked)
}

#[tokio::test]
async fn a_request_refused_for_its_access_is_sent_again_with_new_access() {
    let org = after_an_hour().await;
    let (client, asked) = renewing(&org, vec![Ok("access-new")]);
    assert_eq!(client.list_rooms().await.unwrap()[0].name, "Shared");
    // Once is enough for everything this client does from then on.
    assert_eq!(client.media("photo").await.unwrap().bytes().await.unwrap(), b"photo");
    client.list_rooms().await.unwrap();
    assert_eq!(*asked.lock().unwrap(), ["access-alice"]);
    let sent = ["Bearer access-alice", "Bearer access-new", "Bearer access-new", "Bearer access-new"];
    assert_eq!(org.header("authorization"), sent.map(|access| Some(access.to_owned())));
}

#[tokio::test]
async fn a_stream_goes_on_with_new_access() {
    let org = after_an_hour().await;
    let runtime = tokio::runtime::Handle::current();
    // The organization was out of reach the first time new access was asked for.
    let away = Err(OrgAccess::Failed("away".into()));
    let (client, asked) = renewing(&org, vec![away, Ok("access-new")]);
    let (sender, mut signals) = unbounded_channel();
    let stream = client.spawn_events_stream(&runtime, "org-alpha".into(), Arc::default(), move |signal| {
        let _ = sender.send(signal);
    });
    assert_eq!(next(&mut signals).await, OrgEventSignal::Connected(true));
    stream.abort();
    assert_eq!(*asked.lock().unwrap(), ["access-alice", "access-alice"]);

    let (client, asked) = renewing(&org, vec![Ok("access-new")]);
    let (sender, mut signals) = unbounded_channel();
    let stream = client.spawn_room_events_stream(&runtime, "room-shared".into(), 0, move |signal| {
        let _ = sender.send(matches!(signal, OrgRoomStreamSignal::Connected(true)));
    });
    let first = tokio::time::timeout(Duration::from_secs(10), signals.recv()).await.unwrap();
    assert_eq!(first, Some(true));
    stream.abort();
    assert_eq!(*asked.lock().unwrap(), ["access-alice"]);
}

#[tokio::test]
async fn access_that_cannot_be_renewed_is_refused_once() {
    let org = Org::start(|_, _| Reply::new(401, "application/json", "{}")).await;
    let requests = || org.seen.lock().unwrap().len();
    let (client, _) = renewing(&org, vec![Err(OrgAccess::Expired), Err(OrgAccess::Failed("away".into()))]);
    assert_eq!(client.member().await.unwrap_err(), OrgAccess::Expired);
    assert_eq!(client.member().await.unwrap_err(), OrgAccess::Failed("away".into()));
    assert_eq!(requests(), 2);
    // New access that is refused as well is not renewed again and again.
    let (client, asked) = renewing(&org, vec![Ok("access-new")]);
    assert_eq!(client.member().await.unwrap_err(), OrgAccess::Expired);
    assert_eq!((requests(), asked.lock().unwrap().len()), (4, 1));

    let (client, _) = renewing(&org, vec![Err(OrgAccess::Expired)]);
    let (sender, mut signals) = unbounded_channel();
    let runtime = tokio::runtime::Handle::current();
    let stream = client.spawn_events_stream(&runtime, "org-alpha".into(), Arc::default(), move |signal| {
        let _ = sender.send(signal);
    });
    assert_eq!(next(&mut signals).await, OrgEventSignal::SignedOut);
    stream.await.unwrap();
}

/// Signing in again would not help them.
#[tokio::test]
async fn a_member_who_was_taken_out_is_told_from_a_session_that_ran_out() {
    let org = Org::start(|request, _| match request.line.as_str() {
        "POST /v1/auth/refresh HTTP/1.1" => Reply::new(401, "application/json", r#"{"error":"user_inactive","message":"user is inactive"}"#),
        "GET /v1/me HTTP/1.1" => Reply::new(403, "application/json", r#"{"error":"user_inactive","message":"Account is inactive"}"#),
        line => panic!("{line}"),
    })
    .await;
    let client = OrgHttpClient::new(org.base.clone(), "access-alice");
    assert_eq!(client.renew("refresh-alice").await.unwrap_err(), OrgAccess::Removed);
    assert_eq!(client.member().await.unwrap_err(), OrgAccess::Removed);
}

/// What this computer saved goes with a sign-in that is over. Whoever refuses
/// without the organization's word may only stand between.
#[tokio::test]
async fn a_sign_in_that_is_over_is_told_from_access_that_is_refused() {
    for code in ["refresh_token_revoked", "refresh_token_reused", "invalid_refresh_token"] {
        let org = Org::start(move |_, _| Reply::new(401, "application/json", format!(r#"{{"error":"{code}","message":"sign in again"}}"#))).await;
        let client = OrgHttpClient::new(org.base.clone(), "access-alice");
        assert_eq!(client.renew("refresh-alice").await.unwrap_err(), OrgAccess::Ended, "{code}");
    }
    for (kind, body) in [("text/html", "<html>Sign in to this network</html>"), ("application/json", r#"{"error":"token_revoked_or_expired"}"#)] {
        let org = Org::start(move |_, _| Reply::new(401, kind, body)).await;
        let client = OrgHttpClient::new(org.base.clone(), "access-alice");
        assert_eq!(client.renew("refresh-alice").await.unwrap_err(), OrgAccess::Expired, "{body}");
        assert_eq!(client.member().await.unwrap_err(), OrgAccess::Expired, "{body}");
    }
    // What was asked for gets its own answer, and nothing is asked again.
    let org = after_an_hour().await;
    let (client, asked) = renewing(&org, vec![Err(OrgAccess::Ended)]);
    assert!(client.list_rooms().await.is_err());
    assert_eq!(asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn only_the_members_own_access_is_renewed() {
    let org = Org::start(|_, _| Reply::new(401, "application/json", "{}")).await;
    let (client, asked) = renewing(&org, vec![]);
    assert!(client.scim_list_users("scim-alice").await.is_err());
    assert_eq!(client.renew("refresh-alice").await.unwrap_err(), OrgAccess::Expired);
    assert!(client.join_invite("invite-alpha", "Computer", None, None).await.is_err());
    assert!(asked.lock().unwrap().is_empty());
    let sent = org.header("authorization");
    assert_eq!(sent, [Some("Bearer scim-alice".to_owned()), None, None]);
}

#[tokio::test]
async fn a_file_arrives_whole_or_not_at_all() {
    let bytes: Vec<u8> = (0..70_000u32).map(|n| (n % 251) as u8).collect();
    let (sent, sum) = (bytes.clone(), hex(&bytes));
    let org = Org::start(move |request, _| {
        let whole = Reply::new(200, "image/png; charset=binary", sent.clone());
        match request.line.as_str() {
            "GET /v1/media/photo HTTP/1.1" => whole.header("ETag", &format!("\"{sum}\"")),
            "GET /v1/media/untagged HTTP/1.1" => whole,
            "GET /v1/media/vague HTTP/1.1" => whole.header("ETag", "\"revision:7\""),
            "GET /v1/media/damaged HTTP/1.1" => whole.header("ETag", &format!("\"{}\"", "0".repeat(64))),
            "GET /v1/media/announced HTTP/1.1" => {
                Reply::new(200, "video/mp4", "").header("ETag", &format!("\"{sum}\"")).header("Content-Length", &(MAX_MEDIA_BYTES + 1).to_string())
            }
            "GET /v1/media/endless HTTP/1.1" => {
                let whole = Reply::new(200, "video/mp4", vec![0; MAX_MEDIA_BYTES + 1]).header("ETag", &format!("\"{sum}\""));
                Reply { unsized_body: true, ..whole }
            }
            "GET /v1/media/short HTTP/1.1" => Reply::new(200, "video/mp4", "half").header("ETag", &format!("\"{sum}\"")).header("Content-Length", "8"),
            line => panic!("{line}"),
        }
    })
    .await;
    let client = OrgHttpClient::new(org.base.clone(), "access-alice");
    let media = client.media("photo").await.unwrap();
    // Known before any of it is read, so that a large one can be left.
    assert_eq!((media.content_type.as_str(), media.size), ("image/png", Some(70_000)));
    assert!(media.bytes().await.unwrap() == bytes);
    // Without a checksum nobody can say whether this is the file that was
    // shared. It is refused before its bytes are read, and not as a problem
    // with the connection.
    for id in ["untagged", "vague"] {
        let refused = client.media(id).await.err();
        assert_eq!(refused, Some(OrgMediaError::Unproven), "{id}");
        assert!(refused.unwrap().sentence().contains("can’t check"));
    }
    let (gap, large) = (OrgMediaError::Incomplete, OrgMediaError::TooLarge);
    for (id, why) in [("damaged", gap), ("announced", large), ("endless", large), ("short", gap)] {
        assert_eq!(client.media(id).await.unwrap().bytes().await, Err(why), "{id}");
    }
    assert!(org.header("authorization").iter().all(|sent| sent.as_deref() == Some("Bearer access-alice")));
}

#[tokio::test]
async fn a_file_is_never_fetched_from_another_address() {
    let elsewhere = Org::start(|_, _| Reply::new(200, "image/png", "stolen")).await;
    let target = format!("{}/v1/media/photo", elsewhere.base);
    let org = Org::start(move |_, _| Reply::new(302, "text/plain", "").header("Location", &target)).await;
    let client = OrgHttpClient::new(org.base.clone(), "access-alice");
    assert!(client.media("photo").await.is_err());
    assert!(elsewhere.seen.lock().unwrap().is_empty());
}

struct Store {
    folder: std::path::PathBuf,
    backend: Backend,
}

impl Store {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("clarp-organizations-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let backend = Backend::File { path: Some(folder.join("credentials.json")) };
        Self { folder, backend }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn member(org: &str, base: &str, user: &str) -> OrgConnection {
    OrgConnection {
        base_url: base.into(),
        org_id: org.into(),
        user_id: user.into(),
        access_token: format!("access-{user}"),
        refresh_token: format!("refresh-{user}"),
        scim_token: format!("scim-{user}"),
        ..Default::default()
    }
}

fn stored(connection: &OrgConnection) -> OrgConnection {
    OrgConnection {
        access_token: String::new(),
        refresh_token: String::new(),
        scim_token: String::new(),
        ..connection.clone()
    }
}

#[tokio::test]
async fn each_organization_has_its_own_place_in_the_credential_store() {
    let store = Store::new();
    let alpha = member("org-alpha", "https://alpha.example.test", "alice");
    // It says it is org-alpha, but it answers somewhere else.
    let claimed = member("org-alpha", "https://claims.example.test", "mallory");
    let beta = member("org-beta", "https://beta.example.test/team", "bob");
    for connection in [&alpha, &claimed, &beta] {
        org_credentials::store(&store.backend, connection).await.unwrap();
    }
    for connection in [&alpha, &claimed, &beta] {
        let mut read = stored(connection);
        assert!(org_credentials::load(&store.backend, &mut read).await);
        assert_eq!(&read, connection);
    }
    org_credentials::remove(&store.backend, &beta).await;
    let mut gone = stored(&beta);
    assert!(!org_credentials::load(&store.backend, &mut gone).await);
    assert!(!gone.has_secrets());
    let mut kept = stored(&alpha);
    assert!(org_credentials::load(&store.backend, &mut kept).await);
    assert_eq!(kept.access_token, "access-alice");
}

#[tokio::test]
async fn the_session_an_older_version_stored_moves_to_its_organization() {
    let store = Store::new();
    let older = "org-session:https://Alpha.example.test";
    let payload = json!({"access_token": "access-alice", "refresh_token": "refresh-alice", "scim_token": ""});
    store.backend.store(older, &payload.to_string()).await.unwrap();
    let mut alpha = stored(&member("org-alpha", "https://Alpha.example.test/", "alice"));
    // The other organization finds nothing under its own name or the old one.
    let mut beta = stored(&member("org-beta", "https://beta.example.test", "bob"));
    assert!(!org_credentials::load(&store.backend, &mut beta).await);

    assert!(org_credentials::load(&store.backend, &mut alpha).await);
    assert_eq!((alpha.access_token.as_str(), alpha.refresh_token.as_str()), ("access-alice", "refresh-alice"));
    assert_eq!(store.backend.lookup(older).await, "", "one session has one place");
    let mut again = stored(&alpha);
    assert!(org_credentials::load(&store.backend, &mut again).await);
    assert_eq!(again, alpha);
    // The page somebody signed out on does not bring the session back.
    let mut page = OrgConnection { user_id: String::new(), ..stored(&alpha) };
    assert!(!org_credentials::load(&store.backend, &mut page).await && !page.has_secrets());
}

/// It would be found there at the next start, and refused once more.
#[tokio::test]
async fn a_session_that_ended_is_not_kept_and_a_newer_one_is() {
    let store = Store::new();
    let ended = member("org-alpha", "https://alpha.example.test", "alice");
    let newer = OrgConnection { access_token: "access-newer".into(), refresh_token: "refresh-newer".into(), ..ended.clone() };
    let mut read = stored(&ended);
    org_credentials::store(&store.backend, &newer).await.unwrap();
    org_credentials::remove_ended(&store.backend, &ended).await;
    assert!(org_credentials::load(&store.backend, &mut read).await);
    assert_eq!(read, newer);
    org_credentials::remove_ended(&store.backend, &newer).await;
    assert!(!org_credentials::load(&store.backend, &mut read).await && !read.has_secrets());
}

#[tokio::test]
async fn a_token_that_is_gone_is_removed_from_the_store() {
    let store = Store::new();
    let mut alpha = member("org-alpha", "https://alpha.example.test", "alice");
    org_credentials::store(&store.backend, &alpha).await.unwrap();
    alpha.scim_token.clear();
    alpha.access_token = "access-renewed".into();
    org_credentials::store(&store.backend, &alpha).await.unwrap();
    let mut read = stored(&alpha);
    assert!(org_credentials::load(&store.backend, &mut read).await);
    assert_eq!(read, alpha);
    assert_eq!(store.backend.lookup(&alpha.key().credential("scimToken")).await, "");
}

//! An organization hears that somebody signed out here, also when it is away
//! at that moment.

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clarp_core::org_client::{Goodbye, OrgConnection, OrgRefreshResult, Turn};
use clarp_net::credentials::Backend;
use clarp_net::org_goodbyes::say_goodbye;
use common::{Org, Reply, Request};
use serde_json::{Value, json};

const SIGN_OUT: &str = "DELETE /v1/devices/dev_alice_desktop HTTP/1.1";
const RENEW: &str = "POST /v1/auth/refresh HTTP/1.1";
const REST: Duration = Duration::from_millis(2);

fn refusal(status: u16, error: &str) -> Reply {
    Reply { status, ..Reply::json(json!({"error": error, "message": error})) }
}

/// Alice signed out a moment ago, or `days` ago.
fn goodbye(org: &Org, days: u64) -> (Goodbye, OrgRefreshResult) {
    let then = SystemTime::now().duration_since(UNIX_EPOCH).unwrap() - Duration::from_secs(days * 24 * 60 * 60);
    let left = OrgConnection {
        base_url: org.base.clone(),
        org_id: "org-alpha".into(),
        device_id: "dev_alice_desktop".into(),
        access_token: "access-1".into(),
        refresh_token: "refresh-1".into(),
        ..OrgConnection::default()
    };
    Goodbye::to(&left, then.as_millis() as i64).unwrap()
}

/// A credential store of one test.
struct Store {
    folder: PathBuf,
    backend: Backend,
}

impl Store {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("clarp-goodbyes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        Self { backend: Backend::File { path: Some(folder.join("credentials.json")) }, folder }
    }

    async fn put(&self, goodbye: &Goodbye, access: &str, refresh: &str) {
        let tokens = OrgRefreshResult { access_token: access.into(), refresh_token: refresh.into() };
        self.backend.store(&goodbye.credential(), &Goodbye::seal(&tokens)).await.unwrap();
    }

    async fn refresh_token(&self, goodbye: &Goodbye) -> Option<String> {
        Goodbye::unseal(&self.backend.lookup(&goodbye.credential()).await).map(|tokens| tokens.refresh_token)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

async fn ends(telling: impl Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(20), telling).await.expect("it comes to an end");
}

/// What was asked there, each with the token that it showed.
fn asked(org: &Org) -> Vec<(String, String)> {
    let one = |request: &Request| {
        let access = request.headers.get("authorization").cloned().unwrap_or_default();
        let shown = serde_json::from_str::<Value>(&request.body).ok().and_then(|body| Some(body["refresh_token"].as_str()?.to_owned()));
        (request.line.clone(), shown.unwrap_or(access))
    };
    org.seen.lock().unwrap().iter().map(one).collect()
}

fn with(line: &str, token: &str) -> (String, String) {
    (line.into(), token.into())
}

#[tokio::test]
async fn one_that_is_away_is_told_again_until_it_answers() {
    let org = Org::start(|_, before| match before {
        0 => refusal(503, "unavailable"),
        // What answers for it has no word of its own.
        1 => Reply::new(404, "text/html", "<html>no such page</html>"),
        2 => Reply::new(200, "text/html", "<html>sign in to the hotel</html>"),
        _ => Reply::json(json!({"ok": true, "revoked_host_ids": []})),
    })
    .await;
    let (goodbye, tokens) = goodbye(&org, 0);
    ends(say_goodbye(&goodbye, Some(tokens), None, REST)).await;
    assert_eq!(asked(&org), vec![with(SIGN_OUT, "Bearer access-1"); 4]);
}

/// Access lasts an hour, and what it is renewed with counts once. The app may
/// be closed at any moment, so the new one is kept before it is used.
#[tokio::test]
async fn one_that_was_away_for_long_is_told_with_new_access() {
    let store = Store::new("long");
    let kept: Arc<Mutex<Vec<String>>> = Arc::default();
    let (file, record) = (store.folder.join("credentials.json"), kept.clone());
    let org = Org::start(move |request, before| match (request.line.as_str(), request.headers.get("authorization").map(String::as_str)) {
        (RENEW, _) if before == 1 => refusal(502, "unavailable"),
        (RENEW, _) => Reply::json(json!({"access_token": "access-2", "refresh_token": "refresh-2"})),
        (_, Some("Bearer access-2")) => {
            record.lock().unwrap().push(std::fs::read_to_string(&file).unwrap_or_default());
            if before < 5 { refusal(503, "unavailable") } else { Reply::json(json!({"ok": true})) }
        }
        _ => refusal(401, "unauthorized"),
    })
    .await;
    let (goodbye, tokens) = goodbye(&org, 1);
    store.put(&goodbye, "access-1", "refresh-1").await;
    ends(say_goodbye(&goodbye, Some(tokens), Some(&store.backend), REST)).await;
    let wanted = [
        with(SIGN_OUT, "Bearer access-1"), with(RENEW, "refresh-1"),
        with(SIGN_OUT, "Bearer access-1"), with(RENEW, "refresh-1"), with(SIGN_OUT, "Bearer access-2"),
        with(SIGN_OUT, "Bearer access-2"),
    ];
    assert_eq!(asked(&org), wanted);
    let kept = kept.lock().unwrap().clone();
    assert!(kept.iter().all(|kept| kept.contains("refresh-2") && !kept.contains("refresh-1")), "{kept:?}");
    assert_eq!(store.refresh_token(&goodbye).await, None, "nothing uses them any more");
}

/// After the next start the app has only what was kept.
#[tokio::test]
async fn it_goes_on_with_what_was_kept() {
    let org = Org::start(|_, _| Reply::json(json!({"ok": true}))).await;
    let (goodbye, _) = goodbye(&org, 0);
    let store = Store::new("start");
    ends(say_goodbye(&goodbye, None, Some(&store.backend), REST)).await;
    assert!(asked(&org).is_empty(), "there is nothing to say it with");
    store.put(&goodbye, "access-7", "refresh-7").await;
    ends(say_goodbye(&goodbye, None, Some(&store.backend), REST)).await;
    assert_eq!(asked(&org), [with(SIGN_OUT, "Bearer access-7")]);
    assert_eq!(store.refresh_token(&goodbye).await, None);
}

/// A refresh token that is shown again after it was used ends the sign-in as
/// a stolen one, and takes the person's computers along.
#[tokio::test]
async fn what_another_copy_of_the_app_has_used_is_not_shown_again() {
    let org = Org::start(|request, _| match (request.line.as_str(), request.headers.get("authorization").map(String::as_str)) {
        (RENEW, _) => Reply::json(json!({"access_token": "access-9", "refresh_token": "refresh-9"})),
        (_, Some("Bearer access-9")) => Reply::json(json!({"ok": true})),
        _ => refusal(401, "unauthorized"),
    })
    .await;
    let (goodbye, tokens) = goodbye(&org, 0);
    let store = Store::new("copies");
    store.put(&goodbye, "access-8", "refresh-8").await;
    ends(say_goodbye(&goodbye, Some(tokens.clone()), Some(&store.backend), REST)).await;
    assert_eq!(asked(&org), [with(SIGN_OUT, "Bearer access-1"), with(RENEW, "refresh-8"), with(SIGN_OUT, "Bearer access-9")]);

    org.seen.lock().unwrap().clear();
    ends(say_goodbye(&goodbye, Some(tokens), Some(&store.backend), REST)).await;
    assert_eq!(asked(&org), [with(SIGN_OUT, "Bearer access-1")], "the other one has told it");
}

/// The organization hears that it was an agent, each time it is told. That
/// the app renews what this takes is nobody's act.
#[tokio::test]
async fn an_agent_that_signed_the_person_out_is_named() {
    let org = Org::start(|request, _| match (request.line.as_str(), request.headers.get("authorization").map(String::as_str)) {
        (RENEW, _) => Reply::json(json!({"access_token": "access-2", "refresh_token": "refresh-2"})),
        (_, Some("Bearer access-2")) => Reply::json(json!({"ok": true})),
        _ => refusal(401, "unauthorized"),
    })
    .await;
    let (goodbye, tokens) = goodbye(&org, 0);
    let agents = Goodbye { by: Some(("agent-alice".into(), Turn::Owner)), ..goodbye.clone() };
    ends(say_goodbye(&agents, Some(tokens.clone()), None, REST)).await;
    let only_then = |said: &str| vec![Some(said.to_owned()), None, Some(said.to_owned())];
    assert_eq!((org.header("pod-by-agent"), org.header("pod-turn")), (only_then("agent-alice"), only_then("owner")));

    org.seen.lock().unwrap().clear();
    ends(say_goodbye(&goodbye, Some(tokens), None, REST)).await;
    assert_eq!(org.header("pod-by-agent"), [None, None, None], "and nobody where the person did it");
}

#[tokio::test]
async fn one_that_knows_the_sign_in_no_more_is_left_alone() {
    for (answer, wanted) in [
        ((404, "device_not_found"), vec![SIGN_OUT]),
        // It has taken the person out.
        ((401, "user_inactive"), vec![SIGN_OUT]),
        ((401, "refresh_token_revoked"), vec![SIGN_OUT, RENEW]),
    ] {
        let org = Org::start(move |_, _| refusal(answer.0, answer.1)).await;
        let (goodbye, tokens) = goodbye(&org, 0);
        ends(say_goodbye(&goodbye, Some(tokens), None, REST)).await;
        let lines: Vec<_> = asked(&org).into_iter().map(|(line, _)| line).collect();
        assert_eq!(lines, wanted, "{answer:?}");
    }
}

/// By then it has forgotten the sign-in.
#[tokio::test]
async fn nobody_is_told_for_longer_than_a_month() {
    let org = Org::start(|_, _| refusal(503, "unavailable")).await;
    let (goodbye, tokens) = goodbye(&org, 31);
    ends(say_goodbye(&goodbye, Some(tokens), None, REST)).await;
    assert_eq!(asked(&org).len(), 1);
}

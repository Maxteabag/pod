#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use super::routes::revision;
use super::runner::tick;
use super::*;

#[tokio::test]
async fn a_refused_janitor_book_still_gives_each_keeper_its_pass() {
    let place = crate::unkept::at_the_port::place("janitor-passes");
    let app = place.app().await;
    place.refuse_reads("janitors");
    tick(&app).await;
    // Audio bookkeeper and janitors each report the refusal.
    let lines = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let lines = place.said.lock().unwrap().clone();
            if lines.len() >= 2 {
                break lines;
            }
            place.notice.notified().await;
        }
    })
    .await
    .expect("each obligation reports the refusal");
    let mut kinds = Vec::new();
    for line in &lines {
        let (kind, why) = line
            .strip_prefix("clarp-host: the records of the kind ")
            .unwrap()
            .split_once(" could not be read: ")
            .unwrap();
        assert!(why.ends_with("storage failed: read refused here"));
        kinds.push(kind);
    }
    kinds.sort_unstable();
    assert_eq!(kinds, ["audio-facts", "janitors"]);
}

#[tokio::test]
async fn an_agent_wakes_the_runner_by_what_the_runner_looks_at_and_by_nothing_else() {
    let place = crate::unkept::at_the_port::place("janitor-runner-moves");
    let app = place.app().await;
    let made = app
        .fleet
        .create(clarp_protocol::requests::CreateAgentRequest {
            name: "Worker".into(),
            backend: Some("scripted".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .unwrap();
    let view = app.member(&made.session).unwrap().agent.view();
    let looks = |change: &dyn Fn(&mut crate::agent::View)| {
        let mut next = (*view).clone();
        change(&mut next);
        super::runner_looks_again(&view, &next)
    };
    assert!(!looks(&|_| ()));
    assert!(!looks(&|next| next.last_activity_ms += 1));
    assert!(looks(&|next| next.speech = std::sync::Arc::default()));
    assert!(looks(&|next| next.provider_bindings.push((
        "native".into(),
        None,
        None
    ))));
}

#[test]
fn a_revision_is_read_as_the_python_host_reads_it() {
    let read = |said: Value| revision(Some(&said));
    assert_eq!(read(json!(3)), Ok(json!(3)));
    assert_eq!(read(json!("3")), Ok(json!(3)));
    assert_eq!(read(json!(" 12 ")), Ok(json!(12)));
    assert_eq!(read(json!(3.0)), Ok(json!(3)));
    assert_eq!(
        read(json!(3.5)),
        Err("expected_revision must be a positive integer")
    );
    assert_eq!(
        read(json!(0)),
        Err("expected_revision must be a positive integer")
    );
    assert_eq!(
        read(json!(-2)),
        Err("expected_revision must be a positive integer")
    );
    assert_eq!(
        read(json!(true)),
        Err("expected_revision must be an integer")
    );
    assert_eq!(read(json!("three")), Err("expected_revision is required"));
    assert_eq!(read(json!("3.5")), Err("expected_revision is required"));
    assert_eq!(read(json!(null)), Err("expected_revision is required"));
    assert_eq!(read(json!([3])), Err("expected_revision is required"));
    assert_eq!(revision(None), Err("expected_revision is required"));
}

#[test]
fn a_change_of_the_book_is_shown_only_once_it_is_kept() {
    let run = |write: Result<(), &'static str>| {
        let said = std::cell::RefCell::new(Vec::new());
        let written = async {
            said.borrow_mut().push("written");
            write
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let done = runtime.block_on(kept_then_shown(written, || said.borrow_mut().push("shown")));
        (done, said.into_inner())
    };
    // Kept, then shown.
    assert_eq!(run(Ok(())), (Ok(()), vec!["written", "shown"]));
    // A write that fails shows nothing, and says why.
    assert_eq!(run(Err("full")), (Err("full"), vec!["written"]));
}

#[tokio::test]
async fn delegator_enables_and_configures_via_janitor_and_orchestrator_routes_with_retired_janitor()
{
    use axum::body::Body;
    use axum::http::{Method, Request};
    use clarp_kernel::janitors::book::Config;
    use tower::ServiceExt as _;

    let place = crate::unkept::at_the_port::place("delegator-enable-retired");
    let app = place.app().await;
    install(&app, clarp_kernel::janitors::roles())
        .await
        .expect("install builtins");

    // Seed a retired enabled janitor (e.g. legacy label-auditor) to match live Host state.
    let retired = app
        .fleet
        .make_janitor(crate::fleet::JanitorSeed {
            agent_id: Some("6a65e11f-224e-563c-9786-798679e93d4d".to_string()),
            session: "clarp-label-auditor".to_string(),
            persona: "Label auditor".to_string(),
            backend: "codex".to_string(),
            cwd: String::new(),
            model: String::new(),
            effort: String::new(),
        })
        .await
        .expect("make retired janitor")
        .expect("retired janitor created");
    app.janitors
        .with(&app, |book, _, now_ms| {
            book.configs.insert(
                retired.agent_id.clone(),
                Config {
                    template_id: "label-auditor".to_string(),
                    enabled: true,
                    revision: 2,
                    generation: 2,
                    created_at: now_ms,
                    updated_at: now_ms,
                    ..Config::default()
                },
            );
        })
        .await
        .expect("seed retired config");

    // 1. Enable via /janitors/clarp-message-delegator/enabled (pod-admin janitor enable path).
    let (status, inspected) =
        asked(&app, Method::GET, "/janitors/clarp-message-delegator", None).await;
    assert_eq!(status, 200, "{inspected}");
    let rev = inspected["janitor"]["revision"].as_u64().unwrap();
    let (status, enabled) = asked(
        &app,
        Method::POST,
        "/janitors/clarp-message-delegator/enabled",
        Some(&json!({ "expected_revision": rev, "enabled": true })),
    )
    .await;
    assert_eq!(status, 200, "{enabled}");
    assert_eq!(enabled["janitor"]["enabled"], true);

    // 2. Configure model + effort via /janitors/clarp-message-delegator/configure without disabling.
    let rev = enabled["janitor"]["revision"].as_u64().unwrap();
    let (status, tuned) = asked(
        &app,
        Method::POST,
        "/janitors/clarp-message-delegator/configure",
        Some(&json!({
            "expected_revision": rev,
            "model": "gemini-4-neon-medium",
            "effort": "medium"
        })),
    )
    .await;
    assert_eq!(status, 200, "{tuned}");
    assert_eq!(tuned["janitor"]["enabled"], true);
    assert_eq!(tuned["janitor"]["model"], "gemini-4-neon-medium");
    assert_eq!(tuned["janitor"]["effort"], "medium");

    // 3. Configure + enable via POST /orchestrator/settings.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/orchestrator/settings")
        .body(Body::from(
            json!({
                "enabled": true,
                "provider": "agy",
                "model": "gemini-4-neon-medium",
                "effort": "medium"
            })
            .to_string(),
        ))
        .unwrap();
    let resp = crate::router::routes()
        .with_state(app.clone())
        .oneshot(req)
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["settings"]["enabled"], true);
    assert_eq!(body["settings"]["model"], "gemini-4-neon-medium");
    assert_eq!(body["settings"]["effort"], "medium");
}

/// A janitor's turn that waits for an account or its tool is not waited for. It was left where it
/// was: it ran when the wait was over, for nobody, and the next triggers' turns after it.
#[tokio::test]
async fn a_janitors_turn_that_is_parked_is_taken_back() {
    use super::agent_runner::{EACH_BY_ITSELF, JanitorIdentity, run_trigger};
    let nowhere = std::env::temp_dir().join("clarp-no-shim-is-here");
    let place = crate::unkept::at_the_port::place_with_shim("janitor-parked", nowhere);
    let app = place.app().await;
    let identity = JanitorIdentity {
        agent_id: "3f0c6a5e-7f0e-4c0f-9a53-0d7b3c1f5a11",
        session: "clarp-parked-janitor",
        persona: "Parked janitor",
        trigger_prefix: "parked",
        tier: crate::features::janitor_defaults::Tier::Fast,
        session_tokens: EACH_BY_ITSELF,
    };
    // Its tool cannot be started: the turn waits to be tried again.
    let asked = run_trigger(&app, identity, "test", "Look.".into(), "scripted", "", "");
    let receipt = tokio::time::timeout(std::time::Duration::from_secs(60), asked)
        .await
        .unwrap();
    assert_eq!(receipt.reason.as_deref(), Some("turn_parked"));
    assert_eq!((receipt.outcome, receipt.tokens), ("error", None));

    let directory = app.fleet.directory();
    let agent = &directory.janitor(identity.agent_id).unwrap().agent;
    let free = async {
        while agent.view().status.live.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), free)
        .await
        .expect("nothing of the run is left with the agent");
    assert!(agent.queue().await.unwrap().0.is_empty());
}

#[tokio::test]
async fn a_change_of_the_book_that_could_not_be_kept_did_not_happen() {
    let place = crate::unkept::at_the_port::place("janitor-undone");
    let app = place.app().await;
    let book = || app.janitors.read(&app, |book, _, _| book.clone());
    let before = book().await.unwrap();
    let (id, asked) = (
        json!("ask-1"),
        json!({"name": "Night watch", "template_id":"task-labels"}),
    );
    place.refuse_writes(Some("janitor-creation"));
    let begun = app.janitors.begin(&app, &id, &asked).await;
    assert!(begun.is_err(), "the store refused it");
    assert!(book().await.unwrap() == before, "nothing of it is left");

    place.refuse_writes(None);
    let begun = app.janitors.begin(&app, &id, &asked).await;
    assert!(begun.unwrap().is_ok());
    assert!(book().await.unwrap() != before);
}

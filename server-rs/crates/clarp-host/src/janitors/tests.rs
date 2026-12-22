#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use super::routes::{as_sent, revision};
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

#[test]
fn a_janitor_goes_out_with_both_sides_of_its_scope() {
    let own = as_sent(json!({ "session": "clarp-goal-keeper", "scope": {} }));
    assert_eq!(
        own["scope"],
        json!({ "agent_ids": [], "exclude_agent_ids": [] })
    );
    let set = as_sent(json!({ "scope": { "agent_ids": ["a"], "exclude_agent_ids": ["b"] } }));
    assert_eq!(
        set["scope"],
        json!({ "agent_ids": ["a"], "exclude_agent_ids": ["b"] })
    );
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

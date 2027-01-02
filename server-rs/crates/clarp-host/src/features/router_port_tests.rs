//! Zero-disk, zero-SQLite, zero-socket HTTP router tests for optional Host features.
//!
//! Uses SOLID port traits (`DashboardsPort`, `IntentionsPort`,
//! `OracleHandoffsPort`) and `tower::ServiceExt::oneshot` to verify HTTP status codes,
//! JSON wire contracts, validation errors, auth refusals, storage error mapping, and
//! disabled-feature 404 fallthrough in milliseconds.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use clarp_dashboards::{ActionRequest, UpsertRequest};
use clarp_intentions::model::{
    IntentionView, IntentionsPayload, IntentionsSummary, MergeIntentionsRequest,
    PromoteIntentionRequest, TrackedIntentionRecord, UpsertIntentionRequest,
};
use clarp_intentions::payload::UNCAPTURED_TITLE_MAX_CHARS;
use clarp_kernel::oracle::handoffs::Refused;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::dashboards::routes::{DashboardsPort, routes_for as dashboard_routes_for};
use super::intentions::routes::{IntentionsPort, routes_for as intention_routes_for};
use crate::bound_privacy::LeftOut;
use crate::edge::{ApiError, Principal};
use crate::oracle::handoffs::{OracleHandoffsPort, routes_for as oracle_handoff_routes_for};
use crate::pairing::Scope;

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let req_body = body.map_or_else(Body::empty, |b| Body::from(b.to_owned()));
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .body(req_body)
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json_body)
}

async fn send_with_principal(
    router: &Router,
    method: Method,
    uri: &str,
    principal: Principal,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let req_body = body.map_or_else(Body::empty, |b| Body::from(b.to_owned()));
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .body(req_body)
        .unwrap();
    request.extensions_mut().insert(principal);
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json_body)
}

// ---- DashboardsPort mock --------------------------------------------------------------------

type MockAssetMap = BTreeMap<(String, String), (Vec<u8>, &'static str)>;

#[derive(Clone, Default)]
struct MockDashboardsPort {
    items: Arc<Mutex<BTreeMap<String, Value>>>,
    assets: Arc<Mutex<MockAssetMap>>,
}

impl DashboardsPort for MockDashboardsPort {
    fn list_dashboards(&self, _: LeftOut) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let guard = self.items.lock().unwrap();
            let list: Vec<Value> = guard.values().cloned().collect();
            Ok(json!({ "dashboards": list, "dir": "in-memory" }))
        })
    }

    fn get_dashboard(&self, id: String, _: LeftOut) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let guard = self.items.lock().unwrap();
            guard
                .get(&id)
                .cloned()
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "dashboard not found"))
        })
    }

    fn put_dashboard(
        &self,
        id: String,
        req: UpsertRequest,
        _: LeftOut,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let entry = json!({
                "id": id,
                "title": req.title.unwrap_or_else(|| id.clone()),
                "kind": req.kind.unwrap_or_else(|| "html".into()),
            });
            self.items.lock().unwrap().insert(id, entry.clone());
            Ok(entry)
        })
    }

    fn delete_dashboard(&self, id: String, _: LeftOut) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            let removed = self.items.lock().unwrap().remove(&id);
            if removed.is_none() {
                return Err(ApiError::new(StatusCode::NOT_FOUND, "dashboard not found"));
            }
            Ok(())
        })
    }

    fn run_action(
        &self,
        id: String,
        req: ActionRequest,
        _: LeftOut,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            if !self.items.lock().unwrap().contains_key(&id) {
                return Err(ApiError::new(StatusCode::NOT_FOUND, "dashboard not found"));
            }
            Ok(json!({
                "ok": true,
                "id": id,
                "action": req.action,
                "payload": req.payload,
            }))
        })
    }

    fn read_asset(
        &self,
        id: String,
        rel_path: String,
        _: LeftOut,
    ) -> BoxFuture<'_, Result<(Vec<u8>, &'static str), ApiError>> {
        Box::pin(async move {
            self.assets
                .lock()
                .unwrap()
                .get(&(id, rel_path))
                .cloned()
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "asset not found"))
        })
    }
}

#[tokio::test]
async fn dashboards_router_zero_disk_mock_port_contract() {
    let port = MockDashboardsPort::default();
    port.assets.lock().unwrap().insert(
        ("ops".into(), "style.css".into()),
        (b"body { color: #fff; }".to_vec(), "text/css; charset=utf-8"),
    );
    let router = dashboard_routes_for::<MockDashboardsPort>()
        .layer(axum::Extension(LeftOut::nothing()))
        .with_state(port);

    // Invalid id & malformed JSON return 400 before touching the port.
    let (status, _) = send_json(&router, Method::GET, "/dashboards/BAD!ID", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send_json(&router, Method::PUT, "/dashboards/ops", Some("not-json")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Missing dashboard returns 404.
    let (status, body) = send_json(&router, Method::GET, "/dashboards/ops", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "dashboard not found");

    // Create, list, action, asset, delete lifecycle.
    let (status, body) = send_json(
        &router,
        Method::PUT,
        "/dashboards/OPS",
        Some(r#"{"title":"Ops Board","kind":"html","html":"<h1>Hi</h1>"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "ops");
    assert_eq!(body["title"], "Ops Board");

    // Only checked: answered with what is wrong, and never handed to the store.
    for (body, valid) in [
        (r#"{"spec":{"blocks":[{"type":"card","body":"Hi"}]}}"#, true),
        (r#"{"spec":{"blocks":[{"type":"nope"}]}}"#, false),
        (
            r#"{"spec":{"blocks":[{"type":"card","body":"{{ github.actor }}"}]}}"#,
            true,
        ),
        (
            r#"{"spec":{"blocks":[{"type":"card","body":"Hi"}],"menu":[{"label":"Clear"}]}}"#,
            false,
        ),
    ] {
        let uri = "/dashboards/draft?validate_only=1";
        let (status, said) = send_json(&router, Method::PUT, uri, Some(body)).await;
        assert_eq!((status, &said["valid"]), (StatusCode::OK, &json!(valid)));
        assert_eq!(said["errors"].as_array().unwrap().is_empty(), valid);
    }
    let (status, _) = send_json(&router, Method::GET, "/dashboards/draft", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send_json(&router, Method::GET, "/dashboards", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["dashboards"].as_array().unwrap().len(), 1);

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/dashboards/ops/action",
        Some(r#"{"action":"refresh","payload":{"force":true}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["action"], "refresh");

    let (status, _) = send_json(
        &router,
        Method::POST,
        "/dashboards/ops/action",
        Some("{broken"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let asset_req = Request::builder()
        .method(Method::GET)
        .uri("/dashboards/ops/assets/style.css")
        .body(Body::empty())
        .unwrap();
    let asset_resp = router.clone().oneshot(asset_req).await.unwrap();
    assert_eq!(asset_resp.status(), StatusCode::OK);
    assert_eq!(
        asset_resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/css; charset=utf-8"
    );
    assert_eq!(
        asset_resp
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert_eq!(
        asset_resp.headers().get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );
    assert_eq!(
        asset_resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap(),
        "sandbox; default-src 'none'"
    );
    let asset_bytes = axum::body::to_bytes(asset_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(asset_bytes.as_ref(), b"body { color: #fff; }");

    // P1-3: URL-presented credentials must be rejected on dashboard asset reads.
    let mut addr_req = Request::builder()
        .method(Method::GET)
        .uri("/dashboards/ops/assets/style.css")
        .body(Body::empty())
        .unwrap();
    addr_req
        .extensions_mut()
        .insert(crate::edge::Presented::Address);
    let addr_resp = router.clone().oneshot(addr_req).await.unwrap();
    assert_eq!(addr_resp.status(), StatusCode::FORBIDDEN);

    let (status, body) = send_json(&router, Method::DELETE, "/dashboards/ops", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "ok": true, "id": "ops" }));
}

// ---- IntentionsPort mock --------------------------------------------------------------------

fn sample_intention_view(id: &str, title: &str) -> IntentionView {
    IntentionView {
        source_kind: String::new(),
        active_jobs: vec![],
        active_workers: vec![],
        live_summary: String::new(),
        kind: "task".into(),
        answer: String::new(),
        answered_at: None,
        answer_message_id: String::new(),
        id: id.to_string(),
        title: title.to_string(),
        summary: "summary".to_string(),
        status: "active".to_string(),
        source: "tracked".to_string(),
        source_prompts: Vec::new(),
        prompt_entries: Vec::new(),
        status_history: Vec::new(),
        owner_session: "alpha".to_string(),
        owner_name: "Alpha".to_string(),
        worker_sessions: Vec::new(),
        live_state: "idle".to_string(),
        progress: None,
        completed_steps: 0,
        total_steps: 0,
        checkpoint: String::new(),
        evidence: Vec::new(),
        linked_plan_id: String::new(),
        superseded_by: None,
        created_at: 1_000,
        updated_at: 1_000,
    }
}

#[derive(Clone, Default)]
struct MockIntentionsPort {
    fail_save: bool,
    items: Arc<Mutex<BTreeMap<String, IntentionView>>>,
    uncaptured: Arc<Mutex<Vec<IntentionView>>>,
}

impl IntentionsPort for MockIntentionsPort {
    fn actor(
        &self,
        principal: Principal,
        _headers: HeaderMap,
        _owner: String,
    ) -> BoxFuture<'_, Result<String, ApiError>> {
        Box::pin(async move {
            match principal {
                Principal::Tools => Err(ApiError::new(StatusCode::FORBIDDEN, "refused")),
                _ => Ok("user".into()),
            }
        })
    }

    fn dispatch_follow_up(
        &self,
        target: String,
        text: String,
        _turn: Option<String>,
        _device: Option<String>,
    ) -> BoxFuture<'_, Result<(String, String), ApiError>> {
        Box::pin(async move {
            assert!(text.contains("Ship Wave 5"));
            Ok((target, "Alpha".into()))
        })
    }

    fn save_action(
        &self,
        id: String,
        patch: UpsertIntentionRequest,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            if self.fail_save {
                return Err(ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "write failed",
                ));
            }
            let mut items = self.items.lock().unwrap();
            let item = items.get_mut(&id).unwrap();
            item.status = patch.status.unwrap();
            if let Some(session) = patch.owner_session {
                item.owner_session = session;
            }
            Ok(())
        })
    }

    fn now_ms(&self) -> i64 {
        1_700_000_000_000
    }

    fn list_payload(&self) -> BoxFuture<'_, Result<IntentionsPayload, ApiError>> {
        Box::pin(async move {
            let items: Vec<IntentionView> = self.items.lock().unwrap().values().cloned().collect();
            let uncaptured = self.uncaptured.lock().unwrap().clone();
            let summary = IntentionsSummary {
                total: items.len(),
                uncaptured_count: uncaptured.len(),
                ..IntentionsSummary::default()
            };
            Ok(IntentionsPayload {
                by_kind: clarp_intentions::model::KindCounts {
                    task: items.len(),
                    question: 0,
                },
                items,
                uncaptured_activity: uncaptured,
                summary,
                updated_at: self.now_ms(),
            })
        })
    }

    fn find_intention(&self, id: String) -> BoxFuture<'_, Result<Option<IntentionView>, ApiError>> {
        Box::pin(async move { Ok(self.items.lock().unwrap().get(&id).cloned()) })
    }

    fn upsert_intention(
        &self,
        id: String,
        req: UpsertIntentionRequest,
    ) -> BoxFuture<'_, Result<String, ApiError>> {
        Box::pin(async move {
            let title = req.title.unwrap_or_else(|| id.clone());
            self.items
                .lock()
                .unwrap()
                .insert(id.clone(), sample_intention_view(&id, &title));
            Ok(id)
        })
    }

    fn delete_intention(&self, id: String) -> BoxFuture<'_, Result<String, ApiError>> {
        Box::pin(async move {
            self.items
                .lock()
                .unwrap()
                .remove(&id)
                .map(|_| id)
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "intention not found"))
        })
    }

    fn merge_intentions(
        &self,
        req: MergeIntentionsRequest,
    ) -> BoxFuture<'_, Result<String, ApiError>> {
        Box::pin(async move {
            let mut map = self.items.lock().unwrap();
            if !map.contains_key(&req.target_id) {
                return Err(ApiError::new(StatusCode::NOT_FOUND, "target not found"));
            }
            map.remove(&req.source_id);
            Ok(req.target_id)
        })
    }

    fn promote_intention(
        &self,
        req: PromoteIntentionRequest,
    ) -> BoxFuture<'_, Result<String, ApiError>> {
        Box::pin(async move {
            let suffix = req.projected_id.trim_start_matches("goal:");
            let id = format!("from-goal-{suffix}");
            let title = req.title.unwrap_or_else(|| "Promoted goal".into());
            self.items
                .lock()
                .unwrap()
                .insert(id.clone(), sample_intention_view(&id, &title));
            Ok(id)
        })
    }

    fn import_intentions(
        &self,
        incoming: Vec<TrackedIntentionRecord>,
        _now_ms: i64,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            let mut map = self.items.lock().unwrap();
            for rec in incoming {
                map.insert(rec.id.clone(), sample_intention_view(&rec.id, &rec.title));
            }
            Ok(())
        })
    }
}

#[tokio::test]
async fn intentions_follow_up_reports_delivery_even_when_the_store_fails() {
    let port = MockIntentionsPort {
        fail_save: true,
        ..Default::default()
    };
    port.items
        .lock()
        .unwrap()
        .insert("ship".into(), sample_intention_view("ship", "Ship Wave 5"));
    let router = intention_routes_for::<MockIntentionsPort>().with_state(port);
    let (status, body) = send_with_principal(
        &router,
        Method::POST,
        "/intentions/ship/action",
        Principal::Administrator,
        Some(r#"{"action":"resume"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["dispatched_session"], "alpha");
    assert!(body["error"].as_str().unwrap().contains("Follow-up sent"));
}

#[tokio::test]
async fn intentions_router_zero_disk_mock_port_contract() {
    let port = MockIntentionsPort::default();
    let long_title = "x".repeat(UNCAPTURED_TITLE_MAX_CHARS + 50);
    port.uncaptured
        .lock()
        .unwrap()
        .push(sample_intention_view("goal:1", &long_title));
    let router = intention_routes_for::<MockIntentionsPort>().with_state(port);

    // Invalid ID & missing record.
    let (status, _) = send_json(&router, Method::GET, "/intentions/bad!id", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = send_json(&router, Method::GET, "/intentions/missing-1", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "intention not found");

    // Upsert & GET.
    let (status, body) = send_json(
        &router,
        Method::PUT,
        "/intentions/ship-w5",
        Some(r#"{"title":"Ship Wave 5"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "ship-w5");
    assert_eq!(body["title"], "Ship Wave 5");

    for (action, expected) in [
        ("done", "done"),
        ("resume", "active"),
        ("dismiss", "closed"),
        ("reask", "active"),
    ] {
        let (status, body) = send_with_principal(
            &router,
            Method::POST,
            "/intentions/ship-w5/action",
            Principal::Administrator,
            Some(&json!({"action":action}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["intention"]["status"], expected);
        assert_eq!(body["dispatched_session"] == "alpha", expected == "active");
    }
    let (status, _) = send_with_principal(
        &router,
        Method::POST,
        "/intentions/ship-w5/action",
        Principal::Tools,
        Some(r#"{"action":"resume"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // List clips uncaptured titles and honors include_uncaptured=false.
    let (status, body) = send_json(&router, Method::GET, "/intentions", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let clipped_title = body["uncaptured_activity"][0]["title"].as_str().unwrap();
    assert!(clipped_title.ends_with('…'));
    assert_eq!(
        clipped_title.chars().count(),
        UNCAPTURED_TITLE_MAX_CHARS + 1
    );

    let (status, body) = send_json(
        &router,
        Method::GET,
        "/intentions?include_uncaptured=false",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["uncaptured_activity"].as_array().unwrap().is_empty());

    // Promote, merge, import, delete, and invalid JSON rejections.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/intentions/promote",
        Some(r#"{"projected_id":"goal:1","title":"Goal Tracked"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "from-goal-1");

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/intentions/merge",
        Some(r#"{"source_id":"from-goal-1","target_id":"ship-w5"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "ship-w5");

    let (status, _) = send_json(&router, Method::POST, "/intentions/import", Some("bad")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/intentions/import",
        Some(r#"[{"id":"imported-1","title":"Imported Item"}]"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);

    let (status, body) = send_json(&router, Method::DELETE, "/intentions/ship-w5", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "ok": true, "id": "ship-w5" }));
}

// ---- OracleHandoffsPort mock ----------------------------------------------------------------

#[derive(Clone, Default)]
struct MockOracleHandoffsPort {
    seen_principal: Arc<Mutex<Option<String>>>,
}

impl OracleHandoffsPort for MockOracleHandoffsPort {
    fn snapshot(&self, who: String) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            *self.seen_principal.lock().unwrap() = Some(who.clone());
            Ok(json!({ "principal": who, "handoff": null }))
        })
    }

    fn connect(
        &self,
        who: String,
        target: Value,
        _phone: Value,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, ApiError>> {
        Box::pin(async move {
            if target.as_str() == Some("busy-agent") {
                return Ok(Err(Refused {
                    status: 409,
                    error: "handoff_in_progress".into(),
                    handoff: None,
                }));
            }
            Ok(Ok(
                json!({ "ok": true, "principal": who, "target": target }),
            ))
        })
    }

    fn ack(
        &self,
        who: String,
        said: Value,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, ApiError>> {
        Box::pin(async move {
            Ok(Ok(json!({
                "ok": true,
                "principal": who,
                "handoff_id": said["handoff_id"],
            })))
        })
    }
}

#[tokio::test]
async fn oracle_handoffs_router_zero_disk_mock_port_contract() {
    let port = MockOracleHandoffsPort::default();
    let router = oracle_handoff_routes_for::<MockOracleHandoffsPort>().with_state(port.clone());

    // Limited device scope is rejected with 401 before invoking the port.
    let limited = Principal::Device {
        device_id: "watch-1".into(),
        scope: Scope::Limited,
    };
    let (status, body) =
        send_with_principal(&router, Method::GET, "/oracle/handoff", limited, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], clarp_oracle::FULL_HANDOFF_ONLY);

    // Administrator resolves ?principal= override.
    let (status, body) = send_with_principal(
        &router,
        Method::GET,
        "/oracle/handoff?principal=phone-7",
        Principal::Administrator,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["principal"], "phone-7");
    assert_eq!(
        port.seen_principal.lock().unwrap().as_deref(),
        Some("phone-7")
    );

    // Connect happy path and 409 Refused mapping.
    let (status, body) = send_with_principal(
        &router,
        Method::POST,
        "/oracle/connect",
        Principal::Administrator,
        Some(r#"{"agent":"nova"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["target"], "nova");

    let (status, body) = send_with_principal(
        &router,
        Method::POST,
        "/oracle/connect",
        Principal::Administrator,
        Some(r#"{"agent":"busy-agent"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "handoff_in_progress");

    // Ack roundtrip.
    let (status, body) = send_with_principal(
        &router,
        Method::POST,
        "/oracle/handoffs/ack",
        Principal::Device {
            device_id: "phone-7".into(),
            scope: Scope::Full,
        },
        Some(r#"{"handoff_id":"hof_123"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["handoff_id"], "hof_123");
}

use super::*;

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    base
}

pub(super) async fn lab(url: &str) -> (AppState, Router, String) {
    let state = AppState::new_in_memory("Acme Corp")
        .unwrap()
        .with_test_loopback_outbound();
    let (_, admin) = create_test_user_and_token(
        &state,
        "sadmin@acme.test",
        "Sales Admin",
        Role::GroupAdmin,
        &["sales"],
        &["sales"],
    )
    .unwrap();
    let app = router().with_state(state.clone());
    let server = json!({
        "id": "crm", "name": "CRM", "transport": "streamable_http", "url": url,
        "scope": "group:sales", "policy": "approved",
        "upstream_headers": {"Authorization": "Bearer stored-secret"}
    });
    let (st, _) = send_json(&app, "POST", "/v1/mcp/servers", &admin, Some(server)).await;
    assert_eq!(st, StatusCode::CREATED);
    (state, app, admin)
}

fn call() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "send_email", "arguments": {}}})
}

fn evidence(state: &AppState) -> Vec<Value> {
    state
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT metadata_json FROM audit_log WHERE action = 'mcp.tools.call' ORDER BY seq",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(serde_json::from_str(&row?)?);
            }
            Ok(out)
        })
        .unwrap()
}

#[tokio::test]
async fn a_call_whose_answer_cannot_be_used_is_on_record_all_the_same() {
    let upstream = Router::new()
        .route("/text", post(|| async { "event: message\ndata: {}\n\n" }))
        .route(
            "/stream",
            post(|| async { ([("content-type", "text/event-stream")], "data: {}\n\n") }),
        )
        .route(
            "/moved",
            post(|| async { (StatusCode::FOUND, [("location", "http://127.0.0.1/")]) }),
        );
    let base = serve(upstream).await;
    // A port that nothing listens on any more.
    let gone = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/mcp", listener.local_addr().unwrap())
    };
    for (url, error, status) in [
        (format!("{base}/text"), "upstream_invalid_json", json!(200)),
        (
            format!("{base}/stream"),
            "upstream_answer_missing",
            json!(200),
        ),
        (
            format!("{base}/moved"),
            "upstream_redirect_blocked",
            json!(302),
        ),
        (gone, "upstream_unreachable", Value::Null),
    ] {
        let (state, app, admin) = lab(&url).await;
        let (st, body) = send_json(&app, "POST", "/v1/mcp/gateway/crm", &admin, Some(call())).await;
        assert_eq!(
            (st, &body["error"]),
            (StatusCode::BAD_GATEWAY, &json!(error))
        );
        let rows = evidence(&state);
        assert_eq!(rows.len(), 1, "{error}");
        assert_eq!(rows[0]["error"], json!(error));
        assert_eq!(rows[0]["upstream_status"], status);
        assert_eq!(rows[0]["tool_name"], json!("send_email"));
    }
}

#[tokio::test]
async fn a_caller_that_hangs_up_leaves_the_evidence_behind() {
    let (reached, mut arrived) = tokio::sync::mpsc::channel::<()>(1);
    let go = Arc::new(tokio::sync::Notify::new());
    let wait = Arc::clone(&go);
    let upstream = Router::new().route(
        "/mcp",
        post(move || {
            let (reached, wait) = (reached.clone(), Arc::clone(&wait));
            async move {
                reached.send(()).await.unwrap();
                wait.notified().await;
                Json(json!({"jsonrpc": "2.0", "id": 1, "result": {}}))
            }
        }),
    );
    let base = serve(upstream).await;
    let (state, app, admin) = lab(&format!("{base}/mcp")).await;
    let caller = tokio::spawn(async move {
        send_json(&app, "POST", "/v1/mcp/gateway/crm", &admin, Some(call())).await
    });
    arrived.recv().await.unwrap();
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    go.notify_one();
    for _ in 0..200 {
        if !evidence(&state).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let rows = evidence(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["upstream_status"], json!(200));
}

#[tokio::test]
async fn stored_headers_do_not_follow_a_binding_to_another_server() {
    let (url, _) = spawn_mock_upstream_mcp().await;
    let (elsewhere, taken) = spawn_mock_upstream_mcp().await;
    let (_, app, admin) = lab(&url).await;
    let update = |body: Value| send_json(&app, "PUT", "/v1/mcp/servers/crm", &admin, Some(body));

    let (st, body) = update(json!({"url": elsewhere})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("upstream_headers_required"));

    // The same server under another path, and anything else, keeps them.
    let (st, _) = update(json!({"url": format!("{url}?v=2"), "description": "CRM"})).await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = update(json!({"url": elsewhere, "upstream_headers": {}})).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&app, "POST", "/v1/mcp/gateway/crm", &admin, Some(call())).await;
    assert_eq!(st, StatusCode::OK);
    let taken = taken.lock().await;
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].0, "");
}

/// Answers every request with an event stream, piece by piece, and leaves the stream open.
async fn serve_stream(pieces: Vec<String>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&runs);
    tokio::spawn(async move {
        let mut open = Vec::new();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            // The body of these calls is one JSON object, and ends with it.
            while !seen.ends_with(b"}") {
                let mut part = [0; 4096];
                let n = socket.read(&mut part).await.unwrap();
                assert_ne!(n, 0);
                seen.extend_from_slice(&part[..n]);
            }
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let head = "HTTP/1.1 200 OK\r\ncontent-type: Text/Event-Stream; charset=utf-8\r\n\r\n";
            socket.write_all(head.as_bytes()).await.unwrap();
            for piece in &pieces {
                // The caller hangs up once it has its answer.
                if socket.write_all(piece.as_bytes()).await.is_err() {
                    break;
                }
                let _ = socket.flush().await;
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            open.push(socket);
        }
    });
    (url, runs)
}

#[tokio::test]
async fn a_tool_that_answers_with_an_event_stream_runs_once_and_its_answer_arrives() {
    let progress = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}});
    let question = json!({"jsonrpc": "2.0", "id": 1, "method": "roots/list"});
    let answer = json!({"jsonrpc": "2.0", "id": 1,
        "result": {"content": [{"type": "text", "text": "sent"}]}});
    let written = answer.to_string();
    let (start, end) = written.split_at(20);
    let (url, runs) = serve_stream(vec![
        "id: 0\ndata:\n\n".into(),
        format!("event: message\ndata: {progress}\n\ndata: {question}\n\ndata: {start}"),
        format!("{end}\r\n"),
        "\r\n".into(),
    ])
    .await;
    let (state, app, admin) = lab(&url).await;
    let answered = send_json(&app, "POST", "/v1/mcp/gateway/crm", &admin, Some(call()));
    let (st, body) = tokio::time::timeout(std::time::Duration::from_secs(10), answered)
        .await
        .expect("the answer does not wait for the end of the stream");
    assert_eq!((st, body), (StatusCode::OK, answer));
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    let rows = evidence(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["upstream_status"], json!(200));
    assert_eq!(rows[0].get("error"), None);
}

#[tokio::test]
async fn a_tool_error_in_an_event_stream_reaches_the_caller() {
    let error = json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32000, "message": "no"}});
    let (url, _) = serve_stream(vec![format!("data: {error}\n\n")]).await;
    let (_, app, admin) = lab(&url).await;
    let (st, body) = send_json(&app, "POST", "/v1/mcp/gateway/crm", &admin, Some(call())).await;
    assert_eq!((st, body), (StatusCode::OK, error));
}

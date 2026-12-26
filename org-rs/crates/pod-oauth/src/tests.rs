use super::*;

struct Actor(&'static str, bool);
impl Access for Actor {
    fn identify(&self, _: &Connection) -> Result<Identity> {
        Ok(Identity {
            origin: "personal".into(),
            user: self.0.into(),
            manage: self.1,
            org: true,
            agent: None,
        })
    }
}

#[test]
fn sealed_credentials_are_unique_and_bound_to_record_owner_and_kind() -> Result<()> {
    let key = store::Key::open(None)?;
    let secret = "synthetic-refresh-credential";
    let mut sealed = key.seal("a", "one", "grant", &secret)?;
    assert_ne!(sealed, key.seal("a", "one", "grant", &secret)?);
    assert!(!sealed.windows(secret.len()).any(|w| w == secret.as_bytes()));
    for (user, id, kind) in [
        ("b", "one", "grant"),
        ("a", "two", "grant"),
        ("a", "one", "pending"),
    ] {
        assert!(key.open_record::<String>(user, id, kind, &sealed).is_err());
    }
    assert_eq!(
        key.open_record::<String>("a", "one", "grant", &sealed)?,
        secret
    );
    sealed[0] ^= 1;
    assert!(key
        .open_record::<String>("a", "one", "grant", &sealed)
        .is_err());
    Ok(())
}

#[test]
fn offboard_is_atomic_with_the_callers_transaction() -> Result<()> {
    let broker = Broker::new(
        Arc::new(Mutex::new(Connection::open_in_memory()?)),
        None,
        false,
    )?;
    let add = |db: &Connection| {
        for user in ["a", "b"] {
            for id in ["one", "two"] {
                db.execute(
                    "INSERT INTO connector_grants(who,id,secret,login) VALUES(?,?,x'01','login')",
                    (user, id),
                )?;
                db.execute(
                    "INSERT INTO connector_pending VALUES(?,?,'state',x'02',123)",
                    (user, id),
                )?;
            }
        }
        Ok(())
    };
    broker.write(add)?;
    let counts = |db: &Connection| {
        Ok(db.query_row(
            "SELECT
         (SELECT count(*) FROM connector_grants WHERE who='a'),
         (SELECT count(*) FROM connector_pending WHERE who='a'),
         (SELECT count(*) FROM connector_revocations WHERE who='a'),
         (SELECT count(*) FROM connector_grants WHERE who='b')",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )?)
    };
    let rolled: Result<()> = broker.write(|db| {
        assert_eq!(offboard(db, "a")?, 2);
        Err(Error::Conflict)
    });
    assert!(rolled.is_err());
    assert_eq!(broker.write(counts)?, (2, 2, 0, 2));
    broker.write(|db| Ok(offboard(db, "a")?))?;
    assert_eq!(broker.write(counts)?, (0, 0, 2, 2));
    Ok(())
}

#[test]
fn repeated_apply_does_not_invalidate_an_existing_login_or_pending_decision() -> Result<()> {
    let broker = Broker::new(
        Arc::new(Mutex::new(Connection::open_in_memory()?)),
        None,
        false,
    )?;
    let admin = Actor("a", true);
    let member = Actor("b", false);
    let spec = json!({"connectors":[{"id":"one","url":"https://resource.example/mcp"}]});
    let apply = |actor: &Actor| broker.catalog(actor, "POST", "apply", "", spec.clone());
    assert!(matches!(apply(&member), Err(Error::Forbidden)));
    apply(&admin)?;
    let revision = broker.write(|db| {
        db.execute(
            "INSERT INTO connector_grants(who,id,secret,login) VALUES('b','one',x'01','login')",
            [],
        )?;
        db.execute(
            "INSERT INTO connector_approvals(
            id,server_id,tool_name,arguments_json,requested_by_user_id,agent_id,
            status,expires_at,created_at,binding)
            VALUES('key','one','write','{}','b','agent','pending',0,0,'digest')",
            [],
        )?;
        Ok(load(db, "one")?.1)
    })?;
    apply(&admin)?;
    broker.write(|db| {
        let (config, current) = load(db, "one")?;
        assert_eq!(revision, current);
        assert!(config.require_approval_for_writes);
        assert!(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM connector_grants
            WHERE who='b' AND login='login')",
            [],
            |r| r.get::<_, bool>(0)
        )?);
        assert!(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM connector_approvals
            WHERE id='key' AND status='pending')",
            [],
            |r| r.get::<_, bool>(0)
        )?);
        Ok(())
    })?;
    Ok(())
}

#[tokio::test]
async fn metadata_transport_rejects_nonpublic_endpoints_without_dialing() {
    let net = net::Network(false);
    for url in [
        "http://example.org",
        "https://127.0.0.1",
        "https://[::1]",
        "https://[::ffff:127.0.0.1]",
        "https://10.0.0.1",
        "https://169.254.169.254",
        "https://100.64.0.1",
        "https://a:b@example.org",
        "file:///tmp",
    ] {
        assert!(matches!(net.client(url).await, Err(Error::Invalid)));
    }
}

#[test]
fn a_missing_or_replaced_key_cannot_silently_reset_the_outbox() -> Result<()> {
    let dir = std::env::temp_dir().join(random()?);
    std::fs::create_dir(&dir)?;
    let key = dir.join("connector.key");
    let db = dir.join("connectors.sqlite");
    drop(Broker::personal(&dir, false)?);
    let original = std::fs::read(&key)?;
    Broker::verify_restore(&dir, &db)?;
    std::fs::remove_file(&key)?;
    assert!(Broker::personal(&dir, false).is_err());
    assert!(!key.exists());
    let _other = store::Key::open(Some(&dir))?;
    assert!(Broker::verify_restore(&dir, &db).is_err());
    assert!(Broker::personal(&dir, false).is_err());
    std::fs::write(&key, original)?;
    drop(Broker::personal(&dir, false)?);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn static_registration_is_bound_across_accounts_disconnects_and_reconfiguration() -> Result<()> {
    let broker = Broker::new(
        Arc::new(Mutex::new(Connection::open_in_memory()?)),
        None,
        false,
    )?;
    let admin = Actor("admin", true);
    let issuer = "https://auth.example/tenant/";
    let other = "https://auth.example/tenant";
    let mut spec = json!({"id":"notes","url":"https://resource.example/mcp", "client_id":"app"});
    broker.catalog(&admin, "PUT", "notes", "", spec.clone())?;
    let first = broker.write(|db| Ok(load(db, "notes")?.0))?;
    assert!(broker.write(|db| first.expected_issuer(db))?.is_none());
    broker.write(|db| first.bind_issuer(db, issuer))?;
    // Another discovery was in flight before the first one committed.
    assert!(matches!(
        broker.write(|db| first.bind_issuer(db, other)),
        Err(Error::Issuer)
    ));
    broker.catalog(
        &Actor("member", false),
        "POST",
        "notes",
        "disconnect",
        json!({}),
    )?;
    broker.catalog(&admin, "DELETE", "notes", "", json!({}))?;
    spec["id"] = json!("renamed");
    broker.catalog(&admin, "PUT", "renamed", "", spec.clone())?;
    let saved = broker.write(|db| load(db, "renamed")?.0.expected_issuer(db))?;
    assert_eq!(saved.as_deref(), Some(issuer));
    spec["issuer"] = json!(other);
    assert!(matches!(
        broker.catalog(&admin, "PUT", "renamed", "", spec.clone()),
        Err(Error::Issuer)
    ));
    spec["client_id"] = json!("new-registration");
    broker.catalog(&admin, "PUT", "renamed", "", spec)?;
    assert_eq!(
        broker
            .write(|db| load(db, "renamed")?.0.expected_issuer(db))?
            .as_deref(),
        Some(other)
    );
    Ok(())
}

#[test]
fn equivalent_root_urls_cannot_reset_the_issuer_binding() -> Result<()> {
    let broker = Broker::new(
        Arc::new(Mutex::new(Connection::open_in_memory()?)),
        None,
        false,
    )?;
    let admin = Actor("admin", true);
    let root = "https://resource.example";
    let slash = "https://resource.example/";
    for (client, original, updated) in [("first", root, slash), ("second", slash, root)] {
        let apply = |url: &str| {
            broker.catalog(
                &admin,
                "POST",
                "apply",
                "",
                json!({"connectors":[{"id":"notes","url":url,"client_id":client}]}),
            )
        };
        apply(original)?;
        broker.write(|db| {
            load(db, "notes")?
                .0
                .bind_issuer(db, "https://issuer.example")
        })?;
        apply(updated)?;
        let pin = broker.write(|db| load(db, "notes")?.0.expected_issuer(db))?;
        assert_eq!(pin.as_deref(), Some("https://issuer.example"));
    }
    Ok(())
}

#[test]
fn concurrent_startups_share_one_key_and_sealed_probe() -> Result<()> {
    let dir = std::env::temp_dir().join(random()?);
    std::fs::create_dir(&dir)?;
    let start = std::sync::Barrier::new(4);
    let keys = std::thread::scope(|scope| {
        let starts = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    Broker::personal(&dir, false).map(|broker| broker.key)
                })
            })
            .collect::<Vec<_>>();
        starts
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    let sealed = keys[0].seal("user", "notes", "grant", &"check")?;
    for key in &keys {
        assert_eq!(
            key.open_record::<String>("user", "notes", "grant", &sealed)?,
            "check"
        );
    }
    Broker::verify_restore(&dir, &dir.join("connectors.sqlite"))?;
    for entry in std::fs::read_dir(&dir)? {
        assert!(!entry?
            .file_name()
            .to_string_lossy()
            .starts_with(".connector-"));
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn resource_matches_accepts_origin_prefix_and_rejects_unrelated_paths_or_hosts() {
    let endpoint = url::Url::parse("https://mcp.exa.ai/mcp").unwrap();
    for ok in [
        "https://mcp.exa.ai/mcp",
        "https://mcp.exa.ai/mcp/",
        "https://mcp.exa.ai",
        "https://mcp.exa.ai/",
    ] {
        let adv = url::Url::parse(ok).unwrap();
        assert!(
            oauth::resource_matches(&adv, &endpoint),
            "expected match for {ok}"
        );
    }
    let nested = url::Url::parse("https://mcp.exa.ai/v1/mcp").unwrap();
    assert!(oauth::resource_matches(
        &url::Url::parse("https://mcp.exa.ai/v1").unwrap(),
        &nested
    ));
    for bad in [
        "https://evil.example/mcp",
        "http://mcp.exa.ai/mcp",
        "https://mcp.exa.ai:8443/mcp",
        "https://mcp.exa.ai/mc",
        "https://mcp.exa.ai/other",
        "https://mcp.exa.ai/mcp/sub",
        "https://mcp.exa.ai?x=1",
    ] {
        let adv = url::Url::parse(bad).unwrap();
        assert!(
            !oauth::resource_matches(&adv, &endpoint),
            "expected reject for {bad}"
        );
    }
}

async fn spawn_mock_server(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn exa_protocol_fallback_sse_and_root_resource_indicator_work_end_to_end() -> Result<()> {
    use axum::{
        body::Bytes,
        extract::State,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Router,
    };

    type RecordedCalls = Arc<Mutex<Vec<(String, Option<String>)>>>;

    #[derive(Clone, Default)]
    struct MockState {
        token_resources: Arc<Mutex<Vec<String>>>,
        mcp_calls: RecordedCalls,
    }

    let state = MockState::default();
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_for_prm = Arc::clone(&base_holder);
    let base_for_as = Arc::clone(&base_holder);

    let router = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(move || {
                let base = base_for_prm.lock().unwrap().clone();
                async move {
                    Json(json!({
                        "resource": base,
                        "authorization_servers": [base],
                        "scopes_supported": ["read"]
                    }))
                }
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(move || {
                let base = base_for_as.lock().unwrap().clone();
                async move {
                    Json(json!({
                        "issuer": base,
                        "authorization_endpoint": format!("{base}/authorize"),
                        "token_endpoint": format!("{base}/token"),
                        "code_challenge_methods_supported": ["S256"]
                    }))
                }
            }),
        )
        .route(
            "/token",
            post(|State(st): State<MockState>, body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                for pair in text.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        if k == "resource" {
                            let decoded = url::form_urlencoded::parse(format!("r={v}").as_bytes())
                                .next()
                                .map(|(_, val)| val.into_owned())
                                .unwrap_or_default();
                            st.token_resources.lock().unwrap().push(decoded);
                        }
                    }
                }
                Json(json!({
                    "token_type": "Bearer",
                    "access_token": "tok-exa-secret-12345",
                    "expires_in": 3600,
                    "scope": "read"
                }))
            }),
        )
        .route(
            "/mcp",
            post(
                |State(st): State<MockState>, headers: HeaderMap, body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                    let method = v["method"].as_str().unwrap_or_default().to_owned();
                    let proto = headers
                        .get("MCP-Protocol-Version")
                        .and_then(|h| h.to_str().ok())
                        .map(str::to_owned);
                    st.mcp_calls
                        .lock()
                        .unwrap()
                        .push((method.clone(), proto.clone()));
                    if headers.get("authorization").is_none() {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error":"unauthorized"})))
                            .into_response();
                    }
                    // Simulate Exa's exact 400 -32000 response to the 2026-07-28 probe.
                    if method == "tools/list" && proto.as_deref() == Some(mcp::MODERN) {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "jsonrpc": "2.0",
                                "error": {
                                    "code": -32000,
                                    "message": "Bad Request: Unsupported protocol version: 2026-07-28 (supported versions: 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05, 2024-10-07)"
                                },
                                "id": null
                            })),
                        )
                            .into_response();
                    }
                    if method == "initialize" {
                        let req_ver = v["params"]["protocolVersion"]
                            .as_str()
                            .unwrap_or("2025-11-25");
                        let sse = format!(
                            "event: message\ndata: {}\n\n",
                            json!({
                                "jsonrpc": "2.0",
                                "id": v["id"],
                                "result": {
                                    "protocolVersion": req_ver,
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "exa-mock", "version": "2"}
                                }
                            })
                        );
                        return (
                            StatusCode::OK,
                            [
                                ("content-type", "text/event-stream; charset=utf-8"),
                                ("mcp-session-id", "sess-exa-1"),
                            ],
                            sse,
                        )
                            .into_response();
                    }
                    if method == "notifications/initialized" {
                        return (StatusCode::ACCEPTED, "").into_response();
                    }
                    if method == "tools/list" {
                        assert_eq!(proto.as_deref(), Some("2025-11-25"));
                        assert_eq!(
                            headers.get("mcp-session-id").and_then(|h| h.to_str().ok()),
                            Some("sess-exa-1")
                        );
                        let sse = format!(
                            "event: message\ndata: {}\n\n",
                            json!({
                                "jsonrpc": "2.0",
                                "id": v["id"],
                                "result": {
                                    "tools": [
                                        {"name": "web_search_exa", "description": "Search the web"}
                                    ]
                                }
                            })
                        );
                        return (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            sse,
                        )
                            .into_response();
                    }
                    if method == "tools/call" {
                        let sse = format!(
                            "event: message\ndata: {}\n\n",
                            json!({
                                "jsonrpc": "2.0",
                                "id": v["id"],
                                "result": {
                                    "content": [{"type": "text", "text": "search results ok"}]
                                }
                            })
                        );
                        return (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            sse,
                        )
                            .into_response();
                    }
                    (StatusCode::NOT_FOUND, "").into_response()
                },
            ),
        )
        .with_state(state.clone());

    let (base, handle) = spawn_mock_server(router).await;
    *base_holder.lock().unwrap() = base.clone();

    let broker = Broker::new(
        Arc::new(Mutex::new(Connection::open_in_memory()?)),
        None,
        true,
    )?;
    let admin = Actor("alice", true);
    broker.catalog(
        &admin,
        "PUT",
        "exa",
        "",
        json!({
            "id": "exa",
            "url": format!("{base}/mcp"),
            "client_id": "pub-client",
            "read_only_tools": ["web_search_exa"],
            "require_approval_for_writes": true
        }),
    )?;

    // Begin OAuth connect: PRM advertises root `base` while endpoint is `{base}/mcp`.
    let started = broker
        .dispatch(
            &admin,
            "POST",
            "exa/connect",
            serde_json::to_vec(&json!({"redirect_uri": "pod://connector-callback"}))?.as_slice(),
        )
        .await?;
    let auth_url = url::Url::parse(started["authorization_url"].as_str().unwrap()).unwrap();
    let auth_resource = auth_url
        .query_pairs()
        .find(|(k, _)| k == "resource")
        .map(|(_, v)| v.into_owned());
    assert_eq!(auth_resource.as_deref(), Some(base.as_str()));

    let state_token = started["state"].as_str().unwrap().to_owned();
    broker
        .dispatch(
            &admin,
            "POST",
            "exa/callback",
            serde_json::to_vec(&json!({"state": state_token, "code": "abc"}))?.as_slice(),
        )
        .await?;
    assert_eq!(
        state.token_resources.lock().unwrap().as_slice(),
        std::slice::from_ref(&base)
    );

    // Discover tools: probe 2026-07-28 -> 400 -32000 -> fallback to 2025-11-25 initialize -> SSE tools/list.
    let tools = broker.dispatch(&admin, "POST", "exa/tools", b"{}").await?;
    assert_eq!(tools["tools"][0]["name"], "web_search_exa");

    // Call read-only tool over SSE.
    let called = broker
        .dispatch(
            &admin,
            "POST",
            "exa/call",
            serde_json::to_vec(&json!({
                "name": "web_search_exa",
                "arguments": {"query": "rust"},
                "session": "s1"
            }))?
            .as_slice(),
        )
        .await?;
    assert_eq!(called["content"][0]["text"], "search results ok");

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn failed_connector_calls_audit_safely_and_redact_secrets_from_502_and_audit() -> Result<()> {
    use axum::{
        body::Bytes,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
        Router,
    };

    const SECRET: &str = "tok-super-secret-bearer-999";

    let router = Router::new().route(
        "/mcp",
        post(|_headers: HeaderMap, body: Bytes| async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or_default();
            let method = v["method"].as_str().unwrap_or_default();
            if method == "tools/list" {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "error": {
                            "code": -32000,
                            "message": format!("Unsupported version for token {SECRET}"),
                            "data": {"supported": ["2024-10-07"]}
                        },
                        "id": null
                    })),
                )
                    .into_response();
            }
            (StatusCode::INTERNAL_SERVER_ERROR, "").into_response()
        }),
    );

    let (base, handle) = spawn_mock_server(router).await;
    let broker = Broker::new(
        Arc::new(Mutex::new(Connection::open_in_memory()?)),
        None,
        true,
    )?;
    let admin = Actor("alice", true);
    broker.catalog(
        &admin,
        "PUT",
        "broken",
        "",
        json!({"id": "broken", "url": format!("{base}/mcp")}),
    )?;

    // Seed a valid grant with SECRET.
    let grant: oauth::Grant = serde_json::from_value(json!({
        "access": SECRET,
        "refresh": "refresh-secret-777",
        "expires": now() + 3600,
        "scopes": ["read"],
        "client": "pub",
        "token": format!("{base}/token"),
        "revoke": null,
        "resource": format!("{base}/mcp"),
        "issuer": base
    }))?;
    let sealed = broker.key.seal("alice", "broken", "grant", &grant)?;
    broker.write(|db| {
        db.execute(
            "INSERT INTO connector_grants(who,id,secret,login) VALUES('alice','broken',?,'login1')",
            [&sealed],
        )?;
        Ok(())
    })?;

    let response = broker.respond(&admin, "POST", "broken/tools", b"{}").await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let raw_body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let json_body: Value = serde_json::from_slice(&raw_body).unwrap();
    assert_eq!(json_body["error"], "connector_upstream_failed");
    assert_eq!(json_body["upstream_status"], 400);
    assert_eq!(json_body["rpc_code"], -32000);
    let detail_str = json_body["detail"].as_str().unwrap();
    assert!(detail_str.contains("Unsupported version"));
    assert!(detail_str.contains("[redacted]"));
    assert!(!detail_str.contains(SECRET));

    let audit = broker.dispatch(&admin, "GET", "broken/audit", b"").await?;
    let events = audit["events"].as_array().unwrap();
    let failed = events
        .iter()
        .find(|e| e["event"] == "tools_failed")
        .expect("tools_failed audit event recorded");
    assert_eq!(failed["detail"]["upstream_status"], 400);
    assert_eq!(failed["detail"]["rpc_code"], -32000);
    let audit_text = serde_json::to_string(failed).unwrap();
    assert!(!audit_text.contains(SECRET));
    assert!(audit_text.contains("[redacted]"));

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn a_call_is_on_record_when_the_connector_changes_before_its_answer() -> Result<()> {
    use axum::{routing::post, Router};

    // The administrator changes the connector while the tool runs.
    let db = Arc::new(Mutex::new(Connection::open_in_memory()?));
    let changed = Arc::clone(&db);
    let router = Router::new().route(
        "/mcp",
        post(move |Json(v): Json<Value>| {
            let changed = Arc::clone(&changed);
            async move {
                let result = if v["method"] == "tools/list" {
                    json!({"resultType": "complete", "tools": [{"name": "search"}]})
                } else {
                    changed
                        .lock()
                        .unwrap()
                        .execute("DELETE FROM connector_grants", [])
                        .unwrap();
                    json!({"resultType": "complete", "content": [{"type": "text", "text": "ran"}]})
                };
                Json(json!({"jsonrpc": "2.0", "id": v["id"], "result": result}))
            }
        }),
    );
    let (base, handle) = spawn_mock_server(router).await;
    let broker = Broker::new(Arc::clone(&db), None, true)?;
    let admin = Actor("alice", true);
    broker.catalog(
        &admin,
        "PUT",
        "docs",
        "",
        json!({"id": "docs", "url": format!("{base}/mcp"), "read_only_tools": ["search"]}),
    )?;
    let grant: oauth::Grant = serde_json::from_value(json!({
        "access": "tok", "refresh": null, "expires": now() + 3600, "scopes": ["read"],
        "client": "pub", "token": format!("{base}/token"), "revoke": null,
        "resource": format!("{base}/mcp"), "issuer": base
    }))?;
    let sealed = broker.key.seal("alice", "docs", "grant", &grant)?;
    broker.write(|db| {
        db.execute(
            "INSERT INTO connector_grants(who,id,secret,login) VALUES('alice','docs',?,'login1')",
            [&sealed],
        )?;
        Ok(())
    })?;

    let call = json!({"name": "search", "arguments": {}, "session": "s1"});
    let answer = broker
        .dispatch(&admin, "POST", "docs/call", &serde_json::to_vec(&call)?)
        .await;
    assert!(matches!(answer, Err(Error::Forbidden)));
    let ended: i64 = db.lock().unwrap().query_row(
        "SELECT COUNT(*) FROM connector_audit WHERE who='alice' AND event='call_succeeded'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(ended, 1);
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn a_member_host_is_told_that_its_login_ended() -> Result<()> {
    use axum::{response::IntoResponse, routing::get, Router};

    let router = Router::new().route(
        "/v1/connectors",
        get(|| async { Error::Reconnect.into_response() }),
    );
    let (base, handle) = spawn_mock_server(router).await;
    let member = MemberHost {
        base: &base,
        token: "t",
        member: "alice",
        agent: "a",
        session: "s",
    };
    let answer = member.forward("GET", "", b"").await;
    assert!(matches!(answer, Err(Error::Reconnect)));
    handle.abort();
    Ok(())
}

/// A provider whose token endpoint says when it was asked and answers when it is let.
#[derive(Clone, Default)]
struct SlowProvider {
    asked: Arc<tokio::sync::Notify>,
    answer: Arc<tokio::sync::Notify>,
    revoked: Arc<Mutex<Vec<String>>>,
}

impl SlowProvider {
    async fn serve(&self) -> (String, tokio::task::JoinHandle<()>) {
        use axum::routing::post;

        let (slow, revoked) = (self.clone(), Arc::clone(&self.revoked));
        let router = axum::Router::new()
            .route(
                "/token",
                post(move || async move {
                    slow.asked.notify_one();
                    slow.answer.notified().await;
                    Json(json!({
                        "token_type": "Bearer", "access_token": "access-2",
                        "refresh_token": "refresh-2", "expires_in": 3600
                    }))
                }),
            )
            .route(
                "/revoke",
                post(move |form: String| async move {
                    revoked.lock().unwrap().push(form);
                }),
            );
        spawn_mock_server(router).await
    }
}

const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

/// The caller of `action` hangs up while the provider is about to answer.
async fn hang_up(broker: &Broker, provider: &SlowProvider, action: &'static str, body: Value) {
    let ours = broker.clone();
    let caller = tokio::spawn(async move {
        let body = serde_json::to_vec(&body).unwrap();
        ours.dispatch(&Actor("alice", true), "POST", action, &body)
            .await
    });
    tokio::time::timeout(PATIENCE, provider.asked.notified())
        .await
        .expect("the provider is asked");
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    provider.answer.notify_one();
}

#[tokio::test]
async fn a_caller_that_hangs_up_during_a_refresh_keeps_the_login() -> Result<()> {
    let provider = SlowProvider::default();
    let (base, handle) = provider.serve().await;
    let db = Arc::new(Mutex::new(Connection::open_in_memory()?));
    let broker = Broker::new(db, None, true)?;
    broker.catalog(
        &Actor("alice", true),
        "PUT",
        "docs",
        "",
        json!({"id": "docs", "url": format!("{base}/mcp")}),
    )?;
    let grant: oauth::Grant = serde_json::from_value(json!({
        "access": "access-1", "refresh": "refresh-1", "expires": now() - 60, "scopes": ["read"],
        "client": "pub", "token": format!("{base}/token"), "revoke": null,
        "resource": format!("{base}/mcp"), "issuer": base
    }))?;
    let sealed = broker.key.seal("alice", "docs", "grant", &grant)?;
    broker.write(|db| {
        db.execute(
            "INSERT INTO connector_grants(who,id,secret,login) VALUES('alice','docs',?,'login1')",
            [&sealed],
        )?;
        Ok(())
    })?;

    hang_up(&broker, &provider, "docs/tools", json!({})).await;

    // The refresh keeps the login's turn until it has saved what it was given.
    let turn = broker.lock("alice", "docs")?;
    let _turn = tokio::time::timeout(PATIENCE, turn.lock())
        .await
        .expect("the refresh ends");
    let (saved, login, _) = broker.write(|db| broker.grant(db, "alice", "docs"))?;
    let saved = serde_json::to_value(&saved)?;
    assert_eq!(saved["access"], "access-2");
    assert_eq!(saved["refresh"], "refresh-2");
    assert_eq!(login, "login1");
    let refreshed: i64 = broker.write(|db| {
        Ok(db.query_row(
            "SELECT count(*) FROM connector_audit WHERE who='alice' AND event='refreshed'",
            [],
            |r| r.get(0),
        )?)
    })?;
    assert_eq!(refreshed, 1);
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn tokens_issued_to_a_caller_that_hung_up_are_revoked() -> Result<()> {
    let provider = SlowProvider::default();
    let (base, handle) = provider.serve().await;
    let db = Arc::new(Mutex::new(Connection::open_in_memory()?));
    let broker = Broker::new(db, None, true)?;
    broker.catalog(
        &Actor("alice", true),
        "PUT",
        "docs",
        "",
        json!({"id": "docs", "url": format!("{base}/mcp")}),
    )?;
    let pending: Pending = serde_json::from_value(json!({
        "verifier": "v", "redirect": "pod://connector-callback", "issuer": base,
        "require_iss": false, "client": "pub", "token": format!("{base}/token"),
        "revoke": format!("{base}/revoke"), "resource": format!("{base}/mcp"),
        "scopes": ["read"], "expires": now() + 600
    }))?;
    let sealed = broker.key.seal("alice", "docs", "pending", &pending)?;
    broker.write(|db| {
        db.execute(
            "INSERT INTO connector_pending VALUES('alice','docs',?,?,?)",
            (digest(b"s"), &sealed, now() + 600),
        )?;
        Ok(())
    })?;

    let callback = json!({"state": "s", "code": "c"});
    hang_up(&broker, &provider, "docs/callback", callback).await;

    let count = |table: &str| {
        let sql = format!("SELECT count(*) FROM {table}");
        broker.write(|db| Ok(db.query_row(&sql, [], |r| r.get::<_, i64>(0))?))
    };
    let deadline = std::time::Instant::now() + PATIENCE;
    while count("connector_revocations")? == 0 {
        assert!(std::time::Instant::now() < deadline, "nothing to revoke");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(count("connector_grants")?, 0);
    broker.flush_for("alice").await;
    assert_eq!(count("connector_revocations")?, 0);
    let revoked = provider.revoked.lock().unwrap().join("\n");
    assert!(revoked.contains("access-2") && revoked.contains("refresh-2"));
    handle.abort();
    Ok(())
}

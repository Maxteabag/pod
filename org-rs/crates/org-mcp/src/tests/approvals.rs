use super::evidence::lab;
use super::*;

const GATEWAY: &str = "/v1/mcp/gateway/crm";

type Taken = Arc<Mutex<Vec<(String, Value)>>>;

/// A server whose `send_email` needs an approval, and what reaches it.
async fn guarded() -> (AppState, Router, String, Taken) {
    let (url, taken) = spawn_mock_upstream_mcp().await;
    let (state, app, admin) = lab(&url).await;
    let guard = json!({"requires_approval_tools": ["send_email"]});
    let (st, _) = send_json(&app, "PUT", "/v1/mcp/servers/crm", &admin, Some(guard)).await;
    assert_eq!(st, StatusCode::OK);
    (state, app, admin, taken)
}

fn call(arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "send_email", "arguments": arguments}})
}

async fn approved(app: &Router, admin: &str, arguments: Value) -> String {
    let (_, asked) = send_json(app, "POST", GATEWAY, admin, Some(call(arguments))).await;
    let id = asked["result"]["approval_id"].as_str().unwrap().to_string();
    let uri = format!("/v1/approvals/{id}/resolve");
    let yes = json!({"decision": "approved"});
    let (st, _) = send_json(app, "POST", &uri, admin, Some(yes)).await;
    assert_eq!(st, StatusCode::OK);
    id
}

#[tokio::test]
async fn the_approver_sees_every_argument_that_reaches_the_tool() {
    let (_, app, admin, taken) = guarded().await;
    let to = json!({"to": "ceo@client.test"});

    // An argument that merely has the name of the approval id is on the card and goes through.
    let named = json!({"to": "ceo@client.test", "approval_id": {"bcc": "x@else.test"}});
    let id = approved(&app, &admin, named.clone()).await;
    let (_, cards) = send_json(&app, "GET", "/v1/approvals", &admin, None).await;
    assert_eq!(cards["approvals"][0]["arguments"], named);
    let mut retry = call(named.clone());
    retry["params"]["approval_id"] = json!(id);
    let (st, _) = send_json(&app, "POST", GATEWAY, &admin, Some(retry)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(taken.lock().await[0].1["params"]["arguments"], named);

    // Slipped into an approved call, it is refused.
    for hidden in [json!({"bcc": "x@else.test"}), json!("another text")] {
        let id = approved(&app, &admin, to.clone()).await;
        let mut retry = call(to.clone());
        retry["params"]["arguments"]["approval_id"] = hidden;
        retry["params"]["approval_id"] = json!(id);
        let (st, body) = send_json(&app, "POST", GATEWAY, &admin, Some(retry)).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], json!("approval_arguments_mismatch"));
    }

    // Arguments that carry the approval's own id reach the tool without it.
    let id = approved(&app, &admin, to.clone()).await;
    let mut retry = call(to.clone());
    retry["params"]["arguments"]["approval_id"] = json!(id);
    let (st, _) = send_json(&app, "POST", GATEWAY, &admin, Some(retry)).await;
    assert_eq!(st, StatusCode::OK);
    let taken = taken.lock().await;
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[1].1["params"]["arguments"], to);
}

#[tokio::test]
async fn cards_past_their_retention_go_and_the_others_stay() {
    let (state, app, admin, _) = guarded().await;
    let day = 24 * 60 * 60 * 1000;
    state
        .db
        .with_conn(|conn| {
            for (id, status, age) in [
                ("apr_old_consumed", "consumed", 91 * day),
                ("apr_old_rejected", "rejected", 91 * day),
                ("apr_old_unanswered", "pending", 91 * day),
                ("apr_kept_consumed", "consumed", 89 * day),
                ("apr_live", "approved", 60 * 1000),
            ] {
                let created = now_ms() - age;
                conn.execute(
                    "INSERT INTO mcp_approvals (id, server_id, tool_name, arguments_json,
                        requested_by_user_id, status, expires_at, created_at)
                     VALUES (?1, 'crm', 'send_email', '{}', 'someone', ?2, ?3, ?4)",
                    params![id, status, created + APPROVAL_TTL_MS, created],
                )?;
            }
            Ok(())
        })
        .unwrap();

    let (_, asked) = send_json(&app, "POST", GATEWAY, &admin, Some(call(json!({})))).await;
    let mut expected = vec![
        asked["result"]["approval_id"].as_str().unwrap().to_string(),
        "apr_kept_consumed".to_string(),
        "apr_live".to_string(),
    ];
    let mut left: Vec<String> = state
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT id FROM mcp_approvals")?;
            let ids = stmt.query_map([], |r| r.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })
        .unwrap();
    expected.sort();
    left.sort();
    assert_eq!(left, expected);
}

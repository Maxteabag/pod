//! Real loopback WebSockets. The upstream peer and credentials are synthetic.
use super::*;
use tokio::io::AsyncWriteExt;

async fn bill_once(lab: &Lab) -> (Client, Mock) {
    let (mut client, mut vertex) = lab.connected().await;
    let usage = snapshot();
    vertex.send(Message::text(usage.to_string())).await.unwrap();
    assert_eq!(receive(&mut client).await, usage);
    (client, vertex)
}

async fn assert_settled(lab: &Lab) {
    let summary = lab
        .usage(Request::get("/v1/usage/summary"), Value::Null)
        .await;
    assert_eq!(summary["rows"].as_array().unwrap().len(), 1);
    let row = &summary["rows"][0];
    assert_eq!(row["user_id"], lab.member);
    assert_eq!(row["input_units"], 9);
    assert_eq!(row["output_units"], 2);
    assert_eq!(row["cost_usd"].as_f64(), Some(20.0));
}

#[tokio::test]
async fn upstream_token_expiry_closes_both_legs_and_next_call_reads_rotation() {
    let lab = Lab::new(60).await;
    let (mut client, mut vertex) = bill_once(&lab).await;
    let error = json!({"error":{"code":401,"status":"UNAUTHENTICATED","message":"token expired"}});
    vertex.send(Message::text(error.to_string())).await.unwrap();
    closed(&mut client).await;
    closed(&mut vertex).await;
    assert_settled(&lab).await;
    lab.no_dial().await;

    std::fs::write(&lab.file, "rotated-synthetic").unwrap();
    let (mut client, mut vertex) = lab.connected_with("Bearer rotated-synthetic").await;
    client.close(None).await.unwrap();
    closed(&mut vertex).await;
    assert_settled(&lab).await;
}

#[tokio::test]
async fn expired_organization_credential_ends_an_idle_call_after_reported_usage() {
    let lab = Lab::new(60).await;
    let (mut client, mut vertex) = bill_once(&lab).await;
    lab.state
        .db
        .write(|conn| {
            let changed = conn.execute(
                "UPDATE tokens SET expires_at=0 WHERE user_id=?1 AND kind='access'",
                [&lab.member],
            )?;
            assert_eq!(changed, 1);
            Ok(())
        })
        .unwrap();
    closed(&mut client).await;
    closed(&mut vertex).await;
    assert_eq!(lab.rejected(lab.request()).await, StatusCode::UNAUTHORIZED);
    assert_settled(&lab).await;
}

#[tokio::test]
async fn a_raw_tcp_half_close_on_either_side_releases_the_other_websocket() {
    for on_client in [true, false] {
        let lab = Lab::new(60).await;
        let (mut client, mut vertex) = bill_once(&lab).await;
        if on_client {
            client.get_mut().shutdown().await.unwrap();
            closed(&mut vertex).await;
        } else {
            vertex.get_mut().shutdown().await.unwrap();
            closed(&mut client).await;
        }
        assert_settled(&lab).await;
    }
}

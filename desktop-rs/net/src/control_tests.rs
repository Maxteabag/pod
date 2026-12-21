use super::Channel;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn authenticated_state_queue_and_receipt_stay_under_the_issuing_base() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/pod", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        for (method, path, body, response) in [
            (
                "PUT",
                "devices/dev/state",
                json!({"platform":"desktop"}),
                json!({"ok":true}),
            ),
            (
                "GET",
                "devices/dev/pending",
                json!(null),
                json!({"commands":[{"command_id":"ccmd-123"}]}),
            ),
            (
                "POST",
                "commands/ccmd-123/receipt",
                json!({"status":"applied"}),
                json!({"ok":true}),
            ),
        ] {
            let (mut io, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") {
                raw.push(io.read_u8().await.unwrap());
            }
            let headers = String::from_utf8(raw).unwrap();
            assert!(headers.starts_with(&format!("{method} /pod/client-control/{path} HTTP/1.1")));
            assert!(
                headers
                    .to_lowercase()
                    .contains("authorization: bearer test")
            );
            if !body.is_null() {
                let mut data = vec![0; body.to_string().len()];
                io.read_exact(&mut data).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&data).unwrap(),
                    body
                );
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.to_string().len()
            );
            io.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let net = Channel::new(base.parse().unwrap(), "test").unwrap();
    net.state("dev", &json!({"platform":"desktop"}))
        .await
        .unwrap();
    assert_eq!(
        net.pending("dev").await.unwrap(),
        vec![json!({"command_id":"ccmd-123"})]
    );
    assert!(net.receipt("../other", &json!({})).await.is_err());
    net.receipt("ccmd-123", &json!({"status":"applied"}))
        .await
        .unwrap();
    peer.await.unwrap();
}

#[tokio::test]
async fn oracle_routes_the_contact_and_exchanges_pcm_until_stop() {
    use crate::control_voice::Voice;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base: url::Url = format!("http://{}/pod", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let peer = tokio::spawn(async move {
        let (io, _) = listener.accept().await.unwrap();
        #[expect(
            clippy::result_large_err,
            reason = "the WebSocket handshake fixes the HTTP error response type"
        )]
        let mut ws = tokio_tungstenite::accept_hdr_async(io, |req: &Request, resp: Response| {
            assert_eq!(
                req.uri(),
                "/pod/oracle/v2?handoff=hands_free&oracle_session=nova&new_conversation=1"
            );
            assert_eq!(req.headers()["authorization"], "Bearer test");
            Ok(resp)
        })
        .await
        .unwrap();
        let audio = ws.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(audio.to_text().unwrap()).unwrap(),
            json!({"type":"session.input_audio.append","audio":"AAE="})
        );
        ws.send(Message::Text(
            json!({"type":"session.output_audio.delta","delta":"AgM="})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let close = ws.next().await.unwrap().unwrap();
        assert!(close.to_text().unwrap().contains("session.close"));
    });
    let net = Channel::new(base.clone(), "test").unwrap();
    let c = json!({"action":"oracle.start","params":{"fresh":true,"contact":"nova"}});
    let voice = Voice::connect(&net, base, "test".into(), &c).await.unwrap();
    let (tx, input) = tokio::sync::mpsc::channel(1);
    let (output, rx) = std::sync::mpsc::channel();
    let (stop, done) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(voice.run(input, output, done));
    tx.send(vec![0, 1]).await.unwrap();
    let audio =
        tokio::task::spawn_blocking(move || rx.recv_timeout(std::time::Duration::from_secs(5)))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(audio, vec![2, 3]);
    stop.send(()).unwrap();
    worker.await.unwrap().unwrap();
    peer.await.unwrap();
}

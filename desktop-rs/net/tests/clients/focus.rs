//! Exercise the actual focus queue across the HTTP response boundary.

use super::*;
use serde_json::{Value, json};

async fn receive(listener: &TcpListener, body: Value) -> TcpStream {
    let (mut socket, _) = timeout(Duration::from_secs(3), listener.accept())
        .await
        .expect("the next focus request is no longer blocked")
        .unwrap();
    let head = read_request(&mut socket).await;
    assert!(head.starts_with("POST /select "), "{head}");
    let length: usize = header(&head, "content-length").unwrap().parse().unwrap();
    let mut data = head.split_once("\r\n\r\n").unwrap().1.as_bytes().to_vec();
    let have = data.len();
    data.resize(length, 0);
    socket.read_exact(&mut data[have..]).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&data).unwrap(), body);
    socket
}

async fn accept_selection(
    listener: &TcpListener,
    replies: &mut UnboundedReceiver<ApiReply>,
    session: &str,
) {
    let mut socket = receive(listener, json!({"session":session})).await;
    socket
        .write_all(json_response("{}").as_bytes())
        .await
        .unwrap();
    assert!(
        matches!(next(replies).await, ApiReply::Json { tag, .. } if tag == format!("select:{session}"))
    );
}

#[tokio::test]
async fn stalled_selection_releases_the_next_write_without_retry() {
    let (listener, url) = listen().await;
    let (client, mut replies) = api_client();
    client.set_endpoint(url, "owner");
    client.focus_without_read("rachel");
    let mut held = receive(&listener, json!({"session":"rachel","read":false})).await;
    held.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{")
        .await
        .unwrap();
    client.select_chat("mike");
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );

    // Skip past the response budget only after the server has the request.
    // The queued write should receive its own full budget when it starts.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(9)).await;
    tokio::time::resume();
    let failure = next(&mut replies).await;
    assert!(
        matches!(&failure, ApiReply::Failed { tag, .. } if tag == "select:rachel"),
        "{failure:?}"
    );
    accept_selection(&listener, &mut replies, "mike").await;
    drop(held);
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    assert!(replies.try_recv().is_err());
}

#[tokio::test]
async fn failed_selection_keeps_each_subsequent_visit_in_order() {
    let (listener, url) = listen().await;
    let (client, mut replies) = api_client();
    client.set_endpoint(url, "owner");
    client.select_chat("rachel");
    let mut first = receive(&listener, json!({"session":"rachel"})).await;
    client.focus_without_read("mike");
    client.select_chat("rachel");
    client.select_chat("nina");
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    let rejected = json_response("{}").replace("200 OK", "503 Unavailable");
    first.write_all(rejected.as_bytes()).await.unwrap();
    assert!(
        matches!(next(&mut replies).await, ApiReply::Failed { tag, status: 503, .. } if tag == "select:rachel")
    );
    let mut mike = receive(&listener, json!({"session":"mike","read":false})).await;
    mike.write_all(json_response("{}").as_bytes())
        .await
        .unwrap();
    assert!(matches!(next(&mut replies).await, ApiReply::Json { tag, .. } if tag == "select:mike"));
    accept_selection(&listener, &mut replies, "rachel").await;
    accept_selection(&listener, &mut replies, "nina").await;
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn reconnect_same_address_and_an_independent_client_do_not_share_waiters() {
    let (listener, url) = listen().await;
    let (client, mut replies) = api_client();
    let (other, mut other_replies) = api_client();
    client.set_endpoint(url.clone(), "owner");
    other.set_endpoint(url.clone(), "owner");
    client.select_chat("rachel");
    let mut held = receive(&listener, json!({"session":"rachel"})).await;
    client.select_chat("obsolete");
    other.select_chat("other");
    accept_selection(&listener, &mut other_replies, "other").await;

    client.set_endpoint(url, "owner");
    client.select_chat("mike");
    accept_selection(&listener, &mut replies, "mike").await;
    held.write_all(json_response("{}").as_bytes())
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_millis(150), listener.accept())
            .await
            .is_err()
    );
    assert!(replies.try_recv().is_err());
}

#[tokio::test]
async fn cancel_skips_queued_writes_without_releasing_an_in_flight_one() {
    let (listener, url) = listen().await;
    let (client, mut replies) = api_client();
    client.set_endpoint(url, "owner");
    client.select_chat("rachel");
    let mut held = receive(&listener, json!({"session":"rachel"})).await;
    client.focus_without_read("mike");
    client.select_chat("obsolete");
    assert_eq!(
        client.clone().cancel_queued_focus(),
        Some(("obsolete".to_owned(), true))
    );
    assert_eq!(client.cancel_queued_focus(), None);
    client.select_chat("new-visit");
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    held.write_all(json_response("{}").as_bytes())
        .await
        .unwrap();
    assert!(
        matches!(next(&mut replies).await, ApiReply::Json { tag, .. } if tag == "select:rachel")
    );
    accept_selection(&listener, &mut replies, "new-visit").await;
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    assert!(replies.try_recv().is_err());
}

#[tokio::test]
async fn only_an_unsent_restore_can_return_to_capability_negotiation() {
    let (listener, url) = listen().await;
    let (client, mut replies) = api_client();
    client.set_endpoint(url, "owner");
    client.select_chat("rachel");
    let mut held = receive(&listener, json!({"session":"rachel"})).await;
    assert_eq!(client.cancel_queued_focus(), None, "already dispatched");
    client.restore_chat_focus("rachel");
    assert_eq!(
        client.cancel_queued_focus(),
        Some(("rachel".to_owned(), false))
    );
    client.restore_chat_focus("mike");
    held.write_all(json_response("{}").as_bytes())
        .await
        .unwrap();
    assert!(
        matches!(next(&mut replies).await, ApiReply::Json { tag, .. } if tag == "select:rachel")
    );
    accept_selection(&listener, &mut replies, "mike").await;
    assert_eq!(client.cancel_queued_focus(), None);
}

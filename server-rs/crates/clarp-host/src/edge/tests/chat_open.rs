//! Opening a chat again: what is answered from the bytes made the last time.

use super::*;

struct Opened {
    status: StatusCode,
    etag: String,
    body: Value,
}

async fn open(app: &App, query: Value, held: Option<&str>) -> Opened {
    let mut headers = HeaderMap::new();
    if let Some(held) = held {
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_str(held).unwrap());
    }
    let response = log(
        State(app.clone()),
        Extension(Principal::Administrator),
        Query(serde_json::from_value(query).unwrap()),
        headers,
    )
    .await
    .unwrap();
    let status = response.status();
    let etag = response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Opened {
        status,
        etag,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// Where the kept pages are in memory: a page made anew takes the place of the one before it.
fn kept(app: &App) -> Vec<*const u8> {
    let entries = app.log_cache.0.lock().unwrap();
    entries.iter().map(|entry| entry.body.as_ptr()).collect()
}

/// Something is written elsewhere on the Host, as the tools of working agents do all the time.
fn write_elsewhere(app: &App) {
    app.snapshot_cache
        .mutation_epoch
        .fetch_add(2, Ordering::Release);
}

#[tokio::test]
async fn a_chat_at_rest_is_opened_from_kept_bytes_until_something_is_said_in_it() {
    let place = crate::unkept::at_the_port::place("chat-at-rest");
    let app = place.app().await;
    let mut sessions = Vec::new();
    for name in ["Rested", "Other"] {
        let made = app.fleet.create(CreateAgentRequest {
            name: name.into(),
            backend: Some("scripted".into()),
            ..CreateAgentRequest::default()
        });
        sessions.push(made.await.unwrap().unwrap().session);
    }
    let agent = app.anyone(&sessions[0]).unwrap().agent.clone();
    let other = app.anyone(&sessions[1]).unwrap().agent.clone();
    assert!(agent.note("one".into(), "first".into()).await.unwrap());
    assert!(agent.chat_stamp().is_some(), "nothing runs in it");

    // As the phone asks for the chat it opens.
    let query = json!({
        "session": sessions[0], "limit": 100,
        "include_automated": "0", "include_tool_details": "0",
    });
    let first = open(&app, query.clone(), None).await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.body["turns"].as_array().unwrap().len(), 1);
    let pages = kept(&app);
    assert_eq!(pages.len(), 1);

    for n in 0..3 {
        write_elsewhere(&app);
        let said = other.note(format!("other-{n}"), "said elsewhere".into());
        assert!(said.await.unwrap());
        let again = open(&app, query.clone(), None).await;
        assert_eq!((again.status, &again.body), (StatusCode::OK, &first.body));
        assert_eq!(kept(&app), pages, "the page was not made again");
        let held = open(&app, query.clone(), Some(&first.etag)).await;
        assert_eq!(held.status, StatusCode::NOT_MODIFIED);
        assert_eq!((held.body, &held.etag), (Value::Null, &first.etag));
        assert_eq!(kept(&app), pages);
    }

    // What is said in the chat itself is there the moment whoever said it is answered.
    for n in 2..6 {
        assert!(agent.note(format!("row-{n}"), "more".into()).await.unwrap());
        let now = open(&app, query.clone(), Some(&first.etag)).await;
        assert_eq!(now.status, StatusCode::OK);
        assert_eq!(now.body["turns"].as_array().unwrap().len(), n);
        assert_ne!(now.etag, first.etag);
    }
}

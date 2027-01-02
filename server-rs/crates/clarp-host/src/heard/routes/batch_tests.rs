//! The first service accepts all bytes and goes silent. Its timeout must let
//! the next engine in the configured order hear the same clip.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_scribe_releases_the_clip_to_the_next_engine() {
    let place = crate::unkept::at_the_port::place("silent-scribe");
    let app = place.app().await;
    let mut ears = Ears::new(&app.config, &app.fleet).await.unwrap();
    let keys = app.config.data_dir.join("test-speech.toml");
    std::fs::write(
        &keys,
        "[elevenlabs]\napi_key='test'\n[deepgram]\napi_key='test'\n",
    )
    .unwrap();
    ears.keys = OwnerFile::new(Some(keys));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let requests = seen.clone();
    let routes =
        axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
            let requests = requests.clone();
            async move {
                assert!(body.windows(5).any(|s| s == b"voice"));
                requests.lock().unwrap().push(uri.path().to_owned());
                if uri.path() == "/silent" {
                    return std::future::pending::<Json<Value>>().await;
                }
                Json(json!({"results":{"channels":[{"alternatives":[{"transcript":"Heard."}]}]}}))
            }
        });
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    ears.scribe_v3 = Arc::new(
        Scribe::new("scribe_v3", Box::new(|| Some("test".into())))
            .at(format!("{url}/silent"))
            .with_response_ceiling(Duration::from_millis(300)),
    );
    ears.nova =
        Arc::new(Nova::new("nova-3", Box::new(|| Some("test".into()))).at(format!("{url}/next")));
    let plan = ChatPlan {
        explicit_model: false,
        language_chosen: true,
        quiet: false,
        order: heard::Plan {
            model: SCRIBE_V3.into(),
            fallbacks: vec![NOVA.into()],
            ..Default::default()
        },
        selected: SCRIBE_V3.into(),
    };
    let ears = Arc::new(ears);
    let audio = axum::body::Bytes::from_static(b"voice");
    let answer = tokio::time::timeout(
        Duration::from_secs(6),
        hear_chat(
            &app,
            &ears,
            (&plan, false, false, None),
            "session",
            "en",
            "",
            (&audio, "audio/wav"),
        ),
    )
    .await;
    server.abort();
    let said = answer.unwrap().unwrap().said;
    assert_eq!(heard::joined(&said.segments), "Heard.");
    assert_eq!(*seen.lock().unwrap(), ["/silent", "/next"]);
}

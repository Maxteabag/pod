use std::sync::Mutex;

use axum::http::{Uri, header};

use super::*;
use crate::config::Config;
use crate::hub::Hub;
use crate::voice::Works;

/// The announcement of a waiting agent, a ring's opening line and a word of the Host's own are
/// made by one function: none of them may go around the organization.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_said_outside_a_turn_goes_around_the_organization() {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = asked.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let answers = axum::Router::new().fallback(move |uri: Uri| async move {
        heard.lock().unwrap().push(uri.path().to_string());
        ([(header::CONTENT_TYPE, "audio/mpeg")], "ID3 a clip")
    });
    let server = tokio::spawn(async move { axum::serve(listener, answers).await.unwrap() });

    let place = crate::unkept::at_the_port::place("outside-clips");
    let dir = std::env::temp_dir().join(format!("clarp-outside-clips-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let keys = dir.join("keys.toml");
    std::fs::write(
        &keys,
        "[tts]\nprovider = \"cartesia\"\n[cartesia]\napi_key = \"own\"\n",
    )
    .unwrap();
    let at = dir.to_str().unwrap();
    let args = ["--data", at, "--run", at, "--cwd", at].map(String::from);
    let mut config = Config::from_args(args.into_iter()).unwrap();
    config.speech_keys = Some(keys);
    config.cartesia_endpoint = format!("{origin}/own");
    config.gateway.enabled = true;
    config.gateway.base_url.clone_from(&origin);
    config.gateway.set_api_key("synthetic");
    let org = crate::org::Orgs::new();
    let mouth = crate::voice::mouth().1.with_org(org.clone()).run(Works {
        config: Arc::new(config),
        fleet: place.fleet.clone(),
        hub: Arc::new(Hub::new(0)),
        clock: place.clock.clone(),
    });
    let mike = AgentRecord {
        agent_id: "a1".into(),
        session: "mike".into(),
        persona: "Mike".into(),
        voice_id: r#"{"cartesia":"c-own"}"#.into(),
        ..AgentRecord::default()
    };
    // What was said of the three, and who was asked for it.
    let said = async || {
        let said = [
            mouth.herald_clip(&mike).await.is_some(),
            mouth.said_outside_a_turn(&mike, "A ring.").await.is_some(),
            mouth.announce(&mike, "A word.").await,
        ];
        (said, std::mem::take(&mut *asked.lock().unwrap()))
    };
    let policy = |local_only: bool| {
        serde_json::from_value::<crate::org::PolicyBundle>(json!({
            "org_id": "org", "revision": 1, "issued_at": 1, "user_id": "user",
            "effective_classification": "internal", "signature": "",
            "require_local_stt": local_only,
            "routing": { "managed_mode": true, "gateway_url": origin },
        }))
        .unwrap()
    };

    // Nobody but the owner decides: the owner's own provider speaks.
    assert_eq!(said().await, ([true; 3], vec!["/own".to_string(); 3]));
    // The organization allows no speech in the cloud: nobody is asked.
    org.host().set_verified(policy(true));
    assert_eq!(said().await, ([false; 3], Vec::new()));
    // It speaks itself: only it is asked.
    org.host().set_verified(policy(false));
    let own = "/v1/audio/speech".to_string();
    assert_eq!(said().await, ([true; 3], vec![own; 3]));

    server.abort();
    std::fs::remove_dir_all(dir).unwrap();
}

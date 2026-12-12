use super::*;
use clarp_core::form_events::{EventLog, directory};
use std::sync::Arc;

#[test]
fn a_peer_form_writes_only_its_own_journal_and_cannot_redirect_on_removal() {
    let root = std::env::temp_dir().join(format!("clarp-peer-forms-{}", uuid::Uuid::new_v4()));
    let mut app = Engine::new(
        Config {
            base_url: "http://127.0.0.1:1".into(),
            token: String::new(),
            settings: Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: Some(root.clone()),
        },
        || {},
    )
    .expect("engine");
    let info = |id: &str| {
        json!({"server_id":id, "capabilities":{"features":["html_form_events"]}})
            .as_object()
            .unwrap()
            .clone()
    };
    app.form_events_server_info(&info("primary"));
    let version = json!("one");
    let primary = app.form_event_origin();
    let (main_store, key) = app
        .open_owned_form_events("same", &version)
        .unwrap()
        .unwrap();
    let url = "http://127.0.0.1:2";
    let mut peer = app.peer_engine(url, "", "second");
    peer.form_events_server_info(&info("second"));
    assert!(!root.join("peers").exists());
    peer.attach_peer_form_events(&main_store);
    let secondary = peer.form_event_origin();
    app.peers.list.push(Peer {
        url: url.into(),
        label: "Second".into(),
        server_id: "second".into(),
        engine: Box::new(peer),
        handed_over: false,
        repair: None,
        settled: true,
    });
    app.peers.owners.insert("same".into(), "second".into());
    assert_eq!(
        app.form_owner_origin("same").as_deref(),
        Some(secondary.as_str())
    );
    let (other_store, other_key) = app
        .open_owned_form_events("same", &version)
        .unwrap()
        .unwrap();
    assert!(!Arc::ptr_eq(&main_store, &other_store));
    assert_eq!(key, other_key);
    let event_id = uuid::Uuid::new_v4().to_string();
    for (store, owner) in [(&main_store, &primary), (&other_store, &secondary)] {
        store
            .lock()
            .unwrap()
            .log(&key, &json!({"owner":owner}), &event_id, owner)
            .unwrap();
    }
    let other = directory(&root.join("peers"), &secondary, &Value::Null);
    for (dir, owner) in [(&root, &primary), (&other, &secondary)] {
        let log = EventLog::reopen(&dir.join(&key)).unwrap().unwrap();
        assert_eq!(log.origin(), Some(owner.as_str()));
        assert_eq!(log.pending(), 1);
    }
    app.peers.list.clear();
    assert!(app.form_owner_origin("same").is_none());
    assert!(app.open_owned_form_events("same", &version).is_err());
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}

//! A failed second process must leave the serving process's bootstrap intact.
use org_core::AppState;

#[test]
fn occupied_listener_cannot_rotate_an_unclaimed_orgs_bootstrap_token() {
    let dir = std::env::temp_dir().join(format!("org-bind-{}", uuid::Uuid::new_v4()));
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (state, _) = AppState::open(&dir, Some("Original"), Some("original-test-only")).unwrap();
    let hash = state.db.get_meta("bootstrap_token_hash").unwrap().unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
        .env_clear()
        .env("POD_ORG_BOOTSTRAP_TOKEN", "competing-test-only")
        .arg("serve")
        .arg("--data")
        .arg(&dir)
        .arg("--listen")
        .arg(socket.local_addr().unwrap().to_string())
        .args(["--org-name", "Replacement"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("failed to bind"));
    let after = state.db.get_meta("bootstrap_token_hash").unwrap().unwrap();
    assert!(hash == after);
    assert_eq!(state.db.get_meta("org_name").unwrap().unwrap(), "Original");
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

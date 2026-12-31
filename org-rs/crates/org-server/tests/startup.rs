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

/// Without it invitations would lead nowhere, and nobody would know why.
#[test]
fn an_address_that_cannot_be_its_own_keeps_the_server_from_starting() {
    let dir = std::env::temp_dir().join(format!("org-address-{}", uuid::Uuid::new_v4()));
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
        .env_clear()
        .env("POD_ORG_PUBLIC_URL", "http://org.example.test")
        .args(["serve", "--listen", "127.0.0.1:0", "--data"])
        .arg(&dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while server.try_wait().unwrap().is_none() && started.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let runs = server.try_wait().unwrap().is_none();
    let _ = server.kill();
    let result = server.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    assert!(!runs && !result.status.success());
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(said.contains("POD_ORG_PUBLIC_URL"), "{said}");
}

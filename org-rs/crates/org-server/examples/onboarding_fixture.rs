//! Local integration companion. No existing database, provider credentials,
//! public listener or switch weakening production outbound validation.
use org_core::AppState;
use serde_json::Value;
use std::{env, io::Write, net::SocketAddr};
use tokio::net::TcpListener;

fn local_origin(url: &str) -> bool {
    url.strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
        .and_then(|host| host.parse::<SocketAddr>().ok())
        .is_some_and(|addr| addr.ip().is_loopback() && addr.port() > 0)
}

fn verify_fixture() -> Result<(), &'static str> {
    if env::var_os("POD_ORG_LIVE_GEMINI").is_some() || env::var_os("POD_ORG_USAGE_TOKEN").is_some()
    {
        return Err("unexpected provider configuration");
    }
    for key in ["HOST_PROVISIONER_URL", "HOST_DEPROVISIONER_URL"] {
        if !env::var(key).is_ok_and(|value| local_origin(&value)) {
            return Err("expected loopback lifecycle hooks");
        }
    }
    if env::var("HOST_WAKE_URL").is_ok_and(|url| !local_origin(&url)) {
        return Err("expected loopback wake hook");
    }
    let raw = env::var("POD_ORG_GATEWAY").map_err(|_| "expected gateway configuration")?;
    let gateway: Value = serde_json::from_str(&raw).map_err(|_| "expected JSON")?;
    if gateway["mock_loopback"] != true {
        return Err("only local test providers are permitted");
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), &'static str> {
    verify_fixture()?;
    let bootstrap = env::var("POD_TEST_BOOTSTRAP").map_err(|_| "missing fixture bootstrap")?;
    if bootstrap.len() < 32 {
        return Err("expected a new random fixture credential");
    }
    // Exercise a real SQLite commit only in an isolated lab. Never let an
    // argument or environment variable identify an existing Org database.
    let (state, _) = if env::var("POD_TEST_EDGE_DISK").as_deref() == Ok("1") {
        let network = std::fs::read_dir("/sys/class/net").map_err(|_| "fixture network")?;
        if !network
            .into_iter()
            .all(|e| e.is_ok_and(|i| i.file_name() == "lo"))
            || std::path::Path::new("/var/run/docker.sock").exists()
        {
            return Err("disk exercise requires an isolated container");
        }
        let fresh = std::path::Path::new("/opt/edge").join(org_core::random_token_hex(16));
        std::fs::create_dir(&fresh).map_err(|_| "fresh fixture directory")?;
        AppState::open(&fresh, Some("Example"), Some(&bootstrap))
    } else {
        AppState::new_in_memory_with_bootstrap("Example", &bootstrap)
    }
    .map_err(|_| "fixture store")?;
    let state = state.with_test_loopback_outbound();
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|_| "bind")?;
    let app = org_server::try_build_app(state.clone()).map_err(|_| "initialize router")?;
    println!("http://{}", listener.local_addr().map_err(|_| "address")?);
    std::io::stdout().flush().map_err(|_| "publish address")?;
    tokio::select! {
        result = axum::serve(listener, app) => result.map_err(|_| "serve"),
        () = org_server::activity::run(state) => Err("activity manager ended"),
    }
}

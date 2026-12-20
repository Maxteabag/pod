//! Exercise the actual authenticated control loop and Slint event thread.
#[cfg(feature = "e2e")]
#[test]
fn desktop_control_over_two_simulated_hosts() {
    let status = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/client_control.py"))
        .arg(env!("CARGO_BIN_EXE_clarp-slint"))
        .status()
        .expect("run client_control.py");
    assert!(status.success(), "headless client control failed: {status}");
}

//! Also included by clarp-slint so the Desktop workflow runs the same audit.
#[test]
fn slint_command_coverage() {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../beauty-compiler/tests/commands.py");
    let result = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
        .arg(script)
        .output()
        .expect("run Desktop callback audit");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

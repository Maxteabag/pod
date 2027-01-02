//! A demand run is owned by the Host process that admitted it.
use super::*;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

#[test]
fn the_next_host_finishes_an_interrupted_check_and_reads_both_providers() {
    for signal in [Signal::SIGTERM, Signal::SIGKILL] {
        let place = Place::new("hotseat-restart");
        let tool = place.root.join("reader");
        program(
            &tool,
            r#"#!/bin/sh
here="$(dirname "$0")"
case "$1" in
list) ;;
codex)
  if mkdir "$here/reading" 2>/dev/null; then
    owner=$PPID
    while [ ! -f "$here/release" ] && kill -0 "$owner" 2>/dev/null; do sleep .05; done
  fi ;;
*) touch "$here/unexpected"; exit 2 ;;
esac
echo '{"accounts":[]}'
"#,
        );
        let start = || {
            place.start_with(
                "",
                &[
                    "--accounts",
                    "select",
                    "--seats-tool",
                    tool.to_str().unwrap(),
                    "--janitors-checked-every-ms",
                    "100",
                ],
            )
        };
        let mut host = start();
        host.post(
            "/agents",
            json!({"session":"scan","name":"scan","backend":"codex"}),
        );
        let job = host.post(
            "/janitors",
            json!({"session":"scan","template_id":"account-hotseat"}),
        );
        host.post(
            "/janitors/scan/enabled",
            json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
        );
        wait_for("the second provider's reading", || {
            place.root.join("reading").exists()
        });
        let path = "/janitors/scan/runs";
        let old = host.get(path)["runs"].clone();
        assert_eq!(old[0]["status"], "running");
        assert_eq!(old[1]["status"], "completed");
        let pid = Pid::from_raw(i32::try_from(host.process.id()).unwrap());
        kill(pid, signal).unwrap();
        if signal == Signal::SIGTERM {
            wait_for("the Host to drain the reading", || {
                host.heard
                    .lock()
                    .unwrap()
                    .contains("waiting for Hotseat reading")
            });
        }
        std::fs::write(place.root.join("release"), "").unwrap();
        assert_eq!(
            host.process.wait().unwrap().success(),
            signal == Signal::SIGTERM
        );
        drop(host);
        let host = start();
        wait_for("fresh checks without waiting for the expired claim", || {
            let answer = host.get(path);
            let rows = answer["runs"].as_array().unwrap();
            let fresh = |tool: &str| {
                rows.iter().any(|r| {
                    !old.as_array()
                        .unwrap()
                        .iter()
                        .any(|prior| prior["run_id"] == r["run_id"])
                        && r["configuration"]["context"]["summary"] == tool
                        && r["status"] == "completed"
                })
            };
            fresh("claude") && fresh("codex")
        });
        let answer = host.get(path);
        let rows = answer["runs"].as_array().unwrap();
        let prior = |n: usize| {
            rows.iter()
                .find(|r| r["run_id"] == old[n]["run_id"])
                .unwrap()
        };
        assert_eq!(prior(0)["status"], "cancelled");
        assert!(prior(0)["finished_at"].is_number());
        assert_eq!(prior(0)["demand_result"]["reason"], "host_restarted");
        assert_eq!(prior(1), &old[1]);
        assert!(!place.root.join("unexpected").exists());
    }
}

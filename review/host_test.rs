use super::codex_chat_lane::{Lanes, lane_agent, lane_place, noted};
use super::*;

#[test]
fn review_a_limit_during_the_scheduled_reading_still_switches() {
    let (place, world) = lane_place("seat-wake-review", "codex_lane_idle_minutes = 5\n");
    let world: Vec<_> = world
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let _lanes = Lanes(place.root.clone());
    let tool = place.root.join("seat-tool");
    program(
        &tool,
        r#"#!/bin/sh
here="$(dirname "$0")"
case "$1" in
list) echo '{"accounts":[]}' ;;
codex)
    if [ -f "$here/switched" ]; then
        echo '{"accounts":[{"alias":"backup","is_active":true,"usage":{"usable":true,"worst_used":0.1}}]}'
    else
        if [ "$2" = --json ]; then touch "$here/read"; sleep 4; fi
        echo '{"accounts":[{"alias":"current","is_active":true,"usage":{"usable":false,"worst_used":1.0}},{"alias":"backup","usage":{"worst_used":0.1}}]}'
    fi ;;
codex-account)
    [ "$3" = backup ] || exit 1
    touch "$here/switched" ;;
*) exit 2 ;;
esac
"#,
    );
    let host = place.start_in(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            tool.to_str().unwrap(),
            "--janitors-checked-every-ms",
            "100",
        ],
        &world,
    );
    let mark = |name: &str| std::fs::write(place.root.join(name), "").unwrap();
    mark("trace-login");
    for agent in ["peer", "limited"] {
        lane_agent(&host, &place, agent);
        host.send(agent, &format!("hold-{agent}"), agent);
    }
    wait_for("both turns in flight", || {
        ["peer", "limited"]
            .iter()
            .all(|s| place.root.join(format!("holding-{s}")).exists())
    });
    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_string();
    let job = host.post(
        "/janitors",
        json!({"session":scanner,"template_id":"account-hotseat"}),
    );
    host.post(
        &format!("/janitors/{scanner}/enabled"),
        json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
    );
    wait_for("the scheduled reading", || place.root.join("read").exists());
    std::fs::write(
        place.root.join("refuse-hold-limited"),
        "usage limit reached",
    )
    .unwrap();
    mark("release-limited");
    let began = Instant::now();
    while !place.root.join("switched").exists() && began.elapsed() < Duration::from_secs(25) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let runs = host.get(&format!("/janitors/{scanner}/runs?limit=5"))["runs"].clone();
    for run in runs.as_array().unwrap() {
        println!("REVIEW run {} {} {}", run["status"], run["activity_summary"], run["error"]);
    }
    println!("REVIEW switched {} after {:?}", place.root.join("switched").exists(), began.elapsed());
    mark("release-peer");
    assert!(place.root.join("switched").exists(), "the scheduled check did not switch");
}

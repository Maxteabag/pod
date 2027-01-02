use super::codex_chat_lane::{Lanes, lane_agent, lane_place, noted};
use super::*;

#[test]
fn switched_codex_turns_resume_on_their_own_threads_without_a_selector() {
    let (place, world) = lane_place("seat-wake", "codex_lane_idle_minutes = 5\n");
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
        # Keep the scheduled reading open while the limit starts recovery.
        if [ "$2" = --json ] && [ ! -f "$here/read" ]; then
            touch "$here/read"
            while [ ! -f "$here/finish-read" ]; do kill -0 "$PPID" || exit 1; sleep 0.05; done
        fi
        echo '{"accounts":[{"alias":"current","is_active":true,"usage":{"usable":false,"worst_used":1.0,"windows":[{"label":"codex primary weekly","used":1.0}]}},{"alias":"backup","usage":{"worst_used":0.1}}]}'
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
    wait_for("the account limit during the reading", || {
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| {
                matches!(a["session"].as_str(), Some("limited" | "peer"))
                    && a["live_activity"]["state"] == "limited"
            })
            .count()
            == 2
    });
    mark("finish-read");
    wait_for("the switch after the turns stop", || {
        place.root.join("switched").exists()
    });
    mark("release-peer");
    wait_for("both original turns to finish", || {
        host.state("limited") == "done" && host.state("peer") == "done"
    });
    let attempts = noted(&place, "attempts");
    for agent in ["peer", "limited"] {
        let word = format!("hold-{agent}");
        let threads: Vec<_> = attempts
            .lines()
            .filter(|l| l.starts_with(&word))
            .map(|l| l.split_whitespace().nth(1).unwrap())
            .collect();
        assert_eq!(threads.len(), 2, "{attempts}");
        assert_eq!(threads[0], threads[1]);
        assert_eq!(
            noted(&place, "answered")
                .lines()
                .filter(|l| *l == word)
                .count(),
            1
        );
    }
}

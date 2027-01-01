//! A refusal from an older login must not stop the other lane.
use super::codex_chat_lane::{Lanes, lane_agent, lane_place, noted};
use super::*;

fn login(place: &Place, member: &str, generation: u8) {
    let path = sealed::home(&place.root).join(".codex");
    std::fs::create_dir_all(&path).unwrap();
    // The second membership needs renewal when Codex first runs on it.
    let expires = if member == "second" {
        1
    } else {
        4102444800_i64
    };
    let claims = json!({"sub":member,"exp":expires,"iat":generation,
        "https://api.openai.com/auth":{"chatgpt_user_id":member,"chatgpt_account_id":"workspace"}});
    let data = clarp_kernel::python::b64encode(claims.to_string().as_bytes());
    let jwt = format!(
        "header.{}.signature",
        data.trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_")
    );
    let body = json!({"auth_mode":"chatgpt","tokens":{
        "id_token":jwt,"access_token":jwt,"refresh_token":format!("synthetic-{generation}"),
        "account_id":"workspace"},"last_refresh":format!("2026-01-01T00:00:0{generation}Z")});
    std::fs::write(path.join("auth.json"), body.to_string()).unwrap();
}

#[test]
fn a_refusal_from_a_previous_login_retries_only_its_own_thread() {
    let (place, world) = lane_place("login-recovery", "codex_lane_idle_minutes = 5\n");
    let world: Vec<_> = world
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let _lanes = Lanes(place.root.clone());
    login(&place, "first", 1);
    std::fs::write(place.root.join("trace-login"), "").unwrap();
    let host = place.start_in(
        "",
        &["--accounts", "select", "--seats-tool", "/bin/false"],
        &world,
    );
    lane_agent(&host, &place, "peer");
    lane_agent(&host, &place, "retry");
    host.send("peer", "hold-peer", "peer");
    wait_for("peer in flight", || {
        place.root.join("holding-peer").exists()
    });

    let refusals = [
        (
            "first",
            "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again.",
        ),
        ("second", "Account credentials changed during refresh."),
        (
            "first",
            "Fatal error: application network policy is unavailable",
        ),
        (
            "second",
            "Your access token could not be refreshed because you have since logged out or signed in to another account. Please sign in again.",
        ),
    ];
    for (i, (member, reason)) in refusals.into_iter().enumerate() {
        let word = format!("hold-case{i}");
        std::fs::write(place.root.join(format!("refuse-{word}")), reason).unwrap();
        host.send("retry", &word, &word);
        wait_for("the old login to start the attempt", || {
            place.root.join(format!("holding-case{i}")).exists()
        });
        let release = place.root.join(format!("release-case{i}"));
        if i == 0 {
            std::fs::write(release, "").unwrap();
            wait_for("the losing lane to wait for the write", || {
                host.get("/agents/snapshot")["agents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|agent| {
                        agent["session"] == "retry" && agent["live_activity"]["state"] == "limited"
                    })
            });
            login(&place, member, i as u8 + 2);
        } else {
            login(&place, member, i as u8 + 2);
            std::fs::write(release, "").unwrap();
        }
        wait_for("the same turn to answer", || {
            assert!(noted(&place, "interrupts").is_empty(), "{reason}");
            host.state("retry") == "done" && noted(&place, "answered").lines().any(|s| s == word)
        });
    }
    std::fs::write(place.root.join("release-peer"), "").unwrap();
    wait_for("the peer to finish normally", || {
        host.state("peer") == "done"
    });
    let attempts = noted(&place, "attempts");
    let threads: Vec<_> = attempts
        .lines()
        .filter(|s| s.starts_with("hold-case"))
        .map(|line| line.split_whitespace().nth(1).unwrap())
        .collect();
    assert_eq!(threads.len(), refusals.len() * 2, "{attempts}");
    assert!(threads.iter().all(|t| *t == threads[0]), "{attempts}");
    assert_eq!(attempts.matches("hold-peer ").count(), 1);
    assert!(noted(&place, "interrupts").is_empty());
}

#[test]
fn the_same_error_with_no_new_login_still_ends_the_turn() {
    let (place, world) = lane_place("login-unchanged", "codex_lane_idle_minutes = 5\n");
    let _lanes = Lanes(place.root.clone());
    login(&place, "first", 1);
    let host = super::codex_chat_lane::start_lane_host(&place, &world);
    lane_agent(&host, &place, "retry");
    std::fs::write(
        place.root.join("refuse-hold-once"),
        "Account credentials changed during refresh.",
    )
    .unwrap();
    host.send("retry", "hold-once", "once");
    wait_for("the attempt to start", || {
        place.root.join("holding-once").exists()
    });
    std::fs::write(place.root.join("release-once"), "").unwrap();
    wait_for("the refusal to stand", || {
        host.state("retry") == "interrupted"
    });
    assert_eq!(noted(&place, "turns"), "hold-once\n");
}

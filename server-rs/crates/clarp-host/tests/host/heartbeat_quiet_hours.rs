//! The owner's quiet hours (`CLAUDE_PWA_HEARTBEAT_ACTIVE_HOURS`): no agent is given a heartbeat
//! in them, and what an agent's profile says of its next one agrees.

use super::*;

#[test]
fn no_agent_is_given_a_heartbeat_in_the_owners_quiet_hours() {
    let place = Place::new("heartbeat-quiet");
    let fast = ["--heartbeats-checked-every-ms", "200"];
    // A span that ends where it begins has no active hour, whatever the time is now.
    let quiet = [("CLAUDE_PWA_HEARTBEAT_ACTIVE_HOURS", "09:00-09:00")];
    let host = place.start_in("", &fast, &quiet);
    let echo = host.new_agent("Echo");
    let given = |host: &Host| {
        let rows = host.turns(&echo).into_iter();
        rows.filter(|row| row["origin"] == "heartbeat").count()
    };
    host.post(
        "/agent-heartbeat",
        json!({ "session": echo, "heartbeat_enabled": true }),
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(given(&host), 0, "a heartbeat in the quiet hours");
    let shown = host.get(&format!("/agent-heartbeat/status?session={echo}"));
    assert_eq!(shown["schedule"]["enabled"], true, "{shown}");
    assert_eq!(
        shown["schedule"]["next_heartbeat_at"],
        Value::Null,
        "{shown}"
    );
    drop(host);

    // Without quiet hours the same agent is due at once.
    let host = place.start_with("", &fast);
    wait_for("the heartbeat", || given(&host) > 0);
}

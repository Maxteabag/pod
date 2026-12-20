use super::*;
use crate::edge::FEATURES;

#[test]
fn client_control_routes_are_classified_and_advertised() {
    assert!(FEATURES.contains(&("client_control", 273)));
    for path in [
        "devices",
        "devices/{device_id}/state",
        "schema",
        "devices/{device_id}/pending",
        "commands/{command_id}",
        "history",
        "presets",
    ] {
        assert_eq!(
            clarp_privacy::class_of(&format!("/client-control/{path}")),
            Some(clarp_privacy::Class::NoWords)
        );
    }
    assert!(!clarp_privacy::reads_about("pod-app", "get"));
}

#[test]
fn device_presence_is_based_on_host_time() {
    let d = Device {
        revision: 1,
        last_seen_ms: 200,
        state: json!({"updated_at_ms":500_000}),
    };
    assert!(d.online(201));
    assert!(!d.online(90_200));
    assert_eq!(d.view(90_200)["last_seen_ms"], 200);
}

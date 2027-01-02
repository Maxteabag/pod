use super::*;
use crate::edge::FEATURES;

#[test]
fn client_control_routes_are_classified_and_advertised() {
    assert!(FEATURES.contains(&("client_control", 274)));
    assert!(FEATURES.contains(&("client_control_v2", 275)));
    assert!(FEATURES.contains(&("client_control_android", 297)));
    assert!(FEATURES.contains(&("client_control_state_delta", 344)));
    for path in [
        "devices",
        "devices/{device_id}/state",
        "devices/{device_id}/commands",
        "devices/{device_id}/ui",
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
        paired_by_agent: false,
        reported: true,
        sign_in: None,
        revision: 1,
        last_seen_ms: 200,
        state: json!({"updated_at_ms":500_000}),
    };
    assert!(d.online(201));
    assert!(!d.online(90_200));
    assert_eq!(d.view(90_200)["last_seen_ms"], 200);
}

#[test]
fn catalog_is_device_local_and_availability_is_advisory() {
    let legacy = json!({"supported_actions":["extension.old"]});
    assert!(schema::valid_extensions(&legacy));
    assert!(schema::accepts(&legacy, "extension.old", false));
    assert!(schema::accepts(&legacy, "state.refresh", false));
    assert!(!schema::accepts(&legacy, "future", true));
    let mut state = json!({"commands":[{"id":"custom","category":"panel","description":"Toggle",
        "params_schema":{},"available":false,"disabled_reason":"Draft open"}]});
    assert!(schema::valid_extensions(&state));
    assert!(schema::accepts(&state, "custom", false));
    assert!(!schema::accepts(&state, "future", false));
    assert!(schema::accepts(&state, "future", true));
    assert!(schema::accepts(
        &json!({"features":["client_control_v2"]}),
        "future",
        true
    ));
    state["commands"][0]["id"] = json!(" ");
    assert!(!schema::valid_extensions(&state));
    assert!(!schema::valid_extensions(
        &json!({"ui":{"route":"chats","visible_tabs":"wrong"}})
    ));
}

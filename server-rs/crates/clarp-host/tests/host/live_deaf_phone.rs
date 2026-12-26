//! A live call whose phone takes nothing more of it: one file a piece, declared in `host.rs`.

use super::*;

/// A phone that left the network, or was put to sleep, does not say so: it no longer takes what
/// its socket brings. The call waited for it for ever, and the phone, back again, was told that
/// it already held a call.
#[test]
fn a_phone_that_takes_nothing_more_of_its_call_can_make_another() {
    const LIVE: &str = "agent_live_v1";
    let place = Place::new("live-deaf-phone");
    let voice = stand_in_live_voice();
    let world = [
        ("CLARP_LIVE_ENDPOINT", voice.address.as_str()),
        ("OPENAI_API_KEY", "a-key-of-the-test"),
    ];
    let host = place.start_in("test-only", &["--phone-idle-ms", "2000"], &world);
    let theo = host.new_agent("Theo");
    let agents = host.get("/agents/snapshot")["agents"].clone();
    let theo_id = agents[0]["agent_id"].as_str().unwrap().to_string();
    let calls = json!({ "user_call_default": "live", "user_call_opening": "Hei." });
    live_profile(&place, "theo", &theo, calls);
    let (phone, _) = pair(&host, "Phone", "full");
    let token = json!({ "token": "a1".repeat(32), "supported_conversation_modes": [LIVE] });
    let left = host.ask_as(&phone, "POST", "/calls/ring/voip-token", Some(&token));
    assert_eq!(left.0, 200, "{}", left.1);
    let call = json!({ "agent": theo_id, "request_id": "call-1", "client_nonce": "nonce-1" });
    let (status, called) = host.ask_as(&phone, "POST", "/calls/live", Some(&call));
    assert_eq!(status, 200, "{called}");
    let mut door = live_socket(&host, &phone);
    under_way(&mut door, &called["live"]);

    // The voice speaks without end, and the phone reads no more of it.
    let sound = clarp_kernel::python::b64encode(&[9u8; 960]);
    says(
        &mut door,
        &json!({ "type": "session.input_audio.append", "audio": sound }),
    );
    // Its place for a call is free again, with its old socket still open.
    let again = live_socket(&host, &phone);
    drop((again, door));
}

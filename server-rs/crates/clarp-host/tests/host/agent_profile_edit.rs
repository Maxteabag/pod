//! An agent's own profile is edited: its name, its way of speaking and its picture change for
//! that agent alone, and a contact whose name is not saved is never answered as saved.

use super::*;

const JPEG: &[u8] = b"\xff\xd8\xff\xe0 a made-up picture";

fn row(host: &Host, session: &str) -> Value {
    let snapshot = host.get("/agents/snapshot");
    let mut rows = snapshot["agents"].as_array().unwrap().iter();
    rows.find(|row| row["session"] == session).unwrap().clone()
}

fn profile(host: &Host, session: &str) -> Value {
    host.get(&format!("/agent-profile?session={session}"))
}

#[test]
fn an_agents_own_profile_changes_and_another_of_the_same_contact_keeps_its_own() {
    let place = Place::new("agent-profile-edit");
    let host = place.start_with_token("secret");
    persona_edit::persona(&host, "Scout", "Scout speaks plainly.");
    let first = host.post("/agents", json!({"name": "Scout", "backend": "scripted"}));
    let first = first["session"].as_str().unwrap().to_owned();
    host.post(
        "/agent-rename",
        json!({"session": first, "name": "Pathfinder"}),
    );
    let second = host.post("/agents", json!({"name": "Scout", "backend": "scripted"}));
    let second = second["session"].as_str().unwrap().to_owned();
    let (other, contacts) = (
        row(&host, &second),
        host.get("/agents/snapshot")["personas"].clone(),
    );

    let held = profile(&host, &first);
    assert_eq!(held["name"], "Pathfinder");
    assert_eq!(held["personality"], "Scout speaks plainly.");

    let picture = clarp_kernel::python::b64encode(JPEG);
    let saved = host.post(
        "/agent-profile",
        json!({"session": first, "personality": " Speaks in rhyme. ", "avatar_base64": picture}),
    );
    assert_eq!(saved["personality"], "Speaks in rhyme.");
    let face = saved["avatar_url"].as_str().unwrap().to_owned();
    assert!(face.starts_with("/avatars/"), "{saved}");
    assert_eq!(fetch(&host, "secret", "GET", &face, &[], b"").body, JPEG);
    let gallery = host.get(&format!("/agent-portraits?session={first}"));
    assert_eq!(gallery["portraits"][0]["role"], "primary", "{gallery}");

    // What is left out stays, and the other agent and the contact are as they were.
    let saved = host.post(
        "/agent-profile",
        json!({"session": first, "personality": "Brief."}),
    );
    assert_eq!(saved["avatar_url"], json!(face));
    assert_eq!(row(&host, &second), other);
    assert_eq!(
        profile(&host, &second)["personality"],
        "Scout speaks plainly."
    );
    assert_eq!(host.get("/agents/snapshot")["personas"], contacts);

    host.kill();
    let host = place.start_with_token("secret");
    let kept = profile(&host, &first);
    assert_eq!(
        (&kept["name"], &kept["personality"], &kept["avatar_url"]),
        (&json!("Pathfinder"), &json!("Brief."), &json!(face))
    );
}

#[test]
fn a_profile_that_cannot_be_saved_is_refused_whole() {
    let place = Place::new("agent-profile-refused");
    let host = place.start_with_token("secret");
    let session = host.new_agent("Scout");
    let before = profile(&host, &session);
    let long = "x".repeat(clarp_kernel::personas::PERSONALITY_MOST + 1);
    let text = clarp_kernel::python::b64encode(b"no picture at all");
    for (body, status) in [
        (json!({"personality": "New."}), 400),
        (json!({"session": "nobody", "personality": "New."}), 404),
        (json!({"session": session}), 400),
        (json!({"session": session, "personality": 7}), 400),
        (json!({"session": session, "personality": long}), 400),
        (
            json!({"session": session, "personality": "New.", "avatar_base64": "?"}),
            400,
        ),
        (
            json!({"session": session, "personality": "New.", "avatar_base64": text}),
            400,
        ),
    ] {
        let (answered, why) = host.ask("POST", "/agent-profile", Some(&body));
        assert_eq!(answered, status, "{why}");
        assert!(why["error"].is_string(), "{why}");
    }
    assert_eq!(profile(&host, &session), before);
    assert_eq!(
        host.ask("GET", "/agent-profile?session=nobody", None).0,
        404
    );
}

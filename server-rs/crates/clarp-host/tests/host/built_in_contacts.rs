//! The Host's tests of the owner's own version of a built-in contact, and of the way back to the
//! original: one file a piece, declared in `host.rs`.

use super::*;

fn contact(host: &Host) -> Value {
    let snapshot = host.get("/agents/snapshot");
    let mut all = snapshot["personas"].as_array().unwrap().iter();
    let found = all.find(|persona| persona["id"] == "builtin-rachel");
    found.unwrap().clone()
}

fn row(host: &Host, session: &str) -> Value {
    host.get(&format!("/agent-profile?session={session}"))
}

#[test]
fn a_built_in_contact_is_changed_for_agents_to_come_and_can_be_the_original_again() {
    let place = Place::new("built-in-contacts");
    let root = place.root.join("static");
    let face = b"\x89PNG\r\n\x1a\n the face shipped for a name";
    std::fs::create_dir_all(root.join("avatars")).unwrap();
    std::fs::write(root.join("avatars/rachel.png"), face).unwrap();
    let statics = ["--static", root.to_str().unwrap()];
    let host = place.start_with("", &statics);
    let original = contact(&host);
    assert_eq!(original["original_name"], Value::Null);
    let agent = |host: &Host, name: &str| {
        let asked = json!({ "name": name, "backend": "scripted" });
        host.post("/agents", asked)["session"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = agent(&host, "Rachel");
    let was = row(&host, &first);

    let voice = r#"{"cartesia":"a-voice-of-the-test"}"#;
    let change = json!({
        "original_name": "Rachel", "name": "Ragna", "voice_id": voice, "avatar_symbol": "",
        "personality": "Speaks briefly.",
    });
    let changed = host.post("/personas/update", change)["persona"].clone();
    assert_eq!(contact(&host), changed, "the answer is what is kept");
    assert_eq!(changed["name"], "Ragna");
    assert_eq!(changed["personality"], "Speaks briefly.");
    assert_eq!(changed["original_name"], "Rachel");
    let voices: Value = serde_json::from_str(changed["voice_id"].as_str().unwrap()).unwrap();
    assert_eq!(voices["cartesia"], "a-voice-of-the-test");
    assert_eq!(changed["tier"], original["tier"]);
    let worn = changed["avatar_url"].as_str().unwrap();
    assert_eq!(fetch(&host, "", "GET", worn, &[], b"").body, face);

    // The agent that was there is as it was; one made now is the owner's version, face and all.
    assert_eq!(row(&host, &first), was);
    let second = agent(&host, "Ragna");
    let now = row(&host, &second);
    assert_eq!(now["personality"], "Speaks briefly.");
    assert_eq!(now["voice_id"], changed["voice_id"]);
    let worn = now["avatar_url"].as_str().unwrap();
    assert_eq!(fetch(&host, "", "GET", worn, &[], b"").body, face);

    host.kill();
    let host = place.start_with("", &statics);
    assert_eq!(contact(&host), changed, "kept through a restart");

    // What an app sends back as it read it changes nothing.
    let mut same = changed.clone();
    same["original_name"] = json!("Ragna");
    assert_eq!(host.post("/personas/update", same)["persona"], changed);

    // The way back is closed only while another contact has the name.
    let restore =
        |name: &str| host.ask("POST", "/personas/restore", Some(&json!({ "name": name })));
    host.ask("POST", "/personas", Some(&json!({ "name": "Rachel" })));
    let (status, why) = restore("Ragna");
    assert_eq!(
        (status, &why["error"]),
        (409, &json!("Rachel already exists."))
    );
    assert_eq!(restore("Rachel").0, 409, "that one is the owner's own");
    assert_eq!(contact(&host), changed);
    let other = json!({
        "original_name": "Rachel", "name": "Somebody", "voice_id": "", "avatar_symbol": "",
        "personality": "",
    });
    host.post("/personas/update", other);
    let (status, restored) = restore("Ragna");
    assert_eq!((status, &restored["persona"]), (200, &original));
    assert_eq!(contact(&host), original);
    assert_eq!(row(&host, &first), was);
    assert_eq!(row(&host, &second), now, "its face is its own by now");

    // An agent of the original's name has the look of the owner's version, and then the original's.
    let look = json!({
        "original_name": "Rachel", "name": "", "voice_id": "", "avatar_symbol": "star",
        "personality": "",
    });
    host.post("/personas/update", look);
    let symbol = |host: &Host| {
        let snapshot = host.get("/agents/snapshot");
        let mut agents = snapshot["agents"].as_array().unwrap().iter();
        let found = agents.find(|agent| agent["session"] == first.as_str());
        found.unwrap()["avatar_symbol"].clone()
    };
    assert_eq!(symbol(&host), "star");
    assert_eq!(restore("Rachel").0, 200);
    assert_eq!(symbol(&host), "");

    host.kill();
    let host = place.start_with("", &statics);
    assert_eq!(contact(&host), original);
}

#[test]
fn a_version_handed_over_by_an_app_never_replaces_one_that_is_there() {
    let place = Place::new("built-in-handed-over");
    let host = place.start();
    let hand_over = |name: &str, words: &str| {
        let asked = json!({
            "original_name": "Rachel", "name": name, "voice_id": "", "avatar_symbol": "",
            "personality": words, "only_original": true,
        });
        host.ask("POST", "/personas/update", Some(&asked))
    };
    let (status, taken) = hand_over("Rachel", "From the phone.");
    assert_eq!(status, 200, "{taken}");
    assert_eq!(contact(&host), taken["persona"]);
    assert_eq!(taken["persona"]["personality"], "From the phone.");

    // Its name is the same, so only the Host can tell that it is changed.
    assert_eq!(hand_over("Rachel", "From another phone.").0, 409);
    assert_eq!(contact(&host), taken["persona"]);

    // Nor does it go to the owner's own contact that has the name by now.
    let other = json!({
        "original_name": "Rachel", "name": "Ragna", "voice_id": "", "avatar_symbol": "",
        "personality": "",
    });
    let changed = host.post("/personas/update", other)["persona"].clone();
    let own = json!({ "name": "Rachel", "personality": "My own.", "generate_avatar": false });
    host.ask("POST", "/personas", Some(&own));
    assert_eq!(hand_over("Rachel", "From the phone.").0, 409);
    assert_eq!(contact(&host), changed);
    let snapshot = host.get("/agents/snapshot");
    let mut all = snapshot["personas"].as_array().unwrap().iter();
    let own = all.find(|persona| persona["name"] == "Rachel").unwrap();
    assert_eq!(own["personality"], "My own.");
}

#[test]
fn a_version_that_an_app_has_not_seen_is_neither_replaced_nor_taken_back() {
    let place = Place::new("built-in-seen");
    let host = place.start();
    let save = |name: &str, words: &str, seen: &Value| {
        let asked = json!({
            "original_name": name, "name": name, "voice_id": "", "avatar_symbol": "",
            "personality": words, "if_revision": seen,
        });
        host.ask("POST", "/personas/update", Some(&asked))
    };
    let restore = |name: &str, seen: &Value| {
        let asked = json!({ "name": name, "if_revision": seen });
        host.ask("POST", "/personas/restore", Some(&asked))
    };
    let original = contact(&host);
    assert_eq!(original["revision"], Value::Null, "told of a changed one");
    let first = save("Rachel", "First.", &Value::Null).1["persona"].clone();
    let seen = first["revision"].clone();
    assert!(!seen.as_str().unwrap().is_empty());

    // Who has seen what is there may change it, and what is there is another from then on.
    let (status, second) = save("Rachel", "Second.", &seen);
    assert_eq!(status, 200, "{second}");
    let second = second["persona"].clone();
    assert_ne!(second["revision"], seen);
    let (status, why) = save("Rachel", "Third.", &seen);
    assert_eq!(status, 409, "{why}");
    assert_eq!(restore("Rachel", &seen).0, 409);
    assert_eq!(contact(&host), second);

    // The same content is the same version, whatever was there between.
    save("Rachel", "First.", &second["revision"]);
    assert_eq!(contact(&host), first);
    assert_eq!(restore("Rachel", &seen).0, 200);
    assert_eq!(contact(&host), original);
    assert_eq!(save("Rachel", "Late.", &seen).0, 409, "it was taken back");

    // Nor does it go to the owner's own contact that has the name by now.
    let other = json!({
        "original_name": "Rachel", "name": "Ragna", "voice_id": "", "avatar_symbol": "",
        "personality": "",
    });
    host.post("/personas/update", other);
    let own = json!({ "name": "Rachel", "personality": "My own.", "generate_avatar": false });
    host.ask("POST", "/personas", Some(&own));
    assert_eq!(save("Rachel", "First.", &seen).0, 409);
}

#[test]
fn a_janitors_contact_under_another_name_is_still_given_to_nobody_who_named_none() {
    let place = Place::new("built-in-janitor");
    let host = place.start();
    let change = json!({
        "original_name": "Janitor", "name": "Aaron", "voice_id": "", "avatar_symbol": "",
        "personality": "",
    });
    host.post("/personas/update", change);
    for backend in ["codex", "scripted"] {
        let made = host.post(
            "/agents",
            json!({ "name": format!("On {backend}"), "backend": backend }),
        );
        let asked = json!({ "session": made["session"], "mode": "options" });
        let offered = host.post("/agent-assign", asked);
        let names = offered["contacts"].as_array().unwrap();
        assert!(
            names.iter().all(|contact| contact["name"] != "Aaron"),
            "{offered}"
        );
    }
}

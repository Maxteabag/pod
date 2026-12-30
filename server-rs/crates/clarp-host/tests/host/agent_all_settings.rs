//! The last settings and actions of the owner's that an agent does in its own name (feature
//! `agent_all_settings`): act on an intention, switch a Live Agent, change what another agent
//! made, choose managed speech, and say whether coordination is shown.

use super::agent_capabilities::{Scene, scene, scene_started};
use super::agent_in_charge::{logged, needs_a_turn};
use super::*;

/// Every module on, Intentions among them.
const ALL: [&str; 2] = ["--modules-preset", "full"];

fn coordination(at: &Scene, session: &str) -> (Value, Value) {
    let row = at.row(session);
    (
        row["coordination_visibility"].clone(),
        row["coordination_override"].clone(),
    )
}

#[test]
fn an_agent_shows_and_hides_the_messages_between_agents() {
    let place = Place::new("agent-coordination");
    let at = scene(&place);
    let said = |args: &[&str]| {
        let mut line = vec!["pod-admin", "coordination"];
        line.extend(args);
        at.said(&place, &line)
    };
    assert_eq!(said(&["show"])["coordination_visibility"], "hide");
    assert_eq!(said(&["set", "show"])["coordination_visibility"], "show");
    assert_eq!(
        at.host.get("/coordination-settings")["coordination_visibility"],
        "show"
    );
    let one = ["--session", &at.open];
    said(&[&["set", "hide"], &one[..]].concat());
    assert_eq!(coordination(&at, &at.open), (json!("hide"), json!("hide")));
    assert_eq!(
        said(&[&["show"], &one[..]].concat()),
        json!({
            "session": at.open,
            "coordination_visibility": "hide",
            "coordination_override": "hide",
        })
    );
    said(&[&["set", "default"], &one[..]].concat());
    assert_eq!(coordination(&at, &at.open), (json!("show"), Value::Null));
    let (code, _, err) = at.tool(&place, &["pod-admin", "coordination", "set", "default"]);
    assert_eq!(code, 2);
    assert!(err.contains("--session"), "{err}");
    let line = "clarp-host: agent request: coordination visibility change (agent=";
    assert!(at.host.heard.lock().unwrap().contains(line));

    // A private agent's chat is its own and the owner's to change.
    let (private, turn) = at.private(&place);
    let hide = json!({ "session": private, "visibility": "hide" });
    let (status, refused) = at.ask("POST", "/agent-coordination", &hide);
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "bound_conversation");
    assert_eq!(coordination(&at, &private).1, Value::Null);
    let (status, _) = at.from(&turn, "POST", "/agent-coordination", &hide);
    assert_eq!(status, 200);
    assert_eq!(
        at.host.ask("POST", "/agent-coordination", Some(&hide)).0,
        200
    );
}

#[test]
fn an_agent_acts_on_an_intention_in_its_own_name() {
    let place = Place::new("agent-intentions");
    let at = scene_started(&place, &ALL, &[]);
    let other = at.host.new_agent("Other");
    let route = "/intentions/ship/action";
    let item =
        json!({ "title": "Ship", "source_prompts": ["Ship the build"], "status": "blocked" });
    assert_eq!(at.host.ask("PUT", "/intentions/ship", Some(&item)).0, 200);
    needs_a_turn(&at, "POST", route, &json!({ "action": "done" }));
    assert_eq!(at.host.get("/intentions/ship")["status"], "blocked");

    // The follow-up is a message of the agent's, and not the user's word.
    let resume = json!({ "action": "resume", "target_session": other });
    let answer = at.done("POST", route, &resume);
    assert_eq!(answer["dispatched_session"], other, "{answer}");
    let follow_up = || {
        let rows = at.host.turns(&other).into_iter();
        rows.into_iter().find(|row| {
            let text = row["text"].as_str().unwrap_or_default();
            text.contains("[From Intentions]")
        })
    };
    wait_for("the follow-up", || follow_up().is_some());
    let row = follow_up().unwrap();
    assert_eq!(row["origin"], "agent", "{row}");
    assert_eq!(row["sender_name"], "Open", "{row}");

    let by = format!("agent:{}", at.open);
    for (action, status, note) in [
        ("done", "done", format!("Marked done by {by}")),
        ("dismiss", "closed", format!("Dismissed by {by}")),
    ] {
        at.done("POST", route, &json!({ "action": action }));
        let kept = at.host.get("/intentions/ship");
        assert_eq!(kept["status"], status);
        let last = kept["status_history"].as_array().unwrap().last().unwrap();
        assert_eq!(last["actor"], by, "{last}");
        assert_eq!(last["note"], note);
    }
    logged(&at, "act on an intention");

    // What a private agent is to do is no other agent's to settle.
    let (private, _) = at.private(&place);
    let item = json!({ "title": "Hidden", "status": "active", "owner_session": private });
    assert_eq!(at.host.ask("PUT", "/intentions/hidden", Some(&item)).0, 200);
    let (status, refused) = at.ask(
        "POST",
        "/intentions/hidden/action",
        &json!({ "action": "done" }),
    );
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "bound_conversation");
    assert_eq!(at.host.get("/intentions/hidden")["status"], "active");
}

#[test]
fn an_agent_changes_what_another_made_unless_one_of_them_is_private() {
    let place = Place::new("agent-artifacts");
    let at = scene(&place);
    let maker = at.host.new_agent("Maker");
    super::audio_playback_progress::published(&at.host, &maker);
    let renamed = json!({ "title": "Renamed" });
    let book = "/artifacts/book";
    needs_a_turn(&at, "PATCH", book, &renamed);
    at.done("PATCH", book, &renamed);
    assert_eq!(at.host.get(book)["artifact"]["title"], "Renamed");
    logged(&at, &format!("change an artifact of {maker}"));

    let (private, turn) = at.private(&place);
    let card = |session: &str, id: &str| {
        json!({ "type": "native_ui", "artifact_id": id, "title": "Card", "session": session,
            "payload": { "blocks": [{ "type": "card", "body": "Live" }], "data": { "x": 1 } } })
    };
    let made = |body: Value| at.host.ask("POST", "/artifacts", Some(&body)).0;
    assert_eq!(made(card(&private, "hidden-card")), 201);
    assert_eq!(made(card(&maker, "open-card")), 201);
    let change = json!({ "data": { "x": 2 } });
    at.done("PATCH", "/artifacts/open-card", &change);
    let refused = |(status, said): (u16, Value)| {
        assert_eq!(status, 403, "{said}");
        assert_eq!(said["error"], "bound_conversation");
    };
    refused(at.ask("PATCH", "/artifacts/hidden-card", &change));
    // Nor does a private agent write where others read.
    refused(at.from(&turn, "PATCH", "/artifacts/open-card", &change));
    refused(at.from(&turn, "PATCH", book, &renamed));
    let (status, _) = at.from(&turn, "PATCH", "/artifacts/hidden-card", &change);
    assert_eq!(status, 200);
}

#[test]
fn an_agent_may_choose_managed_speech() {
    let place = Place::new("agent-managed-speech");
    let at = scene(&place);
    let chosen = json!({ "provider": clarp_kernel::voice_profile::CENTRAL });
    needs_a_turn(&at, "POST", "/tts/providers", &chosen);
    // It is told what the owner is: nothing is connected on this Host.
    let (status, said) = at.ask("POST", "/tts/providers", &chosen);
    assert_eq!(status, 409, "{said}");
    assert_eq!(said["error"], "audio_central_not_connected");
    assert_eq!(
        at.host.ask("POST", "/tts/providers", Some(&chosen)),
        (status, said)
    );
    logged(&at, "choose or hear managed speech");
}

#[test]
fn where_an_organization_manages_the_host_these_stay_the_owners() {
    let place = Place::new("agent-all-managed");
    let at = scene_started(&place, &ALL, &[("POD_HOST_MODE", "managed")]);
    let maker = at.host.new_agent("Maker");
    super::audio_playback_progress::published(&at.host, &maker);
    let item = json!({ "title": "Ship", "status": "blocked" });
    assert_eq!(at.host.ask("PUT", "/intentions/ship", Some(&item)).0, 200);
    let speech = json!({ "provider": clarp_kernel::voice_profile::CENTRAL });
    for (method, path, body) in [
        (
            "POST",
            "/intentions/ship/action",
            json!({ "action": "done" }),
        ),
        ("PATCH", "/artifacts/book", json!({ "title": "Renamed" })),
        ("POST", "/tts/providers", speech),
        (
            "PUT",
            "/recordings/sessions/any/live-agent",
            json!({ "enabled": true, "device_id": "test-phone" }),
        ),
    ] {
        let (status, refused) = at.ask(method, path, &body);
        assert_eq!(status, 403, "{method} {path}: {refused}");
        assert_eq!(refused["error"], "organization_managed", "{path}");
    }
}

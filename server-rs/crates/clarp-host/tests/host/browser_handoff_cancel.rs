//! A handed-over browser that an agent cancels in its own name (feature
//! `agent_browser_handoff_cancel`): with a verified turn, on a Host no organization manages, and
//! never a private agent's it may not read. The live view, the input and Done stay the owner's.

use super::agent_capabilities::{Scene, scene, scene_with};
use super::agent_in_charge::{logged, needs_a_turn};
use super::bound_privacy::{agent_id, first_turn_token, own_home};
use super::browser_handoff::{Screen, card, closed, id_of, told, wanted, works};
use super::*;

/// A handoff of this agent's browser, made with the owner's token.
fn handed(at: &Scene, session: &str, port: u16) -> Value {
    let body = wanted(session, port);
    let (status, made) = at.host.ask("POST", "/browser-handoffs", Some(&body));
    assert_eq!(status, 201, "{made}");
    assert_eq!(made["cancelled_by"], Value::Null);
    made
}

fn at_of(made: &Value, what: &str) -> String {
    format!("/browser-handoffs/{}/{what}", id_of(made))
}

fn stands(at: &Scene, made: &Value) -> Value {
    at.host.get(&format!("/browser-handoffs/{}", id_of(made)))
}

#[test]
fn an_agent_cancels_a_handoff_and_nobody_takes_it_for_the_user() {
    let place = Place::new("handoff-agent-cancel");
    let at = scene(&place);
    let features = at.host.get("/server-info")["contract"]["features"].clone();
    assert_eq!(features["agent_browser_handoff_cancel"], 343);
    let by = format!("agent:{}", at.open);
    let other = at.host.new_agent("Other");
    let screen = Screen::new();
    let made = handed(&at, &other, screen.port);
    let mut look = socket_at(&at.host, &at.host.token, &at_of(&made, "ws")).unwrap();
    works(&mut look);

    let cancel = at_of(&made, "cancel");
    needs_a_turn(&at, "POST", &cancel, &json!({}));
    assert_eq!(stands(&at, &made)["status"], "active");
    let ended = at.done("POST", &cancel, &json!({}));
    assert_eq!(ended["status"], "cancelled", "{ended}");
    assert_eq!(ended["cancelled_by"], by, "{ended}");
    logged(&at, "cancel a browser handoff");

    // It is over as by the owner's word: every look ends, the card says so and by whom.
    assert_eq!(closed(look), Some(1000));
    screen.watched_by(0);
    let card = card(&at.host, &made);
    assert_eq!(card["status"], "cancelled");
    assert_eq!(card["payload"]["status"], "cancelled");
    assert_eq!(card["payload"]["cancelled_by"], by);
    // The agent that waits is told that it was not its user, once.
    wait_for("the agent to be told", || !told(&at.host, &made).is_empty());
    // Said again, by the owner too, it is as it was.
    assert_eq!(at.done("POST", &cancel, &json!({})), ended);
    assert_eq!(at.host.post(&cancel, json!({})), ended);
    let said = told(&at.host, &made);
    assert_eq!(said.len(), 1, "{said:?}");
    let line = format!("The agent {} cancelled", at.open);
    assert!(said[0].contains(&line), "{said:?}");
    assert!(!said[0].contains("The user cancelled"), "{said:?}");
    assert_eq!(
        at.ask("POST", "/browser-handoffs/bh_none/cancel", &json!({}))
            .0,
        404
    );
}

#[test]
fn pod_admin_cancels_the_agents_own_handoff_and_does_not_tell_it_so() {
    let place = Place::new("handoff-cancel-tool");
    let at = scene(&place);
    let own = handed(&at, &at.open, 5999);
    let ended = at.said(
        &place,
        &["pod-admin", "browser-handoff", "cancel", id_of(&own)],
    );
    assert_eq!(ended["status"], "cancelled", "{ended}");
    assert_eq!(ended["cancelled_by"], format!("agent:{}", at.open));
    let wait = ["pod-admin", "browser-handoff", "wait", id_of(&own)];
    let (code, out, err) = at.tool(&place, &wait);
    assert_eq!(code, 3, "{err}");
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), ended);

    // What the user cancels after it is told, and said to be theirs.
    let next = handed(&at, &at.open, 5999);
    let ended = at.host.post(&at_of(&next, "cancel"), json!({}));
    assert_eq!(ended["cancelled_by"], "user");
    wait_for("the agent to be told", || !told(&at.host, &next).is_empty());
    assert!(told(&at.host, &next)[0].contains("The user cancelled"));
    assert_eq!(told(&at.host, &own), Vec::<String>::new());
    // One that is done is no longer to be cancelled.
    let over = handed(&at, &at.open, 5999);
    at.host.post(&at_of(&over, "done"), json!({}));
    let (status, why) = at.ask("POST", &at_of(&over, "cancel"), &json!({}));
    assert_eq!((status, &why["status"]), (410, &json!("done")));

    let (code, _, _) = at.tool(&place, &["pod-admin", "browser-handoff", "cancel"]);
    assert_eq!(code, 2);
}

#[test]
fn a_verified_agent_neither_looks_nor_types_nor_says_done() {
    let place = Place::new("handoff-agent-looks");
    let at = scene(&place);
    let screen = Screen::new();
    let made = handed(&at, &at.open, screen.port);
    for (method, what) in [("POST", "ticket"), ("GET", "ws"), ("POST", "done")] {
        let (status, refused) = at.ask(method, &at_of(&made, what), &json!({}));
        assert_eq!(status, 403, "{what}: {refused}");
        assert_eq!(refused["error"], "owner_only", "{what}");
    }
    screen.watched_by(0);
    assert_eq!(stands(&at, &made)["status"], "active");

    // A device with limited access, and any device beside an agent's turn, is no agent either.
    let cancel = at_of(&made, "cancel");
    let (limited, _) = pair(&at.host, "Watch", "limited");
    let (phone, _) = pair(&at.host, "Phone", "full");
    assert_eq!(at.host.ask_as(&limited, "POST", &cancel, None).0, 403);
    let turn = [("x-clarp-turn", at.turn.as_str())];
    let refused = fetch(&at.host, &phone, "POST", &cancel, &turn, b"{}");
    assert_eq!(refused.status, 403);
    assert_eq!(stands(&at, &made)["status"], "active");
}

#[test]
fn a_private_agents_handoff_is_its_own_and_the_owners_to_cancel() {
    let place = Place::new("handoff-cancel-private");
    let at = scene(&place);
    let (private, turn) = at.private(&place);
    let made = handed(&at, &private, 5999);
    let cancel = at_of(&made, "cancel");
    let (status, refused) = at.ask("POST", &cancel, &json!({}));
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "bound_conversation");
    assert!(!refused.to_string().contains("Pass the human check"));
    let tool = ["pod-admin", "browser-handoff", "cancel", id_of(&made)];
    let (code, out, _) = at.tool(&place, &tool);
    assert_ne!(code, 0, "{out}");
    assert_eq!(stands(&at, &made)["status"], "active");

    let (status, ended) = at.from(&turn, "POST", &cancel, &json!({}));
    assert_eq!(status, 200, "{ended}");
    assert_eq!(ended["cancelled_by"], format!("agent:{private}"));
    let made = handed(&at, &private, 5999);
    let ended = at.host.post(&at_of(&made, "cancel"), json!({}));
    assert_eq!(ended["cancelled_by"], "user");
}

#[test]
fn where_an_organization_manages_the_host_only_the_owner_cancels() {
    let place = Place::new("handoff-cancel-managed");
    let at = scene_with(&place, &[("POD_HOST_MODE", "managed")]);
    let made = handed(&at, &at.open, 5999);
    let cancel = at_of(&made, "cancel");
    let (status, refused) = at.ask("POST", &cancel, &json!({}));
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "organization_managed");
    assert_eq!(stands(&at, &made)["status"], "active");
    assert_eq!(at.host.post(&cancel, json!({}))["status"], "cancelled");
}

/// A helper of `at.open` that has had a turn, by its session and the token of that turn.
fn helper(at: &Scene, place: &Place, name: &str, more: &Value) -> (String, String) {
    let mut body = json!({
        "name": name, "backend": "scripted", "role": "helper", "parent": at.open,
    });
    let more = more.as_object().unwrap().clone();
    body.as_object_mut().unwrap().extend(more);
    let made = at.host.post("/agents", body);
    let session = made["session"].as_str().unwrap().to_owned();
    at.host.send(&session, "begin", &format!("{name}-1"));
    wait_for("the helper's turn", || at.host.state(&session) == "done");
    let turn = first_turn_token(place, &agent_id(&at.host, &session));
    (session, turn)
}

#[test]
fn a_helper_that_names_its_users_chat_hands_over_its_own_browser() {
    let place = Place::new("handoff-helper-names");
    let at = scene(&place);
    let (slice, turn) = helper(&at, &place, "Slice", &json!({}));
    let ask = |turn: &str, session: &str| {
        let (status, made) = at.from(turn, "POST", "/browser-handoffs", &wanted(session, 5999));
        assert_eq!(status, 201, "{made}");
        (made["session"].clone(), made["card_session"].clone(), made)
    };
    let (open, slice_said) = (json!(at.open), json!(slice));
    let (session, shown, made) = ask(&turn, &at.open);
    assert_eq!((&session, &shown), (&slice_said, &open));
    // The agent that has the card may take it back; the helper is told who did.
    let ended = at.done("POST", &at_of(&made, "cancel"), &json!({}));
    assert_eq!(ended["cancelled_by"], format!("agent:{}", at.open));
    wait_for("the helper to be told", || {
        !told(&at.host, &made).is_empty()
    });
    assert!(told(&at.host, &made)[0].contains(&format!("The agent {} cancelled", at.open)));

    // Its own cancel is not told to it, though the card is elsewhere.
    let (_, _, own) = ask(&turn, &slice);
    assert_eq!(own["card_session"], open);
    let (status, ended) = at.from(&turn, "POST", &at_of(&own, "cancel"), &json!({}));
    assert_eq!((status, &ended["status"]), (200, &json!("cancelled")));
    assert_eq!(told(&at.host, &own), Vec::<String>::new());

    // Only an agent above the helper is taken for its user's chat, and only a helper asks so.
    let other = at.host.new_agent("Other");
    let (session, shown, _) = ask(&turn, &other);
    assert_eq!((session, shown), (json!(other), json!(other)));
    let (session, shown, _) = ask(&at.turn, &other);
    assert_eq!((session, shown), (json!(other), json!(other)));
}

#[test]
fn a_private_helpers_card_is_not_put_where_others_read_it() {
    let place = Place::new("handoff-helper-private");
    let at = scene(&place);
    let bound = json!({
        "backend": "codex", "model": "a-deployment-name", "codex_home": own_home(&place, "private-home"),
        "codex_provider": "stand-in",
    });
    let (private, turn) = helper(&at, &place, "Private", &bound);
    let (status, made) = at.from(&turn, "POST", "/browser-handoffs", &wanted(&private, 5999));
    assert_eq!((status, &made["card_session"]), (201, &json!(private)));
}

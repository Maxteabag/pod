//! Direct calls stay bound to the contact selected at admission.
use super::*;

#[test]
fn oracle_direct_contact_cannot_fall_through_to_another_persona() {
    const ADMIN: &str = "the-administrators-token";
    const DIRECT: &str = "/oracle/v2?delegation_strategy=direct_contact";
    let place = Place::new("oracle-direct-pin");
    let voice = stand_in_oracle_voice();
    let router = stand_in_oracle_router();
    let world = [
        ("CLARP_LIVE_ENDPOINT", voice.address.as_str()),
        ("CLARP_ROUTER_ENDPOINT", router.address.as_str()),
        ("OPENAI_API_KEY", "a-key-of-the-test"),
    ];
    let host = place.start_in(ADMIN, &[], &world);
    let alpha = host.new_agent("Alpha");
    let beta = host.new_agent("Beta");
    host.post("/agent-rename", json!({"session":alpha,"name":"Casey"}));
    host.post("/oracle/contact", json!({"session":alpha}));
    let open = |path: &str| End::of_a_phone(socket_at(&host, ADMIN, path).unwrap());
    let call = open(DIRECT);
    let spoken = voice.call(0);
    spoken.told_of("session.start", 1);
    assert_eq!(
        call.told_of("oracle_v2.routing_mode", 1)[0]["primary_contact"],
        alpha
    );

    // The phone keeps the call open while another agent takes the old display name.
    host.post("/agent-archive", json!({"session":alpha,"archived":true}));
    host.post("/agent-rename", json!({"session":beta,"name":"Alpha"}));
    spoken.says(&heard_by_the_voice("Check the pump.", 0, 900));
    spoken.says(&wanted_by_the_voice("del-1"));
    assert_eq!(
        call.told_of("oracle_v2.notice", 1)[0]["message"],
        "Oracle v2 could not complete a backend request. Please try again."
    );
    call.says(&json!({"type":"session.close"}));
    call.ends();
    spoken.ends();
    assert!(spoken.of_kind("session.thinking.append").is_empty());
    // A refusal at quiet precedes even the handoff file.
    assert_eq!(
        files_under(&place.root.join("data/media/oracle-handoffs")),
        0
    );
    assert_eq!(
        host.get("/oracle/delegations?all=1")["delegations"],
        json!([])
    );
    assert!(host.turns(&beta).is_empty());
    assert!(host.turns(&alpha).is_empty());

    // Neither the saved selection nor an explicit one can open a call to Beta.
    let explicit = format!("{DIRECT}&oracle_session={alpha}&new_conversation=1");
    for path in [DIRECT, explicit.as_str()] {
        assert_eq!(
            refused_a_socket(&host, ADMIN, path),
            (
                400,
                "Direct-to-primary mode requires a valid selected contact".to_string()
            )
        );
    }

    // Reading the selection while both are live must not clear it just
    // because Beta's display name also matches the saved session.
    host.post("/agent-archive", json!({"session":alpha,"archived":false}));
    assert_eq!(
        host.get("/oracle/contact"),
        json!({"session":alpha,"persona":"Casey","stale":""})
    );
    let call = open(DIRECT);
    let spoken = voice.call(1);
    spoken.told_of("session.start", 1);
    assert_eq!(
        call.told_of("oracle_v2.routing_mode", 1)[0]["primary_contact"],
        alpha
    );
    spoken.says(&heard_by_the_voice("Check the gauge.", 0, 900));
    spoken.says(&wanted_by_the_voice("del-2"));
    spoken.told_with("session.thinking.append", "Check the gauge.");
    wait_for("Casey to receive the request", || {
        host.turns(&alpha).iter().any(|turn| {
            turn["origin"] == "oracle"
                && turn["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Check the gauge."))
        })
    });
    assert!(host.turns(&beta).is_empty());
    assert_eq!(
        files_under(&place.root.join("data/media/oracle-handoffs")),
        1
    );
    assert!(router.asked.lock().unwrap().is_empty());
    call.says(&json!({"type":"session.close"}));
    call.ends();
    spoken.ends();

    let explicit_call = open(&explicit);
    assert_eq!(
        explicit_call.told_of("oracle_v2.routing_mode", 1)[0]["primary_contact"],
        alpha
    );
    explicit_call.says(&json!({"type":"session.close"}));
    explicit_call.ends();
}

#[test]
fn direct_takeover_rejects_reused_contact_session() {
    use clarp_kernel::oracle::{NO_SUCH_CONTACT, threads::OTHER_CONTACT};
    const DIRECT: &str = "/oracle/v2?delegation_strategy=direct_contact";
    let place = Place::new("oracle-contact-reuse");
    let voice = stand_in_oracle_voice();
    let router = stand_in_oracle_router();
    let world = [
        ("CLARP_LIVE_ENDPOINT", voice.address.as_str()),
        ("CLARP_ROUTER_ENDPOINT", router.address.as_str()),
        ("OPENAI_API_KEY", "a-key-of-the-test"),
    ];
    let start = || place.start_in("the-administrators-token", &[], &world);
    let host = start();
    let (phone, _) = pair(&host, "Phone", "full");
    let create = |name: &str| {
        let made = host.post(
            "/agents",
            json!({"name":name,"session":"alpha","backend":"scripted"}),
        );
        assert_eq!(made["session"], "alpha");
        made["agent"]["agent_id"].as_str().unwrap().to_string()
    };
    let casey = create("Casey");
    host.post("/oracle/contact", json!({"session":" CASEY "}));
    let first = End::of_a_phone(socket_at(&host, &phone, DIRECT).unwrap());
    let previous = voice.call(0);
    let thread = first.told_of("oracle_v2.context", 1)[0]["thread_id"]
        .as_str()
        .unwrap()
        .to_string();
    previous.says(&heard_by_the_voice("Only for Casey.", 0, 900));
    first.told_of("session.input_transcript.delta", 1);

    // A failed takeover must not evict the old socket or dial a new voice.
    assert_eq!(host.ask("DELETE", "/agents/alpha", None).0, 200);
    assert_ne!(create("Robin"), casey);
    for path in [
        DIRECT.to_string(),
        format!("{DIRECT}&thread_id={thread}"),
        format!("{DIRECT}&oracle_session=alpha"),
        format!("{DIRECT}&oracle_session=alpha&new_conversation=1"),
    ] {
        assert_eq!(
            refused_a_socket(&host, &phone, &path),
            (400, NO_SUCH_CONTACT.to_string()),
            "{path}"
        );
    }
    assert_eq!(
        refused_a_socket(&host, &phone, "/oracle/v2"),
        (400, OTHER_CONTACT.to_string())
    );
    assert_eq!(voice.keys.lock().unwrap().len(), 1);
    first.says(&json!({"type":"session.close"}));
    first.told_of("session.closed", 1);
    first.ends();
    previous.ends();
    assert!(host.turns("alpha").is_empty());
    assert_eq!(
        host.get("/oracle/contact"),
        json!({"session":"","persona":"","stale":"alpha"})
    );
    assert_eq!(
        host.get("/oracle/contact"),
        json!({"session":"","persona":"","stale":""})
    );
    // Even after GET clears the choice, this phone can still echo the
    // previous session when asking to resume its last conversation.
    assert_eq!(
        refused_a_socket(&host, &phone, &format!("{DIRECT}&oracle_session=alpha")),
        (400, OTHER_CONTACT.to_string())
    );

    // A deliberate new choice survives restart, but doesn't grant Robin
    // Casey's thread by name or as the last conversation on this phone.
    let robin = host.post("/oracle/contact", json!({"session":"Robin"}));
    host.kill();
    let host = start();
    assert_eq!(host.get("/oracle/contact"), robin);
    let named = format!("{DIRECT}&thread_id={thread}&oracle_session=alpha");
    assert_eq!(
        refused_a_socket(&host, &phone, &named),
        (400, OTHER_CONTACT.to_string())
    );
    let fresh = End::of_a_phone(socket_at(&host, &phone, DIRECT).unwrap());
    let next = voice.call(1);
    let history = history_of(&next.told_of("session.start", 1)[0]["session"]);
    assert_ne!(history["thread_id"], thread);
    assert_eq!(history["recent_conversation"], json!([]));
    assert_eq!(fresh.told_of("oracle_v2.context", 1)[0]["revision"], 0);
    next.says(&heard_by_the_voice("Only for Robin.", 0, 900));
    next.says(&wanted_by_the_voice("for-robin"));
    wait_for("the new contact to receive a fresh request", || {
        host.turns("alpha").iter().any(|turn| {
            turn["origin"] == "oracle"
                && turn["text"].as_str().is_some_and(|text| {
                    text.contains("Only for Robin.") && !text.contains("Only for Casey.")
                })
        })
    });
    assert!(router.asked.lock().unwrap().is_empty());
    fresh.says(&json!({"type":"session.close"}));
    fresh.ends();
}

//! The chats of two people, as an agent of one of them is told of them in turns of its own.

use super::artifacts::text;
use super::*;

const CHAT: &str = "room-chat";

/// Whom its owner writes with is theirs to tell. So it says to them that it was not let into a chat,
/// and not that there is none; and nobody else that it works for hears of one.
#[test]
fn an_agent_hears_only_from_its_owner_whom_they_have_other_chats_with() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("chats-of-others");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    alpha.person("bob", "member");
    alpha.chat(CHAT, ["usr-alice", "usr-bob"]);
    for session in ["agent-alice", "agent-second"] {
        alice.agent(session, Some(ALPHA));
    }
    let list = ["pod-admin", "org", "dm", "list"];
    let with_bob = ["pod-admin", "org", "dm", "open", "--with", "usr-bob"];
    alpha.lets_in(CHAT, "usr-alice", "agent-second");
    alice.run("agent-second", &with_bob).done();

    let told = alice.run("agent-alice", &list).done();
    assert_eq!(told["dms"], json!([]));
    let others = &told["not_let_in"];
    assert_eq!(others["with"].as_array().unwrap().len(), 1, "{told}");
    assert_eq!(others["with"][0]["user_id"], "usr-bob", "{told}");
    let note = text(&others["note"]);
    assert!(note.contains("pod-admin org dm open --with"), "{note}");
    assert!(!told.to_string().contains(CHAT), "{told}");
    // Of the one that it sits in there is nothing more to say.
    let hers = alice.run("agent-second", &list).done();
    assert_eq!(hers["dms"][0]["room_id"], CHAT, "{hers}");
    assert_eq!(hers["not_let_in"]["with"], json!([]));

    // Another agent asks for the same.
    let passed_on = order("passed-on", &[&list]);
    let prompt = [
        "pod-admin",
        "prompt",
        "--to",
        "agent-alice",
        "--from",
        "agent-second",
        "--text",
        &passed_on,
    ];
    alice.run("agent-second", &prompt).done();
    let told = alice.came("passed-on").remove(0).done();
    assert_eq!(told["dms"], json!([]));
    for hidden in ["usr-bob", "not_let_in"] {
        assert!(!told.to_string().contains(hidden), "{told}");
    }

    // What it asked for stands with its requests, and is not named among the others again.
    alice.run("agent-alice", &with_bob).done();
    let stands_in = |list_of: &str| {
        wait_for("its request to stand there", || {
            let told = alice.run("agent-alice", &list).done();
            let there = told[list_of].as_array().unwrap().len() == 1;
            assert!(!there || told["not_let_in"]["with"] == json!([]), "{told}");
            there
        });
    };
    stands_in("waiting");
    alpha.answers(CHAT, "agent-alice", false);
    stands_in("refused");
}

#[test]
fn app_commands_and_queue_edits_are_not_the_owners_word_for_a_chat_or_removal() {
    use super::artifacts::org;
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("command-word");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    alpha.person("bob", "member");
    alpha.chat(CHAT, ["usr-alice", "usr-bob"]);
    let session = "agent-alice";
    alice.agent(session, Some(ALPHA));
    alice.agent("driver", None);
    let host = alice.host();
    let (phone, _) = pair(host, "Phone", "full");
    let state = json!({"device_id":"app-test","platform":"ios","name":"Phone","settings":{},"supported_actions":["window.pointer"]});
    assert_eq!(
        host.ask_as(&phone, "POST", "/client-control/state", Some(&state))
            .0,
        200
    );
    let doc = alice.writes(session, "Document.");
    let there = alice.shares(session, &doc);
    let thrown = alice.writes(session, "Keep this.");
    let left = alice.shares(session, &thrown);
    alice.types(&org(&["discard", &thrown])).done();
    let list = ["pod-admin", "org", "dm", "list"];
    let remove = org(&["unshare", &left, "--org", ALPHA]);
    let work = |tag| order(tag, &[&list, &remove]);
    let denied = |tag| {
        let results = alice.came(tag);
        assert!(
            !results[0].out.to_string().contains("not_let_in"),
            "{results:?}"
        );
        assert!(results[1].out["asked"].is_object(), "{results:?}");
        assert!(alpha.artifact(&left).is_some());
    };
    let send = |id: &str, text: &str| {
        let body =
            json!({"session":session,"text":text,"client_msg_id":id,"while_busy":"after_turn"});
        let (code, sent) = host.ask_as(&phone, "POST", "/send", Some(&body));
        assert_eq!(code, 200, "{sent}");
    };
    let start = || {
        let queued = alice
            .run(
                "driver",
                &[
                    "pod-app",
                    "do",
                    "window.pointer",
                    "--device",
                    "app-test",
                    "--params",
                    "{}",
                    "--json",
                ],
            )
            .done();
        assert_eq!(
            host.ask_as(
                &phone,
                "GET",
                "/client-control/devices/app-test/pending",
                None
            )
            .0,
            200
        );
        queued["commands"][0]["command_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let end = |id: &str| {
        let receipt = json!({"device_id":"app-test","status":"applied"});
        assert_eq!(
            host.ask_as(
                &phone,
                "POST",
                &format!("/client-control/commands/{id}/receipt"),
                Some(&receipt)
            )
            .0,
            200
        );
    };
    let id = start();
    send("driven", &work("driven"));
    denied("driven");
    let path = format!("/orgs/{ALPHA}/artifacts/{there}");
    let (status, asked) = host.ask_as(&phone, "DELETE", &path, None);
    assert_eq!(status, 200, "{asked}");
    assert!(asked["asked"].is_object(), "{asked}");
    assert!(alpha.artifact(&there).is_some());
    let share = format!("{path}/sharing");
    let now = host.get(&share);
    let scope = if now["scope"] == "private" {
        "org"
    } else {
        "private"
    };
    // Who reads it is not for an agent from the other side of the line to say, in the app either.
    let (status, refused) = host.ask_as(
        &phone,
        "PUT",
        &share,
        Some(&json!({"scope":scope,"scope_role":"view"})),
    );
    assert_eq!(
        (status, &refused["error"]),
        (403, &json!("other_organization"))
    );
    assert_eq!(host.get(&share)["scope"], now["scope"]);
    end(&id);
    wait_for("the first turn to end", || host.state(session) == "done");
    send("wait", &order("wait", &[&["/usr/bin/sleep", "4"]]));
    send("later", "hold on");
    let id = start();
    let edited = json!({"text":work("edited")});
    assert_eq!(
        host.ask_as(&phone, "PUT", "/turn-queue/later", Some(&edited))
            .0,
        200
    );
    end(&id);
    denied("edited");
    wait_for("the edit to finish", || host.state(session) == "done");
    send("genuine", &work("genuine"));
    let done = alice.came("genuine");
    assert!(done[0].out["not_let_in"].is_object(), "{done:?}");
    assert_eq!(done[1].out["removed"], true, "{done:?}");
}

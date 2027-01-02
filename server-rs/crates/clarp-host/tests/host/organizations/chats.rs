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

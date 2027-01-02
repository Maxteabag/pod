//! What an agent asked its owner, once it is put away: withdrawn where its owner did that, and
//! still theirs to answer where anybody else did.

use super::bound_privacy::{agent_id, first_turn_token, tool_as};
use super::*;

/// What its owner is asked, as Updates has it.
fn asked(host: &Host) -> Vec<String> {
    let waiting = host.get("/attention?decision_format=2");
    let rows = waiting["items"].as_array().unwrap().iter();
    let mut asked: Vec<String> = rows
        .map(|row| row["question"].as_str().unwrap().to_owned())
        .collect();
    asked.sort();
    asked
}

#[test]
fn what_an_agent_asked_is_withdrawn_only_where_its_owner_puts_it_away() {
    let place = Place::new("put-away-asks");
    // The Host looks after its helpers often here, and puts one away as soon as it is done.
    let fast = [
        "--helpers-checked-every-ms",
        "100",
        "--helper-archive-grace-ms",
        "0",
    ];
    let host = place.start_with("put-away-owner", &fast);
    let maker = host.new_agent("Maker");
    host.send(&maker, "hello", "u-1");
    wait_for("its first turn", || host.state(&maker) == "done");
    let turn = first_turn_token(&place, &agent_id(&host, &maker));
    let (other, own) = (host.new_agent("Other"), host.new_agent("Own"));
    let helper =
        json!({ "name": "Helper", "backend": "scripted", "parent": maker, "role": "helper" });
    let helper = host.post("/agents", helper)["session"].clone();
    let helper = helper.as_str().unwrap();

    let asks = |session: &str, question: &str| {
        let ask = json!({ "session": session, "title": "Next", "question": question });
        let (status, made) = host.ask("POST", "/decisions", Some(&ask));
        assert_eq!(status, 201, "{made}");
        let id = made["artifact"]["decision"]["decision_id"].as_str();
        id.unwrap().to_owned()
    };
    let by_helper = asks(helper, "Ship it?");
    let by_other = asks(&other, "Which one?");
    asks(&own, "And then?");
    assert_eq!(asked(&host), ["And then?", "Ship it?", "Which one?"]);

    // The helper is done by what its maker says, and its time is over at once.
    host.post(
        "/agent-helper-state",
        json!({ "session": helper, "state": "done" }),
    );
    let by = |host: &Host, session: &str| {
        let lineage = host.get(&format!("/agent-helper-state?session={session}"));
        lineage["archived_by"]["kind"].clone()
    };
    wait_for("the Host to put the helper away", || {
        by(&host, helper) == "host"
    });
    // One agent puts another one away, in a turn of its own.
    let archive = ["clarp-admin", "agent", "archive", "--session", &other];
    let (code, _, said) = tool_as(&host, &place.root, &turn, &archive);
    assert_eq!(code, 0, "{said}");
    assert_eq!(by(&host, &other), "agent");
    // And the owner one, in an app of theirs.
    let archived = json!({ "session": own, "archived": true }).to_string();
    let answered = fetch(
        &host,
        &host.token,
        "POST",
        "/agent-archive",
        &[
            ("X-Clarp-Client", "desktop/1 contract=1"),
            ("Content-Type", "application/json"),
        ],
        archived.as_bytes(),
    );
    assert_eq!(answered.status, 200);
    assert_eq!(by(&host, &own), "owner");
    wait_for("only the last one's question to go", || {
        asked(&host) == ["Ship it?", "Which one?"]
    });
    let withdrawn = |host: &Host, session: &str| {
        let turns = host.turns(session).into_iter();
        turns
            .filter(|row| row["said"]["key"] == "agent.asked_no_more")
            .count()
    };
    wait_for("the line in its chat", || withdrawn(&host, &own) == 1);

    // The others' cards can be answered after a restart as well, and have them go on where they are.
    drop(host);
    let host = place.start_with("put-away-owner", &fast);
    for (session, id) in [(helper, by_helper), (other.as_str(), by_other)] {
        let yes = json!({ "choice": "accepted", "expected_revision": 1 });
        host.post(&format!("/decisions/{id}/resolve"), yes);
        wait_for("it to read the answer and to go on", || {
            let turns = host.turns(session);
            let read = turns.iter().position(|row| {
                let text = row["text"].as_str().unwrap_or_default();
                row["role"] == "user" && text.contains("accepted")
            });
            read.is_some_and(|read| turns[read..].iter().any(|row| row["role"] == "assistant"))
        });
        assert_eq!(withdrawn(&host, session), 0);
    }
    assert!(asked(&host).is_empty());
}

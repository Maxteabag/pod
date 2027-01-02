//! What an agent asked its owner, once it is put away: withdrawn where its owner did that, and
//! still theirs to answer where anybody else did.

use super::archived_dormant::{
    deterministic_incompressible_text as noise, forgets, shuts_down, threads_named, took,
};
use super::bound_privacy::{agent_id, first_turn_token, tool_as};
use super::*;

/// The search index opens agents that it does not know, some seconds after a start.
const NO_INDEX: [(&str, &str); 1] = [("CLARP_MODULES_SEARCH", "0")];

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

/// Has this agent ask its owner something. Answers the card.
fn asks(host: &Host, session: &str, question: &str) -> Value {
    let ask = json!({ "session": session, "title": "Next", "question": question });
    let (status, made) = host.ask("POST", "/decisions", Some(&ask));
    assert_eq!(status, 201, "{made}");
    made["artifact"].clone()
}

/// How often this agent's chat says that what it had asked is withdrawn.
fn withdrawn(host: &Host, session: &str) -> usize {
    let turns = host.turns(session).into_iter();
    turns
        .filter(|row| row["said"]["key"] == "agent.asked_no_more")
        .count()
}

/// Whether this agent is open in this Host: its thread has its name.
fn is_open(host: &Host, session: &str) -> bool {
    threads_named(host.process.id(), &format!("agent-{session}")) > 0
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

    let by_helper = asks(&host, helper, "Ship it?");
    let by_other = asks(&host, &other, "Which one?");
    asks(&host, &own, "And then?");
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
    wait_for("the line in its chat", || withdrawn(&host, &own) == 1);

    // The others' cards are there after each start, and nobody is opened for that.
    let mut host = host;
    for start in ["the first start", "the second start"] {
        drop(host);
        host = place.start_in("put-away-owner", &fast, &NO_INDEX);
        wait_for(start, || asked(&host) == ["Ship it?", "Which one?"]);
        for session in [helper, &other] {
            assert!(!is_open(&host, session), "{session}, {start}");
        }
    }
    // They can be answered then as well, and have them go on where they are.
    for (session, card) in [(helper, by_helper), (other.as_str(), by_other)] {
        let yes = json!({ "choice": "accepted", "expected_revision": 1 });
        let id = card["decision"]["decision_id"].as_str().unwrap();
        host.post(&format!("/decisions/{id}/resolve"), yes);
        let answer = format!("u-decision-{id}");
        wait_for("it to read the answer and to go on", || {
            let turns = host.turns(session);
            let read = turns.iter().position(|row| row["id"] == answer.as_str());
            read.is_some_and(|read| turns[read..].iter().any(|row| row["role"] == "assistant"))
        });
        assert_eq!(withdrawn(&host, session), 0);
        assert!(is_open(&host, session), "{session}");
    }
    assert!(asked(&host).is_empty());
}

/// What a start makes of agents that lie closed. What an older Host had written down of one is shown
/// once that one is opened. What its owner put one away with is withdrawn, also where the Host was
/// gone before it had done that. It is opened for that, and what it asked goes one by one.
#[test]
fn a_start_shows_what_closed_agents_ask_and_withdraws_what_their_owner_put_away() {
    use clarp_ports::kv::KeyValueEngine as _;
    let place = Place::new("put-away-starts");
    let host = place.start_in("put-away-owner", &[], &NO_INDEX);
    let [early, late, own] = ["Early", "Late", "Own"].map(|name| host.new_agent(name));
    let own_id = agent_id(&host, &own);
    let before = asks(&host, &early, "Before?");
    asks(&host, &late, "And since?");
    let by_own: Vec<Value> = (0..20)
        .map(|nth| asks(&host, &own, &format!("Own {nth}?")))
        .collect();
    for session in [&early, &late, &own] {
        let away = json!({ "session": session, "archived": true });
        assert_eq!(host.post("/agent-archive", away)["archived"], true);
    }
    drop(host);

    let mut kept = clarp_store_sqlite::SqliteKeyValue
        .open(&place.root.join("data/fleet.db"))
        .unwrap();
    let mut changes = |table: &str, key: &str, change: &dyn Fn(&mut Value)| {
        let row = kept.get(table, key).unwrap().unwrap();
        let mut row: Value = serde_json::from_slice(&row).unwrap();
        change(&mut row);
        kept.put(table, key, row.to_string().as_bytes()).unwrap();
    };
    // An older Host did not write down when something was asked.
    let question = before["decision"]["decision_id"].as_str().unwrap();
    changes("kept.decision-owner", question, &|row| {
        let asked_at = row.as_object_mut().unwrap().remove("asked_at");
        assert!(asked_at.is_some_and(|at| at.is_i64()), "{row}");
    });
    // The owner puts the last one away, and the Host is gone at once.
    changes("agent", &own_id, &|row| {
        assert_eq!(row["archived_by"]["kind"], "host-token", "{row}");
        row["archived_by"]["kind"] = json!("owner");
    });
    drop(kept);

    let host = place.start_in("put-away-owner", &[], &NO_INDEX);
    wait_for("what this Host was asked, and nothing else", || {
        asked(&host) == ["And since?"]
    });
    wait_for("the line in its chat", || withdrawn(&host, &own) == 1);
    assert_eq!(asked(&host), ["And since?"]);
    for card in by_own {
        let id = card["artifact_id"].as_str().unwrap();
        let now = host.get(&format!("/artifacts/{id}"));
        let now = &now["artifact"]["decision"];
        assert_eq!(now["status"], "cancelled", "{now}");
        assert_eq!(now["resolved_choice"], "withdrawn", "{now}");
    }
    for session in [&early, &late] {
        assert!(!is_open(&host, session), "{session}");
    }
    host.turns(&early);
    wait_for("what was asked before as well", || {
        asked(&host) == ["And since?", "Before?"]
    });
}

/// What it takes to show what thousands of agents ask that lie closed. Each of them asks one
/// thing, and has a log of one of three sizes.
#[test]
#[ignore = "a measurement: run it with --nocapture, and TMPDIR on a disk"]
fn what_it_takes_to_show_what_thousands_of_closed_agents_ask() {
    use clarp_ports::kv::KeyValueEngine as _;
    let many: usize =
        std::env::var("CLARP_TEST_AGENTS").map_or(4_000, |many| many.parse().unwrap());
    let place = Place::new("put-away-many");
    let host = place.start_in("put-away-owner", &[], &NO_INDEX);
    let kinds = [
        ("Small", 1, 20_000),
        ("Middle", 5, 40_000),
        ("Large", 12, 100_000),
    ];
    let asking = kinds.map(|(name, documents, characters)| {
        let session = host.new_agent(name);
        for nth in 0..documents {
            let document = json!({
                "session": session, "type": "document", "title": "One of many",
                "payload": { "content": noise(nth, characters) },
            });
            let (status, made) = host.ask("POST", "/artifacts", Some(&document));
            assert_eq!(status, 201, "{made}");
        }
        let card = asks(&host, &session, "Which one?");
        let away = json!({ "session": session, "archived": true });
        assert_eq!(host.post("/agent-archive", away)["archived"], true);
        let decision = card["decision"]["decision_id"].as_str().unwrap();
        (agent_id(&host, &session), decision.to_owned())
    });
    shuts_down(host);

    let mut kept = clarp_store_sqlite::SqliteKeyValue
        .open(&place.root.join("data/fleet.db"))
        .unwrap();
    let row = |table: &str, key: &str| -> Value {
        serde_json::from_slice(&kept.get(table, key).unwrap().unwrap()).unwrap()
    };
    let asking = asking.map(|(agent_id, decision)| {
        let rows = (
            row("agent", &agent_id),
            row("kept.decision-owner", &decision),
        );
        (agent_id, rows)
    });
    let agents = place.root.join("data/agents");
    let (mut rows, mut bytes) = (Vec::new(), 0);
    for nth in asking.len()..many {
        let like = match nth % 10 {
            0 => 2,
            1..=5 => 1,
            _ => 0,
        };
        let (of, (mut agent, mut question)) = asking[like].clone();
        let name = format!("closed-{nth:05}");
        for row in [&mut agent, &mut question] {
            row["agent_id"] = json!(name);
            row["session"] = json!(name);
        }
        agent["persona"] = json!(format!("Closed {nth}"));
        agent["conversation_id"] = json!(format!("conv-{nth}"));
        std::fs::create_dir_all(agents.join(&name)).unwrap();
        let log = |of: &str| agents.join(of).join("log.db");
        bytes += std::fs::copy(log(&of), log(&name)).unwrap();
        let of = |row: Value| Some(row.to_string().into_bytes());
        rows.push(("agent".to_owned(), name.clone(), of(agent)));
        let decision = format!("decision-{name}");
        rows.push(("kept.decision-owner".to_owned(), decision, of(question)));
    }
    kept.put_together(&rows).unwrap();
    drop(kept);
    println!("{many} closed agents, {} MB of logs", bytes / 1_000_000);

    for (what, is_warm) in [("in memory", true), ("from the disk", false)] {
        if !is_warm {
            forgets(&place, &agents);
        }
        let began = Instant::now();
        let host = place.start_in("put-away-owner", &[], &NO_INDEX);
        let (pid, listens) = (host.process.id(), began.elapsed().as_millis());
        let took = took(pid, began, || {
            std::thread::sleep(Duration::from_millis(100));
            let waiting = host.get("/attention?decision_format=2");
            waiting["count"].as_u64() == u64::try_from(many).ok()
        });
        let asked = Instant::now();
        host.get("/attention?decision_format=2");
        let list = asked.elapsed().as_millis();
        println!("{what}: listens after {listens} ms, then {took:?}, the list in {list} ms");
        assert_eq!(threads_named(pid, "agent-"), 0);
        shuts_down(host);
    }
}

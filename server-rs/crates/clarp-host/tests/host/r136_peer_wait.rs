//! The scheduler's settlement of peer waits from the recipient's journal (R136).

use super::*;
use clarp_kernel::{
    agent::Command as AgentCommand,
    conversation::{Entry, Notice, TurnEnd},
    journal::Recorder,
    turn::{RunOutcome, Turn, TurnId},
};
use clarp_ports::log::LogEngine;

fn request_admin(host: &Host, place: &Place, args: &[&str]) -> Value {
    let mut argv = vec!["clarp-admin"];
    argv.extend_from_slice(args);
    let (code, out, err) = tool(host, &place.root, None, &argv);
    assert_eq!(code, 0, "{err}");
    serde_json::from_str(&out).unwrap()
}

// Write through the same journal transitions as the actor, in a stopped Host's test
// store. This avoids waiting for the launch-refusal backoff during the scheduler test.
fn end_request(place: &Place, agent_id: &str, message_id: &str, ran: bool) {
    let path = place.root.join("data/agents").join(agent_id);
    let log = clarp_store_sqlite::SqliteEngine::new()
        .open(&path, clarp_codec::standard_set("zstd").unwrap())
        .unwrap();
    let turn = TurnId(log.find(message_id).unwrap().unwrap().turn.unwrap());
    let mut recorder = Recorder::open(log).unwrap();
    let now = now_ms();
    let mut batch = recorder.batch();
    if matches!(batch.agent().live(), Some(Turn::Parked(_))) {
        batch
            .command(AgentCommand::TurnRetried { turn }, now)
            .unwrap();
        // As the actor does: the next attempt's spool cursor at 0, in the same batch.
        batch.cursor(turn, 0, now);
    }
    let reason = "fixture tool failed".to_string();
    if ran {
        batch
            .command(AgentCommand::TurnStarted { turn }, now)
            .unwrap();
        batch
            .command(
                AgentCommand::TurnEnded {
                    turn,
                    outcome: RunOutcome::Failed { reason },
                },
                now,
            )
            .unwrap();
    } else {
        batch
            .command(
                AgentCommand::StartFailed {
                    turn,
                    reason: reason.clone(),
                },
                now,
            )
            .unwrap();
        let marker = Entry::Notice(Notice {
            id: format!("marker-{message_id}"),
            turn: Some(turn.0),
            code: Notice::TURN_FAILED.to_owned(),
            text: clarp_kernel::launch_refused::notice(8, &reason),
            trace_id: None,
            kind: None,
            said: None,
        });
        batch.item(marker.to_item(now).unwrap());
    }
    let end = TurnEnd::of(batch.agent().last().unwrap(), message_id).unwrap();
    batch.item(Entry::TurnEnd(end).to_item(now).unwrap());
    batch.commit().unwrap();
}

fn waiting_goal(host: &Host, place: &Place, asker: &str) -> String {
    let commitment = json!({
        "outcome": "Get their result", "criteria": ["It arrives"], "limits": "None", "enroll": true,
    })
    .to_string();
    host.send(asker, &json!({"session": asker}).to_string(), "bind");
    wait_for("the asker to bind its session", || {
        host.state(asker) == "done"
    });
    let goal = goal(
        host,
        &place.root,
        &["create", asker, "work", "Peer work", "[]", &commitment],
    );
    goal["plan_id"].as_str().unwrap().to_owned()
}

#[test]
fn the_tick_wakes_only_the_unrun_peer_wait_and_keeps_an_answer_already_given() {
    let place = Place::new("r136-peer-wait");
    let slow = ["--schedules-checked-every-ms", "120000"];
    let host = place.start_with("", &slow);
    let rows = ["Unrun", "Ran", "Answered"].map(|label| {
        let asker = host.new_agent(&format!("{label} Asker"));
        let worker = host.new_agent(&format!("{label} Worker"));
        let plan = waiting_goal(&host, &place, &asker);
        let worker_id = row_id(&host, &worker);
        (asker, worker, worker_id, plan)
    });
    host.kill();

    let missing = place.root.join("missing-shim");
    let host = place.start_with("", &[slow[0], slow[1], "--shim", missing.to_str().unwrap()]);
    let read = |host: &Host, plan: &str| {
        goal(host, &place.root, &["get", plan])["goal"]["continuation"].clone()
    };
    let ids = rows.each_ref().map(|(asker, worker, _, plan)| {
        let req = request_admin(
            &host,
            &place,
            &[
                "request",
                "--to",
                worker,
                "--from",
                asker,
                "--goal",
                plan,
                "--deadline",
                "3600",
                "--text",
                "send the findings",
            ],
        );
        assert_eq!(read(&host, plan)["state"], "waiting");
        req["request_id"].as_str().unwrap().to_owned()
    });
    let sent = |id: &str| format!("u-{}", clarp_kernel::requests::request_client_id(id));
    host.kill();

    for (index, (_, _, worker_id, _)) in rows.iter().enumerate() {
        end_request(&place, worker_id, &sent(&ids[index]), index == 1);
    }
    let host = place.start_with("", &slow);
    request_admin(
        &host,
        &place,
        &[
            "reply",
            "--request",
            &ids[2],
            "--from",
            &rows[2].1,
            "--kind",
            "result",
            "--text",
            "The findings are here.",
        ],
    );
    assert_eq!(
        read(&host, &rows[2].3)["dependency_result"]["outcome"],
        "succeeded"
    );
    host.kill();

    // An archived recipient can still have the only evidence of a failed launch. Other
    // archived helpers have no reason to open, even on the first tick after a restart.
    let mut recipient = kept_records(&place, "agent").remove(&rows[0].2).unwrap();
    recipient["archived_at_ms"] = json!(now_ms());
    keep_record(&place, "agent", &rows[0].2, &recipient);
    #[cfg(target_os = "linux")]
    let idle = watch_idle_logs(&place);
    let host = place.start_with("", &["--schedules-checked-every-ms", "50"]);
    wait_for("the next tick to settle the unrun request", || {
        read(&host, &rows[0].3)["dependency_result"]["outcome"] == "failed"
    });
    let wake = read(&host, &rows[0].3);
    assert_eq!(wake["dependency_result"]["key"], format!("peer:{}", ids[0]));
    let why = wake["dependency_result"]["evidence"].as_str().unwrap();
    assert!(
        why.starts_with(&format!(
            "request {} was not delivered: The agent could not be started",
            ids[0]
        )),
        "{why}"
    );
    assert!(why.contains("fixture tool failed"), "{why}");
    assert_eq!(read(&host, &rows[1].3)["state"], "waiting");
    let answered = read(&host, &rows[2].3);
    assert_eq!(answered["dependency_result"]["outcome"], "succeeded");
    assert!(
        answered["dependency_result"]["evidence"]
            .as_str()
            .unwrap()
            .contains("The findings are here.")
    );
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::inotify;
        let mut buf = [std::mem::MaybeUninit::uninit(); 512];
        let mut events = inotify::Reader::new(idle, &mut buf);
        assert!(
            matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)),
            "the scheduler opened an unrelated agent's log"
        );
    }
}

#[cfg(target_os = "linux")]
fn watch_idle_logs(place: &Place) -> rustix::fd::OwnedFd {
    use rustix::fs::inotify;
    let watch =
        inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    for i in 0..16 {
        let id = format!("0000-idle-{i}");
        keep_record(
            place,
            "agent",
            &id,
            &json!({
                "agent_id": id, "session": id, "persona": id, "backend": "scripted",
                "cwd": place.root.join("work"), "conversation_id": format!("conv-{id}"),
                "created_at_ms": 1, "archived_at_ms": 2, "role": "helper",
            }),
        );
        let dir = place.root.join("data/agents").join(&id);
        drop(
            clarp_store_sqlite::SqliteEngine::new()
                .open(&dir, clarp_codec::standard_set("zstd").unwrap())
                .unwrap(),
        );
        inotify::add_watch(&watch, dir.join("log.db"), inotify::WatchFlags::OPEN).unwrap();
    }
    watch
}

/// Older goals only named the dependency. A failed launch after the first check
/// must reach the goal without opening unrelated sleeping logs again.
#[cfg(all(target_os = "linux", debug_assertions))]
#[test]
fn a_peer_wait_without_an_address_checks_sleeping_logs_only_once() {
    use rustix::fs::inotify;
    let place = Place::new("legacy-peer-wait");
    let clock = place.root.join("offset");
    let host = place.start_in(
        "",
        &["--schedules-checked-every-ms", "50"],
        &[
            ("CLARP_ACTIVE_IDLE_RETIRE_SECS", "1"),
            ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            // Initial indexing is a legitimate, independent reason to open these logs.
            ("CLARP_MODULES_SEARCH", "0"),
        ],
    );
    let idle = ["Quiet One", "Quiet Two", "Quiet Three"].map(|name| {
        let id = row_id(&host, &host.new_agent(name));
        place.root.join("data/agents").join(id)
    });
    let asker = host.new_agent("Asker");
    let plan = waiting_goal(&host, &place, &asker);
    let folder = place.root.join("worker");
    std::fs::create_dir(&folder).unwrap();
    let made = host.post(
        "/agents",
        json!({"name":"Worker","backend":"scripted","cwd":folder}),
    );
    let worker = made["session"].as_str().unwrap();
    host.send(worker, "sleep 60", "busy");
    wait_for("the worker to run and the other agents to park", || {
        idle.iter().all(|d| d.join("boot-view.json").exists()) && host.state(worker) == "thinking"
    });

    let watch =
        inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    for dir in &idle {
        let flags = inotify::WatchFlags::OPEN | inotify::WatchFlags::CLOSE_WRITE;
        inotify::add_watch(&watch, dir.join("log.db"), flags).unwrap();
    }
    let ask = [
        "request", "--to", worker, "--from", &asker, "--text", "Report",
    ];
    let request = request_admin(&host, &place, &ask);
    assert_eq!(request["queued"], true);
    let key = format!("peer:{}", request["request_id"].as_str().unwrap());
    let checkpoint = json!({
        "progress": "Asked", "next_work": "Read findings",
        "continuation": {
            "kind": "dependency", "key": key, "reason": "Waiting", "due_at": now_ms() + 3_600_000
        }
    })
    .to_string();
    let waiting = goal(&host, &place.root, &["checkpoint", &plan, "0", &checkpoint]);
    assert_eq!(waiting["goal"]["continuation"]["state"], "waiting");

    // These empty logs have no retirement compaction. Observe a full open and close
    // for each, then use a scheduled prompt to prove another pass actually ran.
    let mut buf = [std::mem::MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buf);
    let mut opened = std::collections::HashSet::new();
    let mut closed = std::collections::HashSet::new();
    wait_for("the first pass to check and release each idle log", || {
        while let Ok(event) = events.next() {
            if event.events().contains(inotify::ReadFlags::OPEN) {
                assert!(opened.insert(event.wd()), "idle log reopened");
            } else {
                assert!(event.events().contains(inotify::ReadFlags::CLOSE_WRITE));
                closed.insert(event.wd());
            }
        }
        opened.len() == idle.len() && closed == opened
    });
    let ticker = host.new_agent("Ticker");
    let schedule = json!({"session": ticker, "name":"tick", "cron":"* * * * *", "prompt":"tick"});
    assert_eq!(host.ask("POST", "/agent-schedules", Some(&schedule)).0, 201);
    std::fs::write(clock, "61000").unwrap();
    wait_for("the next scheduler pass", || host.state(&ticker) == "done");
    assert_eq!(
        goal(&host, &place.root, &["get", &plan])["goal"]["continuation"]["state"],
        "waiting"
    );
    std::fs::remove_dir(folder).unwrap();
    wait_for(
        "the later failed launch to settle the original dependency",
        || {
            let read = goal(&host, &place.root, &["get", &plan]);
            let result = &read["goal"]["continuation"]["dependency_result"];
            result["key"] == key
                && result["outcome"] == "failed"
                && result["evidence"]
                    .as_str()
                    .is_some_and(|s| s.contains("no longer exists"))
        },
    );
    assert!(
        matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)),
        "idle log reopened after discovery"
    );
}

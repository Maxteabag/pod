//! What the Host keeps between two readings of a long chat, and from one change of the fleet to
//! the next, is what it would read anew. A debug build of the Host holds every kept copy against
//! a new one as it uses it; these tests put it through what could make them differ.

use super::*;
use std::sync::atomic::AtomicBool;

fn active(host: &Host, session: &str) -> (u64, String) {
    let (status, told) = host.ask("GET", &format!("/agents/{session}/sessions"), None);
    assert_eq!(status, 200, "{told}");
    let line = &told["active"];
    (
        line["message_count"].as_u64().unwrap(),
        line["preview"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Sends `turns` messages one after another, numbered on from `from`, and waits for the answers.
fn talk(host: &Host, session: &str, from: usize, turns: usize) {
    for n in from..from + turns {
        host.send(
            session,
            &format!("Question {n}"),
            &format!("{session}-kept-{n}"),
        );
        let asked = format!("Question {n}");
        wait_for("the turn", || {
            let told = host.get(&format!("/log?session={session}&limit=4"));
            let rows = told["turns"].as_array().unwrap();
            let question = rows
                .iter()
                .position(|row| row["role"] == "user" && row["text"] == asked.as_str());
            question.is_some_and(|at| rows[at + 1..].iter().any(|row| row["role"] == "assistant"))
                && host.state(session) == "done"
        });
    }
}

#[test]
fn a_long_chats_line_is_the_whole_chats_through_growth_parking_restart_and_new_sessions() {
    let place = Place::new("kept-line");
    // An idle agent closes its log and compacts it after a second.
    let world = [("CLARP_ACTIVE_IDLE_RETIRE_SECS", "1")];
    let host = place.start_in("", &[], &world);
    let session = host.new_agent("Nora");
    let other = host.new_agent("Olav");

    // Three clients read the line all the while the chat grows over several pages: readings
    // begun before a turn's rows end after them, and the slower ones keep their part last.
    let over = AtomicBool::new(false);
    let mut turns = 0;
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                let mut seen = 0;
                while !over.load(Ordering::SeqCst) {
                    let (count, _) = active(&host, &session);
                    assert!(count >= seen, "the chat shrank from {seen} to {count}");
                    seen = count;
                }
            });
        }
        for _ in 0..7 {
            talk(&host, &session, turns, 35);
            turns += 35;
            let (count, preview) = active(&host, &session);
            assert_eq!(count, 2 * turns as u64);
            assert!(
                preview.contains(&format!("Question {}", turns - 1)),
                "{preview}"
            );
        }
        over.store(true, Ordering::SeqCst);
    });
    let whole = active(&host, &session);

    // Parked, its log pruned and compacted; read there, and woken by a turn.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(active(&host, &session), whole);
    talk(&host, &session, turns, 1);
    turns += 1;
    assert_eq!(active(&host, &session).0, 2 * turns as u64);

    // A Host that was killed knows nothing beforehand and says the same.
    let before = active(&host, &session);
    host.kill();
    let host = place.start_in("", &[], &world);
    assert_eq!(active(&host, &session), before);
    talk(&host, &session, turns, 2);
    turns += 2;
    let long = active(&host, &session);
    assert_eq!(long.0, 2 * turns as u64);
    assert_eq!(
        active(&host, &other).0,
        0,
        "one agent's line is not another's"
    );

    // A new session begins with nothing of the one before, and has its own line.
    let rotated = host.post(
        &format!("/agents/{session}/sessions/new"),
        json!({ "mode": "fresh" }),
    );
    let archived = rotated["archived_session"]["history_id"].as_str().unwrap();
    assert_eq!(active(&host, &session).0, 0);
    talk(&host, &session, turns, 1);
    let (count, preview) = active(&host, &session);
    assert_eq!(count, 2);
    assert!(preview.contains(&format!("Question {turns}")), "{preview}");

    // The long one restored is as long as it was, and grows on.
    host.post(
        &format!("/agents/{session}/sessions/{archived}/restore"),
        json!({}),
    );
    assert_eq!(active(&host, &session), long);
    talk(&host, &session, turns + 1, 1);
    assert_eq!(active(&host, &session).0, long.0 + 2);

    // An agent made anew under the name of one that was removed has a chat of its own.
    let (status, told) = host.ask("DELETE", &format!("/agents/{session}"), None);
    assert_eq!(status, 200, "{told}");
    let again = host.post(
        "/agents",
        json!({ "name": "Nora", "session": session, "backend": "scripted" }),
    );
    let again = again["session"].as_str().unwrap();
    assert_eq!(active(&host, again).0, 0);
}

/// What the test expects the Host to know of an agent.
#[derive(Clone)]
struct Expected {
    session: String,
    name: String,
    archived: bool,
}

#[test]
fn a_fleet_that_changes_in_every_way_while_turns_run_is_read_right_after_each_change() {
    let place = Place::new("kept-fleet");
    let host = place.start();
    let talker = host.new_agent("Talker");
    let listener = host.listen();
    let mut fleet: Vec<Expected> = Vec::new();
    let mut gone: Vec<String> = Vec::new();
    // The same changes in every run.
    let mut state = 0x2545_f491_u64;
    let mut pick = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % below as u64).unwrap()
    };
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        // Turns run all the while: each publishes the fleet again, several times.
        scope.spawn(|| {
            let mut n = 0;
            while !over.load(Ordering::SeqCst) {
                host.send(&talker, &format!("Go on {n}"), &format!("kept-talk-{n}"));
                n += 1;
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        for step in 0..160 {
            let at = (!fleet.is_empty()).then(|| pick(fleet.len()));
            match (pick(10), at) {
                (0..=2, _) | (_, None) => {
                    let name = format!("Unit {step}");
                    let mut body = json!({ "name": name, "backend": "scripted" });
                    if let Some(at) = at.filter(|&at| step % 2 == 0 && !fleet[at].archived) {
                        body["role"] = json!("helper");
                        body["parent"] = json!(fleet[at].session);
                    }
                    let made = host.post("/agents", body);
                    let session = made["session"].as_str().unwrap().to_owned();
                    fleet.push(Expected {
                        session,
                        name,
                        archived: false,
                    });
                }
                (3 | 4, Some(at)) => {
                    let name = format!("Renamed {step}");
                    host.post(
                        "/agent-rename",
                        json!({ "session": fleet[at].session, "name": name }),
                    );
                    fleet[at].name = name;
                }
                (5 | 6, Some(at)) => {
                    let archived = !fleet[at].archived;
                    host.post(
                        "/agent-archive",
                        json!({ "session": fleet[at].session, "archived": archived }),
                    );
                    fleet[at].archived = archived;
                }
                (7, Some(at)) => {
                    host.post(
                        "/agent-mute",
                        json!({ "session": fleet[at].session, "muted": step % 2 == 0 }),
                    );
                }
                (8, Some(at)) => {
                    let one = fleet.remove(at);
                    let (status, told) =
                        host.ask("DELETE", &format!("/agents/{}", one.session), None);
                    assert_eq!(status, 200, "{told}");
                    gone.push(one.session);
                }
                (_, Some(at)) => {
                    let choice = if step % 2 == 0 { "hide" } else { "show" };
                    host.post(
                        "/coordination-settings",
                        json!({ "coordination_visibility": choice }),
                    );
                    host.post(
                        "/agent-coordination",
                        json!({ "session": fleet[at].session, "visibility": choice }),
                    );
                }
            }
            for one in &fleet {
                let (status, told) = host.ask("GET", &format!("/agents/{}", one.session), None);
                assert_eq!(status, 200, "step {step}: {told}");
                let told = told.get("agent").unwrap_or(&told);
                assert_eq!(told["session"], one.session, "step {step}");
                assert_eq!(told["persona"], one.name, "step {step}: {told}");
                assert_eq!(
                    !told["archived_at"].is_null(),
                    one.archived,
                    "step {step}: {told}"
                );
            }
            for session in &gone {
                let (status, _) = host.ask("GET", &format!("/agents/{session}"), None);
                assert_eq!(status, 404, "step {step}: {session} was removed");
            }
        }
        over.store(true, Ordering::SeqCst);
    });
    drop(listener);
    // The whole roster, and the same one after a start that reads it anew.
    let names = |host: &Host| {
        let told = host.get("/agents/snapshot");
        let mut names: Vec<(String, String, bool)> = told["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["session"].as_str().unwrap().to_owned(),
                    row["persona"].as_str().unwrap().to_owned(),
                    !row["archived_at"].is_null(),
                )
            })
            .collect();
        names.sort();
        names
    };
    let kept = names(&host);
    host.kill();
    assert_eq!(kept, names(&place.start()));
}

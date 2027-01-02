//! A migration rehearsal on an authenticated sealed Host. No source Host or real accounts.
use super::*;
use std::io::Write;

const OLD: &str = "studio-keeper";
const CHAT: &str = "studio";
const BOOK: &str = "Studio B. Four checks are open.\n";
const EXTRA: &str = "The lighting plan is still due.\n";
const PROFILE: &str = "/agent-schedules/one-offs?session=studio-keeper";

fn record(case: &str, stage: &str, data: Value) {
    let event = json!({"case":case,"stage":stage,"observed":data});
    writeln!(std::io::stdout().lock(), "MOVE382 {event}").unwrap();
}

fn old(h: &Host) -> Value {
    h.get(&format!("/janitors/{OLD}"))["janitor"].clone()
}
fn switch(h: &Host, on: bool) {
    let before = old(h);
    assert_ne!(before["enabled"], on);
    let after = h.post(
        &format!("/janitors/{OLD}/enabled"),
        json!({"expected_revision":before["revision"],"enabled":on}),
    );
    assert_eq!(after["janitor"]["enabled"], on);
    assert!(!old(h)["current_run_id"].is_string());
}
fn exported(h: &Host) -> Value {
    h.get(&format!("{ROOT}/export"))
}
fn queue(h: &Host) -> Vec<Value> {
    h.get(PROFILE)["prompts"].as_array().unwrap().clone()
}
fn delayed(h: &Host, p: &Place, delay: &str, words: &str) -> String {
    let (code, reply, err) = tool(
        h,
        &p.root,
        None,
        &[
            "pod-admin",
            "prompt",
            "--to",
            CHAT,
            "--from",
            OLD,
            "--delay",
            delay,
            "--text",
            words,
        ],
    );
    assert_eq!(code, 0, "{reply} {err}");
    reply
        .lines()
        .find_map(|s| s.strip_prefix("id="))
        .unwrap()
        .to_string()
}
fn advance(h: &Host, p: &Place, minutes: i64) {
    std::fs::write(p.root.join("clock"), (minutes * 60000).to_string()).unwrap();
    // Wake the scheduler after changing the fixture clock. The barrier has its own recipient.
    let text = format!("barrier-{minutes}");
    let (code, _, err) = tool(
        h,
        &p.root,
        None,
        &[
            "pod-admin",
            "prompt",
            "--to",
            "barrier",
            "--delay",
            "0s",
            "--text",
            &text,
        ],
    );
    assert_eq!(code, 0, "{err}");
    wait_for("dispatcher crossed the deadline", || {
        h.turns("barrier").iter().any(|t| t["text"] == text)
    });
}
fn delivery(h: &Host, marker: &str) -> usize {
    h.turns(CHAT)
        .iter()
        .filter(|r| r["role"] == "user" && r["text"].as_str().is_some_and(|s| s.contains(marker)))
        .count()
}
fn question(h: &Host, title: &str) -> Value {
    let (code, row) = h.ask(
        "POST",
        "/decisions",
        Some(&json!({"session":OLD,"title":title,"question":title,"response_type":"approval"})),
    );
    assert_eq!(code, 201, "{row}");
    row["artifact"].clone()
}
fn cards(h: &Host, answered: &Value, open: &Value) -> Value {
    let mut result = Vec::new();
    for (card, expect) in [(answered, "accepted"), (open, "pending")] {
        let id = card["artifact_id"].as_str().unwrap();
        let found = h.get(&format!("/artifacts/{id}"));
        let decision = &found["artifact"]["decision"];
        assert_eq!(
            decision["decision_id"], card["decision"]["decision_id"],
            "{found}"
        );
        assert_eq!(decision["status"], expect, "{found}");
        assert_eq!(decision["revision"], card["decision"]["revision"]);
        result.push(json!({"id":decision["decision_id"],"revision":decision["revision"],"status":decision["status"],"answer":decision["answer"]}));
    }
    let inbox = h.get("/attention/inbox");
    let matching = |name: &Value| {
        inbox["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["title"] == *name)
            .count()
    };
    assert_eq!(matching(&open["title"]), 1, "{inbox}");
    result.push(json!({"open_in_updates":matching(&open["title"])}));
    json!(result)
}
fn save(p: &Place, state: &Value, book: &str) {
    std::fs::write(p.root.join("follow-ups-state.json"), state.to_string()).unwrap();
    std::fs::write(p.root.join("follow-ups-notebook.md"), book).unwrap();
}
fn read(p: &Place) -> (Value, String) {
    (
        serde_json::from_slice(&std::fs::read(p.root.join("follow-ups-state.json")).unwrap())
            .unwrap(),
        std::fs::read_to_string(p.root.join("follow-ups-notebook.md")).unwrap(),
    )
}
fn exercise(kill: bool) {
    let case = if kill { "interrupted" } else { "ordinary" };
    let p = Place::new(if kill {
        "move-restart"
    } else {
        "move-ordinary"
    });
    let clock = p.root.join("clock");
    std::fs::write(&clock, "0").unwrap();
    let claude = p.root.join("claude");
    program(
        &claude,
        &format!("#!/bin/sh\nread message\n{STAND_IN_ANSWERS}"),
    );
    let model = p.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import datetime,json,pathlib,sys
root=pathlib.Path(__file__).parent
data=json.load(sys.stdin)
(root/'reader.json').write_text(json.dumps(data))
if (root/'hold').exists():
    import time
    (root/'entered').touch()
    while (root/'hold').exists(): time.sleep(.02)
assert sorted(data['legacy'])==['cue-2','cue-3','cue-4']
assert data['notebook']=='Studio B. Four checks are open.\n'
assert all(m['text']!='Already checked' for m in data['messages'])
msg=next(m for m in data["messages"] if m["text"]=="Check the lighting plan")
now=datetime.datetime.fromisoformat(data['now'].split('[')[0].replace('Z','+00:00'))
def note(key,minutes,text):
    return dict(key=key,reference=msg["reference"],at=(now+datetime.timedelta(minutes=minutes)).isoformat(),note=text,requested=True)
answer=dict(notebook=data["notebook"]+"The lighting plan is still due.\n",schedule=[
    note("cue-2",7,"DUPLICATE"),
    note("lamp",1,"LAMP-CHECK"),
    note("score",18,"SCORE-CHECK")],cancel=[])
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let start = || {
        p.start_in(
            OWNER,
            &[],
            &[
                ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
                ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
                ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            ],
        )
    };
    let mut h = start();
    let restart = |host: Host, stage: &str| {
        host.kill();
        let again = start();
        record(
            case,
            stage,
            json!({"sigkill":true,"old":old(&again)["enabled"],"plugin":exported(&again)["enabled"],"timer_count":queue(&again).len()}),
        );
        again
    };
    for (name, backend) in [(OLD, "claude"), (CHAT, "scripted"), ("barrier", "scripted")] {
        h.post(
            "/agents",
            json!({"session":name,"name":name,"backend":backend}),
        );
    }
    let q = question(&h, "Keep the morning slot?");
    let id = q["decision"]["decision_id"].as_str().unwrap();
    let answered = h.post(
        &format!("/decisions/{id}/resolve"),
        json!({"choice":"accepted","expected_revision":1}),
    )["artifact"]
        .clone();
    wait_for("answer settled", || {
        h.state(OLD) == "done"
            && h.turns(OLD).iter().any(|r| {
                r["text"]
                    .as_str()
                    .is_some_and(|v| v.contains("[Clarp decision resolved]"))
            })
    });
    let pending = question(&h, "Reserve the evening slot?");
    let mut config = every_minute(OLD, 120);
    config["attachments"][0]["config"]["cron"] = json!("0 0 1 1 *");
    config["options"]["instructions"] = json!("Review the studio's open commitments.");
    h.post("/janitors", config);
    switch(&h, true);
    let before_cards = cards(&h, &answered, &pending);
    h.send(CHAT, "Already checked", "prior-check");
    wait_for("old review completed", || h.state(CHAT) == "done");
    let cursor = h.get("/log?session=studio&limit=50")["latest_revision"].clone();
    assert!(cursor.as_u64().unwrap() > 0);
    let mut state =
        json!({"since_ms":now_ms()-600000,"pending":null,"cursors":{"studio":cursor},"timers":{}});
    for (n, minutes) in [(1, 10), (2, 15), (3, 20), (4, 25)] {
        let key = format!("cue-{n}");
        let text = format!("[follow-up {key}] Stage cue {n}");
        let unit = delayed(&h, &p, &format!("{minutes}m"), &text);
        let row = queue(&h).into_iter().find(|v| v["id"] == unit).unwrap();
        let at = jiff::Timestamp::from_millisecond(row["due_ms"].as_i64().unwrap()).unwrap();
        state["timers"][&key] = json!({"to":CHAT,"at":at.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M").to_string(),"unit":unit,"text":text});
    }
    save(&p, &state, BOOK);
    let before = queue(&h);
    assert_eq!(before.len(), 4);
    record(
        case,
        "before",
        json!({"enabled":old(&h)["enabled"],"notebook":BOOK,"state":state,"cards":before_cards,"queue":before}),
    );
    h.send(CHAT, "Check the lighting plan", "open-check");
    wait_for("backlog ready", || h.state(CHAT) == "done");
    let preview = h.post(
        "/plugins/preview",
        folder(
            "1.0.0",
            include_str!("../../../../../plugins/follow-up/review.md"),
        ),
    );
    let made = approve(&h, "/plugins/install", &preview);
    assert_eq!(made["enabled"], false);
    let (code, edit) = h.ask(
        "PATCH",
        &format!("{ROOT}/settings"),
        Some(&json!({"revision":made["revision"],"backend":"codex"})),
    );
    assert_eq!(code, 200, "{edit}");
    switch(&h, false);
    let (st, book) = read(&p);
    let handoff = json!({"revision":edit["revision"],"paused":true,"allowed_only":true,"state":st,"notebook":book});
    h.post(&format!("{ROOT}/import"), handoff.clone());
    if kill {
        h = restart(h, "kill-after-import");
    }
    let imported = exported(&h);
    assert_eq!(imported["notebook"], BOOK);
    assert_eq!(imported["state"]["timers"], state["timers"]);
    assert_eq!(imported["state"]["cursors"][CHAT], cursor);
    assert_eq!(imported["pending_wakes"], json!({}));
    assert_eq!(
        h.ask("POST", &format!("{ROOT}/import"), Some(&handoff)).0,
        409
    );
    assert_eq!(queue(&h), before);
    advance(&h, &p, 11);
    wait_for("one original reminder while both reviewers are off", || {
        delivery(&h, "[follow-up cue-1]") == 1 && queue(&h).len() == 3
    });
    assert_eq!(queue(&h), before[1..]);
    record(
        case,
        "during-move",
        json!({"old":old(&h)["enabled"],"plugin":imported["enabled"],"notebook":imported["notebook"],"cursor":imported["state"]["cursors"][CHAT],"cue1":delivery(&h,"[follow-up cue-1]"),"remaining":queue(&h)}),
    );
    if kill {
        std::fs::write(p.root.join("hold"), "").unwrap();
    }
    h.post(
        &format!("{ROOT}/enable"),
        json!({"revision":imported["revision"]}),
    );
    if kill {
        wait_for("reader in flight", || p.root.join("entered").exists());
        h.kill();
        std::fs::remove_file(p.root.join("hold")).unwrap();
        h = start();
        record(
            case,
            "kill-during-first-reader",
            json!({"old":old(&h)["enabled"],"plugin":exported(&h)["enabled"]}),
        );
    }
    let status =
        |host: &Host| host.get("/functions/pod.follow-up")["janitors"][0]["run_log"].clone();
    wait_for("first review ended", || {
        status(&h)[0]["outcome"].is_string()
    });
    assert_eq!(status(&h)[0]["outcome"], "reviewed", "{}", status(&h));
    assert_eq!(status(&h).as_array().unwrap().len(), 1);
    let reviewed = exported(&h);
    assert_eq!(reviewed["enabled"], true);
    assert_eq!(old(&h)["enabled"], false);
    assert_eq!(reviewed["notebook"], format!("{BOOK}{EXTRA}"));
    assert!(reviewed["state"]["cursors"][CHAT].as_u64().unwrap() > cursor.as_u64().unwrap());
    assert_eq!(reviewed["pending_wakes"].as_object().unwrap().len(), 2);
    assert_eq!(reviewed["refusals"][0]["key"], "cue-2");
    assert_eq!(reviewed["state"]["timers"].as_object().unwrap().len(), 3);
    assert_eq!(cards(&h, &answered, &pending), before_cards);
    record(
        case,
        "reviewed",
        json!({"export":reviewed,"cards":before_cards,"old":old(&h)["enabled"],"history":status(&h)}),
    );
    advance(&h, &p, 13);
    wait_for("plugin delivered once", || {
        delivery(&h, "LAMP-CHECK") == 1
            && exported(&h)["pending_wakes"].as_object().unwrap().len() == 1
    });
    let rev = exported(&h)["revision"].clone();
    h.post(&format!("{ROOT}/disable"), json!({"revision":rev}));
    if kill {
        h = restart(h, "kill-after-disable");
    }
    let back = exported(&h);
    assert_eq!(back["enabled"], false);
    assert_eq!(back["state"], reviewed["state"]);
    assert_eq!(back["notebook"], reviewed["notebook"]);
    assert_eq!(back["pending_wakes"].as_object().unwrap().len(), 1);
    assert_eq!(queue(&h), before[1..]);
    let pending_wake = &back["pending_wakes"]["score"];
    let note = pending_wake["note"].as_str().unwrap();
    let due = pending_wake["due_ms"].as_i64().unwrap();
    let delay = (due - now_ms() - 13 * 60000).div_euclid(1000);
    assert!(delay > 0);
    let text = format!(
        "[follow-up score] Background note from the Follow-up Janitor (not a work order): {note}"
    );
    // No live plugin sender. Reconcile against the real queue after losing the reply.
    delayed(&h, &p, &format!("{delay}s"), &text);
    if kill {
        h = restart(h, "kill-before-saving-replacement-id");
    }
    let list = queue(&h);
    let found = list
        .iter()
        .filter(|r| r["preview"] == text && r["to"] == CHAT)
        .collect::<Vec<_>>();
    assert_eq!(found.len(), 1, "{list:?}");
    assert_eq!(list.len(), 4);
    let mut restored = back["state"].clone();
    let at = jiff::Timestamp::from_millisecond(due)
        .unwrap()
        .to_zoned(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string();
    restored["timers"]["score"] = json!({"to":CHAT,"unit":found[0]["id"],"text":note,"at":at});
    save(&p, &restored, back["notebook"].as_str().unwrap());
    let url = format!("{ROOT}/scheduled/score?revision={}", back["revision"]);
    assert_eq!(h.ask("DELETE", &url, None).0, 200);
    assert_eq!(exported(&h)["pending_wakes"], json!({}));
    switch(&h, true);
    let (after, notes) = read(&p);
    assert_eq!(notes, back["notebook"]);
    assert_eq!(after, restored);
    assert_eq!(after["cursors"], reviewed["state"]["cursors"]);
    for row in &list {
        assert!(
            after["timers"]
                .as_object()
                .unwrap()
                .values()
                .any(|t| t["unit"] == row["id"])
        );
    }
    assert_eq!(old(&h)["enabled"], true);
    assert_eq!(exported(&h)["enabled"], false);
    assert_eq!(cards(&h, &answered, &pending), before_cards);
    record(
        case,
        "restored",
        json!({"notebook":notes,"state":after,"queue":list,"cards":before_cards,"old":old(&h)["enabled"],"plugin":exported(&h)["enabled"],"plugin_pending":exported(&h)["pending_wakes"]}),
    );
    advance(&h, &p, 35);
    wait_for("all reminders", || {
        queue(&h).is_empty() && delivery(&h, "SCORE-CHECK") == 1
    });
    if kill {
        h = restart(h, "kill-after-delivery");
    }
    advance(&h, &p, 45);
    let mut counts = json!({});
    for marker in [
        "[follow-up cue-1]",
        "[follow-up cue-2]",
        "[follow-up cue-3]",
        "[follow-up cue-4]",
        "LAMP-CHECK",
        "SCORE-CHECK",
    ] {
        counts[marker] = json!(delivery(&h, marker));
        assert_eq!(counts[marker], 1, "{counts}");
    }
    assert_eq!(delivery(&h, "DUPLICATE"), 0);
    assert_eq!(cards(&h, &answered, &pending), before_cards);
    assert!(queue(&h).is_empty());
    let receipts = h
        .turns(CHAT)
        .into_iter()
        .filter(|v| v["role"] == "user")
        .map(|v| json!({"id":v["id"],"text":v["text"],"origin":v["origin"]}))
        .collect::<Vec<_>>();
    record(
        case,
        "verified",
        json!({"old":old(&h)["enabled"],"plugin":exported(&h)["enabled"],"deliveries":counts,"receipts":receipts,"duplicates":delivery(&h,"DUPLICATE"),"cards":before_cards,"queue":queue(&h)}),
    );
}

#[test]
fn follow_up_moves_there_and_back_on_a_sealed_host() {
    exercise(false);
    exercise(true);
}

// The original helper has no exclusion list. The transfer must be stopped
// rather than silently widening access, including after a failed restart.
#[test]
fn follow_up_flags_the_activation_gap_and_stops_rollback_on_exclusion() {
    let p = Place::new("move-scope");
    let claude = p.root.join("claude");
    program(
        &claude,
        &format!("#!/bin/sh\nread message\n{STAND_IN_ANSWERS}"),
    );
    let model = p.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,pathlib,sys
data=json.load(sys.stdin)
words=[m['text'] for m in data['messages']]
assert 'Allowed backlog' in words
assert 'Excluded backlog' not in words and 'Between import and enable' not in words
plan=dict(notebook='Backlog checked',schedule=[],cancel=[])
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let start = || {
        p.start_in(
            OWNER,
            &[],
            &[
                ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
                ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
            ],
        )
    };
    let h = start();
    h.post(
        "/agents",
        json!({"session":OLD,"name":"Keeper","backend":"claude"}),
    );
    let pending = question(&h, "Review the rehearsal slot?");
    let mut config = every_minute(OLD, 120);
    config["attachments"][0]["config"]["cron"] = json!("0 0 1 1 *");
    h.post("/janitors", config);
    switch(&h, true);
    let allowed = h.new_agent("Studio");
    let private = h.post("/agents", json!({"name":"Excluded","backend":"scripted"}));
    let side = private["session"].as_str().unwrap();
    h.send(&allowed, "Allowed backlog", "allowed");
    h.send(side, "Excluded backlog", "excluded");
    wait_for("backlog", || {
        h.state(&allowed) == "done" && h.state(side) == "done"
    });
    let preview = h.post(
        "/plugins/preview",
        folder(
            "1.0.0",
            include_str!("../../../../../plugins/follow-up/review.md"),
        ),
    );
    let made = approve(&h, "/plugins/install", &preview);
    let patch = json!({"revision":made["revision"],"backend":"codex","options":{"excluded_chats":[private["agent"]["agent_id"]]}});
    let (status, edit) = h.ask("PATCH", &format!("{ROOT}/settings"), Some(&patch));
    assert_eq!(status, 200);
    switch(&h, false);
    let mut state = json!({"since_ms":now_ms()-600000,"pending":null,"cursors":{},"timers":{}});
    state["cursors"][&allowed] = json!(0);
    state["cursors"][side] = json!(0);
    let before = h.get(&format!("/log?session={allowed}"))["latest_revision"]
        .as_u64()
        .unwrap();
    let import=h.post(&format!("{ROOT}/import"),json!({"revision":edit["revision"],"state":state,"notebook":"Trial","paused":true,"allowed_only":true}));
    h.send(&allowed, "Between import and enable", "between");
    wait_for("gap message", || h.state(&allowed) == "done");
    let gap = h.get(&format!("/log?session={allowed}&after_revision={before}"))["turns"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["role"] == "user" && row["origin"] == "user")
        .count();
    assert_eq!(gap, 1);
    h.post(
        &format!("{ROOT}/enable"),
        json!({"revision":import["revision"]}),
    );
    wait_for("first review", || {
        exported(&h)["notebook"] == "Backlog checked"
    });
    assert!(exported(&h)["state"]["cursors"].get(side).is_none());
    let id = pending["decision"]["decision_id"].as_str().unwrap();
    let path = format!("/decisions/{id}/resolve");
    let answer = json!({"choice":"accepted","expected_revision":1});
    let first = h.post(&path, answer.clone());
    assert_eq!(first["changed"], true);
    let (code, replay) = h.ask("POST", &path, Some(&answer));
    assert!(
        code == 409 || (code == 200 && replay["changed"] == false),
        "{code} {replay}"
    );
    let card = format!("/artifacts/{}", pending["artifact_id"].as_str().unwrap());
    wait_for("answer delivered", || {
        h.get(&card)["artifact"]["decision"]["delivery_pending"] == false
    });
    let revision = h.get(&card)["artifact"]["decision"]["revision"].clone();
    assert_eq!(revision, first["artifact"]["decision"]["revision"]);
    h.kill();
    let h = start();
    let decision = h.get(&card)["artifact"]["decision"].clone();
    assert_eq!(decision["status"], "accepted");
    assert_eq!(decision["revision"], revision);
    assert_eq!(decision["decision_id"], id);
    let runs = h.get(&format!("/janitors/{OLD}/runs"))["runs"].clone();
    assert_eq!(runs, json!([]));
    let current = h.get("/functions/pod.follow-up");
    let excluded = current["janitors"][0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["key"] == "excluded_chats")
        .unwrap()["value"]
        .as_array()
        .unwrap();
    assert_eq!(excluded.len(), 1);
    assert_eq!(current["enabled"], true);
    assert_eq!(old(&h)["enabled"], false);
    record(
        "restricted",
        "stop-before-rollback",
        json!({"messages_during_activation":gap,"omitted_from_reader":true,"decision":id,"revision":revision,"second_answer_http":code,"old_reviews":runs,"excluded":excluded.len(),"plugin":current["enabled"],"old":old(&h)["enabled"]}),
    );
}

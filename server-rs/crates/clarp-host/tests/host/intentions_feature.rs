//! Intentions as a `PodHostFeature`: registered, it serves `/intentions*`, answers
//! `clarp-admin intention` and is listed in `/server-info`'s `modules`; disabled at boot, it is
//! never registered: its paths answer 404, its command is unknown, `modules` leaves it out, and
//! its observer never runs even with auto-capture asked for.

use super::*;

const CLAUDE_NOTED: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)

sys.stdin.readline()
session_id = "feature-fixture-" + os.environ.get("CLARP_SESSION", "default")

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session_id, **fields}), flush=True)

send("system", subtype="init")
send("assistant", message={"id": "msg_1", "role": "assistant", "content": [
    {"type": "text", "text": "Noted."}
]})
send("result", subtype="success", is_error=False, result="Noted.")
"#;

#[test]
fn registered_intentions_serves_its_routes_command_and_manifest_key() {
    let place = Place::new("intentions-feature-on");
    let host = place.start_with("", &["--modules-preset", "full"]);

    let info = host.get("/server-info");
    assert!(
        info["modules"]
            .as_array()
            .unwrap()
            .contains(&json!("intentions")),
        "{info}"
    );

    let (status, saved) = host.ask(
        "PUT",
        "/intentions/int-feature-1",
        Some(&json!({ "title": "Ship the feature registry", "status": "triaged" })),
    );
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["id"], "int-feature-1", "{saved}");
    assert_eq!(saved["status"], "triaged", "{saved}");

    let (status, one) = host.ask("GET", "/intentions/int-feature-1", None);
    assert_eq!(status, 200, "{one}");
    assert_eq!(one["title"], "Ship the feature registry", "{one}");

    let listed = host.get("/intentions");
    let items = listed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(listed["summary"]["triaged"], 1, "{listed}");

    // `done` stays evidence-gated, answered with the same body as before the extraction.
    let (status, refused) = host.ask(
        "PUT",
        "/intentions/int-feature-1",
        Some(&json!({ "status": "done" })),
    );
    assert_eq!(status, 400, "{refused}");
    assert_eq!(refused["error"], "evidence_required", "{refused}");

    let (exit, stdout, stderr) = tool(
        &host,
        &place.root,
        None,
        &["clarp-admin", "intention", "list"],
    );
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let printed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(printed["items"][0]["id"], "int-feature-1", "{stdout}");

    let (status, removed) = host.ask("DELETE", "/intentions/int-feature-1", None);
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed, json!({ "ok": true, "id": "int-feature-1" }));
    let (status, _) = host.ask("GET", "/intentions/int-feature-1", None);
    assert_eq!(status, 404);
}

#[test]
fn disabled_intentions_is_never_registered_mounts_nothing_and_starts_no_observer() {
    let place = Place::new("intentions-feature-off");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE_NOTED);
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_MODULES_DISABLE", "intentions"),
            // Asked for, but the feature is off: no observer may run.
            ("CLARP_INTENTIONS_AUTO_CAPTURE", "1"),
        ],
    );

    let info = host.get("/server-info");
    let expected: Vec<&str> = clarp_host::modules::Module::ALL
        .iter()
        .map(|module| module.key())
        .filter(|key| *key != "intentions")
        .collect();
    assert_eq!(info["modules"], json!(expected), "{info}");

    for (method, path, body) in [
        ("GET", "/intentions", None),
        ("GET", "/intentions/int-x", None),
        ("PUT", "/intentions/int-x", Some(json!({ "title": "x" }))),
        ("DELETE", "/intentions/int-x", None),
        (
            "POST",
            "/intentions/int-x/action",
            Some(json!({"action":"done"})),
        ),
        ("POST", "/intentions/merge", Some(json!({}))),
        ("POST", "/intentions/promote", Some(json!({}))),
        ("POST", "/intentions/import", Some(json!([]))),
    ] {
        let (status, answer) = host.ask(method, path, body.as_ref());
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }

    let (exit, stdout, stderr) = tool(
        &host,
        &place.root,
        None,
        &["clarp-admin", "intention", "list"],
    );
    assert_ne!(exit, 0, "{stdout}{stderr}");

    // An actionable message of a person, sent to an agent: with the observer running it would be
    // captured into items.json within moments (`intentions_prompt.rs`).
    let alpha = host.post("/agents", json!({ "name": "Alpha", "backend": "claude" }));
    let alpha = alpha["session"].as_str().unwrap().to_string();
    host.send(
        &alpha,
        "Fix the terminal crash when opening from More menu",
        "off-1",
    );
    wait_for("Alpha's turn to finish", || {
        host.turns(&alpha).len() >= 2 && host.state(&alpha) == "done"
    });
    std::thread::sleep(Duration::from_millis(1_500));
    assert!(
        !place.root.join("data/intentions").exists(),
        "a disabled Intentions feature must never touch its store"
    );
}

#[test]
fn intentions_qa_filters_summaries_but_keeps_both_badges() {
    let place = Place::new("intentions-qa");
    let host = place.start_with("", &["--modules-preset", "full"]);
    let info = host.get("/server-info");
    assert!(info["contract"]["host"].as_u64().unwrap() >= 279);
    assert_eq!(info["contract"]["features"]["intentions_hygiene"], 279);
    assert_eq!(
        info["contract"]["features"]["intentions_question_activity"],
        273
    );
    assert_eq!(
        info["contract"]["features"]["decision_catcher_janitor"],
        272
    );
    assert_eq!(info["contract"]["features"]["intentions_transparency"], 271);
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["intentions_qa"],
        270
    );
    let (status, task) = host.ask("PUT", "/intentions/t", Some(&json!({"title":"Build it"})));
    assert_eq!(status, 200, "{task}");
    assert_eq!(task["kind"], "task");
    let (status, q) = host.ask(
        "PUT",
        "/intentions/q",
        Some(&json!({
            "kind":"question","title":"Is it live?", "status":"possibly_dropped"
        })),
    );
    assert_eq!(status, 200, "{q}");
    assert_eq!(
        host.get("/intentions?kind=question")["summary"]["attention"],
        1
    );
    let (status, q) = host.ask(
        "PUT",
        "/intentions/q",
        Some(&json!({
            "status":"verified_done","answer":"Yes","answered_at":123,"answer_message_id":"reply"
        })),
    );
    assert_eq!(status, 200, "{q}");
    assert_eq!(q["answered_at"], 123);
    assert_eq!(q["answer_message_id"], "reply");
    for (suffix, total, done) in [
        ("", 2, 1),
        ("?kind=all", 2, 1),
        ("?kind=task", 1, 0),
        ("?kind=question", 1, 1),
    ] {
        let result = host.get(&format!("/intentions{suffix}"));
        assert_eq!(result["by_kind"], json!({"question":1,"task":1}));
        assert_eq!(result["summary"]["total"], total);
        assert_eq!(result["summary"]["done"], done);
        assert_eq!(result["items"].as_array().unwrap().len(), total);
        if suffix == "?kind=question" {
            assert_eq!(result["items"][0]["answer"], "Yes");
            assert_eq!(result["uncaptured_activity"], json!([]));
            assert_eq!(result["summary"]["uncaptured_count"], 0);
        }
    }
    assert_eq!(host.ask("GET", "/intentions?kind=typo", None).0, 400);
    let (exit, out, err) = tool(
        &host,
        &place.root,
        None,
        &["clarp-admin", "intention", "list", "--kind", "question"],
    );
    assert_eq!(exit, 0, "{out}{err}");
    let listed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(listed["items"][0]["id"], "q");
    assert_eq!(listed["summary"]["total"], 1);
    let (exit, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "intention",
            "triage",
            "cli-q",
            "--kind",
            "question",
            "--title",
            "Who?",
        ],
    );
    assert_eq!(exit, 0, "{out}{err}");
    let (exit, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "intention",
            "complete",
            "cli-q",
            "--answer",
            "Janitor",
        ],
    );
    assert_eq!(exit, 0, "{out}{err}");
    let answered = host.get("/intentions/cli-q");
    assert_eq!(answered["kind"], "question");
    assert_eq!(answered["answer"], "Janitor");
    assert!(answered["answered_at"].as_i64().unwrap() > 0);
}

#[test]
fn intentions_unrouted_disabled_and_clarify_link_to_real_sends() {
    let place = Place::new("intentions-unrouted");
    let (_, claude, _) = routing_model(
        &place,
        &json!([["review",{"kind":"clarify","confidence":0.99,"reason":"No owner","spoken_text":"Who?"}]]),
    );
    let host = place.start_in(
        "",
        &["--modules-preset", "full"],
        &[("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())],
    );
    let alpha = host.new_agent("Alpha");
    let events = host.listen();
    let route = |text: &str, id: &str| {
        host.post(
            "/orchestrator/route-delegation",
            json!({
                "session":alpha,"hands_free":true,"text":text,"client_msg_id":id
            }),
        )
    };
    for _ in 0..2 {
        assert_eq!(
            route("Who owns this", "quick1")["orchestrator"]["action"],
            "disabled"
        );
    }
    wait_for("capture", || {
        host.get("/intentions")["summary"]["total"] == 1
    });
    let question = &host.get("/intentions")["items"][0];
    assert_eq!(question["source_kind"], "quick_chat_unrouted");
    assert_eq!(question["kind"], "question");
    assert_eq!(question["status"], "waiting_on_you");
    assert_eq!(question["owner_session"], "");
    assert_eq!(question["prompt_entries"][0]["message_id"], "quick1");
    let path = format!("/intentions/{}", question["id"].as_str().unwrap());
    host.send(&alpha, "who  OWNS this", "picked1");
    wait_for("linked", || host.get(&path)["owner_session"] == alpha);
    let linked = host.get(&path);
    assert_eq!(linked["status"], "active");
    assert_eq!(linked["summary"], "");
    assert_eq!(linked["status_history"][1]["actor"], "user");
    wait_for("refresh", || {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "intention-updated" && e["id"] == question["id"])
    });
    host.post(
        "/orchestrator/settings",
        json!({"enabled":true,"provider":"claude"}),
    );
    assert_eq!(
        route("Please review this", "quick2")["orchestrator"]["action"],
        "clarify"
    );
    wait_for("clarify capture", || {
        host.get("/intentions")["summary"]["total"] == 2
    });
    let task = &host.get("/intentions?kind=task")["items"][0];
    assert_eq!(task["status"], "waiting_on_you");
    host.send(&alpha, "Changed wording", "quick2");
    wait_for("linked by id", || {
        host.get("/intentions?kind=task")["items"][0]["owner_session"] == alpha
    });
}

#[test]
fn intentions_actions_dispatch_and_record_explicit_user_choices() {
    let place = Place::new("intentions-actions");
    let host = place.start_with("", &["--modules-preset", "full"]);
    let agent = host.new_agent("Ada");
    host.post("/orchestrator/route-delegation", json!({
        "session":agent,"hands_free":true,"text":"Why did this fail?","client_msg_id":"unanswered"
    }));
    wait_for("unassigned question", || {
        host.get("/intentions")["summary"]["total"] == 1
    });
    let id = host.get("/intentions")["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = host.post(
        &format!("/intentions/{id}/action"),
        json!({"action":"reask","target_session":agent}),
    );
    assert_eq!(routed["intention"]["owner_session"], agent);
    assert_eq!(routed["intention"]["summary"], "");
    assert_eq!(routed["intention"]["status"], "active");
    wait_for("question in chat", || {
        host.conversation(&agent).iter().any(|(role, text)| {
            role == "user" && text.contains("[From Q&A]") && text.contains("Why did this fail?")
        }) && host.state(&agent) == "done"
    });
    let act = |body: Value| host.ask("POST", "/intentions/example/action", Some(&body));
    assert_eq!(act(json!({"action":"done"})).0, 404);
    assert_eq!(
        host.ask(
            "PUT",
            "/intentions/example",
            Some(&json!({"title":"Ship","source_prompts":["Ship the build"],"status":"blocked"}))
        )
        .0,
        200
    );
    assert_eq!(act(json!({"action":"bogus"})).0, 400);
    assert_eq!(act(json!({"action":"resume"})).0, 400);
    assert_eq!(
        act(json!({"action":"resume","target_session":"missing-agent"})).0,
        404
    );
    assert_eq!(host.get("/intentions/example")["status"], "blocked");
    let (code, answer) =
        act(json!({"action":"resume","target_session":agent,"note":"Send results"}));
    assert_eq!(code, 200, "{answer}");
    assert_eq!(answer["dispatched_session"], agent);
    assert_eq!(answer["intention"]["status"], "active");
    assert_eq!(answer["intention"]["owner_name"], "Ada");
    wait_for("resume in chat", || {
        host.conversation(&agent).iter().any(|(role, text)| {
            role == "user"
                && text.contains("[From Intentions]")
                && text.contains("Ship the build")
                && text.contains("Send results")
        })
    });
    wait_for("first turn finished", || host.state(&agent) == "done");
    let answer = act(json!({"action":"reask"})).1;
    assert_eq!(answer["dispatched_session"], agent);
    assert_eq!(
        answer["intention"]["status_history"][2]["note"],
        "Re-asked from Q&A"
    );
    wait_for("reask in chat", || {
        host.conversation(&agent).iter().any(|(role, text)| {
            role == "user" && text.contains("[From Q&A]") && text.contains("Ship")
        })
    });
    for (action, status, note) in [
        ("done", "done", "Marked done by user"),
        ("dismiss", "closed", "Dismissed by user"),
    ] {
        let (code, answer) = act(json!({"action":action}));
        assert_eq!(code, 200, "{answer}");
        assert_eq!(answer["intention"]["status"], status);
        let saved = host.get("/intentions/example");
        let last = saved["status_history"].as_array().unwrap().last().unwrap();
        assert_eq!(last["actor"], "user");
        assert_eq!(last["note"], note);
    }
}

#[test]
fn intentions_show_owner_and_helper_jobs() {
    let place = Place::new("intentions-jobs");
    let host = place.start_with("", &["--modules-preset", "full"]);
    let owner = host.new_agent("Owner");
    host.post("/agents",json!({"name":"Builder","backend":"scripted","parent":owner,"role":"helper","session":"builder-1"}));
    assert_eq!(
        host.ask(
            "PUT",
            "/intentions/build",
            Some(&json!({"title":"Build","owner_session":owner}))
        )
        .0,
        200
    );
    let mut worker = place.command("sleep").arg("60").spawn().unwrap();
    for (session, id) in [(owner.as_str(), "owner-job"), ("builder-1", "helper-job")] {
        let (code, _, said) = tool(
            &host,
            &place.root,
            Some(worker.id()),
            &[
                "clarp-agent-bg",
                session,
                "job-upsert",
                id,
                "build",
                "Compile",
                "detail",
            ],
        );
        assert_eq!(code, 0, "{said}");
    }
    let (status, body) = host.ask(
        "PUT",
        "/intentions/novel",
        Some(&json!({
            "kind":"question","title":"What happens on page 30?","owner_session":owner
        })),
    );
    assert_eq!(status, 200, "{body}");
    let item = host.get("/intentions/build");
    let question = host.get("/intentions?kind=question")["items"][0].clone();
    worker.kill().unwrap();
    worker.wait().unwrap();
    assert_eq!(item["active_jobs"][0]["id"], "owner-job", "{item}");
    assert_eq!(item["active_jobs"][1]["id"], "helper-job");
    assert_eq!(item["active_workers"][0]["session"], "builder-1");
    assert_eq!(item["live_summary"], "Running: Compile");
    assert_eq!(question["id"], "novel");
    assert_eq!(question["worker_sessions"], json!([]));
    assert_eq!(question["live_state"], "idle");
    for key in ["active_jobs", "active_workers", "live_summary"] {
        assert!(question.get(key).is_none(), "{question}");
    }
}

fn catcher_host(place: &Place) -> (Host, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("POD_JANITOR_LOCAL_URL", &url),
            ("POD_JANITOR_LOCAL_MODEL", "fixture"),
        ],
    );
    let defaults = catcher(&host)["current_config"].clone();
    assert_eq!(defaults["enabled"], true);
    assert_eq!(defaults["debounce_seconds"], 6);
    assert_eq!(defaults["hook"], "on_turn_finished");
    patch_janitor(&host, "capture", json!({"enabled":false}));
    patch_janitor(&host, "decision_catcher", json!({"debounce_seconds":0}));
    (host, listener)
}

fn catcher(host: &Host) -> Value {
    host.get("/modules/intentions")["janitors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == "decision_catcher")
        .unwrap()
        .clone()
}

fn patch_janitor(host: &Host, id: &str, settings: Value) {
    let (status, body) = host.ask(
        "PATCH",
        &format!("/modules/intentions/janitors/{id}"),
        Some(&settings),
    );
    assert_eq!(status, 200, "{body}");
}

fn janitor_request(listener: &TcpListener, janitor: &str) -> (TcpStream, Value) {
    let (socket, content) = janitor_content(listener, janitor);
    (
        socket,
        serde_json::from_str(content.as_str().unwrap()).unwrap(),
    )
}

fn janitor_content(listener: &TcpListener, janitor: &str) -> (TcpStream, Value) {
    let mut connection = None;
    wait_for("classifier request", || {
        connection = listener.accept().ok();
        connection.is_some()
    });
    let (mut socket, _) = connection.unwrap();
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let request = whole_request(&mut socket);
    assert!(
        request
            .to_lowercase()
            .contains(&format!("x-pod-janitor-id: {janitor}")),
        "{request}"
    );
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    let body: Value = serde_json::from_str(body).unwrap();
    (socket, body["messages"][1]["content"].clone())
}

fn classifier_request(listener: &TcpListener, text: &str) -> TcpStream {
    let (socket, input) = janitor_request(listener, "decision_catcher");
    assert!(
        input["candidate"].as_str().unwrap().contains(text),
        "{input}"
    );
    socket
}

fn classify(mut socket: TcpStream, verdict: Value) {
    let body = json!({"choices":[{"message":{"content":verdict.to_string()}}],
            "usage":{"total_tokens":33}})
    .to_string();
    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

#[test]
fn decision_catcher_ignores_invented_options_but_publishes_a_real_choice() {
    let place = Place::new("decision-calibration");
    let (host, listener) = catcher_host(&place);
    let session = host.new_agent("Writer");
    let questions =
        || host.get(&format!("/artifacts?session={session}&type=question"))["artifacts"].clone();
    let stories = "Which specific childhood stories do you picture Lucas telling Erika, and which do you picture him telling Vilde?";
    host.send(&session, stories, "stories");
    classify(
        classifier_request(&listener, stories),
        json!({
            "action":"create_decision","response_type":"single_choice","blocks_progress":true,
            "title":"Childhood Stories for Erika and Vilde","question":stories,
            "options":[{"id":"specify","label":"Specify stories for each conversation"},
                       {"id":"later","label":"Decide later"},{"id":"own","label":"Write my own answer"}]
        }),
    );
    wait_for("ignored fabricated choice", || {
        catcher(&host)["run_log"][0]["outcome"] == "ignored"
    });
    assert_eq!(questions(), json!([]));
    assert_eq!(host.get("/attention?decision_format=2")["count"], 0);

    let database = "Which database should I provision, Postgres or SQLite?";
    host.send(&session, database, "database");
    classify(
        classifier_request(&listener, database),
        json!({
            "action":"create_decision","response_type":"single_choice","blocks_progress":false,
            "title":"Provision database","question":database,
            "options":[{"id":"pg","label":"Postgres"},{"id":"sqlite","label":"SQLite"}]
        }),
    );
    wait_for("published database choice", || {
        catcher(&host)["run_log"][0]["outcome"] == "created"
    });
    assert_eq!(host.get("/attention?decision_format=2")["count"], 1);
    let cards = questions();
    assert_eq!(cards.as_array().unwrap().len(), 1);
    let decision = &cards[0]["decision"];
    assert_eq!(decision["blocks_progress"], false);
    assert_eq!(decision["options"][0]["label"], "Postgres");
    assert_eq!(decision["options"][1]["label"], "SQLite");
}

#[test]
fn decision_catcher_publishes_once_and_rechecks_before_writing() {
    let place = Place::new("decision-catcher");
    let (host, listener) = catcher_host(&place);
    let logged = |reason: &str, tokens: u64| {
        wait_for(reason, || {
            catcher(&host)["run_log"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| {
                    r["reason"] == reason && r["outcome"] == "skipped" && r["tokens_used"] == tokens
                })
        });
    };
    // The scripted backend echoes the text. Hold inference until a competing
    // write is visible, without depending on scheduling or a fixed sleep.
    let pending = |session: &str, id: &str| {
        host.send(session, "Should I deploy now?", id);
        classifier_request(&listener, "Should I deploy now?")
    };
    let respond = |socket| {
        let verdict = json!({"action":"create_decision","response_type":"approval",
            "title":"Deploy the service","question":"Should I deploy now?",
            "context":"The release is ready.","yes_label":"Deploy","no_label":"Wait",
            "blocks_progress":true,"urgency":"normal"});
        classify(socket, verdict);
    };
    let cards = |session: &str| {
        host.get(&format!("/artifacts?session={session}&type=decision"))["artifacts"]
            .as_array()
            .unwrap()
            .clone()
    };
    let first = host.new_agent("Catcher");
    respond(pending(&first, "first"));
    wait_for("native decision", || host.get("/attention")["count"] == 1);
    let made = cards(&first);
    assert_eq!(made.len(), 1);
    let card = &made[0];
    assert_eq!(card["decision"]["status"], "pending");
    assert_eq!(card["payload"]["source"], "decision_catcher");
    assert_eq!(
        card["reference_id"],
        format!(
            "decision-catcher:{}:{}",
            card["agent_id"].as_str().unwrap(),
            card["payload"]["source_message_id"].as_str().unwrap()
        )
    );
    assert_eq!(
        host.get("/attention")["items"][0]["decision_id"],
        card["decision"]["decision_id"]
    );
    wait_for("recorded usage", || {
        catcher(&host)["run_log"][0]["tokens_used"] == 33
    });
    host.send(&first, "Should I deploy now?", "first");
    host.send(&first, "Should I deploy now?", "second");
    logged("already_asked", 0);
    assert_eq!(cards(&first).len(), 1);

    let manual = host.new_agent("Manual");
    let held = pending(&manual, "manual");
    let (status, response) = host.ask(
        "POST",
        "/decisions",
        Some(&json!({
            "session":manual,"title":"Native request","question":"Deploy now?"
        })),
    );
    assert_eq!(status, 201, "{response}");
    respond(held);
    logged("already_asked", 33);
    assert_eq!(cards(&manual).len(), 1);

    let replied = host.new_agent("Replied");
    let held = pending(&replied, "ask");
    host.send(&replied, "No, wait.", "answer");
    respond(held);
    logged("user_replied", 33);
    assert!(cards(&replied).is_empty());

    let disabled = host.new_agent("Disabled");
    let held = pending(&disabled, "ask-before");
    patch_janitor(&host, "decision_catcher", json!({"enabled":false}));
    respond(held);
    logged("disabled", 33);
    host.send(&disabled, "Should I deploy now?", "ask-after");
    logged("disabled", 0);
    assert!(cards(&disabled).is_empty());
    assert_eq!(host.get("/attention")["count"], 2);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn screenshot_reaches_model_immediately_then_reply_repairs_subject_after_tell_user() {
    let place = Place::new("intentions-screenshot");
    let (tokens, release, holds) = coordination::stand_in(&place);
    let program = place.root.join("claude");
    let answer = "No custom Home Screen widgets are published.";
    let script = std::fs::read_to_string(&program)
        .unwrap()
        .replace("on it", answer);
    std::fs::write(&program, script).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", program.to_str().unwrap()),
            ("POD_JANITOR_LOCAL_URL", &url),
            ("POD_JANITOR_LOCAL_MODEL", "fixture"),
        ],
    );
    patch_janitor(&host, "capture", json!({"debounce_seconds":0}));
    patch_janitor(&host, "decision_catcher", json!({"enabled":false}));
    host.post(
        "/agents",
        json!({"name":"Oak","session":"oak","backend":"claude"}),
    );
    std::fs::write(holds.join("oak"), "").unwrap();
    let dir = place.root.join("data/uploads/oak");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir
        .canonicalize()
        .unwrap()
        .join("u-0123456789abcdef01234567-screen.data");
    image::RgbImage::new(3, 2)
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    host.send(
        "oak",
        &format!("There's no widgets? {}", path.display()),
        "widgets",
    );
    // The assistant is still blocked. The first request must carry actual pixels.
    let (socket, parts) = janitor_content(&listener, "capture");
    assert_eq!(parts.as_array().unwrap().len(), 2);
    assert_eq!(parts[0]["type"], "text");
    let input: Value = serde_json::from_str(parts[0]["text"].as_str().unwrap()).unwrap();
    let prompt = "There's no widgets? [attachment]";
    assert_eq!(input["messages"], json!([{"role":"user","text":prompt}]));
    assert_eq!(parts[1]["type"], "image_url");
    assert!(
        parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,iVBOR")
    );
    classify(
        socket,
        json!({"action":"create","kind":"question","title":"Quick Tiles",
        "summary":"Are widgets available in Quick Tiles?"}),
    );
    wait_for("question created", || {
        host.get("/intentions")["summary"]["total"] == 1
    });
    let id = host.get("/intentions")["items"][0]["id"].clone();
    let token = || std::fs::read_to_string(tokens.join("oak")).unwrap_or_default();
    wait_for("turn running", || !token().is_empty());
    let note = "I'll check.";
    let told = host.post(
        "/tools/run",
        json!({"tool":"clarp-admin",
        "argv":["tell-user","--from","oak","--text",note],
        "env":{"CLARP_PROVIDER_TURN":token()}}),
    );
    assert_eq!(told["exit"], 0, "{told}");
    let (socket, input) = janitor_request(&listener, "capture");
    assert_eq!(
        input["messages"],
        json!([{"role":"assistant","type":"note","text":note}])
    );
    assert_eq!(input["open_intentions"][0]["source_prompt"], prompt);
    classify(
        socket,
        json!({"action":"set_state","id":id,"state":"in_progress"}),
    );
    wait_for("ack recorded", || {
        host.get("/intentions")["items"][0]["status"] == "active"
    });
    std::fs::write(release.join("oak"), "").unwrap();
    let (socket, input) = janitor_request(&listener, "capture");
    assert_eq!(
        input["messages"],
        json!([{"role":"assistant","text":answer}])
    );
    assert_eq!(input["open_intentions"][0]["source_prompt"], prompt);
    assert_eq!(input["open_intentions"][0]["title"], "Quick Tiles");
    classify(
        socket,
        json!({"action":"answer_question","id":id,"title":"Home Screen widgets",
        "summary":"Are widgets available?","answer":answer,"evidence":answer}),
    );
    wait_for("question answered", || {
        host.get("/intentions")["summary"]["done"] == 1
    });
    let saved = host.get("/intentions");
    assert_eq!(saved["items"][0]["id"], id);
    assert_eq!(saved["items"][0]["title"], "Home Screen widgets");
    assert_eq!(saved["items"][0]["summary"], "Are widgets available?");
    assert_eq!(saved["items"][0]["answer"], answer);
    assert_eq!(saved["items"][0]["status"], "verified_done");
}

#[test]
fn tell_user_from_coordination_answers_the_question_before_idle_check() {
    let place = Place::new("intentions-tell-user");
    let (tokens, release, holds) = coordination::stand_in(&place);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            (
                "CLARP_CLAUDE_PROGRAM",
                place.root.join("claude").to_str().unwrap(),
            ),
            ("POD_JANITOR_LOCAL_URL", &url),
            ("POD_JANITOR_LOCAL_MODEL", "fixture"),
        ],
    );
    patch_janitor(&host, "capture", json!({"debounce_seconds":0}));
    patch_janitor(&host, "decision_catcher", json!({"debounce_seconds":0}));
    host.post(
        "/agents",
        json!({"name":"Oak","session":"oak","backend":"claude"}),
    );
    let hold = || std::fs::write(holds.join("oak"), "").unwrap();
    let finish = || {
        std::fs::write(release.join("oak"), "").unwrap();
        wait_for("Oak settled", || host.state("oak") == "done");
    };
    let token = || std::fs::read_to_string(tokens.join("oak")).unwrap_or_default();
    let note = "42 tests passed. Want to explore further?";
    let capture = |role: &str, text: &str, verdict: Value| {
        let (socket, input) = janitor_request(&listener, "capture");
        let mut message = json!({"role":role,"text":text});
        if text == note {
            message["type"] = json!("note");
        }
        assert_eq!(input["messages"], json!([message]));
        classify(socket, verdict);
        input
    };
    hold();
    let question = "How many tests passed in the nightly build?";
    host.send("oak", question, "nightly");
    capture(
        "user",
        question,
        json!({"action":"create","kind":"question",
        "title":"Nightly results","summary":question}),
    );
    wait_for("question saved and turn running", || {
        !token().is_empty() && host.get("/intentions")["summary"]["total"] == 1
    });
    let first = token();
    let id = host.get("/intentions")["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/intentions/{id}");
    finish();
    capture("assistant", "on it", json!({"action":"ignore"}));

    // The follow-up turn is hidden. Its note alone must reach the janitor,
    // even before the turn finishes, with the original message ID as evidence.
    hold();
    let (exit, _, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "prompt",
            "--from",
            "remote-helper",
            "--to",
            "oak",
            "--text",
            "Private result",
        ],
    );
    assert_eq!(exit, 0, "{err}");
    wait_for("coordination turn", || {
        !token().is_empty() && token() != first
    });
    let told = host.post(
        "/tools/run",
        json!({"tool":"clarp-admin",
        "argv":["tell-user","--from","oak","--text",note],
        "env":{"CLARP_PROVIDER_TURN":token()}}),
    );
    assert_eq!(told["exit"], 0, "{told}");
    let receipt: Value = serde_json::from_str(told["stdout"].as_str().unwrap()).unwrap();
    assert!(receipt["message_id"].as_str().unwrap().contains("-tell-"));
    let input = capture(
        "assistant",
        note,
        json!({"action":"answer_question",
        "id":id,"answer":"42","evidence":"42 tests passed."}),
    );
    assert_eq!(input["open_intentions"][0]["id"], id);
    assert_eq!(input["open_intentions"][0]["source_prompt"], question);
    wait_for("answered by note", || {
        host.get(&path)["status"] == "verified_done"
    });
    finish();

    // Wait for a real idle sweep by letting it flag a different open item.
    let (status, body) = host.ask(
        "PUT",
        "/intentions/control",
        Some(&json!({
            "title":"Unanswered control","owner_session":"oak","status":"active"
        })),
    );
    assert_eq!(status, 200, "{body}");
    patch_janitor(
        &host,
        "idle",
        json!({"enabled":true,"interval_seconds":1,"idle_threshold_seconds":0}),
    );
    wait_for("control flagged", || {
        host.get("/intentions/control")["status"] == "possibly_dropped"
    });
    let saved = host.get(&path);
    assert_eq!(saved["status"], "verified_done");
    assert_eq!(saved["answer"], "42");
    assert_eq!(saved["answer_message_id"], receipt["message_id"]);
    assert_eq!(saved["evidence"][0]["label"], "42 tests passed.");
    assert_eq!(host.get("/attention?decision_format=2")["count"], 0);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn model_decides_whether_a_short_message_is_a_question() {
    let place = Place::new("intentions-reaction");
    let (host, listener) = catcher_host(&place);
    patch_janitor(&host, "decision_catcher", json!({"enabled":false}));
    patch_janitor(
        &host,
        "capture",
        json!({"enabled":true,"debounce_seconds":0}),
    );
    let session = host.new_agent("Reader");
    host.send(&session, "you lost the thread?", "reaction");
    let (socket, input) = janitor_request(&listener, "capture");
    assert_eq!(input["messages"][0]["text"], "you lost the thread?");
    classify(socket, json!({"action":"ignore"}));
    wait_for("reaction ignored", || {
        host.get("/modules/intentions")["janitors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|j| {
                j["id"] == "capture"
                    && j["run_log"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["outcome"] == "ignored")
            })
    });
    assert_eq!(host.get("/intentions")["summary"]["total"], 0);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn two_fork_answers_reach_capture_before_main_finishes_and_survive_idle() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let fixture = conversation_fork::Forking::with_env(
        "intentions-forks",
        None,
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("POD_JANITOR_LOCAL_URL", &url),
            ("POD_JANITOR_LOCAL_MODEL", "fixture"),
        ],
    );
    let host = &fixture.host;
    patch_janitor(host, "decision_catcher", json!({"enabled":false}));
    let main = fixture.busy_for_an_agent()["turn"]["turn_id"].clone();
    std::fs::write(fixture.at("finish-fork"), "").unwrap();
    let exchanges = [
        (
            "U: What happens on page 30?",
            "Lucas returns to the empty house.",
        ),
        (
            "U: And the stories?",
            "He tells Erika about his childhood in fragments.",
        ),
    ];
    let mut ids = Vec::new();
    for (index, (ask, answer)) in exchanges.iter().enumerate() {
        std::fs::write(fixture.at("fork-answer"), answer).unwrap();
        host.send("oak", ask, &format!("ask-{index}"));
        wait_for("fork replied and main still running", || {
            let live = host.get("/live?session=oak");
            live["turn"]["turn_id"] == main
                && host.get("/log?session=oak&limit=100")["turns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["text"] == *answer)
        });
        let log = host.get("/log?session=oak&limit=100");
        let reply = log["turns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["text"] == *answer)
            .unwrap();
        ids.push(reply["id"].clone());
    }
    assert_ne!(ids[0], ids[1]);
    // Both exchanges can arrive within the same debounce window. The model
    // returns one action per request, with no technical receipt in either.
    for (ask, answer) in exchanges {
        let (socket, input) = janitor_request(&listener, "capture");
        assert_eq!(
            input["messages"],
            json!([
                {"role":"user","text":ask}, {"role":"assistant","text":answer}
            ])
        );
        classify(
            socket,
            json!({"action":"create","kind":"question","title":ask,
            "summary":ask,"answer":answer,"evidence":answer}),
        );
    }
    let questions = || host.get("/intentions?kind=question");
    wait_for("both questions answered", || {
        questions()["summary"]["done"] == 2
    });
    assert_eq!(host.get("/live?session=oak")["turn"]["turn_id"], main);
    assert!(!fixture.at("main-gone").exists());
    std::fs::write(fixture.at("finish-main"), "").unwrap();
    wait_for("main settled", || host.state("oak") == "done");
    let (status, body) = host.ask(
        "PUT",
        "/intentions/control",
        Some(&json!({
            "title":"Pending control","owner_session":"oak","status":"active"
        })),
    );
    assert_eq!(status, 200, "{body}");
    patch_janitor(
        host,
        "idle",
        json!({"enabled":true,"interval_seconds":1,"idle_threshold_seconds":0}),
    );
    wait_for("idle sweep", || {
        host.get("/intentions/control")["status"] == "possibly_dropped"
    });
    let saved = questions();
    assert_eq!(saved["summary"]["total"], 2);
    for ((ask, answer), id) in exchanges.iter().zip(ids) {
        let item = saved["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["title"] == *ask)
            .unwrap();
        assert_eq!(item["status"], "verified_done");
        assert_eq!(item["answer"], *answer);
        assert_eq!(item["answer_message_id"], id);
        assert_eq!(item["evidence"][0]["label"], *answer);
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn hygiene_obeys_settings_guards_edits_and_skips_unchanged_chats() {
    let place = Place::new("intentions-hygiene");
    let (host, listener) = catcher_host(&place);
    patch_janitor(&host, "decision_catcher", json!({"enabled":false}));
    host.post(
        "/agents",
        json!({"name":"Oak","session":"oak","backend":"claude"}),
    );
    let hygiene = || {
        host.get("/modules/intentions")["janitors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == "hygiene")
            .unwrap()
            .clone()
    };
    let cfg = hygiene()["current_config"].clone();
    assert_eq!(cfg["enabled"], true);
    assert_eq!(cfg["interval_seconds"], 1800);
    let run = || {
        host.ask(
            "POST",
            "/modules/intentions/janitors/hygiene/run",
            Some(&json!({})),
        )
        .0
    };
    patch_janitor(&host, "hygiene", json!({"enabled":false}));
    assert_eq!(run(), 409);
    patch_janitor(&host, "hygiene", json!({"enabled":true,"hook":"manual"}));
    for (id, title, status) in [
        ("todo", "Publish the budget", "captured"),
        ("noise", "Say the requested phrase", "captured"),
        ("old", "Old title", "closed"),
    ] {
        assert_eq!(
            host.ask(
                "PUT",
                &format!("/intentions/{id}"),
                Some(&json!({"title":title,"owner_session":"oak","status":status}))
            )
            .0,
            200
        );
    }
    assert_eq!(run(), 202);
    let (socket, input) = janitor_request(&listener, "hygiene");
    assert_eq!(input["open_intentions"].as_array().unwrap().len(), 2);
    classify(
        socket,
        json!({"actions":[
            {"action":"dismiss","id":"todo","reason":"mistake"},
            {"action":"dismiss","id":"noise","reason":"voice test"},
            {"action":"clarify","id":"old","title":"Old title changed"},
            {"action":"verify_done","id":"todo","evidence":"Build 3514"}
        ]}),
    );
    wait_for("dismissal", || {
        host.get("/intentions/noise")["status"] == "closed"
    });
    assert_eq!(host.get("/intentions/todo")["status"], "captured");
    assert_eq!(host.get("/intentions/old")["title"], "Old title");
    assert_eq!(run(), 202);
    wait_for("unchanged receipt", || {
        hygiene()["run_log"][0]["reason"] == "unchanged"
    });
    assert!(listener.accept().is_err());
    patch_janitor(
        &host,
        "hygiene",
        json!({"hook":"interval","interval_seconds":1}),
    );
    host.ask(
        "PUT",
        "/intentions/todo",
        Some(&json!({"title":"Publish revised budget"})),
    );
    let (socket, _) = janitor_request(&listener, "hygiene");
    patch_janitor(&host, "hygiene", json!({"hook":"manual"}));
    classify(
        socket,
        json!({"action":"clarify","id":"todo","title":"Budget"}),
    );
    wait_for("stale response", || {
        hygiene()["run_log"][0]["reason"] == "audit_snapshot_changed"
    });
    assert_eq!(
        host.get("/intentions/todo")["title"],
        "Publish revised budget"
    );
}

#[test]
fn capture_uses_prior_messages_only_for_context_and_applies_multiple_actions() {
    let place = Place::new("intentions-context");
    let (host, listener) = catcher_host(&place);
    patch_janitor(&host, "decision_catcher", json!({"enabled":false}));
    patch_janitor(
        &host,
        "capture",
        json!({"enabled":true,"hook":"on_user_message","debounce_seconds":0}),
    );
    let s = host.new_agent("Recorder");
    let first = "Design a recording module and document its API.";
    host.send(&s, first, "first");
    let (socket, input) = janitor_request(&listener, "capture");
    assert_eq!(input["recent_context"], json!([]));
    classify(
        socket,
        json!({"actions":[
            {"action":"create","title":"Design recording module","summary":"Design the recording module"},
            {"action":"create","title":"Document API","summary":"Document the API"}
        ]}),
    );
    wait_for("two tasks", || {
        host.get("/intentions")["summary"]["total"] == 2 && host.state(&s) == "done"
    });
    let follow = "Make it easy for agents to access and document automatic upload.";
    host.send(&s, follow, "second");
    let (socket, input) = janitor_request(&listener, "capture");
    let context = input["recent_context"].as_array().unwrap();
    assert_eq!(context[0]["text"], first);
    assert!(context.iter().all(|r| r["text"] != follow));
    assert_eq!(input["messages"], json!([{"role":"user","text":follow}]));
    let actions=input["open_intentions"].as_array().unwrap().iter().map(|r|
        json!({"action":"refine_merge","id":r["id"],"title":format!("Recordings: {}",r["title"].as_str().unwrap()),"summary":"Support automatic upload of recordings"})
    ).collect::<Vec<_>>();
    classify(socket, json!({"actions":actions}));
    wait_for("both titles updated", || {
        host.get("/intentions")["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["title"].as_str().unwrap().starts_with("Recordings:"))
            .count()
            == 2
    });
}

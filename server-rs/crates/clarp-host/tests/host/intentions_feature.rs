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
    let claude = place.root.join("claude-decision-catcher");
    program(
        &claude,
        &format!(
            r#"#!/usr/bin/env python3
import json, os, sys, urllib.request
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)
incoming = json.loads(sys.stdin.readline())
text = "\n".join(b["text"] for b in incoming["message"]["content"] if b.get("type") == "text")
session = os.environ.get("CLARP_SESSION", "default")
req = urllib.request.Request(
    {url:?},
    data=json.dumps({{"session": session, "prompt": text}}).encode(),
    headers={{"Content-Type": "application/json", "X-Pod-Janitor-Id": "decision_catcher"}},
    method="POST",
)
with urllib.request.urlopen(req, timeout=30) as resp:
    verdict = resp.read().decode()
def send(kind, **fields):
    print(json.dumps({{"type": kind, "session_id": "dc-" + session, **fields}}), flush=True)
send("system", subtype="init")
send("assistant", message={{"id": "msg_1", "role": "assistant", "content": [{{"type": "text", "text": verdict}}]}})
send("result", subtype="success", is_error=False, result=verdict, usage={{"input_tokens": 20, "output_tokens": 13}})
"#
        ),
    );
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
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
    (socket, body["prompt"].clone())
}

fn classifier_request(listener: &TcpListener, text: &str) -> TcpStream {
    let (socket, prompt) = janitor_content(listener, "decision_catcher");
    assert!(prompt.as_str().unwrap_or("").contains(text), "{prompt}");
    socket
}

fn classify(mut socket: TcpStream, verdict: Value) {
    let body = verdict.to_string();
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
    // Drain the decision_catcher trigger for the "No, wait." turn if it fires.
    let no_wait_req = classifier_request(&listener, "No, wait.");
    classify(no_wait_req, json!({"action": "ignore"}));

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

const CLAUDE_JANITOR_HARNESS: &str = r#"#!/usr/bin/env python3
import json
import os
import pathlib
import sys
import urllib.request
import uuid

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
incoming = json.loads(sys.stdin.readline())
text = "\n".join(
    block["text"]
    for block in incoming["message"]["content"]
    if block.get("type") == "text"
)
session = os.environ.get("CLARP_SESSION", "")
turn_token = os.environ.get("CLARP_PROVIDER_TURN", "")
host_url = os.environ.get("CLARP_SERVER_URL", "")
tools_token = os.environ.get("CLARP_TOOL_TOKEN", "")

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "jan-" + session, **fields}), flush=True)

def run_admin(argv):
    req = urllib.request.Request(
        host_url.rstrip("/") + "/tools/run",
        data=json.dumps({
            "tool": "clarp-admin",
            "argv": argv,
            "env": {"CLARP_PROVIDER_TURN": turn_token},
        }).encode(),
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {tools_token}",
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=15) as resp:
        return json.loads(resp.read().decode())

reply = "Noted."
if session == "clarp-intentions-janitor":
    log_path = root / "janitor_turns.jsonl"
    record = {
        "session": session,
        "has_turn_token": bool(turn_token),
        "text": text,
    }
    if "Trigger: hygiene" in text:
        listed = run_admin(["intention", "list", "--open-only"])
        assert listed["exit"] == 0, f"list --open-only failed: {listed}"
        hist = run_admin(["intention", "history", "oak", "--all"])
        record["history_exit"] = hist["exit"]
        if hist["exit"] == 0:
            record["history_count"] = json.loads(hist["stdout"])["count"]
        searched = run_admin(["intention", "history", "oak", "--search", "number 15"])
        assert searched["exit"] == 0 and json.loads(searched["stdout"])["count"] == 1, f"history --search failed: {searched}"
        if (root / "do_hygiene_mutations").exists():
            (root / "do_hygiene_mutations").unlink()
            for argv in [
                ["intention", "merge", "--sources", "sub-mp,sub-mp-2", "--target", "parent-mp", "--note", "Sub-requirements belong in Managed Pod"],
                ["intention", "verify", "todo", "--evidence", "Verified via git log: commit abc1234 landed"],
                ["intention", "answer", "q1", "--answer", "42 tests passed", "--evidence", "Confirmed via pod-status-fork"],
                ["intention", "close", "stale", "--reason", "No longer needed"],
            ]:
                res = run_admin(argv)
                assert res["exit"] == 0, f"failed {argv}: {res}"
        reply = "Hygiene sweep complete."
    elif "Trigger: chat_activity" in text:
        if "Check why the staging build failed" in text:
            res = run_admin([
                "intention", "create",
                "--id", "int-staging-1",
                "--owner", "oak",
                "--kind", "task",
                "--title", "Investigate staging build failure",
                "--summary", "Check why the staging build failed",
                "--status", "active",
            ])
            assert res["exit"] == 0, f"create failed: {res}"
        reply = "Captured."
    with log_path.open("a") as f:
        f.write(json.dumps(record) + "\n")

send("system", subtype="init")
send("assistant", message={"id": "msg_" + uuid.uuid4().hex[:8], "role": "assistant", "content": [
    {"type": "text", "text": reply}
]})
send("result", subtype="success", is_error=False, result=reply)
"#;

#[test]
fn intentions_janitor_runs_as_real_pod_agent_with_full_tools_and_no_vetoes() {
    let place = Place::new("intentions-agent-janitor-hygiene");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE_JANITOR_HARNESS);
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    patch_janitor(&host, "decision_catcher", json!({"enabled": false}));
    patch_janitor(&host, "capture", json!({"enabled": false}));
    patch_janitor(&host, "hygiene", json!({"enabled": false}));
    host.post(
        "/agents",
        json!({"name": "Oak", "session": "oak", "backend": "claude"}),
    );

    // Send 15 user turns (30 committed messages total: > 24 message old blind spot!).
    for i in 1..=15 {
        host.send(
            "oak",
            &format!("Turn message number {i}"),
            &format!("m-{i}"),
        );
        wait_for("oak turn settled", || {
            host.turns("oak")
                .iter()
                .filter(|row| row["role"] == "assistant")
                .count()
                >= i
                && host.state("oak") == "done"
        });
    }

    // Hygiene disabled -> 409.
    let run = || {
        host.ask(
            "POST",
            "/modules/intentions/janitors/hygiene/run",
            Some(&json!({})),
        )
        .0
    };
    assert_eq!(run(), 409);

    // Enable hygiene in manual mode and seed open intentions that old hard-coded
    // Rust vetoes used to block (different-word merge, non-verbatim verify/answer, close real task).
    patch_janitor(&host, "hygiene", json!({"enabled": true, "hook": "manual"}));
    for (id, body) in [
        (
            "parent-mp",
            json!({"title": "Managed Pod enterprise rollout", "summary": "Core rollout plan", "owner_session": "oak", "status": "active"}),
        ),
        (
            "sub-mp",
            json!({"title": "Add OAuth token refresh", "owner_session": "oak", "status": "captured"}),
        ),
        (
            "sub-mp-2",
            json!({"title": "Enforce org residency tiers", "owner_session": "oak", "status": "captured"}),
        ),
        (
            "todo",
            json!({"title": "Publish the budget", "owner_session": "oak", "status": "captured"}),
        ),
        (
            "q1",
            json!({"kind": "question", "title": "How many tests passed?", "owner_session": "oak", "status": "active"}),
        ),
        (
            "stale",
            json!({"title": "Old placeholder task", "owner_session": "oak", "status": "active"}),
        ),
    ] {
        assert_eq!(
            host.ask("PUT", &format!("/intentions/{id}"), Some(&body)).0,
            200
        );
    }

    std::fs::write(place.root.join("do_hygiene_mutations"), "").unwrap();
    assert_eq!(run(), 202);

    wait_for("hygiene agent applied all mutations", || {
        host.get("/intentions/sub-mp")["status"] == "closed"
            && host.get("/intentions/todo")["status"] == "verified_done"
            && host.get("/intentions/q1")["status"] == "verified_done"
            && host.get("/intentions/stale")["status"] == "closed"
    });

    // Verify all mutations succeeded without brittle Rust vetoes, and batch merge
    // preserved existing parent summary while appending both merged bullets.
    assert_eq!(host.get("/intentions/sub-mp")["superseded_by"], "parent-mp");
    assert_eq!(
        host.get("/intentions/sub-mp-2")["superseded_by"],
        "parent-mp"
    );
    let parent = host.get("/intentions/parent-mp");
    assert_eq!(parent["status"], "active");
    let parent_summary = parent["summary"].as_str().unwrap();
    assert!(parent_summary.contains("Core rollout plan"), "{parent}");
    assert!(
        parent_summary.contains("- Add OAuth token refresh"),
        "{parent}"
    );
    assert!(
        parent_summary.contains("- Enforce org residency tiers"),
        "{parent}"
    );
    assert_eq!(host.get("/intentions/q1")["answer"], "42 tests passed");
    assert_eq!(
        host.get("/intentions/todo")["evidence"][0]["label"],
        "Verified via git log: commit abc1234 landed"
    );

    // Verify the janitor ran as a real Pod agent with turn token, full toolkit prompt,
    // and full chat history (> 24 messages).
    let log_path = place.root.join("janitor_turns.jsonl");
    let first_line = std::fs::read_to_string(&log_path)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    let turn: Value = serde_json::from_str(&first_line).unwrap();
    assert_eq!(turn["session"], "clarp-intentions-janitor");
    assert_eq!(turn["has_turn_token"], true);
    assert_eq!(turn["history_exit"], 0);
    assert!(
        turn["history_count"].as_u64().unwrap() >= 30,
        "history must exceed old 24-message cap: {turn}"
    );
    let prompt_text = turn["text"].as_str().unwrap();
    assert!(prompt_text.contains("pod-status-fork"), "{prompt_text}");
    assert!(prompt_text.contains("pod-sub-agent"), "{prompt_text}");
    assert!(
        prompt_text.contains("pod-admin intention history"),
        "{prompt_text}"
    );
    assert!(
        prompt_text.contains("Strict false-close guard"),
        "{prompt_text}"
    );
    assert!(
        prompt_text.contains("Fast-path answered questions"),
        "{prompt_text}"
    );
    assert!(prompt_text.contains("authoritative"), "{prompt_text}");

    // Verify telemetry recorded in /modules/intentions run_log.
    let hygiene = || {
        host.get("/modules/intentions")["janitors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == "hygiene")
            .unwrap()
            .clone()
    };
    wait_for("hygiene run receipt recorded", || {
        hygiene()["run_log"]
            .as_array()
            .is_some_and(|log| !log.is_empty() && log[0]["outcome"] == "completed")
    });

    // Running hygiene a second time must NOT skip forever with a static SHA-256 checkpoint!
    assert_eq!(run(), 202);
    wait_for(
        "second hygiene run executed (no SHA-256 skip-forever)",
        || {
            std::fs::read_to_string(&log_path)
                .map(|s| s.lines().count() >= 2)
                .unwrap_or(false)
        },
    );
}

#[test]
fn capture_and_idle_trigger_real_pod_agent_janitor() {
    let place = Place::new("intentions-agent-janitor-capture");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE_JANITOR_HARNESS);
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    patch_janitor(&host, "decision_catcher", json!({"enabled": false}));
    patch_janitor(&host, "hygiene", json!({"enabled": false}));
    patch_janitor(
        &host,
        "capture",
        json!({"enabled": true, "hook": "on_user_message", "debounce_seconds": 0}),
    );
    host.post(
        "/agents",
        json!({"name": "Oak", "session": "oak", "backend": "claude"}),
    );

    host.send("oak", "Check why the staging build failed", "stage-1");
    wait_for("intentions janitor agent captured the task", || {
        let (status, body) = host.ask("GET", "/intentions/int-staging-1", None);
        status == 200 && body["status"] == "active"
    });
    assert_eq!(
        host.get("/intentions/int-staging-1")["title"],
        "Investigate staging build failure"
    );

    // Idle check still flags stale open items as possibly_dropped.
    patch_janitor(
        &host,
        "idle",
        json!({"enabled": true, "interval_seconds": 1, "idle_threshold_seconds": 0}),
    );
    wait_for("idle check flags staging task", || {
        host.get("/intentions/int-staging-1")["status"] == "possibly_dropped"
    });
}

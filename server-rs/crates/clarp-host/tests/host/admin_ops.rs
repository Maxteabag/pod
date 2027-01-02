use super::*;

/// Forwards two `/tools/run` calls to the real Host, dropping the TCP response on the first
/// call after the Host completes it, and verifying the retry carries the exact same `call_id`.
fn drop_first_tool_reply(host: &Host) -> (String, std::thread::JoinHandle<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (upstream, token) = (host.address.clone(), host.token.clone());
    let worker = std::thread::spawn(move || {
        let mut first_id = String::new();
        let mut first_reply = Value::Null;
        for first in [true, false] {
            let mut connection = None;
            wait_for("the tool to connect", || {
                connection = listener.accept().ok().map(|(socket, _)| socket);
                connection.is_some()
            });
            let mut connection = connection.unwrap();
            connection.set_nonblocking(false).unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let request = whole_request(&mut connection);
            let (head, body) = request.split_once("\r\n\r\n").unwrap();
            assert!(head.starts_with("POST /tools/run "), "{head}");
            let body: Value = serde_json::from_str(body).unwrap();
            let call_id = body["call_id"]
                .as_str()
                .expect("write tool must send call_id")
                .to_string();
            let (status, reply) =
                clarp_host::admin::post(&upstream, "/tools/run", &token, &body).unwrap();
            assert_eq!((status, &reply["exit"]), (200, &json!(0)), "{reply}");
            if first {
                first_id = call_id;
                first_reply = reply;
                // Close without replying so the client retries with the same `call_id`.
                continue;
            }
            assert_eq!(call_id, first_id, "retry must reuse the same call_id");
            assert_eq!(reply, first_reply, "Host must replay identical ToolAnswer");
            let reply_text = reply.to_string();
            write!(
                connection,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply_text}",
                reply_text.len()
            )
            .unwrap();
        }
        (first_id, first_reply)
    });
    (address, worker)
}

#[test]
fn admin_prompt_retries_idempotently_across_lost_reply_and_warns_when_unanswered() {
    let place = Place::new("admin-write-idempotency");
    let host = place.start();
    let session = host.new_agent("Ada");

    // 1. Direct duplicate POSTs to /tools/run with the same `call_id` execute once.
    let direct_body = json!({
        "tool": "clarp-admin",
        "argv": ["prompt", "--to", &session, "--origin", "automation", "--text", "once-only-body"],
        "cwd": place.root.display().to_string(),
        "env": {},
        "call_id": "call-direct-dedup-1",
    });
    let r1 = host.post("/tools/run", direct_body.clone());
    let r2 = host.post("/tools/run", direct_body);
    assert_eq!(r1["exit"], json!(0), "{r1}");
    assert_eq!(r2, r1);
    wait_for("first prompt turn settles", || {
        host.turns(&session)
            .iter()
            .filter(|row| {
                row["role"] == "user"
                    && row["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("once-only-body"))
            })
            .count()
            == 1
    });

    // 2. Real CLI retry when the first HTTP reply is dropped delivers the prompt once.
    let (proxy_addr, proxy) = drop_first_tool_reply(&host);
    let retried = place
        .host_command()
        .args([
            "tool",
            "clarp-admin",
            "prompt",
            "--to",
            &session,
            "--origin",
            "automation",
            "--text",
            "retried-once-body",
        ])
        .current_dir(&place.root)
        .env("CLARP_HOST_ADDR", &proxy_addr)
        .env("CLARP_HOST_TOKEN", &host.token)
        .env("CLARP_TEST_TOOL_RETRY_DELAY_MS", "20")
        .ended();
    assert!(
        retried.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&retried.stderr)
    );
    let (call_id, _reply) = proxy.join().unwrap();
    assert!(call_id.starts_with("call-"), "{call_id}");
    wait_for("retried prompt appears in log", || {
        host.turns(&session).iter().any(|row| {
            row["role"] == "user"
                && row["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("retried-once-body"))
        })
    });
    let turns = host.turns(&session);
    let count_once = turns
        .iter()
        .filter(|row| {
            row["role"] == "user"
                && row["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("once-only-body"))
        })
        .count();
    let count_retried = turns
        .iter()
        .filter(|row| {
            row["role"] == "user"
                && row["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("retried-once-body"))
        })
        .count();
    assert_eq!(count_once, 1, "direct duplicate call must deliver once");
    assert_eq!(count_retried, 1, "retried CLI prompt must deliver once");

    // 3. When retries are exhausted on an unanswered write, stderr warns and shows how to read back.
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_addr = closed_listener.local_addr().unwrap().to_string();
    drop(closed_listener);
    let unanswered = place
        .host_command()
        .args([
            "tool",
            "clarp-admin",
            "prompt",
            "--to",
            &session,
            "--origin",
            "automation",
            "--text",
            "maybe landed",
        ])
        .current_dir(&place.root)
        .env("CLARP_HOST_ADDR", &dead_addr)
        .env("CLARP_HOST_TOKEN", &host.token)
        .env("CLARP_TEST_TOOL_RETRY_DELAY_MS", "10")
        .ended();
    assert_eq!(unanswered.status.code(), Some(69));
    let stderr = String::from_utf8_lossy(&unanswered.stderr);
    assert!(stderr.contains("does not answer"), "{stderr}");
    assert!(stderr.contains("may yet land"), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "pod-admin search \"maybe landed\" --session {session}"
        )),
        "{stderr}"
    );
}

#[test]
fn admin_doctor_backup_skills_and_release_guidance_work_end_to_end() {
    let place = Place::new("admin-ops-911");
    let owner = "admin-ops-owner-token";
    let host = place.start_with(owner, &[]);
    let _session = host.new_agent("Ada");
    let run = |args: &[&str]| tool(&host, &place.root, None, args);

    // 1. `clarp-admin doctor` (human and JSON)
    // Whether it is OK depends on the agent CLIs of the machine it runs on: it is not while
    // none is ready, and it says so with a line for each.
    let (exit, stdout, stderr) = run(&["clarp-admin", "doctor"]);
    assert!(exit == 0 || exit == 1, "{exit} {stderr}");
    assert!(stdout.contains("OK    Host:"), "{stdout}");
    assert!(stdout.contains("OK    Data:"), "{stdout}");
    assert!(stdout.contains("OK    Agents:"), "{stdout}");
    let history = "OK    Artifact history: 0.0 MiB, and 0.0 MiB in files only earlier versions use";
    assert!(stdout.contains(history), "{stdout}");
    for cli in ["Claude Code:", "Codex:", "OpenCode:"] {
        assert!(stdout.contains(cli), "{cli} {stdout}");
    }
    let verdict = if exit == 0 { "Ready:" } else { "Not ready:" };
    assert!(
        stdout.lines().last().unwrap_or("").starts_with(verdict),
        "{stdout}"
    );

    let (exit, stdout, stderr) = run(&["clarp-admin", "doctor", "--json"]);
    assert!(exit == 0 || exit == 1, "{exit} {stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["ok"], json!(exit == 0), "{report}");
    let backends = report["backends"].as_array().unwrap();
    for id in ["muse", "deepseek"] {
        assert!(
            backends
                .iter()
                .any(|row| row["id"] == id && row["state"].is_string()),
            "doctor must explain the readiness of {id}"
        );
    }
    assert_eq!(report["contact_pictures"]["enabled"], false);
    assert!(report["contact_pictures"]["warning"].is_null());
    if report["backends_ready"] == 0 {
        assert_eq!(report["ok"], false, "{report}");
    }
    assert_eq!(report["contract"], clarp_host::edge::HOST_CONTRACT);
    assert!(report["agents"]["total"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(report["agents"]["broken"], json!([]));
    assert!(report["open_files"]["open"].as_u64().unwrap_or(0) > 0);
    assert_eq!(
        report["disk"]["artifact_history"],
        json!({ "bytes": 0, "earlier_files_bytes": 0 })
    );

    // 2. `clarp-admin backup create` takes the owner's token or an agent's turn
    let backup_dir = place.root.join("backup-out");
    let tools_token = clarp_host::tool_token(owner);
    let refused = place
        .host_command()
        .args([
            "tool",
            "clarp-admin",
            "backup",
            "create",
            backup_dir.to_str().unwrap(),
        ])
        .current_dir(&place.root)
        .env("CLARP_HOST_ADDR", &host.address)
        .env("CLARP_TOOL_TOKEN", &tools_token)
        .env_remove("CLARP_HOST_TOKEN")
        .ended();
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("verified_turn_required"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // 3. `clarp-admin backup create` and `verify` succeed, and detect tampering
    let (exit, stdout, stderr) = run(&[
        "clarp-admin",
        "backup",
        "create",
        backup_dir.to_str().unwrap(),
    ]);
    assert_eq!(exit, 0, "{stderr}");
    let created: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(created["ok"], true, "{created}");
    assert!(created["databases"].as_u64().unwrap_or(0) >= 2, "{created}");

    let (exit, stdout, stderr) = run(&[
        "clarp-admin",
        "backup",
        "verify",
        backup_dir.to_str().unwrap(),
    ]);
    assert_eq!(exit, 0, "{stderr}");
    let verified: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(verified["ok"], true, "{verified}");
    assert!(
        verified["verified"].as_u64().unwrap_or(0) >= 2,
        "{verified}"
    );

    // Tamper with backed-up fleet.db -> verify reports failure
    let fleet_copy = backup_dir.join("fleet.db");
    let mut bytes = std::fs::read(&fleet_copy).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(&fleet_copy, bytes).unwrap();
    let (exit, stdout, _stderr) = run(&[
        "clarp-admin",
        "backup",
        "verify",
        backup_dir.to_str().unwrap(),
    ]);
    assert_eq!(exit, 1, "{stdout}");
    let bad: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(bad["ok"], false, "{bad}");

    // 4. `backup restore`, `skills repair-links`, `update`, `rollback` (both `pod-admin` and `clarp-admin`)
    let (exit, _stdout, stderr) = run(&[
        "pod-admin",
        "backup",
        "restore",
        backup_dir.to_str().unwrap(),
    ]);
    assert_eq!(exit, 1, "{stderr}");
    assert!(
        stderr.contains("pod-admin backup restore:"),
        "expected offline restore verification refusal: {stderr}"
    );

    for admin in ["pod-admin", "clarp-admin"] {
        let (exit, stdout, stderr) = run(&[admin, "skills", "repair-links"]);
        assert_eq!(exit, 0, "{admin}: {stderr}");
        let repaired: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(repaired["ok"], true, "{admin}: {repaired}");

        let (exit, _stdout, stderr) = run(&[admin, "update"]);
        assert_eq!(exit, 69, "{admin}: {stderr}");
        assert!(stderr.contains("install-host"), "{admin}: {stderr}");
        assert!(
            !stderr.contains("not available on this Host yet"),
            "{admin}: {stderr}"
        );

        let (exit, _stdout, stderr) = run(&[admin, "rollback"]);
        assert_eq!(exit, 69, "{admin}: {stderr}");
        assert!(
            stderr.contains("install-host --rollback"),
            "{admin}: {stderr}"
        );
        assert!(
            !stderr.contains("not available on this Host yet"),
            "{admin}: {stderr}"
        );
    }
}

#[test]
fn portable_doctor_explains_missing_picture_key_without_generating_an_image() {
    let place = Place::new("picture-readiness");
    let host = place.start_with("fixture-owner", &["--contact-pictures"]);
    let (_, out, why) = tool(&host, &place.root, None, &["pod-admin", "doctor", "--json"]);
    let report: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{why}"));
    let pictures = &report["contact_pictures"];
    assert_eq!(pictures["enabled"], true);
    assert_eq!(pictures["configured"], false);
    assert!(pictures["warning"].as_str().unwrap().contains("OpenAI key"));
}

#[test]
fn a_prompt_asked_again_after_the_host_died_unanswering_is_delivered_once() {
    let place = Place::new("admin-write-across-a-restart");
    let host = place.start();
    let session = host.new_agent("Ada");
    // What the tool sends again, with the same `call_id`, when no answer reached it.
    let call = json!({
        "tool": "clarp-admin",
        "argv": ["prompt", "--to", &session, "--origin", "automation", "--text", "the report"],
        "cwd": place.root.display().to_string(),
        "env": {},
        "call_id": "call-across-a-restart",
    });
    let given = |host: &Host| {
        host.turns(&session)
            .iter()
            .filter(|row| row["role"] == "user" && row["text"] == "the report")
            .count()
    };
    assert_eq!(host.post("/tools/run", call.clone())["exit"], 0);
    wait_for("the message to be kept", || given(&host) == 1);
    host.kill();

    let host = place.start();
    assert_eq!(host.post("/tools/run", call.clone())["exit"], 0);
    // A message sent after it: once that is in the chat, so is a second copy of the first.
    host.send(&session, "the next message", "next");
    wait_for("the next message to be kept", || {
        host.turns(&session)
            .iter()
            .any(|row| row["text"] == "the next message")
    });
    assert_eq!(given(&host), 1, "{:?}", host.turns(&session));

    // The same words in another call are another message.
    let mut again = call;
    again["call_id"] = json!("call-said-once-more");
    assert_eq!(host.post("/tools/run", again)["exit"], 0);
    wait_for("the same words said again", || given(&host) == 2);
}

#[test]
fn a_delayed_prompt_asked_again_after_the_host_died_unanswering_is_delivered_once() {
    let place = Place::new("delayed-prompt-across-a-restart");
    let host = place.start();
    let session = host.new_agent("Ada");
    let call = json!({
        "tool": "clarp-admin",
        "argv": ["prompt", "--to", &session, "--delay", "1s", "--text", "look again"],
        "cwd": place.root.display().to_string(),
        "env": {},
        "call_id": "call-delayed-across-a-restart",
    });
    let given = |host: &Host| {
        host.turns(&session)
            .iter()
            .filter(|row| row["role"] == "user" && row["text"] == "look again")
            .count()
    };
    let first = host.post("/tools/run", call.clone());
    assert_eq!(first["exit"], 0, "{first}");
    host.kill();

    let host = place.start();
    assert_eq!(host.post("/tools/run", call.clone()), first);
    wait_for("the delayed prompt", || given(&host) >= 1);
    // Asked for once more when it has been delivered, and then another one behind it.
    host.kill();
    let host = place.start();
    assert_eq!(host.post("/tools/run", call), first);
    let (exit, _, why) = tool(
        &host,
        &place.root,
        None,
        &[
            "pod-admin",
            "prompt",
            "--to",
            &session,
            "--delay",
            "2s",
            "--text",
            "the last",
        ],
    );
    assert_eq!(exit, 0, "{why}");
    wait_for("the prompt behind it", || {
        host.turns(&session)
            .iter()
            .any(|row| row["text"] == "the last")
    });
    assert_eq!(given(&host), 1, "{:?}", host.turns(&session));
}

/// A write of the tool whose answer never came: the Host kept it and died, and the same call is
/// sent again to the Host that started anew. Both answers.
fn asked_again_after_a_kill(place: &Place, host: Host, argv: &[&str]) -> (Host, Value, Value) {
    let call = json!({
        "tool": "pod-admin",
        "argv": argv,
        "cwd": place.root.display().to_string(),
        "env": {},
        "call_id": format!("call-{}-again", argv[0]),
    });
    let first = host.post("/tools/run", call.clone());
    host.kill();
    let host = place.start();
    let second = host.post("/tools/run", call);
    (host, first, second)
}

/// A goal of Ada's that is hers to let wait.
fn goal_of(place: &Place, host: &Host, ada: &str) -> String {
    host.send(ada, &json!({"session": ada}).to_string(), "bind");
    wait_for("the asker to have a session", || host.state(ada) == "done");
    let commitment = json!({
        "outcome": "Get the result", "criteria": ["It arrives"], "limits": "None", "enroll": true,
    });
    let plan = goal(
        host,
        &place.root,
        &["create", ada, "work", "Work", "[]", &commitment.to_string()],
    );
    plan["plan_id"].as_str().unwrap().to_string()
}

#[test]
fn a_request_asked_again_after_the_host_died_unanswering_is_one_request_its_goal_waits_on() {
    let place = Place::new("request-across-a-restart");
    let host = place.start();
    let (ada, ben) = (host.new_agent("Ada"), host.new_agent("Ben"));
    let plan = &goal_of(&place, &host, &ada);
    let argv = [
        "request", "--to", &ben, "--from", &ada, "--goal", plan, "--text", "the task",
    ];
    let (host, first, second) = asked_again_after_a_kill(&place, host, &argv);
    assert_eq!(first["exit"], 0, "{first}");
    assert_eq!(second["exit"], 0, "{second}");
    let id = |answer: &Value| {
        let said: Value = serde_json::from_str(answer["stdout"].as_str().unwrap()).unwrap();
        said["request_id"].as_str().unwrap().to_string()
    };
    assert_eq!(id(&second), id(&first));
    let wake = goal(&host, &place.root, &["get", plan])["goal"]["continuation"].clone();
    assert_eq!(wake["dependency_key"], format!("peer:{}", id(&first)));
    assert_eq!(wake["state"], "waiting", "{wake}");
    host.send(&ben, "the next message", "next");
    wait_for("the next message to be kept", || {
        host.turns(&ben)
            .iter()
            .any(|row| row["text"] == "the next message")
    });
    let turns = host.turns(&ben);
    let asked = turns.iter().filter(|row| {
        let text = row["text"].as_str().unwrap_or_default();
        row["role"] == "user" && text.ends_with("the task")
    });
    assert_eq!(asked.count(), 1, "{turns:?}");
}

#[test]
fn a_goal_is_not_set_to_wait_when_nobody_can_say_whether_its_request_arrived_before() {
    let place = Place::new("request-log-unread");
    let host = place.start();
    let (ada, ben) = (host.new_agent("Ada"), host.new_agent("Ben"));
    let plan = &goal_of(&place, &host, &ada);
    let snapshot = host.get("/agents/snapshot");
    let rows = snapshot["agents"].as_array().unwrap();
    let row = rows.iter().find(|row| row["session"] == ben.as_str());
    let of_ben = row.unwrap()["agent_id"].as_str().unwrap();
    let of_ben = place.root.join("data/agents").join(of_ben);
    drop(host);
    for beside in ["log.db-wal", "log.db-shm", "boot-view.json"] {
        let _ = std::fs::remove_file(of_ben.join(beside));
    }
    std::fs::write(of_ben.join("log.db"), "this is no log\n".repeat(500)).unwrap();

    let host = place.start();
    let call = json!({
        "tool": "pod-admin",
        "argv": ["request", "--to", ben, "--from", ada, "--goal", plan, "--text", "the task"],
        "cwd": place.root.display().to_string(),
        "env": {},
        "call_id": "call-request-unread",
    });
    let answer = host.post("/tools/run", call);
    assert_eq!(answer["exit"], 5, "{answer}");
    let said = answer["stderr"].as_str().unwrap();
    assert!(said.contains("could not be read"), "{answer}");
    let wake = goal(&host, &place.root, &["get", plan])["goal"]["continuation"].clone();
    assert_ne!(wake["state"], "waiting", "{wake}");
}

#[test]
fn an_agent_asked_for_again_after_the_host_died_unanswering_is_made_once() {
    let place = Place::new("agent-across-a-restart");
    let host = place.start();
    let boss = host.new_agent("Boss");
    let argv = [
        "agent",
        "create",
        "Nia",
        "--parent",
        &boss,
        "--role",
        "helper",
        "--backend",
        "scripted",
    ];
    let (host, first, second) = asked_again_after_a_kill(&place, host, &argv);
    assert_eq!(first["exit"], 0, "{first}");
    assert_eq!(second["exit"], 0, "{second}");
    let snapshot = host.get("/agents/snapshot");
    let made: Vec<&Value> = snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["persona"] == "Nia")
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    let session = |answer: &Value| {
        let said: Value = serde_json::from_str(answer["stdout"].as_str().unwrap()).unwrap();
        said["session"].clone()
    };
    assert_eq!(session(&first), made[0]["session"]);
    assert_eq!(session(&second), made[0]["session"]);
}

#[test]
fn a_schedule_asked_for_again_after_the_host_died_unanswering_is_made_once() {
    let place = Place::new("schedule-across-a-restart");
    let host = place.start();
    let ada = host.new_agent("Ada");
    let argv = [
        "schedule",
        "add",
        "--name",
        "Morning",
        "--cron",
        "0 6 * * *",
        "--prompt",
        "look",
        &ada,
    ];
    let (host, first, second) = asked_again_after_a_kill(&place, host, &argv);
    assert_eq!(first["exit"], 0, "{first}");
    assert_eq!(second, first);
    let kept = host.get("/agent-schedules");
    assert_eq!(kept["schedules"].as_array().unwrap().len(), 1, "{kept}");
}

/// An agent that can fork itself: it has a conversation.
fn forking_agent(host: &Host) -> String {
    let boss = host.new_agent("Boss");
    host.send(&boss, &json!({"session": boss}).to_string(), "bind");
    wait_for("the parent to have a session", || {
        host.state(&boss) == "done"
    });
    boss
}

/// The helpers whose name begins so, each with how often it was given the task.
fn helpers_told(host: &Host, name: &str, task: &str) -> Vec<(String, usize)> {
    let snapshot = host.get("/agents/snapshot");
    let rows = snapshot["agents"].as_array().unwrap().iter();
    let named = rows.filter(|row| row["persona"].as_str().unwrap().starts_with(name));
    named
        .map(|row| {
            let session = row["session"].as_str().unwrap();
            let turns = host.turns(session);
            let told = turns.iter().filter(|row| {
                row["role"] == "user" && row["text"].as_str().unwrap().contains(task)
            });
            (session.to_string(), told.count())
        })
        .collect()
}

#[test]
fn a_fork_asked_for_again_after_the_host_died_unanswering_is_the_same_helpers() {
    let place = Place::new("fork-across-a-restart");
    let host = place.start();
    let boss = forking_agent(&host);
    let argv = [
        "agent", "fork", "Nia", "--from", &boss, "--count", "2", "--task", "the task",
    ];
    let (host, first, second) = asked_again_after_a_kill(&place, host, &argv);
    assert_eq!(first["exit"], 0, "{first}");
    assert_eq!(second, first);
    let told = helpers_told(&host, "Nia", "the task");
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told.iter().all(|(_, times)| *times == 1), "{told:?}");

    // Another call has no helper of its own by that name.
    let other = host.post(
        "/tools/run",
        json!({
            "tool": "pod-admin", "argv": argv, "cwd": place.root.display().to_string(),
            "env": {}, "call_id": "call-fork-another",
        }),
    );
    assert_eq!(other["exit"], 1, "{other}");
    let said = other["stdout"].as_str().unwrap();
    assert_eq!(said.matches("contact_occupied").count(), 2, "{other}");
    assert_eq!(helpers_told(&host, "Nia", "the task"), told);
}

#[test]
fn a_helper_made_as_the_host_died_gets_its_task_when_its_fork_is_asked_for_again() {
    let place = Place::new("fork-without-a-task");
    let host = place.start();
    let boss = forking_agent(&host);
    let call = json!({
        "tool": "pod-admin",
        "argv": ["agent", "fork", "Nia", "--from", boss, "--task", "the task"],
        "cwd": place.root.display().to_string(),
        "env": {},
        "call_id": "call-fork-untold",
    });
    let first = host.post("/tools/run", call.clone());
    assert_eq!(first["exit"], 0, "{first}");
    let snapshot = host.get("/agents/snapshot");
    let rows = snapshot["agents"].as_array().unwrap();
    let row = rows.iter().find(|row| row["persona"] == "Nia").unwrap();
    let of_it = place
        .root
        .join("data/agents")
        .join(row["agent_id"].as_str().unwrap());
    host.kill();
    // As it is when the Host dies after it made the helper and before it sent the task.
    std::fs::remove_dir_all(&of_it).unwrap();

    let host = place.start();
    assert_eq!(
        helpers_told(&host, "Nia", "the task"),
        [("nia".to_string(), 0)]
    );
    let second = host.post("/tools/run", call);
    assert_eq!(second, first);
    wait_for("the helper to have its task", || {
        helpers_told(&host, "Nia", "the task") == [("nia".to_string(), 1)]
    });
}

#[test]
fn a_fork_asked_for_again_finds_its_helper_wherever_that_works_by_now() {
    let place = Place::new("fork-moved-on");
    let repo = place.root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "-q", "-b", "main"]);
    git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let mut host = place.start();
    let boss = forking_agent(&host);
    let worktree = format!("{}:helper/one", repo.display());
    let call = json!({
        "tool": "pod-admin",
        "argv": [
            "agent", "fork", "Nia", "--from", boss, "--worktree", worktree, "--task", "the task",
        ],
        "cwd": place.root.display().to_string(),
        "env": {},
        "call_id": "call-fork-moved-on",
    });
    let first = host.post("/tools/run", call.clone());
    assert_eq!(first["exit"], 0, "{first}");
    let said: Value = serde_json::from_str(first["stdout"].as_str().unwrap()).unwrap();
    let tree = PathBuf::from(said["children"][0]["cwd"].as_str().unwrap());
    // The helper is at work on a branch of its own choice, and then done with its worktree.
    for gone in [false, true] {
        host.kill();
        if gone {
            let tree = tree.to_str().unwrap();
            git_in(&repo, &["worktree", "remove", "--force", tree]);
        } else {
            git_in(&tree, &["switch", "-q", "-c", "helper/two"]);
        }
        host = place.start();
        let again = host.post("/tools/run", call.clone());
        assert_eq!(again, first, "its worktree is gone: {gone}");
        let told = helpers_told(&host, "Nia", "the task");
        assert_eq!(told, [("nia".to_string(), 1)]);
        assert_eq!(tree.exists(), !gone);
    }
}

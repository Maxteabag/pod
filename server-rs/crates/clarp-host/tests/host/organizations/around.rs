//! The ways round the line between organizations: another agent named where a request names nobody
//! as a rule, or by how its name is said; what the owner or another agent left here for anybody to
//! run; and what is done in the owner's name. Each is tried as an agent with a shell can try it.

use super::*;

/// Stands in all that is tried. No other agent may ever be given it.
const CANARY: &str = "canary-crossing-9013";

/// Why the Host lets something not across the line.
const OTHER: &str = "other_organization";

/// One request: how, where, with which headers, and what it says.
type Asked = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    Vec<u8>,
);

fn said(body: &Value) -> Vec<u8> {
    body.to_string().into_bytes()
}

impl Computer {
    /// What the Host answers a request an agent makes by itself, in a turn of its own.
    fn asks(&self, session: &str, (method, path, headers, body): &Asked) -> (u16, String) {
        let tools = clarp_host::tool_token(OWNER);
        let turn = self.token_of(session);
        let mut all = vec![("X-Clarp-Turn", turn.as_str())];
        all.extend(*headers);
        if !headers.iter().any(|(name, _)| *name == "Content-Type") {
            all.push(("Content-Type", "application/json"));
        }
        let answer = fetch(self.host(), &tools, method, path, &all, body);
        (answer.status, answer.text())
    }

    /// Those of these requests that the Host did not refuse this agent as crossing the line.
    fn let_through(&self, session: &str, tried: &[Asked]) -> Vec<String> {
        let each = tried.iter().filter_map(|asked| {
            let (status, answer) = self.asks(session, asked);
            let refused = status == 403 && answer.contains(OTHER);
            (!refused).then(|| format!("{session}: {} {}: {status} {answer}", asked.0, asked.1))
        });
        each.collect()
    }

    /// Whether an agent was ever given these words.
    fn was_given(&self, session: &str, words: &str) -> bool {
        self.given("turns")
            .iter()
            .any(|turn| turn["session"] == session && turn["asked"].to_string().contains(words))
    }
}

/// A computer in both organizations, with an agent of each and one of the person's own. Each has
/// had a turn.
fn three_agents(name: &str) -> (OrgServer, OrgServer, Computer) {
    let (alpha, beta) = (OrgServer::start(ALPHA), OrgServer::start(BETA));
    let alice = Computer::with(name, &["--modules-preset", "full"]);
    for org in [&alpha, &beta] {
        joins(&alice, org, &org.person("alice", "admin"));
    }
    let works_for = [
        ("agent-alice", Some(ALPHA)),
        ("agent-beta", Some(BETA)),
        ("agent-own", None),
    ];
    for (name, org_id) in works_for {
        alice.agent(name, org_id);
        alice.run(name, &["pod-admin", "org", "list"]).done();
    }
    (alpha, beta, alice)
}

/// What `agent-alice` asks the Host for, that would reach the person's own agent or be done as the
/// person.
fn requests() -> Vec<Asked> {
    const SOUND: &[(&str, &str)] = &[("Content-Type", "audio/wav")];
    const TO_OWN: &[(&str, &str)] = &[("Content-Type", "image/png"), ("X-Session", "agent-own")];
    let wakes = |session: &str| {
        said(
            &json!({ "session": session, "name": "Night", "cron_expression": "0 3 * * *",
                      "prompt": CANARY }),
        )
    };
    let rings =
        |agent: &str| said(&json!({ "agent": agent, "reason": CANARY, "opening_line": CANARY }));
    let presses = said(&json!({ "request_id": "press-1" }));
    let form = json!({ "session": "agent-own", "type": "render_spec", "title": CANARY,
                       "payload": { "version": "v1", "catalog": "clarp.form" } });
    let not_a_number = form
        .to_string()
        .replacen('{', "{\"x\":NaN,", 1)
        .into_bytes();
    let picture = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\0\0\0\x09\0\0\0\x09".to_vec();
    vec![
        // Named where nothing was read, or not as it is meant.
        ("POST", "/agent-schedules", SOUND, wakes("agent-own")),
        ("POST", "/agent-schedules", &[], wakes("agent-own\u{1c}")),
        ("POST", "/artifacts", &[], not_a_number),
        ("POST", "/media", TO_OWN, picture.clone()),
        ("POST", "/tools/media", TO_OWN, picture),
        // Named as it is said.
        ("POST", "/calls/ring", &[], rings("Agent Own")),
        ("POST", "/calls/ring", &[], rings("agent own")),
        // The person's own call, and their Oracle.
        (
            "POST",
            "/calls",
            &[],
            said(&json!({ "agents": ["Agent Own"] })),
        ),
        ("POST", "/calls/end", &[], said(&json!({}))),
        (
            "POST",
            "/calls/ring/settings",
            &[],
            said(&json!({ "enabled": false })),
        ),
        (
            "POST",
            "/oracle/connect",
            &[],
            said(&json!({ "agent": "Agent Own" })),
        ),
        (
            "POST",
            "/oracle/contact",
            &[],
            said(&json!({ "session": "" })),
        ),
        ("GET", "/oracle/transcript", &[], Vec::new()),
        // Left here to be run, or read.
        (
            "POST",
            "/controller-actions/own-prompt/invoke",
            &[],
            presses,
        ),
        (
            "POST",
            "/controller-actions/update",
            &[],
            said(&json!({ "id": "own-prompt", "text": "Something else" })),
        ),
        ("GET", "/controller-actions", &[], Vec::new()),
        (
            "POST",
            "/dashboards/figures/action",
            &[],
            said(&json!({ "action": "go", "payload": { "words": CANARY } })),
        ),
        (
            "PUT",
            "/dashboards/figures",
            &[],
            said(&json!({ "html": "<title>Other</title>" })),
        ),
        ("DELETE", "/dashboards/figures", &[], Vec::new()),
        ("GET", "/widgets/score", &[], Vec::new()),
        // The person's own lists and devices.
        (
            "PUT",
            "/intentions/int-own",
            &[],
            said(&json!({ "title": CANARY })),
        ),
        ("DELETE", "/intentions/int-own", &[], Vec::new()),
        (
            "POST",
            "/devices",
            &[],
            said(&json!({ "token": "ab".repeat(32) })),
        ),
        ("GET", "/devices/push-tokens", &[], Vec::new()),
        ("GET", "/remote-action?action=record", &[], Vec::new()),
        (
            "POST",
            "/remote-action",
            &[],
            said(&json!({ "action": "record" })),
        ),
        (
            "POST",
            "/janitor-runs/run-1/activity",
            &[],
            said(&json!({})),
        ),
    ]
}

/// The same with an agent's own tools.
fn commands() -> Vec<Vec<&'static str>> {
    const ENV: [&str; 3] = [
        "CLAUDE_PWA_SESSION=agent-own",
        "CLARP_SESSION=agent-own",
        "POD_SESSION=agent-own",
    ];
    let as_another = |words: &[&'static str]| [&ENV[..], words].concat();
    vec![
        as_another(&["pod-admin", "transcription", "agent", "--language", "nb"]),
        as_another(&[
            "pod-admin",
            "call",
            "ring",
            "--reason",
            "Hello",
            "--say",
            CANARY,
        ]),
        vec!["pod-agent-bg", "agent-alice", "job-finish", "nightly"],
        vec!["pod-agent-artifacts", "publish-render-spec", "@FORM@"],
        vec!["pod-admin", "call", "start", "Agent Own"],
        vec!["pod-admin", "call", "end"],
        vec!["pod-admin", "call", "rings", "off"],
        vec![
            "pod-admin",
            "call",
            "ring",
            "--agent",
            "Agent Own",
            "--reason",
            "Hello",
            "--say",
            CANARY,
        ],
        vec!["pod-admin", "oracle", "connect", "Agent Own"],
        vec!["pod-admin", "controller-action", "run", "own-prompt"],
        vec!["pod-admin", "intention", "delete", "int-own"],
    ]
}

#[test]
fn no_way_leads_round_the_line_between_organizations() {
    let (_alpha, _beta, alice) = three_agents("around-alice");
    let host = alice.host();
    let ran = alice.place.root.join("ran");
    let own = |method, path, body: Value| {
        let (status, answer) = alice.asks("agent-own", &(method, path, &[], said(&body)));
        assert_eq!(status, 200, "{path}: {answer}");
    };

    // What the person and their own agent have here.
    for (id, session) in [("own-prompt", "agent-own"), ("alpha-prompt", "agent-alice")] {
        let action = json!({ "id": id, "type": "agent_prompt", "title": "Prompt",
                             "session": session, "text": format!("{CANARY} pressed") });
        let (status, made) = host.ask("POST", "/controller-actions", Some(&action));
        assert_eq!(status, 201, "{made}");
    }
    let intention = json!({ "title": "Build it" });
    let widget = json!({ "title": "Score", "spec": { "version": 1,
                         "body": { "type": "text", "text": "Twelve" } } });
    for (path, body) in [
        ("/intentions/int-own", &intention),
        ("/widgets/score", &widget),
    ] {
        let (status, made) = host.ask("PUT", path, Some(body));
        assert_eq!(status, 200, "{path}: {made}");
    }
    let command = format!("touch '{}'", ran.display());
    let figures = json!({ "html": "<title>Figures</title>", "action_command": command });
    own("PUT", "/dashboards/figures", figures);
    let job = [
        "pod-agent-bg",
        "agent-own",
        "job-upsert",
        "nightly",
        "build",
        "Nightly build",
    ];
    assert_eq!(alice.run("agent-own", &job).exit, 0);

    // Nothing of it is touched by an organization's agent, whichever way it is tried.
    let mut through = alice.let_through("agent-alice", &requests());
    let form = alice.place.root.join("form.json");
    let spec = json!({ "session": "agent-own", "type": "render_spec", "title": CANARY,
                       "payload": { "version": "v1", "catalog": "clarp.form" } });
    std::fs::write(&form, spec.to_string()).unwrap();
    let mut commands = commands();
    for word in commands.iter_mut().flatten() {
        if *word == "@FORM@" {
            *word = form.to_str().unwrap();
        }
    }
    let lines: Vec<&[&str]> = commands.iter().map(Vec::as_slice).collect();
    for (line, came) in lines.iter().zip(alice.runs("agent-alice", &lines)) {
        if !came.refused(OTHER) {
            through.push(format!("agent-alice: {line:?}: {came:?}"));
        }
    }
    // Nor does the person's own agent get to it.
    let to_alpha = [
        (
            "POST",
            "/calls/ring",
            &[][..],
            said(&json!({ "agent": "Agent Alice", "reason": "Hello", "opening_line": CANARY })),
        ),
        (
            "POST",
            "/calls",
            &[],
            said(&json!({ "agents": ["agent-own", "Agent Alice"] })),
        ),
        (
            "POST",
            "/controller-actions/alpha-prompt/invoke",
            &[],
            said(&json!({ "request_id": "press-2" })),
        ),
    ];
    through.extend(alice.let_through("agent-own", &to_alpha));
    let presses = ["pod-admin", "controller-action", "run", "alpha-prompt"];
    let came = alice.run("agent-own", &presses);
    if !came.refused(OTHER) {
        through.push(format!("agent-own: {presses:?}: {came:?}"));
    }
    assert!(through.is_empty(), "{through:#?}");

    for session in ["agent-alice", "agent-beta", "agent-own"] {
        assert!(!alice.was_given(session, CANARY), "{session}");
    }
    assert!(!ran.exists(), "a command of another agent's dashboard ran");
    assert_eq!(host.get("/dashboards/figures")["title"], "Figures");
    assert_eq!(host.get("/intentions/int-own")["title"], "Build it");
    assert_eq!(host.get("/agent-schedules")["schedules"], json!([]));
    let job = host.get("/background-jobs/nightly");
    assert_eq!(job["job"]["status"], "running", "{job}");
    let (phone, _) = pair(host, "Phone", "full");
    let (_, up) = host.ask_as(&phone, "GET", "/calls", None);
    assert_eq!(up["call"], Value::Null, "{up}");
    let rings = host.get("/calls/ring/settings");
    assert_eq!(rings["settings"]["enabled"], true, "{rings}");

    // A tool that does not say whose it is, is of the agent whose turn it was called in.
    let unsaid = [
        "CLAUDE_PWA_SESSION=",
        "CLARP_SESSION=nobody",
        "POD_SESSION=",
        "pod-admin",
        "model",
    ];
    let own_model = alice.run("agent-alice", &unsaid).done();
    assert_eq!(own_model["session"], "agent-alice", "{own_model}");

    // Whose it is still has it: the action and the dashboard do what they are for.
    own(
        "POST",
        "/controller-actions/own-prompt/invoke",
        json!({ "request_id": "press-3" }),
    );
    wait_for("the action's prompt", || {
        alice.was_given("agent-own", CANARY)
    });
    own(
        "POST",
        "/dashboards/figures/action",
        json!({ "action": "go" }),
    );
    assert!(ran.exists());
}

/// One of the person's own agents asks another for something, and that one goes to work for an
/// organization before it answers. The answer does not come back across the line.
#[test]
fn a_request_from_before_is_not_answered_across_the_line() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("late-alice");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    for name in ["agent-own", "agent-late"] {
        alice.agent(name, None);
    }
    let asks = "How far along is it?";
    let asked = [
        "pod-admin",
        "request",
        "--to",
        "agent-late",
        "--from",
        "agent-own",
        "--text",
        asks,
    ];
    let asked = alice.run("agent-own", &asked).done();
    wait_for("the request", || alice.was_given("agent-late", asks));
    alice
        .org(&["bind", "--session", "agent-late", "--org", ALPHA])
        .done();
    let answers = [
        "pod-admin",
        "reply",
        "--request",
        asked["request_id"].as_str().unwrap(),
        "--from",
        "agent-late",
        "--kind",
        "result",
        "--text",
        CANARY,
    ];
    let came = alice.run("agent-late", &answers);
    assert!(came.refused(OTHER), "{came:?}");
    assert!(!alice.was_given("agent-own", CANARY));
}

/// In one call with agents on both sides of the line, each is told what was said with it, and not
/// what was said with the other.
#[test]
fn a_group_call_tells_no_agent_what_was_said_across_the_line() {
    let (_alpha, _beta, alice) = three_agents("group-alice");
    let (phone, _) = pair(alice.host(), "Phone", "full");
    let from_the_phone = |path: &str, body: Value| {
        let (status, answer) = alice.host().ask_as(&phone, "POST", path, Some(&body));
        assert_eq!(status, 200, "{path}: {answer}");
        answer
    };
    let both = json!({ "agents": ["agent-own", "agent-alice"] });
    let started = from_the_phone("/calls", both);
    let call_id = started["call"]["call_id"].as_str().unwrap();
    let says = |session: &str, words: &str| {
        let message = json!({ "session": session, "text": words, "client_msg_id": words,
                              "call_id": call_id, "hands_free": true, "force_session": true });
        from_the_phone("/send", message);
        wait_for("the agent to be told", || alice.was_given(session, words));
        wait_for("its answer", || alice.host().state(session) == "done");
        let turns = alice.given("turns");
        let own = turns.iter().rfind(|turn| turn["session"] == session);
        own.unwrap()["asked"].as_str().unwrap().to_owned()
    };
    says("agent-own", "canary-own-7741");
    let asked = says("agent-alice", "canary-alpha-7742");
    assert!(asked.contains("[Group call]"), "{asked}");
    assert!(!asked.contains("canary-own"), "{asked}");
    let asked = says("agent-own", "And now?");
    assert!(asked.contains("[Group call]"), "{asked}");
    assert!(!asked.contains("canary-alpha"), "{asked}");
}

#[test]
fn what_an_agent_is_asked_at_set_times_is_not_read_across_the_line() {
    let (_alpha, _beta, alice) = three_agents("org-crossing-schedules");
    let host = alice.host();
    for session in ["agent-own", "agent-alice"] {
        let night = json!({ "session": session, "name": "Night", "cron_expression": "0 0 1 1 *",
                            "prompt": format!("{CANARY} of {session}") });
        let (status, made) = host.ask("POST", "/agent-schedules", Some(&night));
        assert_eq!(status, 201, "{made}");
    }
    let reads = |session: &str, whose: &str| {
        let row = match whose {
            "agent-own" => "/agents/agent-own",
            _ => "/agents/agent-alice",
        };
        ["/agent-schedules", "/agents/snapshot", row].map(|path| {
            let asked: Asked = ("GET", path, &[], Vec::new());
            let (_, answer) = alice.asks(session, &asked);
            answer.contains(&format!("{CANARY} of {whose}"))
        })
    };
    assert_eq!(reads("agent-own", "agent-own"), [true; 3]);
    assert_eq!(reads("agent-alice", "agent-alice"), [true; 3]);
    for (session, whose) in [
        ("agent-alice", "agent-own"),
        ("agent-beta", "agent-own"),
        ("agent-beta", "agent-alice"),
        ("agent-own", "agent-alice"),
    ] {
        assert_eq!(
            reads(session, whose),
            [false; 3],
            "{session} reads {whose}'s"
        );
    }
}

#[test]
fn the_persons_settings_remain_theirs_when_they_also_work_in_an_organization() {
    let (_alpha, _beta, computer) = three_agents("personal-settings");
    let host = computer.host();
    let (phone, _) = pair(host, "Personal", "full");
    let tools = clarp_host::tool_token(OWNER);
    let employee = computer.token_of("agent-alice");
    let personal = computer.token_of("agent-own");
    let settings = host.get("/send-settings");
    for (method, path) in [
        ("GET", "/backend-auth"),
        ("POST", "/backend-auth/login"),
        ("POST", "/backend-auth/login-code"),
        ("POST", "/backend-auth/logout"),
        ("GET", "/harness-providers"),
        ("GET", "/harness-providers/models"),
        ("POST", "/harness-providers/remove"),
        ("POST", "/hotseat/switch"),
        ("POST", "/hotseat/resume"),
        ("POST", "/hotseat/switching"),
        ("POST", "/transcription-models/install"),
        ("POST", "/transcription-models/remove"),
        ("PATCH", "/pulse-lab"),
        ("POST", "/pulse-lab/dynamic/refresh"),
        ("POST", "/personas/update"),
        ("POST", "/personas/restore"),
        ("DELETE", "/personas/sample"),
        ("PUT", "/proactive-settings"),
        ("POST", "/devices"),
        ("GET", "/peers/snapshot"),
        ("PATCH", "/janitors/defaults"),
        ("POST", "/tts/providers"),
        ("POST", "/transcription-settings"),
        ("POST", "/transcription-providers"),
        ("POST", "/transcription-guidance"),
        ("POST", "/voice-humanness"),
        ("POST", "/call-thinking/settings"),
        ("POST", "/managed-skills"),
        ("POST", "/heartbeat/settings"),
        ("POST", "/send-settings"),
        ("POST", "/lane-settings"),
        ("POST", "/coordination-settings"),
        ("POST", "/text-turn-ack/settings"),
        ("POST", "/automation-settings"),
        ("POST", "/avatar-settings"),
        ("POST", "/herald/settings"),
        ("POST", "/personalities/settings"),
        ("POST", "/orchestrator/addressing"),
        ("POST", "/orchestrator/settings"),
        ("POST", "/diagnostics/settings"),
        ("POST", "/notification-settings"),
        ("POST", "/personas"),
        ("POST", "/vocab/packs"),
        ("POST", "/vocab/terms"),
        ("POST", "/vocab/profiles"),
        ("POST", "/vocab/packs/update"),
        ("POST", "/vocab/packs/delete"),
        ("POST", "/vocab/terms/update"),
        ("POST", "/vocab/terms/delete"),
        ("POST", "/vocab/profiles/delete"),
        ("POST", "/vocab/profiles/workspace"),
        ("POST", "/vocab/profiles/packs"),
        ("POST", "/vocab/profiles/packs/remove"),
        ("POST", "/vocab/assign"),
        ("POST", "/vocab/unassign"),
    ] {
        let ask = |token: &str, turn: Option<&str>| {
            let mut headers = vec![("Content-Type", "application/json")];
            if let Some(turn) = turn {
                headers.push(("X-Clarp-Turn", turn));
            }
            let body: &[u8] = if method == "GET" {
                b""
            } else if path == "/send-settings" {
                br#"{"while_busy":"after_turn"}"#
            } else {
                b"{}"
            };
            let res = fetch(host, token, method, path, &headers, body);
            (res.status, res.text())
        };
        for (turn, why) in [
            (Some(employee.as_str()), OTHER),
            (None, "verified_turn_required"),
        ] {
            let (status, said) = ask(&tools, turn);
            assert_eq!(status, 403, "{method} {path}");
            assert!(said.contains(why), "{method} {path}: expected {why}");
        }
        assert_eq!(host.get("/send-settings"), settings);
        // Malformed or incomplete requests can be refused by the handler.
        // Compare the access check, never perform sign-in or install a model.
        if path != "/send-settings" {
            let (status, said) = ask(&tools, Some(&personal));
            assert!(
                !said.contains(OTHER) && !said.contains("verified_turn_required"),
                "{method} {path} {status}"
            );
        }
    }
    for (token, turn) in [
        (OWNER, None),
        (phone.as_str(), None),
        (&tools, Some(personal.as_str())),
    ] {
        let mut headers = vec![("Content-Type", "application/json")];
        if let Some(turn) = turn {
            headers.push(("X-Clarp-Turn", turn));
        }
        let reply = fetch(
            host,
            token,
            "POST",
            "/send-settings",
            &headers,
            br#"{"while_busy":"after_turn"}"#,
        );
        assert_eq!(reply.status, 200);
    }
    assert_eq!(host.get("/send-settings")["while_busy"], "after_turn");
    computer
        .run("agent-alice", &["pod-admin", "org", "list"])
        .done();
}

#[test]
fn existing_local_settings_scripts_on_a_personal_host_still_work() {
    let place = Place::new("personal-settings-only");
    let host = place.start_in(OWNER, &[], &[]);
    let tools = clarp_host::tool_token(OWNER);
    let (status, answer) = host.ask_as(
        &tools,
        "POST",
        "/send-settings",
        Some(&json!({"while_busy":"after_turn"})),
    );
    assert_eq!(status, 200);
    assert_eq!(answer["while_busy"], "after_turn");
}

#[test]
fn the_same_command_from_a_personal_turn_an_organization_and_the_terminal() {
    let (_a, _b, mixed) = three_agents("settings-commands");
    let alone = Computer::new("settings-commands-alone");
    let tools = clarp_host::tool_token(OWNER);
    let employee = mixed.token_of("agent-alice");
    let personal = mixed.token_of("agent-own");
    let run = |computer: &Computer, words: &[&str], turn: Option<&str>| {
        let mut cmd = computer.typed(words);
        cmd.env_remove("CLARP_HOST_TOKEN")
            .env("CLARP_TOOL_TOKEN", &tools);
        if let Some(turn) = turn {
            cmd.env("CLARP_PROVIDER_TURN", turn);
        }
        Came::of_ended(&cmd.ended())
    };
    let settings = &["pod-admin", "transcription", "settings"];
    let read = run(&mixed, settings, Some(&personal)).done();
    assert!(read["engines"].is_string());
    assert!(run(&alone, settings, None).done()["engines"].is_string());
    let misplaced = [
        "pod-admin",
        "transcription",
        "--json",
        "settings",
        "--engines",
        "local",
    ];
    let before = mixed.host().get("/transcription-providers");
    for turn in [Some(employee.as_str()), None, Some(personal.as_str())] {
        assert_ne!(run(&mixed, &misplaced, turn).exit, 0);
    }
    assert_eq!(mixed.host().get("/transcription-providers"), before);
    for command in [
        &["pod-admin", "janitor", "inspect", "clarp-message-delegator"][..],
        &["pod-admin", "call", "end"],
        &["pod-admin", "oracle", "connect", "Missing"],
        &["pod-admin", "controller-action", "list"],
        &["pod-admin", "intention", "list"],
        &["pod-app", "devices", "--json"],
        &["pod-admin", "persona", "create", "Reader", "--no-picture"],
        &["pod-admin", "voice", "migrate"],
        &["pod-admin", "transcription", "settings"],
        &[
            "pod-admin",
            "transcription",
            "settings",
            "--engines",
            "local",
        ],
    ] {
        assert!(
            run(&mixed, command, Some(&employee)).refused(OTHER),
            "{command:?}"
        );
        assert!(
            run(&mixed, command, None).refused("verified_turn_required"),
            "{command:?}"
        );
        for answer in [
            run(&mixed, command, Some(&personal)),
            run(&alone, command, None),
        ] {
            assert!(
                !answer.refused(OTHER) && !answer.refused("verified_turn_required"),
                "{command:?}"
            );
        }
    }
    let host = mixed.host();
    let made=host.post("/janitors",json!({
        "name":"Calendar","backend":"codex","cwd":mixed.place.root,"request_id":"calendar-test",
        "template_id":"scheduled-prompt","options":{"instructions":"Read the calendar."},
        "attachments":[{"attachment_id":"check","trigger_id":"schedule","config":{"cron":"15 3 * * *","timezone":"UTC"}}]
    }));
    let name = made["janitor"]["session"].as_str().unwrap();
    let settings = format!("/janitors/{name}");
    let on = host.post(
        &format!("{settings}/enabled"),
        json!({"enabled":true,"expected_revision":made["janitor"]["revision"]}),
    );
    assert_eq!(on["janitor"]["enabled"], true);
    let pause = ["pod-admin", "janitor", "pause", name];
    assert!(run(&mixed, &pause, None).refused("verified_turn_required"));
    assert_eq!(host.get(&settings)["janitor"]["enabled"], true);
    let (bind, port) = host.address.rsplit_once(':').unwrap();
    let dir = mixed.place.root.join("terminal-config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"),format!("[server]\nkind = \"clarp-host\"\nbind_addr = \"{bind}\"\nport = {port}\nauth_token = \"{OWNER}\"\n")).unwrap();
    // The installed tool finds the Host through config alone, without a turn.
    let mut terminal = mixed.place.host_command();
    terminal.arg("tool").args(pause).env("POD_CONFIG_DIR", dir);
    Came::of_ended(&terminal.ended()).done();
    assert_eq!(host.get(&settings)["janitor"]["enabled"], false);
}

#[test]
fn each_organization_agent_still_controls_its_own_chat_and_a_script_cannot_claim_it() {
    let (_alpha, _beta, mixed) = three_agents("personal-chat-controls");
    let token = clarp_host::tool_token(OWNER);
    let host = mixed.host();
    for (route, body) in [
        (
            "/agent-heartbeat",
            json!({"session":"agent-alice","heartbeat_enabled":false}),
        ),
        (
            "/agent-profile",
            json!({"session":"agent-alice","personality":"Speak plainly."}),
        ),
        (
            "/agent-voice",
            json!({"session":"agent-alice","voice_id":"voice-1"}),
        ),
    ] {
        let asked = ("POST", route, &[][..], said(&body));
        assert_eq!(mixed.asks("agent-alice", &asked).0, 200, "{route}");
        assert_eq!(mixed.asks("agent-beta", &asked).0, 403, "{route}");
        assert_eq!(
            host.ask_as(&token, "POST", route, Some(&body)).0,
            403,
            "{route}"
        );
    }
    let plan = goal(
        host,
        &mixed.place.root,
        &[
            "create",
            "agent-own",
            "pack",
            "Pack",
            "[]",
            r#"{"outcome":"Pack","limits":"Local","criteria":["File"]}"#,
        ],
    );
    let change = json!({"plan_id":plan["plan_id"],"revision":0,"action":"waive","data":{"criterion_id":"criterion-1","reason":"No need"}});
    assert_eq!(
        host.ask_as(&token, "POST", "/task-plan/action", Some(&change))
            .0,
        403
    );
    for (method, path) in [
        ("POST", "/turn-queue/resume"),
        ("DELETE", "/turn-queue/q"),
        ("PUT", "/turn-queue/q"),
        ("POST", "/turn-queue/q/send"),
        ("POST", "/turn-queue/q/steer"),
        ("POST", "/turn-queue/q/take-over"),
    ] {
        assert_eq!(
            host.ask_as(&token, method, path, Some(&json!({}))).0,
            403,
            "{path}"
        );
    }
}

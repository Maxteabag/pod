use super::*;

const ADMIN: &str = "the-administrators-token";

/// A stand-in for Claude Code whose turn holds until the file `go` is there: with a terminal
/// before it, it says how it was started and does what it is typed; as a turn it notes that it
/// started and answers once let go.
fn tool_whose_turn_holds(place: &Place) -> (PathBuf, PathBuf, PathBuf) {
    let started = place.root.join("turn-started");
    let go = place.root.join("go");
    let tool = place.root.join("claude-that-holds");
    let script = [
        "#!/bin/sh\nif [ -t 0 ]; then\n",
        "  echo \"terminal: args=[$*] .\"\n",
        "  while IFS= read -r line; do\n",
        "    case \"$line\" in bye) echo leaving; exit 0 ;; *) echo \"typed: $line\" ;; esac\n",
        "  done\n  exit 0\nfi\nread message\n",
        &format!("echo started >> \"{}\"\n", started.display()),
        &format!("while [ ! -e \"{}\" ]; do sleep 0.05; done\n", go.display()),
        STAND_IN_ANSWERS,
    ]
    .concat();
    program(&tool, &script);
    (tool, started, go)
}

#[test]
fn an_agents_terminal_is_refused_while_a_turn_of_it_runs_and_opens_after() {
    let place = Place::new("terminal-turn");
    let home = place.root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (tool, started, go) = tool_whose_turn_holds(&place);
    let world = [
        ("CLARP_CLAUDE_PROGRAM", tool.to_str().unwrap()),
        ("HOME", home.to_str().unwrap()),
    ];
    let host = place.start_in(ADMIN, &[], &world);
    let made = host.post("/agents", json!({ "name": "Worker", "backend": "claude" }));
    let agent = made["session"].as_str().unwrap().to_string();
    let path = format!("/terminal/{agent}");

    // A turn's tool writes the conversation: the terminal, a second writer, is refused in
    // words the terminal shows, and nothing of it is started.
    host.send(&agent, "hold on", "m1");
    wait_for("the turn's tool to start", || started.exists());
    let refused = asked_for_a_socket(&host, ADMIN, &path);
    // In the route's own form, as its other refusals: the words as plain text, which the apps
    // show as they come, and the stable code in a header for an app that acts on it.
    assert_eq!(
        (
            refused.status,
            refused.text().as_str(),
            refused.header("content-type"),
            refused.header("x-clarp-code"),
        ),
        (
            409,
            "A turn of this agent is running. Stop it or wait until it ends, then open the \
             terminal.",
            "text/plain",
            "agent_turn_running",
        )
    );
    // The refusal held nothing: the turn goes on and ends as ever.
    std::fs::write(&go, "").unwrap();
    wait_for("the turn to end", || host.state(&agent) == "done");
    assert_eq!(host.conversation(&agent).len(), 2);

    // With no turn running, the terminal opens on the agent's conversation, and a turn sent
    // meanwhile waits for it to be closed, as before.
    let terminal = ToolScreen::open(&host, ADMIN, &agent);
    host.send(&agent, "after the terminal", "m2");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        std::fs::read_to_string(&started).unwrap().lines().count(),
        1
    );
    // A second terminal while that turn waits for the first is no second writer beside a
    // tool: it opens.
    let second = ToolScreen::open(&host, ADMIN, &agent);
    assert_eq!(second.leave(), Some(1000));
    assert_eq!(terminal.leave(), Some(1000));
    wait_for("the turn that waited", || host.state(&agent) == "done");
    assert_eq!(
        std::fs::read_to_string(&started).unwrap().lines().count(),
        2
    );
}

#[test]
fn terminal_only_inherits_a_current_personal_turn_but_always_names_an_organization() {
    let place = Place::new("terminal-personal");
    let clock = place.root.join("offset");
    let tool = place.root.join("claude");
    let script = [
        "#!/bin/sh\nif [ -t 0 ]; then\n",
        "  echo \"terminal: attributed=[${CLARP_PROVIDER_TURN:+yes}] .\"\n",
        "  read -r line; echo leaving; exit 0\nfi\nread message\n",
        STAND_IN_ANSWERS,
    ]
    .concat();
    program(&tool, &script);
    let start = || {
        place.start_in(
            ADMIN,
            &[],
            &[
                ("CLARP_CLAUDE_PROGRAM", tool.to_str().unwrap()),
                ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            ],
        )
    };
    std::fs::write(&clock, "0").unwrap();
    let host = start();
    let mut team = Vec::new();
    for key in ["new", "recent", "old", "teamnew", "teamrecent", "teamold"] {
        let made = host.post(
            "/agents",
            json!({"name":key,"session":key,"backend":"claude"}),
        );
        if !key.ends_with("new") {
            host.send(key, "hello", "first");
            wait_for("terminal fixture turn", || host.state(key) == "done");
        }
        if key.starts_with("team") {
            team.push(made["agent"]["agent_id"].as_str().unwrap().to_owned());
        }
    }
    let check = |host: &Host, session: &str, marked: bool| {
        let screen = ToolScreen::open(host, ADMIN, session);
        assert_eq!(
            screen.said("attributed"),
            if marked { "yes" } else { "" },
            "{session}"
        );
        assert_eq!(screen.leave(), Some(1000));
    };
    check(&host, "new", false);
    check(&host, "recent", true);
    drop(host);
    for id in team {
        let mut r = kept_records(&place, "agent").remove(&id).unwrap();
        r["org_id"] = json!("test-organization");
        keep_record(&place, "agent", &id, &r);
    }
    let host = start();
    check(&host, "teamnew", true);
    check(&host, "teamrecent", true);
    std::fs::write(&clock, "691200000").unwrap();
    check(&host, "old", false);
    check(&host, "teamold", true);
}

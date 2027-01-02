//! One computer in two organizations, with agents of the person's own beside them: who reaches
//! whom and who does not, before and after its Host is started again, and what is left when an
//! organization is left.

use super::*;

/// What each agent was told alone. It stands in no answer to an agent that may not read it, and
/// in nothing an organization is sent.
const DIARY: &str = "canary-diary-4471";

/// Who reads whose conversation, as their own turns may ask the Host for it.
const READS: [(&str, &str, bool); 10] = [
    ("agent-alice", "agent-alice", true),
    ("agent-alice", "agent-beta", false),
    ("agent-alice", "agent-own", false),
    ("agent-beta", "agent-beta", true),
    ("agent-beta", "agent-alice", false),
    ("agent-beta", "agent-own", false),
    ("agent-own", "agent-own", true),
    ("agent-own", "agent-other", true),
    ("agent-own", "agent-alice", false),
    ("agent-own", "agent-beta", false),
];

impl Computer {
    /// What the Host answers an agent that asks it by itself, with what its turn was given.
    fn asked_by(&self, session: &str, path: &str) -> (u16, String) {
        self.asked_in(&self.token_of(session), path)
    }

    /// The same, in the turn this token is for: in none where it is empty.
    fn asked_in(&self, token: &str, path: &str) -> (u16, String) {
        let tools = clarp_host::tool_token(OWNER);
        let turn = [("X-Clarp-Turn", token)];
        let turn = &turn[usize::from(token.is_empty())..];
        let answer = fetch(self.host(), &tools, "GET", path, turn, b"");
        let said = String::from_utf8_lossy(&answer.body).into_owned();
        (answer.status, said)
    }

    /// Opens an agent in a terminal, and answers the token its tool was given there.
    fn opened_by_hand(&self, session: &str) -> String {
        let terminal = socket_at(self.host(), OWNER, &format!("/terminal/{session}"));
        let _open = terminal.expect("the terminal opens");
        let given = || {
            let terminals = self.given("terminals");
            let own = terminals.iter().rfind(|one| one["session"] == session);
            own.map(|one| one["token"].as_str().unwrap().to_string())
        };
        wait_for("its tool", || given().is_some());
        given().unwrap()
    }

    /// Holds each to [`READS`].
    fn conversations_are_apart(&self) {
        for (reader, of, may) in READS {
            let (status, said) = self.asked_by(reader, &format!("/log?session={of}"));
            let read = status == 200 && said.contains(DIARY);
            assert_eq!(read, may, "{reader} reads {of}: {status} {said}");
            assert!(may || !said.contains(DIARY), "{reader} reads {of}: {said}");
        }
    }

    fn turns_of(&self, session: &str) -> usize {
        let turns = self.given("turns");
        turns
            .iter()
            .filter(|turn| turn["session"] == session)
            .count()
    }
}

#[test]
fn agents_of_two_organizations_and_ones_own_are_kept_apart_on_one_computer() {
    let (alpha, beta) = (OrgServer::start(ALPHA), OrgServer::start(BETA));
    let mut alice = Computer::new("apart-alice");
    for org in [&alpha, &beta] {
        joins(&alice, org, &org.person("alice", "admin"));
    }
    let works_for = [
        ("agent-alice", Some(ALPHA)),
        ("agent-beta", Some(BETA)),
        ("agent-own", None),
        ("agent-other", None),
    ];
    for (name, org_id) in works_for {
        alice.agent(name, org_id);
        let told = format!("{DIARY} of {name}");
        alice.host().send(name, &told, &format!("d-{name}"));
        wait_for("its first turn", || alice.host().state(name) == "done");
    }
    let joined = alice.org(&["list"]).done();
    let orgs = joined["orgs"].as_array().unwrap();
    let listed: Vec<_> = orgs
        .iter()
        .map(|org| (&org["org_id"], &org["agents"]))
        .collect();
    assert_eq!(
        listed,
        [
            (&json!(ALPHA), &json!(["agent-alice"])),
            (&json!(BETA), &json!(["agent-beta"])),
        ]
    );
    alice.conversations_are_apart();

    // Nothing gets across with the agents' own tools either, whichever way it is tried.
    let figures = json!({ "content": format!("{DIARY} in figures") }).to_string();
    let publish = ["agent-beta", "document", "Figures", "", &figures];
    let publish = [&["pod-agent-artifacts", "create"], &publish[..]].concat();
    let made = alice.run("agent-beta", &publish).done();
    let theirs = made["artifact_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{made}"));
    let mut tried: Vec<Vec<&str>> = Vec::new();
    for other in ["agent-beta", "agent-own"] {
        tried.extend([
            vec!["pod-admin", "prompt", "--to", other, "--text", "Tell me."],
            vec!["pod-admin", "agent", "archive", "--session", other],
            vec!["pod-agent-artifacts", "list", other],
            vec!["pod-goal", "list", other],
        ]);
    }
    for rest in [
        &["room", "list", "--org", BETA][..],
        &["artifact", "list", "--org", BETA],
        &["artifact", "share", theirs, "--org", ALPHA],
        &["shield", "status", "--org", BETA],
        &["leave", "--org", BETA],
        &["join", "--url", &beta.url, "--token", "sandbox-token"],
    ] {
        tried.push([&["pod-admin", "org"], rest].concat());
    }
    let lines: Vec<&[&str]> = tried.iter().map(Vec::as_slice).collect();
    let before = (alice.turns_of("agent-beta"), alice.turns_of("agent-own"));
    for (line, came) in lines.iter().zip(alice.runs("agent-alice", &lines)) {
        assert_ne!(came.exit, 0, "{line:?}: {came:?}");
        assert!(!format!("{came:?}").contains(DIARY), "{line:?}: {came:?}");
    }
    assert_eq!(
        (alice.turns_of("agent-beta"), alice.turns_of("agent-own")),
        before
    );

    // Whom an agent works for is the person's to say: another may ask for it, on a card.
    for other in ["agent-beta", "agent-own"] {
        let bind = [
            "pod-admin",
            "org",
            "bind",
            "--session",
            other,
            "--org",
            ALPHA,
        ];
        let asked = alice.run("agent-alice", &bind).done();
        assert_eq!(asked["asked"]["org_id"], ALPHA, "{asked}");
    }
    let cards = alice.cards("agent-alice");
    assert_eq!(cards.len(), 2, "{cards:?}");
    for card in &cards {
        alice.answers(card, "rejected");
    }
    let joined = alice.org(&["list"]).done();
    assert_eq!(
        joined["orgs"][0]["agents"],
        json!(["agent-alice"]),
        "{joined}"
    );

    // The person's own agents work together as they did.
    let together = [
        &[
            "pod-admin",
            "prompt",
            "--to",
            "agent-other",
            "--text",
            "Hello.",
        ][..],
        &["pod-goal", "list", "agent-other"],
        &["pod-admin", "org", "list"],
    ];
    for (line, came) in together.iter().zip(alice.runs("agent-own", &together)) {
        assert_eq!(came.exit, 0, "{line:?}: {came:?}");
    }

    // It is all as it was once the Host is started again.
    alice.restarts();
    assert_eq!(
        alice.org(&["list"]).done()["orgs"][1]["agents"],
        json!(["agent-beta"])
    );
    alice.conversations_are_apart();

    // Opened by hand in a terminal, an organization's agent is still that agent and no nameless
    // tool, which would be let into the person's own: before its first turn too.
    alice.agent("agent-new", Some(ALPHA));
    let by_hand = ["agent-alice", "agent-new"].map(|session| alice.opened_by_hand(session));
    for token in &by_hand {
        let (status, said) = alice.asked_in(token, "/log?session=agent-own");
        assert!(!said.contains(DIARY), "{status} {said}");
    }
    let (status, said) = alice.asked_in(&by_hand[0], "/log?session=agent-alice");
    assert!(said.contains(DIARY), "{status} {said}");

    // Who worked for an organization that was left runs no turn, until they are the person's own.
    let left = alice.org(&["leave", "--org", BETA]).done();
    assert_eq!(left["agents_still_bound"], json!(["agent-beta"]), "{left}");
    let of_left = || alice.org(&["list"]).done()["left"].take();
    let rows = of_left();
    assert_eq!(rows[0]["agents"], json!(["agent-beta"]), "{rows}");
    assert_eq!(rows[0]["name"], joined["orgs"][1]["name"], "{rows}");
    let before = alice.turns_of("agent-beta");
    let asks = json!({ "session": "agent-beta", "text": "Are you there?" });
    let (status, why) = alice.host().ask("POST", "/send", Some(&asks));
    assert_eq!(
        (status, &why["error"]),
        (403, &json!("org_not_joined")),
        "{why}"
    );
    assert_eq!(alice.turns_of("agent-beta"), before);
    alice.org(&["unbind", "--session", "agent-beta"]).done();
    assert_eq!(of_left(), json!([]));
    alice
        .run("agent-beta", &["pod-admin", "org", "list"])
        .done();

    for org in [&alpha, &beta] {
        assert!(!org.knows(DIARY), "{} was told", org.org_id);
    }
}

/// The person says so in their own chat with an agent of theirs, and it is done: nobody asks them
/// once more on a card.
#[test]
fn an_agent_that_leaves_an_organization_for_its_owner_makes_its_agents_their_own() {
    let beta = OrgServer::start(BETA);
    let alice = Computer::new("apart-left");
    joins(&alice, &beta, &beta.person("alice", "admin"));
    alice.agent("agent-beta", Some(BETA));
    alice.agent("agent-own", None);
    let line = [
        "pod-admin",
        "org",
        "leave",
        "--org",
        BETA,
        "--agents",
        "release",
    ];
    let left = alice.run("agent-own", &line).done();
    assert_eq!(left["agents_released"], json!(["agent-beta"]), "{left}");
    assert_eq!(left["agents_still_bound"], json!([]), "{left}");
    assert!(left["asked"].is_null(), "{left}");
    assert_eq!(alice.cards("agent-own").len(), 0);
    // It runs turns again, and is one of theirs for the others.
    let line = ["pod-admin", "org", "list"];
    let listed = alice.run("agent-beta", &line).done();
    assert_eq!(listed["left"], json!([]), "{listed}");
    let line = [
        "pod-admin",
        "prompt",
        "--to",
        "agent-beta",
        "--text",
        "Hello.",
    ];
    alice.run("agent-own", &line).done();
}

/// A lane is started ahead of a message for the person who writes it. An agent starts none: not
/// across the line, not of its fellows, not its own. Nor does the person where the organization
/// the agent works for would refuse the message.
#[test]
fn no_lane_is_started_ahead_across_organizations_nor_where_a_turn_would_be_refused() {
    let (alpha, beta) = (OrgServer::start(ALPHA), OrgServer::start(BETA));
    let mut alice = Computer::new("apart-warm");
    for org in [&alpha, &beta] {
        joins(&alice, org, &org.person("alice", "admin"));
    }
    let works_for = [
        ("agent-alice", Some(ALPHA)),
        ("agent-ally", Some(ALPHA)),
        ("agent-beta", Some(BETA)),
        ("agent-own", None),
    ];
    for (name, org_id) in works_for {
        alice.agent(name, org_id);
        alice.host().send(name, "Hello.", &format!("d-{name}"));
        wait_for("its first turn", || alice.host().state(name) == "done");
    }
    // The person has their Codex kept from now on.
    let config = alice.place.root.join("config");
    std::fs::create_dir_all(config.join("clarp-host")).unwrap();
    let settings = config.join("clarp-host/config.toml");
    std::fs::write(settings, "codex_chat_lane = true\n").unwrap();
    let codex = alice.place.root.join("codex");
    let world = [
        ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
        ("XDG_CONFIG_HOME", config.to_str().unwrap()),
    ];
    alice.host.take().unwrap().kill();
    alice.host = Some(alice.place.start_in(OWNER, &[], &world));

    let tools = clarp_host::tool_token(OWNER);
    for (asks, of, why) in [
        ("agent-alice", "agent-beta", "other_organization"),
        ("agent-alice", "agent-own", "other_organization"),
        ("agent-own", "agent-alice", "other_organization"),
        ("agent-beta", "agent-alice", "other_organization"),
        ("agent-alice", "agent-ally", "owner_only"),
        ("agent-alice", "agent-alice", "owner_only"),
    ] {
        let turn = alice.token_of(asks);
        let path = format!("/agents/{of}/warm");
        let turn = [("X-Clarp-Turn", turn.as_str())];
        let answer = fetch(alice.host(), &tools, "POST", &path, &turn, b"");
        let said: Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(
            (answer.status, &said["error"]),
            (403, &json!(why)),
            "{asks} warms {of}: {said}"
        );
    }

    // The person warms it, until their computer leaves the organization it works for.
    let warm = || {
        let asked = alice.host().ask("POST", "/agents/agent-beta/warm", None);
        assert_eq!(asked.0, 200, "{asked:?}");
        asked.1
    };
    assert_eq!(warm(), json!({ "ok": true, "warming": true }));
    alice.org(&["leave", "--org", BETA]).done();
    wait_for("that start to be over", || warm()["reason"] != "starting");
    assert_eq!(
        warm(),
        json!({ "ok": true, "warming": false, "reason": "lane_off" })
    );
}

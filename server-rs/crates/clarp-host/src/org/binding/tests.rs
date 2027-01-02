//! The line between the organizations the owner's agents work for: who reads and prompts whom,
//! what an agent finds of the others anywhere on the Host, and who moves an agent across.

use axum::http::Method;
use clarp_privacy::routes::Class;
use futures_util::StreamExt as _;
use serde_json::{Value, json};

use crate::bound_privacy::CLASSES;
use crate::org::testing::{Host, OrgServer, PATIENCE, done, until};

const HERS: &str = "agent-alice";
const HERS_TOO: &str = "agent-alice-two";
const HIS: &str = "agent-bob";
const OWN: &str = "agent-own";
const OWN_TOO: &str = "agent-own-two";

/// One Host with agents of two organizations beside the owner's own.
struct Scene {
    host: Host,
    _orgs: [OrgServer; 2],
}

impl Scene {
    async fn new(name: &str) -> Self {
        let host = Host::new(name).await;
        let orgs = [OrgServer::start("org-alpha"), OrgServer::start("org-beta")];
        for org in &orgs {
            org.person("alice", "member");
            host.joins(org, "usr-alice").await;
        }
        for (session, org_id) in [
            (HERS, Some("org-alpha")),
            (HERS_TOO, Some("org-alpha")),
            (HIS, Some("org-beta")),
            (OWN, None),
            (OWN_TOO, None),
        ] {
            assert_eq!(host.agent(session, org_id).await.session, session);
        }
        Self { host, _orgs: orgs }
    }
}

/// How often the owner finds `words` in what was said to this agent.
async fn heard(host: &Host, session: &str, words: &str) -> usize {
    let log = done(
        host.asks(Method::GET, &format!("/log?session={session}"), Value::Null)
            .await,
    );
    log.to_string().matches(words).count()
}

#[tokio::test]
async fn agents_read_and_prompt_only_those_of_their_own_organization() {
    let scene = Scene::new("orgs-isolation").await;
    let host = &scene.host;
    for (asker, other, may) in [
        (HERS, HERS_TOO, true),
        (HERS, HIS, false),
        (HERS, OWN, false),
        (HIS, HERS, false),
        (HIS, OWN, false),
        (OWN, OWN_TOO, true),
        (OWN, HERS, false),
        (OWN, HIS, false),
    ] {
        let about = format!("{asker} -> {other}");
        let refused =
            |(status, said): &(u16, Value)| *status == 403 && said["error"] == "other_organization";
        let log = format!("/log?session={other}");
        let read = host.agent_asks(asker, Method::GET, &log, Value::Null).await;
        assert_eq!(
            (read.0 == 200, refused(&read)),
            (may, !may),
            "{about}: {read:?}"
        );

        let words = format!("words-from-{asker}");
        let sent = json!({ "session": other, "text": words });
        let sent = host.agent_asks(asker, Method::POST, "/send", sent).await;
        assert_eq!(
            (sent.0 < 300, refused(&sent)),
            (may, !may),
            "{about}: {sent:?}"
        );
        let line = ["prompt", "--to", other, "--from", asker, "--text", &words];
        let told = host.admin(asker, &line).await;
        assert_eq!(told.exit == 0, may, "{about}: {told:?}");
        assert_eq!(
            told.err.contains("other_organization"),
            !may,
            "{about}: {told:?}"
        );
        assert_eq!(heard(host, other, &words).await > 0, may, "{about}");
    }
    // The owner reads and prompts every one of them.
    for session in [HERS, HIS, OWN] {
        let sent = json!({ "session": session, "text": "words-from-the-owner" });
        done(host.asks(Method::POST, "/send", sent).await);
        assert!(heard(host, session, "words-from-the-owner").await > 0);
    }
}

#[tokio::test]
async fn an_agent_of_the_owners_own_reads_an_organizations_only_when_the_owner_lets_it() {
    let scene = Scene::new("orgs-reader").await;
    let host = &scene.host;
    let log = format!("/log?session={HERS}");
    let lets_in = |reader: &'static str| async move {
        let line = ["agent", "provider", "--session", HERS, "--reader", reader];
        host.admin("", &line).await
    };
    assert_eq!(lets_in(OWN).await.exit, 0);
    done(host.agent_asks(OWN, Method::GET, &log, Value::Null).await);
    // It is let in, not over: the other of the owner's own is not, nor may she read it back.
    assert_eq!(
        host.agent_asks(OWN_TOO, Method::GET, &log, Value::Null)
            .await
            .0,
        403
    );
    let back = format!("/log?session={OWN}");
    assert_eq!(
        host.agent_asks(HERS, Method::GET, &back, Value::Null)
            .await
            .0,
        403
    );
    // An agent of another organization is never let in, not by the owner either.
    let refused = lets_in(HIS).await;
    assert_ne!(refused.exit, 0, "{refused:?}");
    assert_eq!(
        host.agent_asks(HIS, Method::GET, &log, Value::Null).await.0,
        403
    );
}

#[tokio::test]
async fn a_tool_that_cannot_say_whose_turn_it_is_reaches_no_organizations_agent() {
    let scene = Scene::new("orgs-nobody").await;
    let host = &scene.host;
    for (session, may) in [(HERS, false), (HIS, false), (OWN, true)] {
        let log = format!("/log?session={session}");
        let (status, said) = host.nobody_asks(Method::GET, &log, Value::Null).await;
        assert_eq!(status == 200, may, "{session}: {said}");
        let sent = json!({ "session": session, "text": "words-from-nobody" });
        let (status, said) = host.nobody_asks(Method::POST, "/send", sent).await;
        assert_eq!(status < 300, may, "{session}: {said}");
    }
}

/// Where an agent's words are kept.
struct Held {
    artifact_id: String,
    decision_id: String,
    schedule_id: String,
    plan_id: String,
}

/// Has an agent hold these words wherever an agent has any.
async fn holds(host: &Host, session: &str, words: &str) -> Held {
    let post = |path: &'static str, body: Value| async move {
        done(host.asks(Method::POST, path, body).await)
    };
    let artifact = post(
        "/artifacts",
        json!({
            "session": session, "type": "document", "title": format!("Notes on {words}"),
            "summary": words, "payload": { "content": words },
        }),
    )
    .await;
    let asked = json!({ "session": session, "question": format!("Shall {words} go on?") });
    let asked = post("/decisions", asked).await;
    let schedule = post(
        "/agent-schedules",
        json!({
            "session": session, "name": words, "cron_expression": "0 9 * * *", "prompt": words,
            "enabled": true,
        }),
    )
    .await;
    let named = format!("job-{session}");
    let job = [session, "job-upsert", &named, "worker", words];
    let job = host.tool("", "pod-agent-bg", &job).await;
    assert_eq!(job.exit, 0, "{job:?}");
    let steps = json!([{ "id": "look", "title": words }]).to_string();
    let aim = json!({ "outcome": words, "criteria": [words], "limits": "None" }).to_string();
    let goal = ["create", session, "goal", words, &steps, &aim];
    let goal = host.tool("", "pod-goal", &goal).await;
    assert_eq!(goal.exit, 0, "{goal:?}");
    post(
        "/send",
        json!({ "session": session, "text": format!("Remember {words}.") }),
    )
    .await;
    let text = |value: &Value| value.as_str().unwrap().to_string();
    Held {
        artifact_id: text(&artifact["artifact"]["artifact_id"]),
        decision_id: text(&asked["artifact"]["decision"]["decision_id"]),
        schedule_id: text(&schedule["schedule"]["schedule_id"]),
        plan_id: text(&goal.out["plan_id"]),
    }
}

/// What asks something outside the Host before it answers, and says nothing of an agent.
const ASKS_OUTSIDE: [&str; 9] = [
    "/backend-auth",
    "/backend-usage",
    "/cartesia-voice-preview",
    "/cartesia-voices",
    "/hotseat/desk",
    "/hotseat/status",
    "/server-update",
    "/toolchain-update",
    "/transcription/discover",
];

/// Every command of `pod-admin` that only reads, as far as it needs nobody named.
const READS: [&str; 30] = [
    "agent list",
    "agent archived",
    "agent tools",
    "audio-central status",
    "bookkeeping status --session agent-alice",
    "bridge status",
    "call status --session agent-alice",
    "call rings --session agent-alice",
    "chats list --session agent-alice",
    "client-log",
    "controller-action audit",
    "controller-action list",
    "coordination show",
    "front-desk list",
    "host-activity",
    "intention list",
    "janitor list",
    "janitor templates",
    "lockdown status",
    "modules list",
    "notifications show",
    "org list",
    "org shield status",
    "persona list",
    "playback-history",
    "proactive audit",
    "schedule list",
    "search canary",
    "sessions",
    "trigger list",
];

#[tokio::test]
async fn nothing_another_organizations_agents_said_is_found_anywhere() {
    let scene = Scene::new("orgs-sweep").await;
    let host = &scene.host;
    // Each has had its turn, so that what follows is not the first thing it hears.
    for session in [HERS, HIS, OWN] {
        host.agent_asks(session, Method::GET, "/server-info", Value::Null)
            .await;
    }
    let hers = holds(host, HERS, "canary-alpha").await;
    let his = holds(host, HIS, "canary-beta").await;
    let own = holds(host, OWN, "canary-own").await;
    let id_of = |session: &str| host.record(session).agent_id;

    let mut paths = Vec::new();
    for (route, class) in CLASSES {
        if route.contains('{') || *class == Class::Stream || ASKS_OUTSIDE.contains(route) {
            continue;
        }
        paths.push((*route).to_string());
        for other in [HIS, OWN] {
            paths.push(format!("{route}?session={other}"));
            paths.push(format!("{route}?agent_id={}", id_of(other)));
        }
    }
    for (other, held) in [(HIS, &his), (OWN, &own)] {
        let artifact = &held.artifact_id;
        paths.extend([
            format!("/agents/{other}"),
            format!("/agents/{other}/diff"),
            format!("/agents/{other}/sessions"),
            format!("/artifacts/{artifact}"),
            format!("/artifacts/{artifact}/revisions"),
            format!("/artifacts/{artifact}/export"),
            format!("/background-jobs/job-{other}"),
            format!("/goal-ledger?plan_id={}", held.plan_id),
            format!("/task-plan/document?plan_id={}", held.plan_id),
            format!("/task-plan?session={HERS}&plan_id={}", held.plan_id),
            format!("/log?session={HERS}&agent_id={}", id_of(other)),
        ]);
    }
    paths.push("/search?q=canary".to_string());
    let count = paths.len();
    let answers = futures_util::stream::iter(paths).map(|path| async move {
        let asked = host.agent_asks(HERS, Method::GET, &path, Value::Null);
        let answered = tokio::time::timeout(PATIENCE, asked).await;
        (
            answered.map(|(status, said)| (status, said.to_string())),
            path,
        )
    });
    let answers: Vec<_> = answers.buffer_unordered(8).collect().await;
    let mut leaks = Vec::new();
    let mut hers_seen = 0;
    for (answered, path) in &answers {
        let Ok((status, said)) = answered else {
            panic!("{path} did not answer");
        };
        hers_seen += usize::from(said.contains("canary-alpha"));
        for canary in ["canary-beta", "canary-own"] {
            if said.contains(canary) {
                leaks.push(format!("GET {path} ({status}) says {canary}"));
            }
        }
    }
    assert_eq!(answers.len(), count);
    // The sweep sees something: her own words are in many of the same answers.
    assert!(
        hers_seen >= 8,
        "her own words are in {hers_seen} answers alone"
    );

    for line in READS {
        let words: Vec<&str> = line.split(' ').collect();
        let printed = host.admin(HERS, &words).await;
        for canary in ["canary-beta", "canary-own"] {
            if printed.said.contains(canary) || printed.err.contains(canary) {
                leaks.push(format!(
                    "pod-admin {line} (exit {}) says {canary}",
                    printed.exit
                ));
            }
        }
    }
    for (tool, line) in [
        ("pod-goal", vec!["list", HIS]),
        ("pod-goal", vec!["ledger", &his.plan_id]),
        ("pod-goal", vec!["receipts", &his.plan_id]),
        ("pod-agent-artifacts", vec!["list", HIS]),
        ("pod-agent-artifacts", vec!["wait", &his.artifact_id]),
        ("pod-agent-bg", vec![HIS, "job-active", "job-agent-bob"]),
    ] {
        let printed = host.tool(HERS, tool, &line).await;
        assert_ne!(printed.exit, 0, "{tool} {line:?}: {printed:?}");
        if printed.said.contains("canary-beta") || printed.err.contains("canary-beta") {
            leaks.push(format!("{tool} {line:?} says canary-beta"));
        }
    }
    assert!(leaks.is_empty(), "{leaks:#?}");
    assert_ne!(hers.artifact_id, his.artifact_id);
}

#[tokio::test]
async fn nothing_of_another_organizations_agents_is_changed_by_its_name_or_its_id() {
    let scene = Scene::new("orgs-changes").await;
    let host = &scene.host;
    for session in [HERS, HIS, OWN] {
        host.agent_asks(session, Method::GET, "/server-info", Value::Null)
            .await;
    }
    for (other, words) in [(HIS, "canary-beta"), (OWN, "canary-own")] {
        let held = holds(host, other, words).await;
        let (artifact, schedule) = (&held.artifact_id, &held.schedule_id);
        let changes = [
            (
                Method::POST,
                "/stop".to_string(),
                json!({ "session": other }),
            ),
            (Method::DELETE, format!("/agents/{other}"), Value::Null),
            (
                Method::POST,
                "/agent-rename".into(),
                json!({ "session": other, "name": "Hers" }),
            ),
            (
                Method::POST,
                format!("/artifacts/{artifact}"),
                json!({ "title": "Hers" }),
            ),
            (
                Method::POST,
                format!("/artifacts/{artifact}/discard"),
                json!({}),
            ),
            (
                Method::POST,
                format!("/artifacts/{artifact}/share-to-org"),
                json!({ "org_id": "org-alpha" }),
            ),
            (
                Method::POST,
                format!("/decisions/{}/resolve", held.decision_id),
                json!({ "choice": "accepted", "expected_revision": 1 }),
            ),
            // By an id alone, in the address or in the body.
            (
                Method::PATCH,
                format!("/schedules/{schedule}"),
                json!({ "prompt": "Hers" }),
            ),
            (
                Method::DELETE,
                format!("/schedules/{schedule}"),
                Value::Null,
            ),
            (
                Method::POST,
                "/agent-schedules/delete".into(),
                json!({ "schedule_id": schedule }),
            ),
            (
                Method::POST,
                "/agent-schedules/toggle".into(),
                json!({ "schedule_id": schedule, "enabled": false }),
            ),
            (
                Method::POST,
                "/task-plan/action".into(),
                json!({ "plan_id": held.plan_id, "action": "pause", "revision": 1 }),
            ),
            // Under a key that holds words, a name is still a name when it is no text.
            (
                Method::POST,
                "/agent-notes".into(),
                json!({ "text": { "session": other } }),
            ),
        ];
        for (method, path, body) in changes {
            let asked = format!("{method} {path} {body}");
            let (status, said) = host.agent_asks(HERS, method, &path, body).await;
            assert_eq!(
                (status, &said["error"]),
                (403, &json!("other_organization")),
                "{asked}: {said}"
            );
        }
        for line in [
            vec!["schedule", "remove", schedule],
            vec!["schedule", "toggle", schedule, "--disable"],
            vec!["agent", "archive", "--session", other],
            vec!["agent", "mute", other, "on"],
            vec!["stop", "--session", other, "--reason", "Enough."],
            vec![
                "decision",
                "answer",
                "--revision",
                "1",
                "--accept",
                &held.decision_id,
            ],
        ] {
            let printed = host.admin(HERS, &line).await;
            assert_ne!(printed.exit, 0, "{line:?}: {printed:?}");
            assert!(
                printed.err.contains("other_organization"),
                "{line:?}: {printed:?}"
            );
        }
        // Everything stands as it was.
        let found = done(
            host.asks(Method::GET, &format!("/artifacts/{artifact}"), Value::Null)
                .await,
        );
        assert_eq!(
            found["artifact"]["title"],
            format!("Notes on {words}"),
            "{found}"
        );
        assert!(found["artifact"]["org_sync"].is_null());
        let listed = format!("/agent-schedules?session={other}");
        let listed = done(host.asks(Method::GET, &listed, Value::Null).await);
        let row = &listed["schedules"][0];
        assert_eq!(
            (&row["prompt"], &row["enabled"]),
            (&json!(words), &json!(true)),
            "{listed}"
        );
        assert!(host.record(other).archived_at_ms.is_none());
    }
}

#[tokio::test]
async fn an_organizations_agent_sets_nothing_to_work_over_every_agent() {
    let scene = Scene::new("orgs-over-everyone").await;
    let host = &scene.host;
    let janitor = json!({ "name": "Reader", "template": "custom", "config": {} });
    let taken_in = json!({ "agent": { "session": "agent-new" }, "from": "there", "turns": [] });
    for (method, path, body) in [
        (Method::POST, "/janitors", janitor),
        (Method::PATCH, "/janitors/defaults", json!({ "fast": {} })),
        (Method::POST, "/janitor-policy", json!({})),
        (Method::POST, "/modules/herald/disable", Value::Null),
        (Method::POST, "/agents/import", taken_in),
        (Method::DELETE, "/peers/elsewhere", Value::Null),
    ] {
        let (status, said) = host.agent_asks(HERS, method, path, body).await;
        assert_eq!(
            (status, &said["error"]),
            (403, &json!("other_organization")),
            "{path}: {said}"
        );
    }
    let made = host
        .admin(HERS, &["janitor", "create", "--name", "Reader"])
        .await;
    assert!(
        made.exit != 0 && made.err.contains("other_organization"),
        "{made:?}"
    );
    // The owner's own agent is stopped by nothing here.
    let made = host
        .admin(OWN, &["janitor", "create", "--name", "Reader", "--dry-run"])
        .await;
    assert!(!made.err.contains("other_organization"), "{made:?}");
}

#[tokio::test]
async fn an_organizations_agent_has_no_hand_in_what_is_done_as_the_owner() {
    let scene = Scene::new("orgs-as-the-owner").await;
    let host = &scene.host;
    let shown = json!({ "route": "chat", "visible_tabs": [], "composer_text": "canary-draft" });
    let screen = json!({
        "device_id": "phone-1", "platform": "ios", "settings": {}, "ui": shown,
    });
    done(
        host.asks(Method::POST, "/client-control/state", screen)
            .await,
    );
    let refused =
        |(status, said): &(u16, Value)| *status == 403 && said["error"] == "other_organization";
    let writes = json!({ "target": "phone-1", "action": "composer.send", "params": {} });
    for (method, path, body) in [
        (Method::GET, "/client-control/devices", Value::Null),
        (
            Method::GET,
            "/client-control/devices/phone-1/ui",
            Value::Null,
        ),
        (Method::GET, "/client-control/history", Value::Null),
        (Method::POST, "/client-control/commands", writes),
        (Method::GET, "/peers/snapshot", Value::Null),
        (Method::GET, "/paired-devices", Value::Null),
        (
            Method::POST,
            "/pairing/issue",
            json!({ "scope": "limited" }),
        ),
        (Method::POST, "/oracle/v2/calls", json!({})),
        (Method::GET, "/oracle/v2/capability", Value::Null),
    ] {
        let hers = host
            .agent_asks(HERS, method.clone(), path, body.clone())
            .await;
        assert!(refused(&hers), "{method} {path}: {hers:?}");
        assert!(!hers.1.to_string().contains("canary-draft"));
        // The owner's own agent is stopped by nothing here.
        let own = host.agent_asks(OWN, method.clone(), path, body).await;
        assert!(!refused(&own), "{method} {path}: {own:?}");
    }
    let app = |session: &'static str, words: &'static [&'static str]| async move {
        host.tool(session, "pod-app", words).await
    };
    // A word that asks for help somewhere among the others opens nothing.
    for words in [
        &["ui"][..],
        &["composer", "send", "help"],
        &["devices", "--", "--help"],
    ] {
        let hers = app(HERS, words).await;
        assert!(
            hers.exit != 0 && hers.err.contains("other_organization"),
            "{words:?}: {hers:?}"
        );
        assert!(!hers.said.contains("canary-draft"));
    }
    assert!(app(OWN, &["ui"]).await.said.contains("canary-draft"));
    assert_eq!(app(HERS, &["--help"]).await.exit, 0);
    for words in [
        &["pair", "create"][..],
        &["pair", "list"],
        &["backup", "create"],
    ] {
        let hers = host.admin(HERS, words).await;
        assert!(
            hers.exit != 0 && hers.err.contains("other_organization"),
            "{words:?}: {hers:?}"
        );
    }
}

#[tokio::test]
async fn what_an_organizations_agent_makes_works_for_that_organization() {
    let scene = Scene::new("orgs-makes").await;
    let host = &scene.host;
    let make = |by: &'static str, name: &'static str, org_id: Option<&'static str>| async move {
        let mut asked = json!({ "name": name, "backend": "claude" });
        if let Some(org_id) = org_id {
            asked["org_id"] = json!(org_id);
        }
        host.agent_asks(by, Method::POST, "/agents", asked).await
    };
    let org_of = |made: (u16, Value)| {
        let made = done(made);
        host.record(made["session"].as_str().unwrap()).org_id
    };
    assert_eq!(
        org_of(make(HERS, "agent-made-one", None).await).as_deref(),
        Some("org-alpha")
    );
    assert_eq!(org_of(make(OWN, "agent-made-two", None).await), None);
    assert_eq!(
        org_of(make(OWN, "agent-made-three", Some("org-beta")).await).as_deref(),
        Some("org-beta")
    );
    let (status, said) = make(HERS, "agent-made-four", Some("org-beta")).await;
    assert_eq!(
        (status, &said["error"]),
        (403, &json!("other_organization")),
        "{said}"
    );
    let (status, said) = make(OWN, "agent-made-five", Some("org-gamma")).await;
    assert_eq!(
        (status, &said["error"]),
        (404, &json!("org_not_joined")),
        "{said}"
    );

    // Its helpers too, and they move with it and not alone.
    let helper = json!({
        "name": "agent-helper", "backend": "claude", "role": "helper", "parent": HERS,
    });
    let helper = done(host.agent_asks(HERS, Method::POST, "/agents", helper).await);
    let helper = helper["session"].as_str().unwrap().to_string();
    assert_eq!(host.record(&helper).org_id.as_deref(), Some("org-alpha"));
    let alone = host
        .admin("", &["org", "unbind", "--session", &helper])
        .await;
    assert!(alone.err.contains("helper_follows_parent"), "{alone:?}");
    let moved = host
        .admin("", &["org", "bind", "--session", HERS, "--org", "org-beta"])
        .await;
    assert_eq!(moved.exit, 0, "{moved:?}");
    assert_eq!(moved.out["moved"], json!([HERS, helper]), "{moved:?}");
    assert_eq!(host.record(&helper).org_id.as_deref(), Some("org-beta"));
}

#[tokio::test]
async fn an_agent_is_moved_by_the_owner_or_with_the_owners_yes() {
    let scene = Scene::new("orgs-move").await;
    let host = &scene.host;
    let org_of = |session: &str| host.record(session).org_id;
    // The owner's own agent brings in another of the owner's own.
    let bound = host
        .admin(
            OWN,
            &["org", "bind", "--session", OWN_TOO, "--org", "org-beta"],
        )
        .await;
    assert_eq!(
        (bound.exit, &bound.out["org_id"]),
        (0, &json!("org-beta")),
        "{bound:?}"
    );
    assert_eq!(org_of(OWN_TOO).as_deref(), Some("org-beta"));

    // An organization's agent opens what it said to nobody by itself: the owner is asked.
    let asked = host.admin(HERS, &["org", "unbind"]).await;
    assert_eq!(asked.exit, 0, "{asked:?}");
    assert_eq!(
        org_of(HERS).as_deref(),
        Some("org-alpha"),
        "nothing moved: {asked:?}"
    );
    let decision = asked.out["asked"]["decision_id"]
        .as_str()
        .unwrap()
        .to_string();
    // The owner reads the organization's name, in either language, and never its id.
    let card = crate::library::decisions_of(&host.app, HERS).remove(0);
    let (card, title) = (&card["decision"], &card["title"]);
    assert_eq!(title, "Take agent-alice out of Organization alpha?");
    assert_eq!(
        card["question"],
        "agent-alice asks to work for you alone from now on. It works for Organization alpha now."
    );
    assert_eq!(
        (&card["said"]["key"], &card["said"]["title"]["nb"]),
        (
            &json!("org.ask.take_out"),
            &json!("Ta agent-alice ut av Organization alpha?")
        )
    );
    assert!(!card.to_string().contains("org-alpha"), "{card}");
    let resolve = format!("/decisions/{decision}/resolve");
    let yes = json!({ "choice": "accepted", "expected_revision": 1 });
    // The yes is the owner's: not hers, and not another agent's in the owner's place.
    for agent in [HERS, OWN] {
        let mut for_the_owner = yes.clone();
        for_the_owner["on_behalf_session"] = json!(agent);
        for asked in [yes.clone(), for_the_owner] {
            let (status, said) = host.agent_asks(agent, Method::POST, &resolve, asked).await;
            assert_eq!(status, 403, "{agent}: {said}");
            assert_eq!(org_of(HERS).as_deref(), Some("org-alpha"));
        }
    }
    done(host.asks(Method::POST, &resolve, yes).await);
    until("the move", async || org_of(HERS).is_none()).await;
    // The agent hears that it was done, by the id, and has nothing left to do.
    let hears = async || host.told(HERS).await;
    until("the answer", async || hears().await.contains(&decision)).await;
    let told = hears().await;
    for part in [
        "agent-alice works for its owner alone from now on. It works for the organization \
         org-alpha now.",
        "The Host does it itself: do not do it again.",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!told.contains("Organization alpha"), "{told}");

    // Whoever cannot say who it is moves nobody, and nobody moves to where this computer is not.
    let bind = json!({ "session": OWN, "org_id": "org-alpha" });
    let (status, said) = host.nobody_asks(Method::POST, "/agent-org", bind).await;
    assert_eq!(
        (status, &said["error"]),
        (403, &json!("owner_only")),
        "{said}"
    );
    for (session, org_id, code) in [
        (OWN, "org-gamma", "org_not_joined"),
        ("agent-nobody", "org-alpha", "agent_not_found"),
    ] {
        let line = ["org", "bind", "--session", session, "--org", org_id];
        let refused = host.admin("", &line).await;
        assert!(
            refused.exit == 1 && refused.err.contains(code),
            "{refused:?}"
        );
    }
    assert_eq!(org_of(OWN), None);
}

/// The card says that the agent is told where it cannot be done. Its owner reads that too.
#[tokio::test]
async fn a_move_that_cannot_be_made_after_the_owners_yes_is_told_to_both() {
    let scene = Scene::new("orgs-move-undone").await;
    let host = &scene.host;
    let asked = host
        .admin(HERS, &["org", "bind", "--org", "org-beta"])
        .await;
    let decision = asked.out["asked"]["decision_id"].as_str().unwrap();
    let card = crate::library::decisions_of(&host.app, HERS).remove(0);
    assert_eq!(
        card["title"],
        "Have agent-alice work for Organization beta?"
    );
    // Meanwhile this computer leaves that organization.
    done(
        host.asks(Method::DELETE, "/orgs/org-beta", Value::Null)
            .await,
    );
    let yes = json!({ "choice": "accepted", "expected_revision": 1 });
    let resolve = format!("/decisions/{decision}/resolve");
    done(host.asks(Method::POST, &resolve, yes).await);
    let hears = async || host.told(HERS).await;
    until("the word to the agent", async || {
        hears().await.contains("org_not_joined")
    })
    .await;
    let told = hears().await;
    let undone = "to have agent-alice work for org-beta. It was not done (org_not_joined).";
    assert!(told.contains(undone), "{told}");
    let lines = host.lines(HERS).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0].0,
        "You said yes to having agent-alice work for Organization beta, but it was not done."
    );
    assert_eq!(host.record(HERS).org_id.as_deref(), Some("org-alpha"));
}

#[tokio::test]
async fn an_organizations_agent_writes_to_no_other_computer_and_wakes_itself_from_its_own_turn() {
    let scene = Scene::new("orgs-elsewhere").await;
    let host = &scene.host;
    for delay in [&[][..], &["--delay", "5"]] {
        let mut line = vec!["prompt", "--server", "there", "--to", "agent-there"];
        line.extend(["--from", HERS, "--text", "Hello."]);
        line.extend(delay);
        let refused = host.admin(HERS, &line).await;
        assert_eq!(refused.exit, 4, "{refused:?}");
        assert!(refused.err.contains("other_organization"), "{refused:?}");
    }
    // A timer that could not say whose turn set it would be refused when it is up: it is said now.
    for by in ["", OWN] {
        let line = ["prompt", "--to", HERS, "--text", "Later.", "--delay", "5"];
        let refused = host.admin(by, &line).await;
        assert_ne!(refused.exit, 0, "{by}: {refused:?}");
        assert!(refused.err.contains("organization"), "{by}: {refused:?}");
    }
    // A schedule is the Host's own, and wakes her whoever set it up may read her.
    let line = [
        "schedule",
        "add",
        "--name",
        "Morning",
        "--cron",
        "0 9 * * *",
        "--prompt",
        "Good morning.",
        HERS,
    ];
    let added = host.admin(HERS, &line).await;
    assert_eq!(added.exit, 0, "{added:?}");
    let listed = host.admin(HERS, &["schedule", "list"]).await;
    assert!(listed.said.contains("Good morning."), "{listed:?}");
    let listed = host.admin(HIS, &["schedule", "list"]).await;
    assert!(!listed.said.contains("Good morning."), "{listed:?}");
}

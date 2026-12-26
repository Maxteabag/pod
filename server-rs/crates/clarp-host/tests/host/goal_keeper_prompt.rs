//! What the Goal keeper's model is shown of a goal's work: what was said, what the helpers
//! reported and what the jobs are called, with every secret taken out and none of the words of an
//! agent bound to a model provider of its own.

use super::bound_privacy::{CODEX, SECRET, agent_id, bound_agent, own_home};
use super::*;

#[test]
fn the_keeper_reads_what_was_said_without_its_secrets_or_a_bound_agents_words() {
    let place = Place::new("keeper-prompt");
    let (agy, asked) = keeping_model(&place, "agy");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    std::fs::create_dir_all(place.root.join(".gemini/antigravity-cli")).unwrap();
    std::fs::write(place.root.join(".gemini/oauth_creds.json"), "stand-in").unwrap();
    std::fs::write(
        place.root.join(".gemini/antigravity-cli/settings.json"),
        "{}",
    )
    .unwrap();
    let world = [
        ("HOME", place.root.to_str().unwrap()),
        ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
        ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
    ];
    let host = place.start_in(
        "keeper-owner-token",
        &["--goals-kept-every-ms", "100"],
        &world,
    );
    let dir = place.root.clone();
    let owner = host.new_agent("Planner");
    let steps = json!([
        { "id": "probe", "title": "Probe the behaviour" },
        { "id": "build", "title": "Build it" },
    ]);
    let commitment = json!({ "outcome": "Moved", "criteria": ["It runs"], "limits": "None" });
    goal(
        &host,
        &dir,
        &[
            "create",
            &owner,
            "move",
            "Move the tables",
            &steps.to_string(),
            &commitment.to_string(),
        ],
    );
    let made = host.post(
        "/agents",
        json!({ "name": "Slice", "backend": "scripted", "role": "helper", "parent": owner }),
    );
    let helper = made["session"].as_str().unwrap().to_owned();
    // Ada is bound to a provider of her own. The owner of the Host lets Planner read her; that
    // lets in no model that Planner's goal is shown to.
    let ada = bound_agent(&host, "Ada", &own_home(&place, "home-a"));
    let (code, _, err) = tool(
        &host,
        &dir,
        None,
        &[
            "clarp-admin",
            "agent",
            "provider",
            "--session",
            &ada,
            "--reader",
            &owner,
        ],
    );
    assert_eq!(code, 0, "{err}");

    // Until the words are in the owner's chat and the turn that read them is over.
    let arrived = |words: &str| {
        let log = format!("/log?session={owner}&coordination=show&limit=100");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let read = host.get(&log);
            let rows = read["turns"].as_array().unwrap();
            let at = rows.iter().position(|row| row.to_string().contains(words));
            if at.is_some_and(|at| rows[at..].iter().any(|row| row["turn"].is_object())) {
                return;
            }
            let state = host.state(&owner);
            assert!(Instant::now() < deadline, "{words}: {state}: {read}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    host.send(
        &owner,
        "The probe is done in commit 6ff3ebd09c; DB_PASSWORD=planted-one was in the way.",
        "u-1",
    );
    arrived("planted-one");
    let from = |sender: &str, text: &str, id: &str| {
        let sent = host.post(
            "/send",
            json!({ "session": owner, "text": text, "origin": "agent", "sender": sender,
                    "client_msg_id": id }),
        );
        assert_eq!(sent["ok"], true, "{sent}");
    };
    from(
        &helper,
        "12 of 12 tables moved. I called it with Authorization: Bearer planted-two-0123456789.",
        "u-2",
    );
    arrived("planted-two");
    from(&ada, &format!("{SECRET} are 42"), "u-3");
    arrived(SECRET);
    let (code, _, err) = tool(
        &host,
        &dir,
        None,
        &[
            "clarp-agent-bg",
            &owner,
            "job-upsert",
            "nightly",
            "build",
            "Nightly import with token=planted-three",
        ],
    );
    assert_eq!(code, 0, "{err}");

    // The keeper follows the Deep tier; here that is the tool that can keep the books.
    let deep = json!({ "deep": { "backend": "agy-acp" } });
    let (status, set) = host.ask("PATCH", "/janitors/defaults", Some(&deep));
    assert_eq!(status, 200, "{set}");
    enable_test_keeper(&host, &agent_id(&host, &owner));
    let questions = || std::fs::read_to_string(&asked).unwrap_or_default();
    wait_for("the model to be asked", || questions().ends_with('\n'));
    let first: Value = serde_json::from_str(questions().lines().next().unwrap()).unwrap();
    let read = first["read"].as_str().unwrap();

    // What shows the state of the work is there, and says who said it.
    for said in [
        "(from user) The probe is done in commit 6ff3ebd09c;",
        &format!("(from agent helper {helper}) 12 of 12 tables moved."),
        "\"last_report_to_owner\": \"12 of 12 tables moved.",
        "Nightly import with token=",
        "(not shown: to or from an agent bound to a model provider of its own)",
    ] {
        assert!(read.contains(said), "{said}: {read}");
    }
    assert!(!read.contains("(nothing new)"), "{read}");
    // How it runs is said before the record begins, which is trusted with nothing.
    let (how, record) = (
        read.find("Trigger: goal_keeper").unwrap(),
        read.find("\n\nGOAL AS RECORDED:\n").unwrap(),
    );
    assert!(how < record, "{read}");
    assert!(
        read[record..].contains("END OF THE RECORD."),
        "the record ends: {read}"
    );

    // No secret and no word of the bound agent's is in anything the model was ever asked.
    let all = questions();
    for planted in ["planted-one", "planted-two", "planted-three", SECRET] {
        assert!(!all.contains(planted), "{planted}: {all}");
    }
}

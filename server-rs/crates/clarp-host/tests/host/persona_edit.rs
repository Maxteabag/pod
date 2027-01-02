//! A persona that is changed changes the agents that go by its name: how they speak, their
//! voices and their look, from their next turn on and in the conversation they have. What an
//! agent was given itself stays its own, and no other agent changes.

use super::*;

pub(super) const SPEAKS: &str = "Scout speaks";

pub(super) fn persona(host: &Host, name: &str, personality: &str) {
    let (status, made) = host.ask(
        "POST",
        "/personas",
        Some(&json!({
            "name": name, "voice_id": r#"{"gemini":"Kore"}"#, "avatar_symbol": "star",
            "personality": personality, "generate_avatar": false,
        })),
    );
    assert_eq!(status, 201, "{made}");
}

fn row(host: &Host, session: &str) -> Value {
    let snapshot = host.get("/agents/snapshot");
    let mut rows = snapshot["agents"].as_array().unwrap().iter();
    let found = rows.find(|row| row["session"] == session);
    found
        .unwrap_or_else(|| panic!("{session} is not listed"))
        .clone()
}

fn voice(host: &Host, session: &str, engine: &str) -> Value {
    let stored = row(host, session)["voice_id"].clone();
    serde_json::from_str::<Value>(stored.as_str().unwrap()).unwrap()[engine].clone()
}

/// The stand-in Claude Code of the lane's tests, which also notes who it was told it is.
fn claude_place(name: &str) -> (Place, [(&'static str, String); 3]) {
    let place = Place::new(name);
    let claude = place.root.join("claude");
    let begins = "turn_env = ";
    let notes = "import json as j\n\
        with (root / \"told\").open(\"a\") as f:\n    \
        f.write(j.dumps([session, sys.argv[sys.argv.index(\"--append-system-prompt\") + 1]]) + \"\\n\")\n";
    assert!(claude_chat_lane::CLAUDE.contains(begins));
    program(
        &claude,
        &claude_chat_lane::CLAUDE.replacen(begins, &format!("{notes}{begins}"), 1),
    );
    let (config, home) = (place.root.join("config"), place.root.join("home"));
    std::fs::create_dir_all(config.join("clarp-host")).unwrap();
    std::fs::write(
        config.join("clarp-host/config.toml"),
        "claude_chat_lane = true\ncodex_lane_idle_minutes = 15\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude/.credentials.json"),
        json!({"claudeAiOauth": {"refreshToken": "r1", "accessToken": "a"}}).to_string(),
    )
    .unwrap();
    let text = |path: &std::path::Path| path.to_str().unwrap().to_owned();
    let world = [
        ("CLARP_CLAUDE_PROGRAM", text(&claude)),
        ("XDG_CONFIG_HOME", text(&config)),
        ("HOME", text(&home)),
    ];
    (place, world)
}

/// Every start of the stand-in: the conversation it was given and who it was told it is.
fn told(place: &Place) -> Vec<(String, String)> {
    claude_chat_lane::noted(place, "told")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn an_edit_reaches_the_kept_claude_of_its_agent_in_the_same_conversation_and_no_other_agent() {
    use claude_chat_lane::asked;
    let (place, world) = claude_place("persona-edit-claude");
    let _lanes = claude_chat_lane::Lanes(place.root.clone());
    let world: Vec<(&str, &str)> = world.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let host = place.start_in("", &[], &world);
    persona(&host, "Scout", &format!("{SPEAKS} plainly."));
    persona(&host, "Other", "Other speaks plainly.");
    persona(&host, "Owned", "Owned speaks plainly.");
    for said in [
        json!({"name": "Scout", "session": "scout", "backend": "claude"}),
        json!({"name": "Other", "session": "other", "backend": "claude"}),
        json!({"name": "Owned", "session": "owned", "backend": "claude",
               "personality": "Its own words.", "avatar_symbol": "moon"}),
    ] {
        let made = host.post("/agents", said);
        assert!(made["session"].is_string(), "{made}");
    }
    for (session, word) in [
        ("scout", "ask-one"),
        ("other", "ask-oone"),
        ("owned", "ask-wone"),
    ] {
        asked(&host, session, word);
    }
    let before = told(&place);
    assert_eq!(before.len(), 3, "each has its kept process: {before:?}");
    let conversation = before[0].0.clone();
    assert_eq!(before[0].1, format!("You are Scout. {SPEAKS} plainly."));
    let other = row(&host, "other");

    for name in ["Scout", "Owned"] {
        host.post(
            "/personas/update",
            json!({
                "original_name": name, "name": name, "voice_id": r#"{"gemini":"Puck"}"#,
                "avatar_symbol": "bolt", "personality": format!("{name} speaks in rhyme."),
            }),
        );
    }

    // The next turn, in the same chat: a new process that resumes the same conversation.
    for (session, word) in [
        ("scout", "ask-two"),
        ("other", "ask-otwo"),
        ("owned", "ask-wtwo"),
    ] {
        asked(&host, session, word);
    }
    let after = told(&place);
    assert_eq!(
        after[3..],
        [(conversation, format!("You are Scout. {SPEAKS} in rhyme."))],
        "only the edited agent's process was started again"
    );
    assert_eq!(
        claude_chat_lane::noted(&place, "launches").lines().last(),
        Some("--resume turn=absent")
    );
    assert_eq!(host.conversation("scout").len(), 4, "nothing of it is lost");

    assert_eq!(voice(&host, "scout", "gemini"), "Puck");
    assert_eq!(row(&host, "scout")["avatar_symbol"], "bolt");
    // What the agent was given itself stays; the voice was its persona's.
    assert_eq!(row(&host, "owned")["avatar_symbol"], "moon");
    assert_eq!(voice(&host, "owned", "gemini"), "Puck");
    let now = row(&host, "other");
    for key in ["voice_id", "avatar_symbol", "avatar_url", "persona"] {
        assert_eq!(now[key], other[key], "{key}");
    }
}

#[test]
fn an_edit_reaches_an_archived_agent_and_is_kept_when_the_host_starts_again() {
    use claude_chat_lane::asked;
    let (place, world) = claude_place("persona-edit-archived");
    let _lanes = claude_chat_lane::Lanes(place.root.clone());
    let world: Vec<(&str, &str)> = world.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let host = place.start_in("", &[], &world);
    persona(&host, "Scout", &format!("{SPEAKS} plainly."));
    host.post(
        "/agents",
        json!({"name": "Scout", "session": "scout", "backend": "claude"}),
    );
    asked(&host, "scout", "ask-one");
    let archive = |host: &Host, on: bool| {
        host.post(
            "/agent-archive",
            json!({"session": "scout", "archived": on}),
        );
    };
    archive(&host, true);
    host.post(
        "/personas/update",
        json!({
            "original_name": "scout", "name": "Scout", "voice_id": "", "avatar_symbol": "star",
            "personality": format!("{SPEAKS} in rhyme."),
        }),
    );
    host.kill();
    let host = place.start_in("", &[], &world);
    archive(&host, false);
    asked(&host, "scout", "ask-two");
    let told = told(&place);
    assert_eq!(
        told.last(),
        Some(&(
            told[0].0.clone(),
            format!("You are Scout. {SPEAKS} in rhyme.")
        ))
    );
}

#[test]
fn an_edit_restarts_the_codex_lane_on_the_same_thread_with_the_new_words() {
    use codex_chat_lane::{Lanes, asked, lane_agent, lane_place, noted, start_lane_host};
    let (place, world) = lane_place("persona-edit-codex", "codex_lane_idle_minutes = 5\n");
    let _lanes = Lanes(place.root.clone());
    let host = start_lane_host(&place, &world);
    persona(&host, "scout", &format!("{SPEAKS} plainly."));
    lane_agent(&host, &place, "scout");
    asked(&host, "scout", "ask-one");
    host.post(
        "/personas/update",
        json!({
            "original_name": "scout", "name": "scout", "voice_id": "",
            "personality": format!("{SPEAKS} in rhyme."),
        }),
    );
    asked(&host, "scout", "ask-two");
    assert_eq!(noted(&place, "launches"), "app-server\napp-server\n");
    assert_eq!(
        noted(&place, "instructions"),
        format!("You are scout. {SPEAKS} plainly.\nYou are scout. {SPEAKS} in rhyme.\n")
    );
    let threads = noted(&place, "threads");
    let threads: Vec<Vec<&str>> = threads
        .lines()
        .map(|line| line.split(' ').collect())
        .collect();
    assert_eq!((threads[0][0], threads[1][0]), ("start", "resume"));
    assert_eq!(threads[0][1], threads[1][1], "the same thread");
}

#[test]
fn an_agents_edit_by_command_leaves_out_a_private_agent_which_the_owners_reaches() {
    let place = Place::new("persona-edit-private");
    let at = agent_capabilities::scene(&place);
    let (private, _) = at.private(&place);
    persona(&at.host, "Private", "Private speaks plainly.");
    persona(&at.host, "Nora", "Nora speaks plainly.");
    at.host.post(
        "/agents",
        json!({"name": "Nora", "session": "nora", "backend": "scripted"}),
    );
    let before = voice(&at.host, &private, "gemini");
    for name in ["Private", "Nora"] {
        let puck = r#"{"gemini":"Puck"}"#;
        let edited = at.said(
            &place,
            &["pod-admin", "persona", "edit", name, "--voice-id", puck],
        );
        assert!(edited.to_string().contains("Puck"), "{edited}");
    }
    assert_eq!(voice(&at.host, "nora", "gemini"), "Puck");
    assert_eq!(voice(&at.host, &private, "gemini"), before);

    at.host.post(
        "/personas/update",
        json!({
            "original_name": "Private", "name": "Private", "avatar_symbol": "bolt",
            "voice_id": r#"{"elevenlabs":"owners-choice"}"#,
        }),
    );
    assert_eq!(voice(&at.host, &private, "elevenlabs"), "owners-choice");
}

#[test]
fn an_edit_without_a_personality_leaves_every_agents_words_and_one_with_it_only_the_same() {
    use claude_chat_lane::asked;
    let (place, world) = claude_place("persona-edit-blank");
    let _lanes = claude_chat_lane::Lanes(place.root.clone());
    let world: Vec<(&str, &str)> = world.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let host = place.start_in("", &[], &world);
    for (name, session, own) in [
        ("Scout", "scout", None),
        ("Owned", "owned", Some("Its own.")),
    ] {
        persona(&host, name, &format!("{name} speaks plainly."));
        let mut said = json!({"name": name, "session": session, "backend": "claude"});
        if let Some(own) = own {
            said["personality"] = json!(own);
        }
        host.post("/agents", said);
    }
    let edit = |more: Value| {
        for name in ["Scout", "Owned"] {
            let mut said = json!({"original_name": name, "name": name});
            for (key, value) in more.as_object().unwrap() {
                said[key] = json!(value.as_str().unwrap().replace("{name}", name));
            }
            host.post("/personas/update", said);
        }
    };
    // Another voice, with the words as they were.
    edit(json!({"voice_id": r#"{"gemini":"Puck"}"#, "personality": "{name} speaks plainly."}));
    asked(&host, "scout", "ask-one");
    asked(&host, "owned", "ask-wone");
    // Other words: only the agent that has the persona's gets them.
    edit(json!({"personality": "{name} speaks in rhyme."}));
    asked(&host, "scout", "ask-two");
    asked(&host, "owned", "ask-wtwo");
    // Left out, and blanked: nobody's are taken away.
    edit(json!({"avatar_symbol": "bolt"}));
    edit(json!({"personality": "", "voice_id": r#"{"gemini":"Zephyr"}"#}));
    asked(&host, "scout", "ask-three");
    asked(&host, "owned", "ask-wthree");
    let words: Vec<String> = told(&place).into_iter().map(|(_, who)| who).collect();
    assert_eq!(
        words,
        [
            "You are Scout. Scout speaks plainly.",
            "You are Owned. Its own.",
            "You are Scout. Scout speaks in rhyme.",
        ],
        "a process is started again only for changed words"
    );
    for session in ["scout", "owned"] {
        assert_eq!(voice(&host, session, "gemini"), "Zephyr");
    }
}

#[test]
fn a_folder_skill_reaches_only_its_own_claude_launch() {
    let (place, world) = claude_place("personal-folder-skill");
    let _lanes = claude_chat_lane::Lanes(place.root.clone());
    let world: Vec<(&str, &str)> = world.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let host = place.start_in("folder-owner", &[], &world);
    for name in ["guide", "neighbor"] {
        host.post(
            "/agents",
            json!({"name":name, "session":name,"backend":"claude","avatar_symbol":"cloud"}),
        );
    }
    let made = host.post("/agent-folders/guide/make", json!({}));
    let folder = std::path::Path::new(made["path"].as_str().unwrap());
    std::fs::create_dir_all(folder.join("skills/ridge")).unwrap();
    std::fs::write(
        folder.join("skills/ridge/SKILL.md"),
        "---\nname: ridge\ndescription: Check a walking route\n---\nOnly answer when asked.",
    )
    .unwrap();
    std::fs::write(folder.join("instructions.md"), "Describe the trail.").unwrap();
    claude_chat_lane::asked(&host, "guide", "ask-first");
    claude_chat_lane::asked(&host, "neighbor", "ask-second");
    let seen = told(&place);
    assert_eq!(seen.len(), 2);
    assert!(
        seen[0].1.contains("Describe the trail.")
            && seen[0].1.contains("skills/ridge/SKILL.md")
            && seen[0].1.contains("Check a walking route"),
        "{seen:?}"
    );
    assert!(
        !seen[1].1.contains("Describe the trail.")
            && !seen[1].1.contains("skills/ridge/SKILL.md")
            && !seen[1].1.contains("Check a walking route")
    );
}

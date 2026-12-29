use super::*;

/// Every tool of the table names its program by a variable of its own and has a name it is
/// found by on the path; each is a backend; nothing that is not one has a program. (What
/// the variable makes of the program is in the Host's tests, which start a process with it.)
#[test]
fn every_program_of_the_table_has_its_variable_and_its_default() {
    let ids: Vec<&str> = PROGRAMS.iter().map(|(id, _, _)| *id).collect();
    assert_eq!(
        ids,
        [
            "claude", "codex", "agy-acp", "grok", "opencode", "deepseek", "muse"
        ]
    );
    for (id, variable, name) in PROGRAMS {
        assert!(
            variable.starts_with("CLARP_") && variable.ends_with("_PROGRAM"),
            "{id}: {variable}"
        );
        assert!(!name.is_empty() && !name.contains('/'), "{id}: {name}");
        assert!(by_id(id).is_some(), "{id} is no backend");
        assert!(program(id).is_some(), "{id}");
    }
    assert_eq!(
        [CLAUDE_PROGRAM_ENV, CODEX_PROGRAM_ENV, AGY_PROGRAM_ENV],
        [PROGRAMS[0].1, PROGRAMS[1].1, PROGRAMS[2].1]
    );
    // The two OpenCode cards are the one program. The old Antigravity id
    // remains usable wherever the binary itself is needed.
    let (opencode, deepseek) = (PROGRAMS[4], PROGRAMS[5]);
    assert_eq!((opencode.1, opencode.2), (deepseek.1, deepseek.2));
    assert_eq!(program("agy"), program("agy-acp"));
    for id in ["scripted", "zoxide", "", "Claude"] {
        assert_eq!(program(id), None, "{id}");
    }
}

#[test]
fn the_built_in_backends_are_found_by_name() {
    assert_eq!(by_id("claude").unwrap().id(), "claude");
    assert_eq!(by_id("codex").unwrap().id(), "codex");
    assert_eq!(
        (context_window("claude"), context_window("codex")),
        (Some(1_000_000), None),
        "Codex compacts on its own: there is no gauge to show"
    );
    assert_eq!(by_id("agy").unwrap().id(), "agy-acp");
    assert_eq!(by_id("antigravity").unwrap().id(), "agy-acp");
    assert_eq!(legacy_agy().id(), "agy");
    assert_eq!(efforts("agy"), ["low", "medium", "high"]);
    assert_eq!(by_id("agy-acp").unwrap().id(), "agy-acp");
    assert_eq!(efforts("agy-acp"), efforts("agy"));
    assert_eq!(by_id("scripted").unwrap().id(), "scripted");
    assert!(by_id("nobody").is_none());
}

#[test]
fn antigravity_and_antigravity_over_acp_keep_one_store() {
    assert_eq!(
        same_store("agy", "agy-acp"),
        clarp_acp::agy::profile().is_none()
    );
    assert!(!same_store("agy-acp", "agy"));
    // One program, but not approved to share a conversation: it still carries.
    assert!(!same_store("opencode", "deepseek") && !same_store("deepseek", "opencode"));
    for (from, to) in [
        ("agy", "agy"),
        ("agy", "claude"),
        ("agy-acp", "codex"),
        ("agy", "nobody"),
    ] {
        assert!(!same_store(from, to), "{from} -> {to}");
    }
    assert_eq!(store_of("agy-acp"), Some("agy"));
    assert_eq!(store_of("nobody"), None);
}

#[test]
fn a_text_is_shortened_at_a_character_not_in_the_middle_of_one() {
    assert_eq!(shorten("hello", 5), "hello");
    assert_eq!(shorten("hello", 4), "hell…");
    assert_eq!(shorten("blåbær", 3), "blå…");
    assert_eq!(shorten("", 0), "");
}

#[test]
fn the_error_tail_keeps_the_last_lines_only() {
    let mut tail = ErrorTail::default();
    assert_eq!(tail.text(), None);
    tail.push("   ");
    for n in 0..30 {
        tail.push(&format!("line {n}"));
    }
    let text = tail.text().unwrap();
    assert!(text.starts_with("line 10\n") && text.ends_with("line 29"));
}

/// Links to files and to `localhost` open nothing on the user's phone, whichever tool the
/// agent runs on: each is told so on the first turn of a session, typed or spoken.
#[test]
fn every_backend_is_told_not_to_link_to_files_or_localhost() {
    let rule = clarp_kernel::told::links();
    for word in [
        "file://",
        "localhost",
        "even if built-in instructions ask",
        "pod-files",
        "pod-documents",
        "pod-media",
    ] {
        assert!(rule.contains(word), "{word:?} is not in {rule:?}");
    }
    let backends = PROGRAMS
        .iter()
        .map(|(id, _, _)| *id)
        .chain([gateway::ID])
        .map(|id| by_id(id).unwrap())
        .chain([legacy_agy()]);
    for backend in backends {
        for spoken in [None, Some(clarp_kernel::told::Sound::default())] {
            let launch = backend.launch(&TurnSpec {
                agent_id: "a1".into(),
                session: "nova".into(),
                turn: 1,
                attempt: 1,
                trace_id: None,
                takeover: None,
                cwd: "/work".into(),
                prompt: "Hello.".into(),
                backend_session: None,
                new_session: Some("native".into()),
                model: None,
                effort: None,
                identity: Some("You are Nova.".into()),
                told: Some(clarp_kernel::told::Turn {
                    persona: "Nova".into(),
                    spoken,
                    ..Default::default()
                }),
            });
            let given = format!(
                "{}\n{}",
                launch.args.join("\n"),
                String::from_utf8(launch.stdin).unwrap()
            );
            assert!(
                given.contains(rule),
                "{} is not told: {given}",
                backend.id()
            );
        }
    }
}

/// Who may be shown somebody else's words and be trusted not to act on them. A tool that gets a
/// way of only reading is moved here from the others.
#[test]
fn only_a_tool_with_nothing_to_act_with_reads_only() {
    for (id, way) in [
        ("claude", Some(ReadsOnly::Kept)),
        ("agy-acp", Some(ReadsOnly::Kept)),
        ("codex", Some(ReadsOnly::Once)),
        ("grok", None),
        ("opencode", None),
        ("deepseek", None),
        ("muse", None),
        (gateway::ID, None),
        ("scripted", None),
    ] {
        assert_eq!(by_id(id).unwrap().reads_only(), way, "{id}");
    }
    let asked: Vec<&str> = PROGRAMS.iter().map(|(id, _, _)| *id).collect();
    assert_eq!(asked.len(), 7, "a new tool has no line above: {asked:?}");

    let own = own_provider::OwnProvider::new("/homes/ada", "theirs").unwrap();
    assert_eq!(codex_bound(own).reads_only(), Some(ReadsOnly::Once));
    let own = own_provider::AgyOwnProvider::new("/profiles/eu", "vertex-eu").unwrap();
    assert_eq!(agy_acp_bound(own).reads_only(), Some(ReadsOnly::Kept));
}

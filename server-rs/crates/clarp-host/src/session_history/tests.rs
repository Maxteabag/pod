use super::*;

fn msg(id: &str, role: &str, text: &str, ts: i64) -> SessionMessage {
    SessionMessage {
        id: id.to_string(),
        role: role.to_string(),
        text: text.to_string(),
        timestamp_ms: ts,
        audience: None,
        origin: role.to_string(),
    }
}

#[test]
fn valid_history_id_rejects_traversal_and_malformed_ids() {
    assert!(valid_history_id("hist-0123456789abcdef"));
    assert!(valid_history_id("hist-abc_123-XYZ"));
    assert!(!valid_history_id(""));
    assert!(!valid_history_id("hist-"));
    assert!(!valid_history_id("other-123"));
    assert!(!valid_history_id("hist-../etc/passwd"));
    assert!(!valid_history_id("hist-a/b"));
    assert!(!valid_history_id("hist-a.json"));
}

#[test]
fn truncate_chars_is_utf8_safe_and_bounded() {
    assert_eq!(truncate_chars("hello", 10), "hello");
    assert_eq!(truncate_chars("hello world", 5), "hell\u{2026}");
    let norwegian = "ÆØÅ blåbærsyltetøy og kaffe";
    let cut = truncate_chars(norwegian, 10);
    assert!(cut.chars().count() <= 10);
    assert!(cut.ends_with('\u{2026}'));
}

#[test]
fn derive_title_and_preview_prefer_user_messages() {
    let msgs = vec![
        msg("m1", "system", "System init", 100),
        msg(
            "m2",
            "user",
            "Build contact session history\nwith second line",
            200,
        ),
        msg("m3", "assistant", "Working on it", 300),
        msg("m4", "user", "Add restore endpoint too", 400),
    ];
    assert_eq!(derive_title(&msgs), "Build contact session history");
    assert_eq!(derive_preview(&msgs), "Add restore endpoint too");
}

#[test]
fn summary_input_includes_the_middle_and_long_messages() {
    let mut messages = vec![msg("a", "user", &"x".repeat(600), 1)];
    messages.extend((2..20).map(|i| msg("b", "assistant", "detail", i)));
    let said = messages_to_transit_said(&messages);
    assert_eq!(said.len(), 19);
    let (_, asked, _) = clarp_backend::transit::summary_reading(&said, usize::MAX);
    assert!(asked.contains(&"x".repeat(600)));
    assert_eq!(asked.matches("detail").count(), 18);
}

/// A chat's line made of its stretches is the line of the whole, wherever it is cut.
#[test]
fn a_line_is_the_same_wherever_the_chat_is_cut() {
    let mut helper = msg("m5", "user", "Private instructions", 500);
    helper.audience = Some(clarp_kernel::coordination::AGENTS.into());
    let msgs = vec![
        msg("m1", "system", "System init", 100),
        msg("m2", "user", "First question", 200),
        msg("m3", "assistant", "An  answer\nin two lines", 300),
        helper,
        msg("m6", "assistant", "Done", 600),
    ];
    let whole = active::Line::of(&msgs);
    assert_eq!(whole.message_count, 5);
    assert_eq!(whole.started_at_ms, Some(100));
    assert_eq!(whole.updated_at_ms, Some(600));
    assert_eq!(whole.clone().preview(), derive_preview(&msgs));
    for cut in 0..=msgs.len() {
        let (older, newer) = msgs.split_at(cut);
        assert_eq!(
            active::Line::of(older).then(active::Line::of(newer)),
            whole,
            "cut at {cut}"
        );
    }
}

/// An idle agent can receive a note between preparing a snapshot and processing
/// the rotation in its mailbox. Neither the note nor the live log may be cleared.
#[tokio::test]
async fn rotation_checks_the_archived_conversation_and_revision_on_the_writer() {
    let place = crate::unkept::at_the_port::place("rotation-source");
    let member = place
        .fleet
        .adopt(AgentRecord {
            agent_id: "agent-rotation".into(),
            session: "rotation".into(),
            persona: "Rotation".into(),
            backend: "scripted".into(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            ..AgentRecord::default()
        })
        .await
        .unwrap()
        .unwrap()
        .member;
    let agent = &member.agent;
    let archived = RotationSource {
        conversation_id: member.record.conversation_id.clone(),
        head_revision: agent.tail(1, Which::All).await.unwrap().latest_revision,
    };
    assert!(agent.note("late".into(), "Keep this".into()).await.unwrap());
    let current = RotationSource {
        head_revision: agent.tail(1, Which::All).await.unwrap().latest_revision,
        ..archived.clone()
    };
    assert_ne!(current.head_revision, archived.head_revision);
    let other_chat = RotationSource {
        conversation_id: "other".into(),
        ..current.clone()
    };
    for stale in [archived, other_chat] {
        let seed = SessionSeed::Compacted {
            opening: "Stale brief".into(),
            notice: None,
        };
        assert_eq!(
            agent
                .rotate_session(stale, "next".into(), seed)
                .await
                .unwrap(),
            Err(RotateRefused::SourceChanged)
        );
        let rows = extract_messages(agent).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "Keep this");
    }
    let rotated = agent
        .rotate_session(current, "next".into(), SessionSeed::Fresh)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rotated.conversation_id, "next");
}

/// A note is no turn: nothing runs because of it. It still ends the writing of a handoff that
/// does not have it.
#[tokio::test]
async fn a_note_ends_the_preparation_of_a_handoff_without_it() {
    let place = crate::unkept::at_the_port::place("handoff-note");
    let member = place
        .fleet
        .adopt(AgentRecord {
            agent_id: "agent-handoff".into(),
            session: "handoff".into(),
            persona: "Handoff".into(),
            backend: "scripted".into(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            ..AgentRecord::default()
        })
        .await
        .unwrap()
        .unwrap()
        .member;
    let agent = &member.agent;
    let source = RotationSource {
        conversation_id: member.record.conversation_id.clone(),
        head_revision: agent.view().status.head_revision,
    };
    let mut moved = std::pin::pin!(handoff::moved_on(&member, &source));
    let short = std::time::Duration::from_millis(100);
    assert!(tokio::time::timeout(short, moved.as_mut()).await.is_err());
    assert!(agent.note("late".into(), "Keep this".into()).await.unwrap());
    let long = std::time::Duration::from_secs(10);
    assert!(tokio::time::timeout(long, moved).await.is_ok());
    assert_eq!(extract_messages(agent).await.unwrap().len(), 1);
}

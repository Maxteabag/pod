#![allow(clippy::unwrap_used)]

use clarp_kernel::artifacts::{ArtifactBook, Ctx, Maker, New};
use clarp_protocol::module_policy::Hook;
use serde_json::json;

use crate::features::packages::STORIES;
use crate::fleet::AgentRecord;
use crate::library::StoryGuard;

#[test]
fn storyteller_is_enabled_without_injecting_an_agent_skill() {
    assert!(STORIES.instructions.is_empty());
    assert_eq!(STORIES.janitors.len(), 1);
    let spec = STORIES.janitors[0];
    assert_eq!(spec.id, "storyteller");
    assert!(spec.config().enabled);
    assert_eq!(spec.hook, Hook::OnTurnFinished);
    assert_eq!(spec.debounce_seconds, 12);
    assert_eq!(spec.estimated_context_tokens, 800);
    assert_eq!(spec.estimated_calls_per_active_agent_day, 4);
}

#[test]
fn storyteller_excludes_private_and_non_user_agents() {
    assert!(StoryGuard::eligible(&AgentRecord::default()));
    for agent in [
        AgentRecord {
            deleted_at_ms: Some(1),
            ..Default::default()
        },
        AgentRecord {
            archived_at_ms: Some(1),
            ..Default::default()
        },
        AgentRecord {
            is_janitor: true,
            ..Default::default()
        },
        AgentRecord {
            is_oracle_internal: true,
            ..Default::default()
        },
        AgentRecord {
            parent_agent_id: Some("p".into()),
            ..Default::default()
        },
        AgentRecord {
            role: "helper".into(),
            ..Default::default()
        },
        AgentRecord {
            codex_provider: "bound".into(),
            ..Default::default()
        },
    ] {
        assert!(!StoryGuard::eligible(&agent));
    }
}

#[test]
fn storyteller_reference_survives_discard_and_only_the_ceiling_limits_how_often() {
    let mut book = ArtifactBook::new();
    let add = |book: &mut ArtifactBook, at, reference: &str| {
        let item = book
            .create(
                Maker {
                    agent_id: "a",
                    session: "ada",
                    persona: "Ada",
                },
                &New {
                    kind: "story".into(),
                    title: "One for the books".into(),
                    status: "ready".into(),
                    reference_id: reference.into(),
                    payload: Some(json!({})),
                    ..Default::default()
                },
                &mut Ctx {
                    now_ms: at,
                    token_hex: &mut crate::ids::hex,
                    taken: &|_| false,
                    published: &Default::default(),
                    elsewhere: &|_| false,
                    page: &|_| None,
                    body: &|_| None,
                },
            )
            .unwrap()
            .artifact;
        book.apply(&ArtifactBook::record(&item, at));
        item
    };
    let blocked =
        |book: &ArtifactBook, reference: &str, now| StoryGuard::blocked(book, reference, now, 2);
    let mut first = add(&mut book, 0, "storyteller:a:r");
    assert_eq!(blocked(&book, "storyteller:a:r", 1), Some("already_posted"));
    // A minute after the last one is the Storyteller's to judge.
    assert_eq!(blocked(&book, "new", 60_000), None);
    assert_eq!(StoryGuard::left(&book, 60_000, 2), 1);
    add(&mut book, 10_800_000, "manual");
    for now in [10_800_001, 86_399_999] {
        assert_eq!(blocked(&book, "new", now), Some("daily_cap"));
        assert_eq!(StoryGuard::left(&book, now, 2), 0);
    }
    assert_eq!(blocked(&book, "new", 86_400_000), None);
    first.deleted_at = Some(20_000_000);
    book.apply(&ArtifactBook::record(&first, 20_000_000));
    assert_eq!(blocked(&book, "new", 22_000_000), None);
    assert_eq!(
        blocked(&book, "storyteller:a:r", 22_000_000),
        Some("already_posted")
    );
}

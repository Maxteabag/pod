//! Unit tests for `crate::models`, discovery caching, and remote catalogue fallback.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn a_moment_is_written_to_the_second() {
    let to_the_second = crate::wire::to_the_second;
    assert_eq!(to_the_second(1_800_000_000_999), "2027-01-15T08:00:00Z");
    assert_eq!(to_the_second(0), "1970-01-01T00:00:00Z");
}

fn shelf_with(rows: Vec<(String, Value)>) -> Shelf {
    let shelf = Shelf::default();
    *shelf.kept.lock().unwrap() = Some(Kept {
        at: Instant::now(),
        logins: [0; 32],
        told: catalogue::whole(rows, "2027-01-15T08:00:00Z"),
    });
    shelf
}

#[test]
fn antigravity_is_held_to_what_it_lists_and_its_refusal_names_them() {
    let said = "gemini-5-x-low\tX (Low)\ngemini-5-x-high\tX\n";
    let found = Found {
        program: Some("/synthetic/bin/agy"),
        version: None,
        models: Some(said),
    };
    let at = "2027-01-15T08:00:00Z";
    let shelf = shelf_with(vec![(
        "agy-acp".to_string(),
        catalogue::row("agy-acp", &found, at),
    )]);
    for tool in ["agy", "agy-acp"] {
        assert_eq!(shelf.policy_model_error(tool, "gemini-5-x-low"), None);
        assert_eq!(shelf.policy_model_error(tool, "gemini-5-x"), None);
        assert!(shelf.policy_model_error(tool, "gemini-5").is_some());
        let refused = shelf
            .policy_model_error(tool, "gemini-4-neon-medium")
            .unwrap();
        assert!(
            refused.ends_with("it offers gemini-5-x-high, gemini-5-x-low"),
            "{refused}"
        );
    }
}

#[test]
fn antigravity_runs_a_model_with_its_effort_where_the_list_names_it_without() {
    let offered = |model: &str, ids: &[&str]| model_is_offered("agy-acp", model, ids);
    assert!(offered("gemini-5-x-low", &["gemini-5-x"]));
    assert!(!offered("gemini-5-x-extreme", &["gemini-5-x"]));
    assert!(!offered("gemini-5-x-high-low", &["gemini-5-x-high"]));
    assert!(!model_is_offered("codex", "gpt-x-low", &["gpt-x"]));
}

#[test]
fn a_cold_antigravity_catalogue_defers_to_native_session_offers() {
    let shelf = Shelf::default();
    for tool in ["agy", "agy-acp"] {
        assert_eq!(shelf.policy_model_error(tool, "gemini-4-neon-medium"), None);
        assert_eq!(shelf.policy_model_error(tool, "gemini-nothing"), None);
    }
}

#[test]
fn what_is_not_built_is_named_by_flags_the_catalogue_has() {
    for (tool, flags) in NOT_YET {
        let row = catalogue::row(tool, &Found::default(), "2027-01-15T08:00:00Z");
        for flag in flags {
            assert!(row[*flag].is_boolean(), "{tool}: {flag}");
        }
    }
}

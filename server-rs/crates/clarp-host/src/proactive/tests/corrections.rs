//! Correcting a reply nobody has seen, and the deep research a correction calls for.

use super::super::deep_research::{Corrected, effort, prompt};
use super::super::unseen::Reach;
use super::*;

/// The one case in which a reply may be changed under its user, among all there are.
#[test]
fn a_reply_reached_nobody_only_where_everything_the_host_knows_says_so() {
    for case in 0..32_u8 {
        let is = |bit: u8| case & (1 << bit) != 0;
        let reach = Reach {
            unread: is(0),
            opened_last: is(1),
            apps_away: is(2),
            in_a_pane: is(3),
            no_voice: is(4),
        };
        let on_a_screen = reach.in_a_pane || (reach.opened_last && !reach.apps_away);
        let expected = reach.unread && reach.no_voice && !on_a_screen;
        assert_eq!(reach.nobody(), expected, "{reach:?}");
    }
}

#[test]
fn a_revision_is_read_with_its_reason_and_only_from_a_model_that_speaks() {
    let read = |answer: &str| Thought::read(answer).unwrap();
    let both = read(
        r#"{"speak": true, "message": "On second thought: two.", "revised_message": " Two files. ",
            "edit_reason": " miscounted ", "private_note": "n"}"#,
    );
    let revision = both.revision.unwrap();
    assert_eq!(
        (revision.text.as_str(), revision.reason.as_str()),
        ("Two files.", "miscounted")
    );
    assert_eq!(both.message.as_deref(), Some("On second thought: two."));

    let edit_alone = read(r#"{"speak": true, "message": "", "revised_message": "Two files."}"#);
    assert!(edit_alone.message.is_none());
    assert_eq!(edit_alone.revision.unwrap().reason, "");

    for none in [
        r#"{"speak": false, "revised_message": "Two files."}"#,
        r#"{"speak": true, "message": "x", "revised_message": "  "}"#,
        r#"{"speak": true, "message": "x"}"#,
    ] {
        assert!(read(none).revision.is_none(), "{none}");
    }
}

/// Whether the agent is woken is the model's word alone, and only with something said.
#[test]
fn the_agent_is_woken_only_by_a_model_that_speaks_and_asks_for_it() {
    let wakes = |answer: &str| Thought::read(answer).unwrap().wake;
    assert!(wakes(
        r#"{"speak": true, "message": "x", "wake_agent": true}"#
    ));
    for quiet in [
        r#"{"speak": true, "message": "URGENT: act now", "wake_agent": false}"#,
        r#"{"speak": true, "message": "x"}"#,
        r#"{"speak": false, "message": "", "wake_agent": true}"#,
    ] {
        assert!(!wakes(quiet), "{quiet}");
    }
}

/// The language is the model's word. One that is no language code, or none, is not known, and is
/// never taken for English.
#[test]
fn the_language_of_a_message_is_the_one_its_model_names() {
    let named = |answer: &str| Thought::read(answer).unwrap().language;
    let said = |language: &str| {
        named(&json!({"speak": true, "message": "x", "language": language}).to_string())
    };
    assert_eq!(said("no").as_deref(), Some("no"));
    assert_eq!(said(" nb-NO ").as_deref(), Some("nb-no"));
    assert_eq!(said("en").as_deref(), Some("en"));
    assert_eq!(said("Norwegian"), None);
    assert_eq!(said(""), None);
    assert_eq!(named(r#"{"speak": true, "message": "x"}"#), None);
}

/// What is for the agent alone comes with something said or not at all, and stays with a finding
/// that waits: its model reads it as such, apart from the message.
#[test]
fn words_for_the_agent_alone_stay_apart_from_the_message() {
    let told = |answer: &str| Thought::read(answer).unwrap().for_agent;
    assert_eq!(
        told(r#"{"speak": true, "message": "x", "note_for_agent": " see a.txt "}"#),
        "see a.txt"
    );
    assert_eq!(told(r#"{"speak": true, "message": "x"}"#), "");
    assert_eq!(told(r#"{"speak": false, "note_for_agent": "x"}"#), "");

    let waits = Held {
        for_agent: "see a.txt".into(),
        ..finding(1, "One is empty.")
    };
    let kept = serde_json::to_vec(&waits).unwrap();
    assert_eq!(serde_json::from_slice::<Held>(&kept).unwrap(), waits);
    let asked = |held: &Held| released(held, &[], "c", "s", "now", "limits");
    assert!(asked(&waits).contains("One is empty.\n\nYour `note_for_agent`: see a.txt\n\n"));
    assert!(!asked(&finding(1, "One is empty.")).contains("note_for_agent"));
}

fn corrected(in_place: bool) -> Corrected {
    Corrected {
        conversation_id: "c".into(),
        turn: 7,
        ended_at_ms: 1_000,
        checked: "User: How long is my notice?\n\nAgent (the quick reply): 14 days.".into(),
        correction: "Three months, says your contract.".into(),
        in_place,
    }
}

#[test]
fn deep_research_is_given_the_question_the_first_answer_the_correction_and_full_access() {
    for in_place in [false, true] {
        let asked = prompt(&corrected(in_place), "Reader", "THE LIMITS");
        for said in [
            "You just had to correct yourself here, which means there's real nuance worth \
             verifying deeply.",
            "Dig into primary sources, workspace files, and edge cases",
            "Stay silent if the correction already covered everything accurately",
            "User: How long is my notice?",
            "Agent (the quick reply): 14 days.",
            "<correction>\nThree months, says your contract.\n</correction>",
            "THE LIMITS",
            "you are called Reader",
            REACH,
        ] {
            assert!(asked.contains(said), "{said}: {asked}");
        }
        // It knows which of the two the user has read.
        assert_eq!(asked.contains("corrected in place before"), in_place);
        assert_eq!(asked.contains("as a message after it"), !in_place);
        for left in [
            "{reach}",
            "{voice}",
            "{limits}",
            "{delivered}",
            "{correction}",
            "{transcript}",
        ] {
            assert!(!asked.contains(left), "{left}");
        }
    }
}

/// The Deep tier's effort is that of the checks too, so deep research does not take a lower one from it.
#[test]
fn deep_research_thinks_at_max_effort_and_the_checks_as_the_owner_set_them() {
    let set = |provider: &str, word: &str| Settings {
        provider: provider.into(),
        effort: word.into(),
        ..Settings::default()
    };
    for (provider, word, asked) in [
        ("claude", "", "max"),
        ("claude", "low", "max"),
        ("claude", "max", "max"),
        ("codex", "", "max"),
        ("codex", "high", "max"),
        // Harder than max is the owner's choice.
        ("codex", "ultra", "ultra"),
        // It has no max: the most it can be told.
        ("agy-acp", "", "high"),
        ("agy-acp", "low", "high"),
        // A word of the tool's that the Host does not know.
        ("agy-acp", "xhigh", "xhigh"),
    ] {
        let settings = set(provider, word);
        assert_eq!(
            effort(&settings).as_deref(),
            Some(asked),
            "{provider} {word}"
        );
        let checks = Some(word.to_owned()).filter(|word| !word.is_empty());
        assert_eq!(settings.effort_asked(), checks, "{provider} {word}");
    }
}

#[test]
fn a_corrected_turn_has_its_deep_research_once_also_over_a_restart() {
    let mut ledger = Ledger::default();
    assert!(ledger.first_research("a:c:1"));
    assert!(!ledger.first_research("a:c:1"));
    assert!(ledger.first_research("a:c:2"));
    assert!(ledger.first_research("a:d:1"));
    let stored = serde_json::to_vec(&ledger).unwrap();
    let mut again: Ledger = serde_json::from_slice(&stored).unwrap();
    assert!(!again.first_research("a:c:1"));
    // A ledger from before there was deep research reads as it did.
    let old: Ledger = serde_json::from_str(r#"{"day": "2026-12-25", "taps": 2}"#).unwrap();
    assert_eq!(old.taps_on("2026-12-25"), 2);
    assert!(old.researched.is_empty());
    // The oldest are forgotten, so the file does not grow for ever.
    for turn in 0..2_000 {
        assert!(ledger.first_research(&format!("b:c:{turn}")));
    }
    assert!(ledger.researched.len() <= 500);
    assert!(!ledger.first_research("b:c:1999"));
}

#[test]
fn deep_research_runs_where_second_thought_is_on_and_waits_beside_its_correction() {
    let mut settings = Settings::default();
    assert!(!settings.global(Track::DeepResearch));
    settings.second_thought = true;
    assert!(settings.global(Track::DeepResearch));
    assert!(!settings.global(Track::Lingering));
    assert_eq!(Track::DeepResearch.word(), "deep_research");

    // What it found of a turn does not take the place of the correction that waits.
    let dir = scratch("held-deep");
    let deep = Held {
        deep_research: true,
        ..finding(1, "and also")
    };
    held::keep(&dir, finding(1, "one"));
    held::keep(&dir, deep.clone());
    assert_eq!(held::all(&dir), [finding(1, "one"), deep.clone()]);
    assert_eq!(deep.track().word(), "deep_research");
    held::let_go(&dir, &finding(1, ""));
    assert_eq!(held::all(&dir), [deep]);
    std::fs::remove_dir_all(dir).unwrap();
}

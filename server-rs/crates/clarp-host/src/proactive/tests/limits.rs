//! What may hold a tap back, and what is only told: quiet hours do, the number of taps a day does
//! not, whatever an older app or an older Host set.

use super::*;
use crate::proactive::ledger::Said;
use crate::proactive::second_thought::limits_told;

fn tap(text: &str) -> Said {
    Said {
        at_ms: 1_000,
        session: "aquaria".into(),
        text: text.into(),
    }
}

#[test]
fn every_tap_of_a_day_is_counted_with_its_words_and_a_new_day_starts_at_none() {
    let mut ledger = Ledger::default();
    for at in 1..=60 {
        ledger.tapped("2026-12-25", tap(&format!("tap {at}")));
        assert_eq!(ledger.taps_on("2026-12-25"), at);
    }
    assert_eq!(ledger.said_on("2026-12-25").len(), 60);
    assert_eq!(ledger.taps_on("2026-12-26"), 0);
    assert!(ledger.said_on("2026-12-26").is_empty());
    ledger.tapped("2026-12-26", tap("a new day"));
    assert_eq!(ledger.taps, 1);
    assert_eq!(ledger.said, [tap("a new day")]);
}

#[test]
fn an_older_apps_daily_budget_is_taken_whatever_it_is_and_changes_nothing() {
    let before = Settings::default();
    for sent in [
        json!(0),
        json!(4),
        json!(50),
        json!(51),
        json!(-1),
        json!("4"),
        json!(null),
    ] {
        let mut settings = before.clone();
        let asked = json!({"daily_budget": sent, "quiet_hours_end": 7});
        settings.apply(&asked).unwrap();
        assert_eq!(settings.quiet_end, 7, "{asked}");
        let writes = settings.changed_since(&before);
        assert_eq!(
            writes,
            [("proactive.quiet_hours_end".to_owned(), "7".to_owned())]
        );
        // Those apps read a whole number from 0 to 50, and take a missing one for 4.
        assert_eq!(settings.told(9)["daily_budget"], 50);
    }
    // What an older Host stored is not read.
    let read = Settings::read(
        |key| (key == "proactive.daily_budget").then_some("0"),
        || DEFAULT_PROVIDER,
    );
    assert_eq!(read, before);
}

#[test]
fn the_model_is_told_what_the_user_heard_today_and_when_it_is_quiet_and_no_number_to_keep_to() {
    let settings = Settings::default();
    let open = limits_told(&settings, 12, 9, &[tap("Ask first.")]);
    assert!(open.contains("over all their chats together: 9."), "{open}");
    assert!(open.contains("is your call"), "{open}");
    assert!(open.contains("#aquaria: Ask first."), "{open}");
    for left in ["at most", " left", "quiet hours", "is kept"] {
        assert!(!open.contains(left), "{left}: {open}");
    }
    let quiet = limits_told(&settings, 23, 0, &[]);
    assert!(quiet.contains("quiet hours, until 08:00."), "{quiet}");
    assert!(quiet.contains("What you find now is kept"), "{quiet}");
}

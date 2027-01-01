//! What a finding is held against before it is said, and how long it waits.

use super::*;

const WHEN: fn(i64) -> String = |ms| format!("{ms}");

/// What the model weighs a finding by is all there: a long message to its end, the tools of the
/// exchange, and what the agent did when a job of its own ended and no user asked.
#[test]
fn what_came_since_is_told_whole_with_the_work_nobody_asked_for() {
    let trigger = Origin::Trigger {
        name: "automation".into(),
    };
    let long = format!("{} and at last I topped it up.", "word ".repeat(2_000));
    let answer = format!("{} It is paid.", "detail ".repeat(2_000));
    let mut own = tool("t-own", 3, "publish all", "published 12");
    own.origin = trigger.clone();
    let mut asked = tool("t-asked", 2, "balance", "240 left");
    asked.origin = Origin::User;
    let rows = numbered(vec![
        said("m1", "Render the clips.", 1),
        answered("r1", "On it.", 1, Origin::User),
        said("m2", &long, 2),
        row(Entry::Tool(asked), 0, Some(2)),
        answered("r2", &answer, 2, Origin::User),
        row(Entry::Tool(own), 0, Some(3)),
        answered("r3", "All twelve are out.", 3, trigger),
    ]);
    let turn = ReadTo::Turn {
        turn: 1,
        ended_ms: 2_000,
    };
    // The answer itself was written as its turn ended.
    for read in [turn, ReadTo::Revision(2)] {
        let since = exchanges::since(&rows, read, WHEN).unwrap();
        assert!(since.contains("at last I topped it up."), "{read:?}");
        assert!(since.contains("It is paid.") && !since.contains("chars cut"));
        assert!(since.contains("- Bash [ok]: balance -> 240 left"));
        let own = since.split("without being asked by the user").nth(1);
        let own = own.unwrap();
        assert!(own.contains("- Bash [ok]: publish all -> published 12"));
        assert!(own.contains("Agent: All twelve are out."), "{own}");
        assert!(!since.contains("Render the clips."));
    }
    assert_eq!(exchanges::since(&rows, ReadTo::Revision(7), WHEN), None);
    let checked = exchanges::checked(&rows, ReadTo::Revision(2), WHEN).unwrap();
    assert!(checked.contains("Render the clips."), "{checked}");
    assert!(!checked.contains("topped"), "{checked}");
}

/// What the model makes of a card may come before an agent, so it reads what agents are told of it.
#[test]
fn a_card_in_the_hosts_own_words_is_told_as_agents_read_it() {
    use crate::janitors::reading::tests::{book_of, goes_by_the_id, of_somebody};
    let (book, _) = book_of(&of_somebody());
    goes_by_the_id(&crate::proactive::freshness::made(&book, 0, 44).join("\n"));
}

/// The front desk answers beside the agent's turns, in its name: that is an answer as any, and what
/// it answered is not told as open.
#[test]
fn what_the_front_desk_answered_since_is_told_as_the_agents_answer() {
    let mut rows = vec![
        said("m1", "Render the clips.", 1),
        answered("r1", "On it.", 1, Origin::User),
        said("m2", "Is the balance empty?", 2),
    ];
    let since = |rows: &[Versioned]| {
        exchanges::since(&numbered(rows.to_vec()), ReadTo::Revision(2), WHEN).unwrap()
    };
    assert!(since(&rows).contains("(has not answered this yet)"));
    rows.push(answered("desk", "No, I topped it up.", 0, Origin::User));
    let told = since(&rows);
    assert!(
        told.contains("Agent, beside its work: No, I topped it up."),
        "{told}"
    );
    assert!(!told.contains("has not answered"), "{told}");
}

/// It waits for the answer that is on its way, and for the one after it where they follow each
/// other without a pause; then it waits no more.
#[test]
fn a_finding_waits_for_two_answers_at_most_however_long_one_takes() {
    let found = finding(1, "one");
    assert_eq!(found.looked_at(false, Some(1)), found);
    let mut waits = found.looked_at(true, Some(1));
    for _ in 0..100 {
        assert!(waits.waits_for_the_answer());
        waits = waits.looked_at(true, Some(1));
    }
    waits = waits.looked_at(true, Some(2));
    assert!(waits.waits_for_the_answer());
    waits = waits.looked_at(true, Some(3));
    assert!(!waits.waits_for_the_answer());
    // How long it waited is kept with it, and an older Host's findings have waited for nothing.
    let kept = serde_json::to_vec(&waits).unwrap();
    assert_eq!(serde_json::from_slice::<Held>(&kept).unwrap(), waits);
    let older = serde_json::from_value::<Held>(json!({"agent_id": "a", "turn": 1})).unwrap();
    assert!(older.waits_for_the_answer() && older.track() == Track::SecondThought);
}

/// The findings of a sweep are about no turn: they are told apart by their own names.
#[test]
fn the_findings_of_a_sweep_wait_beside_each_other() {
    let dir = scratch("held-sweep");
    let of = |name: &str| Held {
        sweep: Some(held::Sweep {
            name: name.into(),
            revision: 7,
        }),
        ..finding(0, name)
    };
    held::keep(&dir, of("one"));
    held::keep(&dir, of("two"));
    held::keep(&dir, of("one"));
    assert_eq!(held::all(&dir), [of("one"), of("two")]);
    assert_eq!(of("one").track(), Track::Lingering);
    assert_eq!(of("one").row_name(true), "one");
    held::let_go(&dir, &of("one"));
    assert_eq!(held::all(&dir), [of("two")]);
    std::fs::remove_dir_all(dir).unwrap();
}

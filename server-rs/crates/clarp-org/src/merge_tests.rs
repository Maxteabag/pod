//! Three versions of a text made into one.

use crate::merge::{changed_lines, lines, still_there};

fn merged(base: &str, one: &str, other: &str) -> Option<String> {
    let there = lines(base, one, other);
    // Whoever is called the first, the same comes of it.
    assert_eq!(there, lines(base, other, one), "{base:?} {one:?} {other:?}");
    there
}

#[test]
fn what_two_people_changed_in_different_places_stands_together() {
    let base = "Title\n\nFirst.\n\nSecond.\n\nThird.\n";
    let one = "Title\n\nFirst, by alice.\n\nSecond.\n\nThird.\n";
    let other = "Title\n\nFirst.\n\nSecond.\n\nThird, by bob.\nAnd more.\n";
    assert_eq!(
        merged(base, one, other).as_deref(),
        Some("Title\n\nFirst, by alice.\n\nSecond.\n\nThird, by bob.\nAnd more.\n")
    );
    // One put something in where the other took something out elsewhere.
    let longer = "Title\n\nNew.\n\nFirst.\n\nSecond.\n\nThird.\n";
    let shorter = "Title\n\nFirst.\n\nSecond.\n";
    assert_eq!(
        merged(base, longer, shorter).as_deref(),
        Some("Title\n\nNew.\n\nFirst.\n\nSecond.\n")
    );
}

#[test]
fn what_only_one_changed_or_both_alike_is_no_question() {
    let base = "a\nb\nc\n";
    for (one, other, comes) in [
        (base, base, base),
        ("a\nB\nc\n", base, "a\nB\nc\n"),
        ("a\nB\nc\n", "a\nB\nc\n", "a\nB\nc\n"),
        // The same change by both, and one of them made another.
        ("a\nB\nc\nd\n", "a\nB\nc\n", "a\nB\nc\nd\n"),
        ("", base, ""),
        ("", "", ""),
    ] {
        assert_eq!(merged(base, one, other).as_deref(), Some(comes));
    }
    assert_eq!(merged("", "new\n", "").as_deref(), Some("new\n"));
}

#[test]
fn the_same_place_changed_in_two_ways_is_not_decided_here() {
    let base = "a\nb\nc\n";
    for (one, other) in [
        ("a\nB\nc\n", "a\nbb\nc\n"),
        // One took out what the other changed.
        ("a\nc\n", "a\nB\nc\n"),
        ("", "a\nB\nc\n"),
        // Both put something in at the same place.
        ("a\nx\nb\nc\n", "a\ny\nb\nc\n"),
        ("a\nb\nc\nx\n", "a\nb\nc\ny\n"),
        // One right beside the other.
        ("A\nb\nc\n", "a\nB\nc\n"),
    ] {
        assert_eq!(merged(base, one, other), None, "{one:?} {other:?}");
    }
    assert_eq!(merged("", "x", "y"), None);
}

#[test]
fn line_ends_are_part_of_what_a_line_says() {
    // No line end at the end, on one side or on none.
    assert_eq!(
        merged("a\nb\nc", "A\nb\nc", "a\nb\nc\nd").as_deref(),
        Some("A\nb\nc\nd")
    );
    assert_eq!(merged("a\nb", "a\nb\n", "a\nb").as_deref(), Some("a\nb\n"));
    let dos = "a\r\nb\r\nc\r\nd\r\n";
    assert_eq!(
        merged(dos, "A\r\nb\r\nc\r\nd\r\n", "a\r\nb\r\nc\r\nD\r\n").as_deref(),
        Some("A\r\nb\r\nc\r\nD\r\n")
    );
    // Whoever changed every line end changed every line.
    assert_eq!(merged(dos, "a\nb\nc\nd\n", "A\r\nb\r\nc\r\nd\r\n"), None);
}

#[test]
fn a_long_text_is_merged_and_two_that_share_nothing_are_not_tried_for_long() {
    let line = |at: usize| format!("Line {at} says something of its own.\n");
    let base: String = (0..30_000).map(line).collect();
    assert!(base.len() > 1024 * 1024);
    let one = base.replace("Line 17 says", "Line 17 told");
    let other = base.replace("Line 29000 says", "Line 29000 told");
    let there = merged(&base, &one, &other).expect("one text");
    assert!(there.contains("Line 17 told") && there.contains("Line 29000 told"));
    assert_eq!(there.len(), base.len());
    let begun = std::time::Instant::now();
    let another: String = (0..30_000).map(|at| format!("{at}\n")).collect();
    let third: String = (0..30_000).map(|at| format!("-{at}\n")).collect();
    assert_eq!(merged(&base, &another, &third), None);
    // One long line.
    let long = "x".repeat(1024 * 1024);
    assert_eq!(
        merged(&long, &format!("{long}a"), &format!("{long}b")),
        None
    );
    assert!(begun.elapsed().as_secs() < 5, "{:?}", begun.elapsed());
}

#[test]
fn what_is_still_there_is_found_by_line_and_then_by_word() {
    let before = "Plan\n\nWrite to [REDACTED:EMAIL] before Friday.\nBearer [REDACTED:TOKEN]\nEnd";
    let after = "Please write to [REDACTED:EMAIL], before Monday.\n\nBearer [REDACTED:TOKEN]\nPlan";
    let still: Vec<&str> = still_there(before, after)
        .into_iter()
        .map(|(was, now)| {
            assert_eq!(before[was.clone()], after[now]);
            &before[was]
        })
        .collect();
    // Of two that changed places one is found, and what stands between words is no word.
    assert_eq!(
        still,
        [
            "to",
            "[REDACTED:EMAIL]",
            "before",
            "Bearer [REDACTED:TOKEN]"
        ]
    );
    // A whole line counts before the words other lines share.
    let still = still_there("for a then\na b\nc a then", "for a then\nBob put in 1\na b");
    assert_eq!(still, [(0..10, 0..10), (11..14, 24..27)]);
    assert_eq!(still_there("", "a"), []);
    assert_eq!(still_there(" \n.", " \n."), [(2..3, 2..3)]);
}

/// Numbers that look like chance and are the same in every run.
struct Chance(u64);

impl Chance {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % most as u64).unwrap_or(0)
    }

    /// The same lines with some of them changed, taken out or put in.
    fn changed(&mut self, lines: &[String], by: &str) -> Vec<String> {
        let mut now = lines.to_vec();
        for nth in 0..=self.below(3) {
            let at = self.below(now.len() + 1);
            match self.below(3) {
                0 if at < now.len() => now[at] = format!("{by} {nth}\n"),
                1 if at < now.len() => {
                    now.remove(at);
                }
                _ => now.insert(at, format!("{by} put in {nth}\n")),
            }
        }
        now
    }
}

#[test]
fn nothing_either_one_wrote_is_ever_left_out_of_what_is_merged() {
    let mut chance = Chance(0x9e37_79b9_7f4a_7c15);
    let (mut merged_ones, mut undecided) = (0, 0);
    for _ in 0..4_000 {
        let base: Vec<String> = (0..chance.below(12)).map(|at| format!("{at}\n")).collect();
        let (one, other) = (chance.changed(&base, "alice"), chance.changed(&base, "bob"));
        let whole = |lines: &[String]| lines.concat();
        let Some(there) = merged(&whole(&base), &whole(&one), &whole(&other)) else {
            undecided += 1;
            continue;
        };
        merged_ones += 1;
        let has = |text: &str| there.split_inclusive('\n').any(|line| line == text);
        for line in one.iter().chain(&other).filter(|line| !base.contains(line)) {
            assert!(has(line), "{line:?} is gone from {there:?}");
        }
        // A line stands where neither of the two took it out, and is gone where one did.
        for line in &base {
            assert_eq!(
                has(line),
                one.contains(line) && other.contains(line),
                "{line:?}"
            );
        }
    }
    assert!(
        merged_ones > 500 && undecided > 500,
        "{merged_ones} {undecided}"
    );
}

#[test]
fn what_changed_is_told_line_by_line() {
    let before = "The plan\n\nWe meet on Friday.\nAt ten.\n\nBring a pen.\n";
    let after = "The plan\n\nWe meet on Thursday.\nAt ten.\n\nBring a pen.\nAnd paper.";
    let changed = changed_lines(before, after).unwrap();
    assert_eq!(
        changed,
        "- We meet on Friday.\n+ We meet on Thursday.\n\n+ And paper.\n"
    );
    assert_eq!(changed_lines(after, after).as_deref(), Some(""));
    // How the last line ends is no change.
    assert_eq!(changed_lines("One.", "One.\n").as_deref(), Some(""));
    assert_eq!(
        changed_lines("One.\nTwo.", "Two.").as_deref(),
        Some("- One.\n")
    );
    // Nothing of it stands there any more, and what does is no more than an empty line.
    assert_eq!(changed_lines("One.\n\nTwo.", "Three.\n\nFour."), None);
    assert_eq!(changed_lines("", "New."), None);
}

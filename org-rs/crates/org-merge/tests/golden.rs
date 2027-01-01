//! What two versions come to, as `contract/org/fixtures/merge-v1` says, and what no file can hold:
//! texts of a megabyte, and thousands of them made up at random.
use org_merge::{lines, versions, Version};
use serde_json::Value;

fn cases(file: &str) -> Vec<Value> {
    let cases: Vec<Value> = serde_json::from_str(file).unwrap();
    assert!(!cases.is_empty());
    cases
}

/// Whoever is called the first, the same comes of it.
fn either_way(base: &str, mine: &str, theirs: &str) -> Option<String> {
    let merged = lines(base, mine, theirs);
    assert_eq!(merged, lines(base, theirs, mine), "the other way round");
    merged
}

#[test]
fn two_texts_come_to_what_the_contract_says() {
    let file = include_str!("../../../../contract/org/fixtures/merge-v1/texts.json");
    for case in cases(file) {
        let text = |name: &str| case[name].as_str().unwrap();
        let merged = either_way(text("base"), text("mine"), text("theirs"));
        assert_eq!(
            merged.as_deref(),
            case["merged"].as_str(),
            "{}",
            case["name"]
        );
    }
}

/// The version that a case names: it says only what is another than in `base`.
fn version(base: &Value, change: &Value) -> Version {
    let has = |name: &str| change.get(name).or(base.get(name));
    let text = |name: &str| has(name).and_then(Value::as_str).map(String::from);
    let known = [
        "artifact_kind",
        "title",
        "summary",
        "version_label",
        "content_type",
        "content",
    ];
    for name in change.as_object().unwrap().keys() {
        assert!(
            known.contains(&&**name) || name == "media_id" || name == "payload",
            "{name}"
        );
    }
    Version {
        kind: text("artifact_kind"),
        title: text("title").unwrap(),
        summary: text("summary").unwrap_or_default(),
        version_label: text("version_label"),
        content_type: text("content_type").unwrap(),
        content: text("content").unwrap_or_default(),
        file: text("media_id"),
        payload: has("payload").cloned().unwrap_or_default(),
    }
}

#[test]
fn two_versions_come_to_what_the_contract_says() {
    let file = include_str!("../../../../contract/org/fixtures/merge-v1/versions.json");
    for case in cases(file) {
        let of = |name: &str| version(&case["base"], &case[name]);
        let (base, mine, theirs) = (of("base"), of("mine"), of("theirs"));
        let merged = versions(&base, &mine, &theirs);
        let other_way = versions(&base, &theirs, &mine);
        let name = &case["name"];
        if let Some(conflicts) = case["conflicts"].as_array() {
            let conflicts: Vec<_> = conflicts.iter().filter_map(Value::as_str).collect();
            assert_eq!(merged.unwrap_err(), conflicts, "{name}");
            assert_eq!(other_way.unwrap_err(), conflicts, "{name}");
            continue;
        }
        let (merged, other_way) = (
            merged.expect("no conflict"),
            other_way.expect("no conflict"),
        );
        assert_eq!(merged.version, of("merged"), "{name}");
        let replaced = case["replaced"].as_bool().unwrap_or(false);
        assert_eq!(
            (merged.replaced, other_way.replaced),
            (replaced, replaced),
            "{name}"
        );
        // Of two files the last one stands. Of anything else it makes no difference who was last.
        assert_eq!(merged.version == other_way.version, !replaced, "{name}");
    }
}

#[test]
fn a_text_of_a_megabyte_is_put_together() {
    let line = |at: usize| format!("Line {at} says something of its own.\n");
    let base: String = (0..30_000).map(line).collect();
    assert!(base.len() > 1024 * 1024);
    let mine = base.replace("Line 17 says", "Line 17 told");
    let theirs = base.replace("Line 29000 says", "Line 29000 told");
    let merged = either_way(&base, &mine, &theirs).expect("one text");
    assert!(merged == mine.replace("Line 29000 says", "Line 29000 told"));
    // One line that is as long.
    let long = "x".repeat(1024 * 1024);
    let (mine, theirs) = (format!("{long}\nmine\n"), format!("theirs\n{long}\n"));
    let merged = either_way(&format!("{long}\n"), &mine, &theirs).expect("one text");
    assert!(merged == format!("theirs\n{long}\nmine\n"));
    // Hardly anything but empty lines, so that each is like all the others.
    let base = "\n".repeat(1_000 * 1_000);
    let mine = format!("{}mine\n", "\n".repeat(1_000)).repeat(1_000);
    let merged = either_way(&base, &mine, &format!("theirs\n{base}")).expect("one text");
    assert!(merged == format!("theirs\n{mine}"));
}

#[test]
fn two_texts_that_share_nothing_are_not_compared_for_long() {
    let text = |mark: &str| -> String { (0..150_000).map(|at| format!("{mark}{at}\n")).collect() };
    let (base, mine, theirs) = (text(""), text("a"), text("b"));
    let begun = std::time::Instant::now();
    assert_eq!(either_way(&base, &mine, &theirs), None);
    assert!(begun.elapsed().as_secs() < 20, "{:?}", begun.elapsed());
}

/// Numbers that look like chance and are the same in every run.
struct Chance(u64);

impl Chance {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % most as u64).unwrap()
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
fn what_either_one_wrote_or_took_out_is_so_in_what_comes_of_it() {
    let mut chance = Chance(0x9e37_79b9_7f4a_7c15);
    let (mut together, mut undecided) = (0, 0);
    for _ in 0..4_000 {
        let base: Vec<String> = (0..chance.below(12)).map(|at| format!("{at}\n")).collect();
        let (mine, theirs) = (chance.changed(&base, "alice"), chance.changed(&base, "bob"));
        let Some(merged) = either_way(&base.concat(), &mine.concat(), &theirs.concat()) else {
            undecided += 1;
            continue;
        };
        together += 1;
        let has = |line: &String| merged.split_inclusive('\n').any(|found| found == line);
        for line in merged.split_inclusive('\n') {
            assert!(
                mine.iter().chain(&theirs).any(|known| known == line),
                "{line:?} is new"
            );
        }
        for line in mine
            .iter()
            .chain(&theirs)
            .filter(|line| !base.contains(line))
        {
            assert!(has(line), "{line:?} is gone from {merged:?}");
        }
        for line in &base {
            let stays = mine.contains(line) && theirs.contains(line);
            assert_eq!(has(line), stays, "{line:?} in {merged:?}");
        }
    }
    assert!(together > 500 && undecided > 500, "{together} {undecided}");
}

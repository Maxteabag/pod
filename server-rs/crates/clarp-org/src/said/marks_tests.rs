//! Whose address comes back where, after somebody changed a text or a list that has marks in it.

use serde_json::{Map, Value, json};

use super::entries;
use crate::egress::scrub_egress;
use crate::said::Said;

const MARK: &str = "[REDACTED:EMAIL]";

/// How somebody is written down. Each of these says nothing of whose line it is but the name.
const ONE_LINE: [&str; 6] = [
    "- NAME: MAIL",
    "| NAME | MAIL |",
    "NAME MAIL",
    "MAIL is NAME",
    "MAIL or MAIL, NAME",
    "Write to NAME at MAIL before you leave, and not later than noon.",
];
/// With the name on a line of its own, over the address or under it.
const MORE_LINES: [&str; 5] = [
    "### NAME\n\nMail: MAIL\nFloor: 2\n",
    "NAME\nMail: MAIL",
    "NAME\nMAIL",
    "MAIL\nNAME",
    "<li>\n<b>NAME</b>\n<a>MAIL</a>\n</li>",
];

fn document(text: &str) -> Said {
    let mut payload = Map::new();
    payload.insert("content".to_owned(), json!(text));
    Said::new("document", "Work", "", "", payload, None)
}

/// What the others have of a text.
fn seen(own: &str) -> String {
    scrub_egress(own).scrubbed
}

/// What the owner has after the others made `now` of it, and whether something of theirs gave way.
fn back(own: &str, now: &str) -> (String, bool) {
    let came = Said::followed(&document(own), &document(&seen(own)), &document(now));
    assert!(came.alike, "{came:?}");
    (came.said.text.unwrap_or_default(), came.gave_way)
}

/// What somebody does to the text that the others have comes out as if they had done it to the
/// owner's own.
fn comes_out_alike(own: &str, edit: impl Fn(&str) -> String) {
    let theirs = edit(&seen(own));
    let (came, gave_way) = back(own, &theirs);
    assert_eq!(came, edit(own), "of\n{own}\nsomebody made\n{theirs}");
    let marks = |text: &str| text.matches(MARK).count();
    assert_eq!(gave_way, marks(&theirs) < marks(&seen(own)), "{theirs}");
}

fn one(shape: &str, name: &str) -> String {
    let mail = format!("{}@example.test", name.to_lowercase());
    shape.replace("NAME", name).replace("MAIL", &mail)
}

fn list(shape: &str, names: &[&str]) -> String {
    let all: Vec<String> = names.iter().map(|name| one(shape, name)).collect();
    all.join("\n")
}

/// Every choice of some of these, in every order.
fn orders<'a>(names: &[&'a str]) -> Vec<Vec<&'a str>> {
    let (mut all, mut begun) = (Vec::new(), vec![Vec::new()]);
    while let Some(order) = begun.pop() {
        for name in names.iter().copied().filter(|name| !order.contains(name)) {
            begun.push([order.clone(), vec![name]].concat());
        }
        all.push(order);
    }
    all
}

// ---- a list of people --------------------------------------------------------------------------

#[test]
fn in_every_order_each_has_their_own_address() {
    let names = ["Ann", "Ben", "Cleo", "Dora"];
    for shape in ONE_LINE.into_iter().chain(MORE_LINES) {
        let own = list(shape, &names);
        for order in orders(&names) {
            let marked = |name: &&str| seen(&one(shape, name));
            let now: Vec<String> = order.iter().map(marked).collect();
            let (came, gave_way) = back(&own, &now.join("\n"));
            assert_eq!(came, list(shape, &order), "{now:?}");
            assert_eq!(gave_way, order.len() < names.len(), "{now:?}");
        }
    }
}

#[test]
fn in_a_longer_list_as_well() {
    let names = [
        "Kim", "Ola", "Ada", "Bo", "Eva", "Max", "Liv", "Per", "Siv", "Tor", "Una", "Pia",
    ];
    let sorted = |text: &str| {
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort_unstable();
        lines.join("\n")
    };
    let without = |text: &str, at: usize| {
        let mut lines: Vec<&str> = text.lines().collect();
        lines.remove(at);
        lines.join("\n")
    };
    let moved = |text: &str, from: usize, to: usize| {
        let mut lines: Vec<&str> = text.lines().collect();
        let line = lines.remove(from);
        lines.insert(to, line);
        lines.join("\n")
    };
    let ticked = |text: &str| text.replace("- ", "- [ ] ");
    let own = list("- NAME: MAIL", &names);
    comes_out_alike(&own, sorted);
    comes_out_alike(&own, |text| ticked(&sorted(text)));
    comes_out_alike(&own, |text| format!("{}\n- Zoe: to come", sorted(text)));
    for at in 0..names.len() {
        comes_out_alike(&own, |text| without(&sorted(text), at));
        comes_out_alike(&own, |text| ticked(&without(text, at)));
        for to in 0..names.len() {
            comes_out_alike(&own, |text| moved(text, at, to));
        }
    }
}

/// Somebody changes one line and takes out the one beside it: that one's address is nobody's now.
#[test]
fn the_address_of_one_who_is_gone_goes_to_nobody_else() {
    type Change = fn(&str, &str) -> String;
    let changes: [Change; 4] = [
        |line, name| line.replacen(name, &format!("{name} (away)"), 1),
        |line, name| line.replacen(name, &format!("**{name}**"), 1),
        |line, _| format!("{line} Or not?"),
        |line, _| line.replace("noon", "three").replace("is", "was"),
    ];
    let names = ["Ann", "Ben", "Cleo", "Dora", "Emil"];
    for (shape, change) in ONE_LINE
        .iter()
        .flat_map(|shape| changes.map(|change| (*shape, change)))
    {
        let own = list(shape, &names);
        for (at, name) in names.iter().enumerate() {
            for gone in [at.checked_sub(1), Some(at + 1)].into_iter().flatten() {
                comes_out_alike(&own, |text| {
                    let lines = text.lines().enumerate().filter(|(nth, _)| *nth != gone);
                    let lines = lines.map(|(nth, line)| match nth == at {
                        true => change(line, name),
                        false => line.to_owned(),
                    });
                    lines.collect::<Vec<_>>().join("\n")
                });
            }
        }
    }
}

/// Who puts their own name in the place of another's does not have that one's address with it.
#[test]
fn who_stands_in_anothers_place_has_a_mark_there() {
    let names = ["Ann", "Ben", "Cleo"];
    for shape in ONE_LINE.into_iter().chain(MORE_LINES) {
        let own = list(shape, &names);
        for name in names {
            let (came, gave_way) = back(&own, &seen(&own).replace(name, "Zoe"));
            let hers = seen(&one(shape, name)).replace(name, "Zoe");
            assert_eq!(came, own.replace(&one(shape, name), &hers), "{shape}");
            assert!(gave_way);
        }
    }
}

#[test]
fn what_is_nothing_but_addresses_keeps_marks_once_one_is_gone() {
    let own = "ann@example.test\nben@example.test\ncleo@example.test";
    comes_out_alike(own, |text| format!("{text}\nAnd bob."));
    let now = format!("{MARK}\n{MARK}");
    assert_eq!(back(own, &now), (now, true));
}

// ---- a text ------------------------------------------------------------------------------------

#[test]
fn a_text_that_is_broken_into_other_lines_has_its_addresses_back() {
    let own = "We meet on Friday.\n\n\
               Ask ann@example.test about the rooms, or write to\n\
               ben@example.test before noon. What it costs is\n\
               known to cleo@example.test, and whoever pays for\n\
               it asks dora@example.test first.\n\n\
               Until then\n";
    let wrapped = |text: &str, most: usize| {
        let mut lines = vec![String::new()];
        for word in text.split(' ') {
            let line = lines.last().unwrap();
            if line.split_whitespace().count() == most {
                lines.push(String::new());
            }
            let line = lines.last_mut().unwrap();
            line.push_str(if line.is_empty() { "" } else { " " });
            line.push_str(word);
        }
        lines.join("\n")
    };
    for most in 4..40 {
        comes_out_alike(own, |text| {
            let parts = text.split("\n\n").map(|it| it.replace('\n', " "));
            let parts = parts.map(|it| wrapped(&it, most));
            parts.collect::<Vec<_>>().join("\n\n")
        });
    }
    // Into a list, and with something said beside it.
    comes_out_alike(own, |text| text.replace(", ", "\n- "));
    comes_out_alike(own, |text| {
        let text = text.replace("or write", "\n- or, says bob, write");
        text.replace("before noon. What", "before one.\n\nWhat")
    });
}

/// The same numbers each time.
struct Dice(u64);

impl Dice {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % most as u64).unwrap()
    }

    fn line(&mut self, nth: usize) -> String {
        let (name, mail) = (format!("Name{nth}"), format!("at{nth}@example.test"));
        match self.below(7) {
            0 => format!("- {name}: {mail}"),
            1 => format!("Ask {name}, {mail}, today."),
            2 => format!("{name} has {mail} or {mail}."),
            3 => format!("| {name} | {mail} | sales |"),
            4 => format!("{name}\nMail: {mail}"),
            5 => format!("Who wants to know what else there is to it asks {name} at {mail}."),
            _ => format!("{name} says nothing."),
        }
    }

    /// What somebody makes of it.
    fn edited(&mut self, lines: &mut Vec<String>) {
        let at = self.below(lines.len());
        match self.below(10) {
            0 if lines.len() > 1 => {
                lines.remove(at);
            }
            1 => lines.insert(at, format!("Bob's own words, {at}.")),
            2 => lines[at].push_str(" Bob agrees."),
            3 => lines[at].insert_str(0, "Bob: "),
            4 => {
                let line = lines.remove(at);
                lines.insert(self.below(lines.len() + 1), line);
            }
            5 => lines[at] = lines[at].replace(MARK, "him"),
            6 => lines.insert(at, lines[at].clone()),
            7 => lines.insert(at, format!("Bob hides {MARK}.")),
            8 if at > 0 => {
                let line = lines.remove(at);
                lines[at - 1].push_str(&format!(" {line}"));
            }
            _ => lines[at] = lines[at].replace(", ", ",\n"),
        }
    }
}

/// A number that whoever runs the tests may choose.
fn chosen(name: &str, otherwise: u64) -> u64 {
    let given = std::env::var(name).ok();
    given.and_then(|it| it.parse().ok()).unwrap_or(otherwise)
}

/// Whatever somebody does to a text, no address stands beside another name than it did. A thousand
/// texts are made up here. For a longer look: `TEXTS=30000 FROM=5000 cargo test no_address_comes`.
#[test]
fn no_address_comes_to_stand_beside_another_name() {
    let (from, texts) = (chosen("FROM", 1), chosen("TEXTS", 1_000));
    // Each of these was wrong once.
    let once = [939, 3_764, 5_652, 8_751, 11_897, 15_822, 20_481, 33_084];
    let once = once
        .into_iter()
        .chain([34_025, 45_020, 63_478, 71_076, 80_457, 87_834, 89_350])
        .chain([2_012_887, 4_009_575]);
    for seed in once.chain(from..from + texts) {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let own: Vec<String> = (0..3 + dice.below(5)).map(|nth| dice.line(nth)).collect();
        let between = ["\n", "\n\n"][dice.below(2)];
        let mut lines: Vec<String> = own.iter().map(|line| seen(line)).collect();
        let own = own.join(between);
        for _ in 0..=dice.below(4) {
            dice.edited(&mut lines);
        }
        let now = lines.join(between);
        let (came, _) = back(&own, &now);
        let mut name = "";
        for word in came.split(|ch: char| !ch.is_alphanumeric()) {
            if let Some(nth) = word.strip_prefix("Name") {
                name = nth;
            } else if let Some(nth) = word.strip_prefix("at").filter(|nth| !nth.is_empty()) {
                assert_eq!(
                    nth, name,
                    "seed {seed}: of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
                );
            }
        }
        assert!(!scrub_egress(&came).scrubbed.contains("@example.test"));
    }
}

// ---- the entries of a list ---------------------------------------------------------------------

#[test]
fn an_entry_is_known_again_where_it_went_and_after_it_was_changed() {
    let list = |value: Value| value.as_array().cloned().unwrap_or_default();
    let before = list(json!([{ "a": "one", "n": 1 }, { "a": "two", "n": 1 }, "last words"]));
    let after =
        list(json!(["new", "the last words", { "a": "two", "n": 1 }, { "a": "one", "n": 2 }]));
    assert_eq!(entries(&before, &after), [None, Some(2), Some(1), Some(0)]);
    assert_eq!(entries(&before, &before), [Some(0), Some(1), Some(2)]);
    assert_eq!(entries(&[], &before), [None, None, None]);
    // Of several that are the same each is known by its place, as long as all are there.
    let same = list(json!([1, 1, 1]));
    assert_eq!(entries(&same, &same), [Some(0), Some(1), Some(2)]);
    assert_eq!(entries(&same, &same[..2]), [None, None]);
}

#[test]
fn a_long_list_that_was_changed_throughout_is_known_again() {
    let list = |much: &str| -> Vec<Value> {
        let entry = |at: usize| json!({ "name": format!("{much} {at}"), "kind": "a room" });
        (0..900).map(entry).collect()
    };
    let (before, mut after) = (list("first"), list("second"));
    after.reverse();
    let from = entries(&before, &after);
    assert!(
        from.iter()
            .enumerate()
            .all(|(at, was)| *was == Some(899 - at))
    );
}

#[test]
fn a_very_long_text_has_its_addresses_back() {
    let names: Vec<String> = (0..20_000).map(|nth| format!("Name{nth}")).collect();
    let own: Vec<String> = names.iter().map(|name| one("- NAME: MAIL", name)).collect();
    comes_out_alike(&own.join("\n"), |text| {
        let mut lines: Vec<&str> = text.lines().collect();
        lines.reverse();
        lines.join("\n")
    });
}

/// Nobody has a word of their own in such a list, and every line of it was changed: to compare each
/// with each would take too long. Marks stay, and no address is anywhere else than it was.
#[test]
fn a_very_long_text_that_was_changed_throughout_keeps_marks() {
    let line = |nth: usize| {
        let (first, last) = (nth / 90, nth % 90);
        format!("- First{first} Last{last}, as all of them: at{nth}@example.test")
    };
    let own: Vec<String> = (0..8_000).map(line).collect();
    let own = own.join("\n");
    let now = seen(&own).replace("- ", "- Also ");
    let (came, gave_way) = back(&own, &now);
    assert!(gave_way);
    assert_eq!(came, now);
}

/// The same with a word of their own for each.
#[test]
fn a_very_long_text_that_was_changed_throughout_has_its_addresses_back() {
    let names: Vec<String> = (0..8_000).map(|nth| format!("Name{nth}")).collect();
    let line = |name: &String| one("- NAME, as all of them: MAIL", name);
    let own: Vec<String> = names.iter().map(line).collect();
    comes_out_alike(&own.join("\n"), |text| text.replace("- ", "- Also "));
}

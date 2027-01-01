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
    let marks = |text: &str| text.matches("[REDACTED:").count();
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

// ---- names that change places --------------------------------------------------------------------

/// Lines that say more than the name. `MAIL` is the address of whoever is named right before it, or
/// right behind it.
const LONGER: [&str; 8] = [
    "Lead: NAME MAIL\nDeputy: NAME MAIL\nGuest: NAME MAIL",
    "- Lead for the rooms in the north: NAME, MAIL\n\
     - Deputy for the rooms in the south: NAME, MAIL\n\
     - Keeper of every key we have: NAME, MAIL",
    "On Monday NAME opens the doors at eight, write to MAIL.\n\
     On Tuesday NAME takes over the kitchen, write to MAIL.\n\
     On Friday NAME closes the books for the week, write to MAIL.",
    "| Monday | opens the doors | NAME | MAIL |\n\
     | Tuesday | kitchen and food | NAME | MAIL |\n\
     | Friday | closes the books | NAME | MAIL |",
    "## Opening the doors\n\nNAME does it. Mail: MAIL\n\n\
     ## Kitchen and food\n\nNAME does it. Mail: MAIL\n\n\
     ## Closing the books\n\nNAME does it. Mail: MAIL",
    "## Doors: NAME\n\nMail: MAIL\n\n## Kitchen: NAME\n\nMail: MAIL\n\n## Books: NAME\n\nMail: MAIL",
    "MAIL (NAME) opens the doors on Monday\n\
     MAIL (NAME) has the kitchen and the food\n\
     MAIL (NAME) closes the books on Friday",
    "Doors\nNAME\nMail: MAIL\n\nKitchen\nNAME\nMail: MAIL\n\nBooks\nNAME\nMail: MAIL",
];

/// Each of the names in turn, with the address beside it.
fn filled(shape: &str, names: &[&str], mail: impl Fn(&str) -> String) -> String {
    let fill = |text: &str, place: &str, all: &[String]| {
        let parts: Vec<&str> = text.split(place).collect();
        let (last, parts) = parts.split_last().unwrap();
        let parts: Vec<String> = parts
            .iter()
            .zip(all)
            .map(|(part, it)| format!("{part}{it}"))
            .collect();
        parts.concat() + last
    };
    let mails: Vec<String> = names.iter().map(|name| mail(name)).collect();
    let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    fill(&fill(shape, "MAIL", &mails), "NAME", &names)
}

/// Who of these stands beside an address that is another's. Each address stands for one name.
fn beside_anothers(shape: &str, came: &str, names: &[&str], mail: &dyn Fn(&str) -> String) -> bool {
    let told = filled(shape, names, |name| mail(name));
    came.lines().zip(told.lines()).any(|(line, right)| {
        names
            .iter()
            .any(|name| line.contains(&mail(name)) && !right.contains(&mail(name)))
    })
}

/// An address that has the name of its owner in it, and one that does not.
fn named(name: &str) -> String {
    format!("{}.north@example.test", name.to_lowercase())
}

fn nameless(name: &str) -> String {
    format!("{}@example.test", name.len())
}

/// Whoever edits a text gives two of them to each other, and sees only marks. What was the address of
/// the one is never said to be the other's: it goes with the name, or its mark stays and the owner
/// is told.
#[test]
fn two_who_change_places_do_not_have_each_others_address() {
    let names = ["Ann", "Bert", "Carla"];
    for (shape, mail) in LONGER
        .iter()
        .flat_map(|shape| [named as fn(&str) -> String, nameless].map(|mail| (*shape, mail)))
    {
        let own = filled(shape, &names, mail);
        for order in orders(&names)
            .iter()
            .filter(|order| order.len() == names.len())
        {
            let now = filled(shape, order, |_| MARK.to_owned());
            let (came, gave_way) = back(&own, &now);
            assert!(
                !beside_anothers(shape, &came, order, &mail),
                "of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
            );
            assert_eq!(gave_way, came.contains(MARK), "{came}");
            // Who stands where they stood has their address there.
            for (line, was) in came.lines().zip(own.lines()) {
                let stays = names.iter().zip(order).all(|(name, now)| {
                    name == now || !was.contains(name) && !was.contains(&mail(name))
                });
                assert!(!stays || line == was, "{was:?} became {line:?} in\n{came}");
            }
        }
    }
}

/// Somebody takes over from another, and who edits the text leaves the mark where it is.
#[test]
fn who_takes_over_from_another_does_not_have_their_address() {
    let names = ["Ann", "Bert", "Carla"];
    for shape in LONGER {
        let own = filled(shape, &names, named);
        for (name, other) in names
            .iter()
            .flat_map(|name| ["Zoe", "Ann", "Bert"].map(|it| (*name, it)))
        {
            if name == other {
                continue;
            }
            let (came, gave_way) = back(&own, &seen(&own).replace(name, other));
            assert!(
                gave_way && !came.contains(&named(name)),
                "{other} for {name}:\n{came}"
            );
            let others = names.iter().filter(|it| **it != name && **it != other);
            for it in others {
                assert!(came.contains(&named(it)), "{other} for {name}:\n{came}");
            }
        }
    }
}

/// What is said of somebody goes to another, and they themselves stay where they are.
#[test]
fn who_has_another_task_now_keeps_their_address() {
    let own = "- Ann (sales): ann@example.test\n- Ben (support): ben@example.test\n- Cleo (sales): cleo@example.test";
    comes_out_alike(own, |text| {
        let text = text.replace("Ann (sales)", "Ann (support)");
        text.replace("Ben (support)", "Ben (accounts)")
    });
    comes_out_alike(own, |text| {
        let text = text.replace("Ann (sales)", "Ann (support)");
        text.replace("Ben (support)", "Ben (sales)")
    });
}

/// Flags, signs and capitals are all that tells these apart.
#[test]
fn labels_that_signs_alone_tell_apart_have_their_own_addresses() {
    let lists: [&[&str]; 9] = [
        &["🇳🇴", "🇸🇪", "🇩🇰", "🇫🇮"],
        &["- 🇳🇴", "- 🇸🇪", "- 🇩🇰"],
        &["- C", "- C++", "- C#"],
        &["🔴 Team", "🟡 Team", "🟢 Team"],
        &["- Day +1", "- Day -1"],
        &["| A+", "| A-", "| B+", "| B-"],
        &["★", "★★", "★★★"],
        &["- US", "- us"],
        &["- [ ]", "- [✓]"],
    ];
    for labels in lists {
        let line = |label: &&str| {
            let nth = labels.iter().position(|it| it == label).unwrap();
            format!("{label} at{nth}@example.test")
        };
        let list = |labels: &[&str]| labels.iter().map(line).collect::<Vec<_>>().join("\n");
        let own = list(labels);
        for order in orders(labels) {
            let (came, gave_way) = back(&own, &seen(&list(&order)));
            assert_eq!(came, list(&order));
            assert_eq!(gave_way, order.len() < labels.len(), "{came}");
        }
    }
}

/// Whoever takes one out of a numbered list, or moves one, gives the rest other numbers.
#[test]
fn a_list_that_is_numbered_anew_has_its_addresses_back() {
    let names = ["Ann", "Ben", "Cleo", "Dora"];
    let shapes = [
        "N. NAME: MAIL",
        "N) Write to MAIL (NAME)",
        "  N. NAME\n     Mail: MAIL",
    ];
    for shape in shapes {
        let list = |names: &[&str]| {
            let lines = (1..).zip(names);
            let lines =
                lines.map(|(nth, name)| one(shape, name).replacen('N', &nth.to_string(), 1));
            lines.collect::<Vec<_>>().join("\n")
        };
        let own = list(&names);
        for order in orders(&names) {
            let (came, gave_way) = back(&own, &seen(&list(&order)));
            assert_eq!(came, list(&order));
            assert_eq!(gave_way, order.len() < names.len(), "{came}");
        }
    }
    // Where the numbers are all there is, one that is gone may be any of them.
    let own = "1. ann@example.test\n2. ben@example.test\n3. cleo@example.test";
    comes_out_alike(own, |text| text.replace("3.", "3. By phone:"));
    let now = format!("1. {MARK}\n2. {MARK}");
    assert_eq!(back(own, &now), (now, true));
}

/// Alice Ames has no word here that nobody else has: only the numbers tell whose her address is, and
/// they do not once somebody new has given the rest others.
#[test]
fn who_is_new_in_a_numbered_list_has_nobodys_address() {
    let names = [
        "Alice Ames (sales)",
        "Bob Ames (support)",
        "Alice Bell (sales)",
        "Carol Cole (support)",
    ];
    let numbered = |lines: &[String]| {
        let lines = (1..).zip(lines).map(|(nth, line)| format!("{nth}. {line}"));
        lines.collect::<Vec<_>>().join("\n")
    };
    let own: Vec<String> = (1..)
        .zip(names)
        .map(|(desk, name)| format!("{name}, desk{desk}@example.test"))
        .collect();
    for (at, role) in (0..=own.len()).flat_map(|at| ["sales", "support"].map(|role| (at, role))) {
        let mut now: Vec<String> = own.iter().map(|line| seen(line)).collect();
        now.insert(at, format!("Gina Gray ({role}), {MARK}"));
        let (came, gave_way) = back(&numbered(&own), &numbered(&now));
        for (nth, line) in came.lines().enumerate() {
            let (_, line) = line.split_once(". ").unwrap();
            let is_own = own.iter().any(|it| it == line);
            assert!(is_own || line.ends_with(MARK), "at {nth} of\n{came}");
        }
        // Hers was never the owner's. Of any other that stays away the owner hears.
        let marks = came.matches(MARK).count();
        assert_eq!(gave_way, marks > 1, "{came}");
    }
}

/// Ann stands where Bert stood, and he where she did.
fn exchanged(text: &str) -> String {
    let text = text.replace("Ann", "\u{1}").replace("Bert", "Ann");
    text.replace('\u{1}', "Bert")
}

/// An address on a line of its own, `Mail: MAIL`, and who it is for stands over it or under it. Somebody
/// gives the place of one to another, who may have no address here.
#[test]
fn an_address_under_a_name_goes_to_nobody_who_comes_there() {
    let texts = [
        "Ann\nMail: MAIL\nBert says nothing.\nCarla: carla@example.test",
        "Bert says nothing.\nAnn\nMail: MAIL\nCarla: carla@example.test",
        "## Ann\n\nMail: MAIL\n\n## Bert\n\nHas no address.\n\n## Carla\n\ncarla@example.test",
        "Mail: MAIL\nAnn\n\nBert says nothing.\n\nCarla: carla@example.test",
        "Bert has the key. And the doors?\nAsk Ann who knows all about them:\nMail: MAIL",
    ];
    for (text, mail) in texts
        .iter()
        .flat_map(|text| ["north@example.test", "ann@example.test"].map(|mail| (text, mail)))
    {
        let own = text.replace("MAIL", mail);
        let changes: [fn(&str) -> String; 3] = [
            exchanged,
            // The same, and nothing more is said of the one.
            |text| {
                let text = exchanged(text);
                text.lines()
                    .filter(|line| !line.contains("Ann"))
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            |text| format!("{}\nAnd bob.", exchanged(text)),
        ];
        for change in changes {
            let now = change(&seen(&own));
            let (came, gave_way) = back(&own, &now);
            assert!(
                !came.contains(mail) && gave_way,
                "of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
            );
        }
        // Who only went elsewhere took their address along.
        comes_out_alike(&own, |text| format!("Bob says:\n\n{text}"));
        comes_out_alike(&own, |text| {
            text.replace("Bert", "Bert, as far as we know,")
        });
        comes_out_alike(&own, |text| text.replace("Ann", "Ann (away)"));
    }
}

/// How somebody is reached in several ways, each on a line of its own, and who it is for stands over
/// all of them.
#[test]
fn what_stands_under_one_name_goes_to_nobody_else() {
    let own = "Contact: Ann\nPhone: +1 202 555 0143\nMail: MAIL\nHome: MAIL\n\n\
               Bert has the key on Fridays.\n\nCarla: carla@example.test";
    for mail in ["north@example.test", "ann@example.test"] {
        let own = own.replace("MAIL", mail);
        let without = |text: &str, line: &str| {
            let lines = text.lines().filter(|it| !it.starts_with(line));
            lines.collect::<Vec<_>>().join("\n")
        };
        let changes: [&dyn Fn(&str) -> String; 6] = [
            &exchanged,
            &|text| exchanged(text).replace("Contact", "Contact (new)"),
            &|text| exchanged(text).replace("Mail:", "By letter:\nNobody.\nMail:"),
            &|text| without(&exchanged(text), "Phone"),
            &|text| exchanged(text).replace("Phone", "By day"),
            &|text| exchanged(text).replace("Mail:", &format!("Write to {MARK} first.\nMail:")),
        ];
        for change in changes {
            let now = change(&seen(&own));
            let (came, gave_way) = back(&own, &now);
            assert!(
                !came.contains(mail) && !came.contains("0143") && gave_way,
                "of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
            );
            assert!(came.contains("carla@example.test"), "{came}");
        }
        comes_out_alike(&own, |text| {
            text.replace("Ann", "Ann (away)\nAsk Bert first.")
        });
        comes_out_alike(&own, |text| without(text, "Phone"));
        comes_out_alike(&own, |text| text.replace("Phone", "Phone (by day)"));
    }
}

/// Of two lines one is made, and of the two people in them one stays. Or both stay, and each where
/// the other stood.
#[test]
fn lines_that_are_put_together_give_nobody_anothers_address() {
    // What stood there, and what somebody made of it. `MAIL` is Ann's.
    let doors =
        "Carla: carla@example.test\nBert opens the doors.\nAnn has the kitchen, write to MAIL.";
    let texts = [
        (
            "Bert says nothing.\nAnn has MAIL or MAIL.",
            "Bert has MAIL or MAIL.",
        ),
        (
            "Bert says nothing.\nAnn has MAIL or MAIL.",
            "Ann says nothing.\n\nBert has MAIL or MAIL.",
        ),
        (
            "Bert says nothing.\nAnn has MAIL.\nCarla: carla@example.test",
            "Bert has MAIL.\nCarla: carla@example.test",
        ),
        (
            doors,
            "Carla: carla@example.test\nBert has the kitchen, write to MAIL.",
        ),
        (
            doors,
            "Carla: carla@example.test, and Bert has the kitchen, write to MAIL. Ann opens the doors.",
        ),
        (
            "Carla has carla@example.test.\nAnn\nMail: MAIL\n\nBert says nothing.",
            "Carla has carla@example.test. Bert\nMail: MAIL\n\nAnn says nothing.",
        ),
        // Nothing of the line is gone, and somebody else stands beside the address.
        (
            "Ask Ann, MAIL, today.\nBert says nothing.",
            "Ask Bert, MAIL, today. Ann says nothing.",
        ),
        (
            "Bert says nothing.\nAnn has MAIL or MAIL.",
            "Ann says nothing. Bert has MAIL or MAIL.",
        ),
        (
            "Ann has MAIL or MAIL.\nBert\nsays nothing.",
            "Bert has MAIL or MAIL. Ann\nsays nothing.",
        ),
        (
            "Bert says nothing.\nContact: Ann\nWork: MAIL\nHome: MAIL",
            "Ann says nothing. Contact: Bert\nWork: MAIL\nHome: MAIL",
        ),
        (
            "Bert says nothing.\n\nCarla: carla@example.test\n\n| Ann | MAIL | sales |",
            "Carla: carla@example.test\n\nAnn says nothing.\n\n| Bert | MAIL | sales |",
        ),
    ];
    for ((own, now), mail) in texts
        .iter()
        .flat_map(|texts| ["north@example.test", "ann@example.test"].map(|mail| (texts, mail)))
    {
        let (own, now) = (own.replace("MAIL", mail), seen(&now.replace("MAIL", mail)));
        let (came, gave_way) = back(&own, &now);
        assert!(
            !came.contains(mail) && gave_way,
            "of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
        );
        // Nobody is gone of whom it may be.
        comes_out_alike(&own, |text| text.replace(".\nAnn", ", and Ann"));
    }
}

/// Somebody's name leaves the line over their address, and stands over another one or nowhere. Who
/// came there instead had a line of their own.
#[test]
fn a_name_that_went_elsewhere_leaves_its_address_to_nobody() {
    for mail in ["north@example.test", "ann@example.test"] {
        let own = "- Bert: bert@example.test\nAnn\nMail: MAIL\n\n4. Carla: carla@example.test\n\
                   Dora\nMail: dora@example.test";
        let own = own.replace("MAIL", mail);
        let now =
            format!("Bert\nMail: {MARK}\n\n4. Carla: {MARK}\nAnn\nMail: {MARK}\n- Dora: {MARK}");
        let (came, gave_way) = back(&own, &now);
        assert!(!came.contains(mail) && gave_way, "{came}");
        assert!(came.contains("Carla: carla@example.test"), "{came}");
    }
}

/// Names that are given on twice, or in a copy, so that whoever came to stand over an address or
/// beside it stands in their own line as well, or had none that was written anew.
#[test]
fn names_that_change_places_twice_leave_the_addresses_to_nobody() {
    let carla = "Carla: carla@example.test";
    let card = |name: &str, mail: &str| format!("Contact: {name}\nWork: {mail}\nHome: {mail}");
    for mail in ["north@example.test", "ann@example.test"] {
        let (ann, bert) = (card("Ann", mail), card("Bert", "bert@example.test"));
        let texts = [
            (
                format!("Bert says nothing.\n\n{carla}\n\nDora says nothing.\n\nAnn\nMail: {mail}"),
                format!("Ann says nothing.\n\n{carla}\n\nBert says nothing.\n\nDora\nMail: {mail}"),
            ),
            (
                format!("Bert\nMail: bert@example.test\n\n{carla}\n\nAnn\nMail: {mail}"),
                format!("- Ann: {mail}\n\n{carla}\n\nBert\nMail: {mail} Dora agrees."),
            ),
            (
                format!("Bert says nothing.\n\nAnn has {mail} or {mail}.\n\n{carla}"),
                format!(
                    "Bert says nothing.\n\nAnn says nothing.\n\nBert has {mail} or {mail}.\n\n{carla}"
                ),
            ),
            (
                format!("{carla}\n{bert}\nDora says nothing.\n{ann}"),
                format!(
                    "- Ann: {mail}\n{}\nDora says nothing.\n{}",
                    card("Carla", mail),
                    card("Bert", mail)
                ),
            ),
            (
                format!("Bert says nothing.\n{ann}\n{carla}"),
                format!(
                    "Ann says nothing.\nBert says nothing.\n{}\n{carla}",
                    card("Bert", mail)
                ),
            ),
        ];
        for (own, now) in texts {
            let now = seen(&now);
            let (came, gave_way) = back(&own, &now);
            assert!(
                !came.contains(mail) && gave_way,
                "of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
            );
        }
        // All of it stands the other way round, and one card stands there twice.
        let dora = card("Dora", "dora@example.test");
        let own = format!("{bert}\n{ann}\n- {carla}\n{dora}");
        let now = seen(&format!(
            "{dora} Bert agrees.\n- {carla}\n{ann}\n{bert}\n{bert}"
        ));
        let (came, gave_way) = back(&own, &now);
        let doras = came.split("\n- ").next().unwrap();
        assert!(!doras.contains(mail) && gave_way, "{came}");
    }
}

/// A line is copied and put behind another one, whose own mark somebody took away.
#[test]
fn what_was_copied_has_the_address_it_had_or_none() {
    let own = "Ann has ann@example.test or north@example.test.\n\
               Who wants to know more asks Carla at carla@example.test.\n\
               | Bert | bert@example.test | sales |\n\
               Line 7: call +1 202 555 0107 now.\n\
               Line 8: call +1 202 555 0108 now.";
    let there = seen(own);
    let lines: Vec<&str> = there.lines().collect();
    let asks_him = lines[1].replace(MARK, "him");
    let (came, _) = back(
        own,
        &format!("{}\n{asks_him} {}\n{}", lines[0], lines[2], lines[2]),
    );
    assert!(!came.contains("carla@example.test"), "{came}");
    // The number in a remark is another line's name.
    let (came, _) = back(own, &format!("{} Bob agrees, 8.\n{}", lines[3], lines[3]));
    assert!(!came.contains("0108"), "{came}");
    // Of a card and its copy one is given to somebody else.
    let card = "Contact: NAME\nWork: MAIL\nHome: MAIL";
    let asks = "Who wants to know more asks Carla at carla@example.test.";
    for mail in ["north@example.test", "ann@example.test"] {
        let anns = card.replace("NAME", "Ann").replace("MAIL", mail);
        let own = format!("Ask Bert, bert@example.test, today.\n\n{anns}\n\n{asks}");
        let berts = card.replace("NAME", "Bert");
        let now = seen(&format!(
            "Ask Ann, {mail}, today.\n\n{}\n\n{anns} {asks}",
            berts.replace("MAIL", mail)
        ));
        let (came, gave_way) = back(&own, &now);
        let berts = came.split("Contact: ").nth(1).unwrap();
        assert!(!berts.contains(mail) && gave_way, "{came}");
    }
}

/// Who is named in a remark stands in their own line as before, and a line put in beside another
/// takes nothing from it.
#[test]
fn a_remark_takes_no_address_from_a_line() {
    let own = "Ann: ann@example.test or north@example.test.\n\
               Bert has the key.\n\
               Mail: bert@example.test\n\
               Who wants to know more asks Carla at carla@example.test.";
    let remarks = [
        "Ann agrees.",
        "Bert agrees.",
        "Carla agrees, and so does Ann.",
    ];
    for nth in 0..own.lines().count() {
        for (by, is_first) in remarks.iter().flat_map(|by| [(by, true), (by, false)]) {
            comes_out_alike(own, |text| {
                let lines = text.lines().enumerate().map(|(at, line)| match is_first {
                    _ if at != nth => line.to_owned(),
                    true => format!("{by} {line}"),
                    false => format!("{line} {by}"),
                });
                lines.collect::<Vec<_>>().join("\n")
            });
        }
    }
    let now = seen(own).replace(
        "key.",
        &format!("key. Carla agrees.\nDora has {MARK} as well."),
    );
    let (came, _) = back(own, &now);
    assert!(came.contains("\nMail: bert@example.test\n"), "{came}");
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

/// The ways in which `someone` is written down. Some say more of them than their name, or give them
/// a number, and one has no address.
const KINDS: usize = 11;

fn someone(nth: usize, kind: usize) -> String {
    let (name, mail) = (format!("Name{nth}"), format!("at{nth}@example.test"));
    match kind {
        0 => format!("- {name}: {mail}"),
        1 => format!("Ask {name}, {mail}, today."),
        2 => format!("{name} has {mail} or {mail}."),
        3 => format!("| {name} | {mail} | sales |"),
        4 => format!("{name}\nMail: {mail}"),
        5 => format!("Who wants to know what else there is to it asks {name} at {mail}."),
        6 => format!("On day{nth} {name} opens room{nth} with key{nth}, write to {mail}."),
        7 => format!("| day{nth} | room{nth} | floor{nth} | {name} | {mail} |"),
        8 => format!("{}. {name}: {mail}", nth + 1),
        9 => format!("{name} says nothing."),
        _ => format!("Contact: {name}\nWork: {mail}\nHome: {mail}"),
    }
}

/// The name in a line that `someone` wrote.
fn name_in(line: &str) -> Option<&str> {
    let mut words = line.split(|ch: char| !ch.is_alphanumeric());
    words.find(|word| word.starts_with("Name"))
}

/// Whether each address stands beside the name it belongs to, as `at3` does to `Name3`.
fn is_each_beside_its_own(text: &str) -> bool {
    let mut name = "";
    let mut words = text.split(|ch: char| !ch.is_alphanumeric());
    words.all(|word| {
        name = word.strip_prefix("Name").unwrap_or(name);
        let mail = word.strip_prefix("at").filter(|nth| !nth.is_empty());
        mail.is_none_or(|nth| nth == name)
    })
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
        someone(nth, [0, 1, 2, 3, 4, 5, 9][self.below(7)])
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

    /// What somebody does to all of it, or to two lines at once.
    fn put_in_order(&mut self, lines: &mut [String]) {
        let (at, other) = (self.below(lines.len()), self.below(lines.len()));
        match self.below(6) {
            0 => lines.sort(),
            1 => lines.reverse(),
            2 => {
                let signs = |line: &String| line.replace("- ", "* ").replace(" | ", " || ");
                lines.iter_mut().for_each(|line| *line = signs(line));
            }
            3 => {
                let mut nth = 0;
                for line in lines {
                    let number = line.split_once(". ").map(|(number, _)| number);
                    let number = number.filter(|number| number.parse::<u32>().is_ok());
                    if let Some(number) = number.map(str::to_owned) {
                        nth += 1;
                        *line = line.replacen(&number, &nth.to_string(), 1);
                    }
                }
            }
            _ => {
                let names = [at, other].map(|at| name_in(&lines[at]).map(str::to_owned));
                if let ([Some(one), Some(two)], true) = (names, at != other) {
                    lines[at] = lines[at].replace(&one, &two);
                    lines[other] = lines[other].replace(&two, &one);
                }
            }
        }
    }
}

/// So many texts are made up each time. For a longer look, let it be more for once.
const TEXTS: u64 = 1_000;

/// Whatever somebody does to a text, no address stands beside another name than it did.
#[test]
fn no_address_comes_to_stand_beside_another_name() {
    // Each of these was wrong once.
    let once = [939, 3_764, 5_652, 8_751, 11_897, 15_822, 20_481, 33_084];
    let once = once
        .into_iter()
        .chain([34_025, 45_020, 63_478, 71_076, 80_457, 87_834, 89_350])
        .chain([78_728, 2_012_887, 4_009_575]);
    for seed in once.chain(1..=TEXTS) {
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
        assert!(
            is_each_beside_its_own(&came),
            "seed {seed}: of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
        );
        assert!(!scrub_egress(&came).scrubbed.contains("@example.test"));
    }
}

/// The same where a line says more of somebody than their name, and who edits it gives the names to
/// each other, or puts the whole of it in another order.
#[test]
fn no_address_comes_to_stand_beside_a_name_that_was_put_there() {
    for seed in 1..=TEXTS {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (is_list, kind) = (dice.below(3) == 0, dice.below(KINDS));
        let own = (0..3 + dice.below(5)).map(|nth| match is_list {
            true => someone(nth, kind),
            false => someone(nth, dice.below(KINDS)),
        });
        let own: Vec<String> = own.collect();
        let between = ["\n", "\n\n"][dice.below(2)];
        let mut lines: Vec<String> = own.iter().map(|line| seen(line)).collect();
        let own = own.join(between);
        for _ in 0..=dice.below(4) {
            match dice.below(3) {
                0 => dice.edited(&mut lines),
                _ => dice.put_in_order(&mut lines),
            }
        }
        let now = lines.join(between);
        let (came, gave_way) = back(&own, &now);
        let addresses = |text: &str| text.matches("@example.test").count();
        assert!(
            is_each_beside_its_own(&came) && gave_way == (addresses(&came) < addresses(&own)),
            "seed {seed}: of\n{own}\n\nsomebody made\n{now}\n\nand it became\n{came}"
        );
    }
}

// ---- the entries of a list ---------------------------------------------------------------------

/// Who does what, as a list whose entries are somebody each.
fn rota(names: &[&str], mail: impl Fn(&str) -> String) -> Said {
    let tasks = [
        "opens the doors at eight",
        "has the kitchen and the food",
        "closes the books",
    ];
    let each = names.iter().zip(tasks);
    let each = each.map(|(name, task)| json!({ "task": task, "who": name, "mail": mail(name) }));
    let mut said = document("Who does what.");
    said.payload.insert("rota".to_owned(), each.collect());
    said
}

/// Two in a list are given to each other, and who does that sees only marks.
#[test]
fn two_entries_that_change_places_do_not_have_each_others_address() {
    let names = ["Ann", "Bert", "Carla"];
    for mail in [named as fn(&str) -> String, nameless] {
        let own = rota(&names, mail);
        let there = rota(&names, |_| MARK.to_owned());
        for order in orders(&names)
            .iter()
            .filter(|order| order.len() == names.len())
        {
            let now = rota(order, |_| MARK.to_owned());
            let came = Said::followed(&own, &there, &now);
            assert!(came.alike, "{came:?}");
            let mut marks = 0;
            let rota = came.said.payload["rota"].as_array().unwrap();
            for ((entry, name), was) in rota.iter().zip(order).zip(names) {
                let told = entry["mail"].as_str().unwrap();
                assert!(told == MARK || told == mail(name), "{order:?}: {entry}");
                assert!(*name != was || told != MARK, "{order:?}: {entry}");
                marks += usize::from(told == MARK);
            }
            assert_eq!(came.gave_way, marks > 0, "{order:?}: {rota:?}");
        }
    }
}

#[test]
fn an_entry_is_known_again_where_it_went_and_after_it_was_changed() {
    let list = |value: Value| value.as_array().cloned().unwrap_or_default();
    let before = list(json!([{ "a": "one", "n": 1 }, { "a": "two", "n": 1 }, "last words"]));
    let after =
        list(json!(["new", "the last words", { "a": "two", "n": 1 }, { "a": "one", "n": 2 }]));
    assert_eq!(
        entries(&before, &after, &[]),
        [None, Some(2), Some(1), Some(0)]
    );
    assert_eq!(entries(&before, &before, &[]), [Some(0), Some(1), Some(2)]);
    assert_eq!(entries(&[], &before, &[]), [None, None, None]);
    // Of several that are the same each is known by its place, as long as all are there.
    let same = list(json!([1, 1, 1]));
    assert_eq!(entries(&same, &same, &[]), [Some(0), Some(1), Some(2)]);
    assert_eq!(entries(&same, &same[..2], &[]), [None, None]);
}

#[test]
fn a_long_list_that_was_changed_throughout_is_known_again() {
    let list = |much: &str| -> Vec<Value> {
        let entry = |at: usize| json!({ "name": format!("{much} {at}"), "kind": "a room" });
        (0..900).map(entry).collect()
    };
    let (before, mut after) = (list("first"), list("second"));
    after.reverse();
    let from = entries(&before, &after, &[]);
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

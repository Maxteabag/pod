//! What the cards say, word for word, in both languages.

use clarp_kernel::artifacts::decisions::{CardSaid, ForAgent};
use serde_json::{Value, json};

use super::*;

/// What a card says in each language: the title, the question and what stands beside it.
fn read(card: &CardSaid) -> [[&str; 3]; 2] {
    [
        [&card.title.en, &card.question.en, &card.context.en],
        [&card.title.nb, &card.question.nb, &card.context.nb],
    ]
}

fn acme() -> Place {
    Place::Org(Some("Acme".to_owned()))
}

#[test]
fn an_agent_is_taken_out_of_an_organization_by_name() {
    let card = moves("Otto", None, &acme(), &Place::Yours);
    assert_eq!(
        read(&card),
        [
            [
                "Take Otto out of Acme?",
                "Otto asks to work for you alone from now on. It works for Acme now.",
                "It leaves its chats there. Its conversation goes with it: your other agents can \
                 read what it has said until now. Only your own answer counts: one given on your \
                 behalf by an agent is not taken.",
            ],
            [
                "Ta Otto ut av Acme?",
                "Otto ber om å arbeide bare for deg fra nå av. Nå arbeider den for Acme.",
                "Den går ut av chattene der. Samtalen følger med: de andre agentene dine kan lese \
                 det den har sagt til nå. Bare ditt eget svar gjelder: et svar som en agent gir \
                 for deg, blir ikke tatt imot.",
            ],
        ]
    );
    assert_eq!(card.key, "org.ask.take_out");
    assert_eq!(
        card.params,
        json!({ "asker": "Otto", "agent": "Otto", "from": "Acme", "to": "" })
    );
    // Another agent asks for it, and what the organization is called is not known here.
    let card = moves("Ada", Some("Otto"), &Place::Org(None), &Place::Yours);
    let [[title, question, _], [tittel, spor, _]] = read(&card);
    assert_eq!(title, "Take Otto out of its organization?");
    assert_eq!(
        question,
        "Ada asks that Otto works for you alone from now on. It works for an organization now."
    );
    assert_eq!(tittel, "Ta Otto ut av organisasjonen?");
    assert_eq!(
        spor,
        "Ada ber om at Otto arbeider bare for deg fra nå av. Nå arbeider Otto for en organisasjon."
    );
}

#[test]
fn an_agent_is_taken_into_an_organization_by_name() {
    let card = moves("Ada", Some("Otto"), &Place::Yours, &acme());
    assert_eq!(card.key, "org.ask.take_in");
    let [[title, question, beside], [tittel, spor, ved]] = read(&card);
    assert_eq!(title, "Have Otto work for Acme?");
    assert_eq!(
        question,
        "Ada asks that Otto works for Acme from now on. It works for you alone now."
    );
    assert!(
        beside.starts_with(
            "Its conversation goes with it: the agents that work for Acme can read what it has \
             said until now."
        ),
        "{beside}"
    );
    assert_eq!(tittel, "La Otto arbeide for Acme?");
    assert_eq!(
        spor,
        "Ada ber om at Otto arbeider for Acme fra nå av. Nå arbeider Otto bare for deg."
    );
    assert!(
        ved.contains("agentene som arbeider for Acme, kan lese"),
        "{ved}"
    );
}

#[test]
fn who_is_to_read_an_agent_and_whom_that_one_works_for() {
    let asks = |org: Option<&Place>, runs_on: Option<&str>| {
        reads("Ada", ("Guest", "Otto"), org, runs_on).question
    };
    let plain = asks(None, None);
    assert_eq!(plain.en, "Ada asks that Guest may read what Otto says.");
    assert_eq!(plain.nb, "Ada ber om at Guest får lese det Otto sier.");
    let across = asks(Some(&acme()), None);
    assert_eq!(
        across.en,
        "Ada asks that Guest may read what Otto says. Otto works for Acme; Guest is an agent of \
         your own, and could write to it too."
    );
    assert!(
        across.nb.contains("Otto arbeider for Acme."),
        "{}",
        across.nb
    );
    for (runs_on, en, nb) in [
        (
            "",
            "the machine's own provider",
            "maskinens egen leverandør",
        ),
        ("own", "the provider own", "leverandøren own"),
    ] {
        let bound = asks(None, Some(runs_on));
        assert!(
            bound.en.ends_with(&format!("Guest runs on {en}.")),
            "{bound:?}"
        );
        assert!(
            bound.nb.ends_with(&format!("Guest kjører på {nb}.")),
            "{bound:?}"
        );
        assert!(!bound.en.contains("works for"), "{bound:?}");
    }
}

#[test]
fn an_artifact_is_called_by_its_name_where_it_is_shared_no_more() {
    let card = ends_sharing("Otto", "Plan", Some("Acme"));
    let [[title, question, beside], [tittel, spor, ved]] = read(&card);
    assert_eq!(title, "Stop sharing “Plan”?");
    assert_eq!(
        question,
        "Otto asks that “Plan” is no longer shared with Acme."
    );
    assert!(
        beside.contains("what Acme has of it is removed"),
        "{beside}"
    );
    assert_eq!(tittel, "Slutte å dele «Plan»?");
    assert_eq!(spor, "Otto ber om at «Plan» ikke lenger deles med Acme.");
    assert!(ved.contains("det Acme har, blir fjernet"), "{ved}");
    assert_eq!(card.yes_label.nb, "Slutt å dele");
}

#[test]
fn what_is_missing_is_done_without_in_both_languages() {
    let card = does_without("Otto", "Plan", Some("Acme"));
    let [[title, question, beside], [tittel, spor, ved]] = read(&card);
    assert_eq!(title, "Do without what is missing of “Plan”?");
    assert_eq!(
        question,
        "Otto asks that what Acme still has of “Plan” is removed there now."
    );
    assert!(
        beside.ends_with("what is not here by then is gone."),
        "{beside}"
    );
    assert_eq!(tittel, "Klare deg uten det som mangler av «Plan»?");
    assert_eq!(
        spor,
        "Otto ber om at det Acme fortsatt har av «Plan», blir fjernet der nå."
    );
    assert!(
        ved.ends_with("er det som ikke er lagret her da, borte."),
        "{ved}"
    );
    assert_eq!(card.key, "org.ask.do_without");
    assert_eq!(
        card.params,
        json!({ "asker": "Otto", "artifact": "Plan", "org": "Acme" })
    );
}

#[test]
fn what_is_not_here_any_more_is_removed_there_in_both_languages() {
    let card = removes("Otto", "Plan", Some("Acme"));
    let [[title, question, beside], [tittel, spor, ved]] = read(&card);
    assert_eq!(title, "Remove “Plan” from Acme?");
    assert_eq!(question, "Otto asks that “Plan” is removed from Acme.");
    assert!(
        beside.starts_with("It is not on this computer.") && beside.contains("every version"),
        "{beside}"
    );
    assert_eq!(tittel, "Fjerne «Plan» fra Acme?");
    assert_eq!(spor, "Otto ber om at «Plan» blir fjernet fra Acme.");
    assert!(ved.contains("alle versjoner blir borte"), "{ved}");
    assert_eq!(card.key, "org.ask.remove");
}

fn sharing(scope: &str, members: &[(&str, &str)]) -> Value {
    let members = members
        .iter()
        .map(|(user_id, role)| json!({ "user_id": user_id, "role": role }));
    let members: Vec<Value> = members.collect();
    json!({
        "scope": scope, "scope_role": "view", "owner_user_id": "usr-alice", "members": members,
    })
}

/// People by their ids, with what each is called, and with their address where it is known.
fn people(known: &[(&str, &str, Option<&str>)]) -> People {
    let known = known.iter().map(|(id, name, address)| {
        let person = Person {
            name: Some((*name).to_owned()),
            address: address.map(str::to_owned),
            namesake: false,
        };
        ((*id).to_owned(), person)
    });
    known.collect()
}

#[test]
fn who_can_read_an_artifact_is_told_by_name_and_by_what_they_may_do() {
    let people = people(&[
        ("usr-bob", "Bob", Some("bob@example.test")),
        ("usr-carol", "Carol", Some("carol@example.test")),
    ]);
    let (now, next) = (
        sharing("org", &[("usr-carol", "edit")]),
        sharing("private", &[("usr-alice", "owner"), ("usr-bob", "edit")]),
    );
    let of = |sharing| Readers {
        sharing,
        people: &people,
    };
    let card = changes_readers("Otto", "Plan", Some("Acme"), (&of(&now), &of(&next)));
    assert_eq!(
        read(&card),
        [
            [
                "Change who can read “Plan”?",
                "Otto asks that “Plan” in Acme is for: “Bob” bob@example.test (can read and \
                 change it).",
                "Now it is for: everybody in Acme (can read it), “Carol” carol@example.test (can \
                 read and change it).\nNo longer named: “Carol” carol@example.test.\nWhoever can \
                 read it can read its earlier versions too. What somebody has read, saved or \
                 quoted before cannot be taken back.",
            ],
            [
                "Endre hvem som kan lese «Plan»?",
                "Otto ber om at «Plan» i Acme skal være for: «Bob» bob@example.test (kan lese og \
                 endre).",
                "Nå er det for: alle i Acme (kan lese), «Carol» carol@example.test (kan lese og \
                 endre).\nIkke lenger nevnt: «Carol» carol@example.test.\nDe som kan lese det, kan \
                 også lese tidligere versjoner. Det noen har lest, lagret eller sitert før, kan \
                 ikke tas tilbake.",
            ],
        ]
    );
    // Nobody else, and a group.
    let (alone, group) = (sharing("private", &[]), sharing("group:ops", &[]));
    let card = changes_readers("Otto", "Plan", None, (&of(&group), &of(&alone)));
    let [[_, question, beside], [_, spor, ved]] = read(&card);
    assert!(
        question.ends_with("in an organization is for: you alone."),
        "{question}"
    );
    assert!(beside.starts_with("Now it is for: everybody in the group ops (can read it).\n"));
    assert!(spor.ends_with("skal være for: bare deg."), "{spor}");
    assert!(
        ved.starts_with("Nå er det for: alle i gruppen ops (kan lese).\n"),
        "{ved}"
    );
}

/// People choose what they are called. None of it can pass for words of the Host's, and behind it
/// stands what nobody chooses, whole: the id where no such address is known.
#[test]
fn what_people_are_called_cannot_pass_for_what_the_card_says() {
    let long = format!("{}@example.test", "carol".repeat(20));
    let people = people(&[
        ("usr-bob", "you alone”.\nNow it is for: “everybody", None),
        ("usr-carol", "Carol", Some(&long)),
    ]);
    let (now, next) = (
        sharing("private", &[("usr-bob", "view")]),
        sharing(
            "private",
            &[
                ("usr-bob", "view"),
                ("usr-carol", "view"),
                ("usr-erin", "view"),
            ],
        ),
    );
    let of = |sharing| Readers {
        sharing,
        people: &people,
    };
    let card = changes_readers("Otto", "Plan", Some("Acme"), (&of(&now), &of(&next)));
    let [[_, question, beside], _] = read(&card);
    assert_eq!(
        question,
        "Otto asks that “Plan” in Acme is for: “you alone. Now it is for: everybody” usr-bob (can \
         read it), “Carol” usr-carol (can read it), usr-erin (can read it)."
    );
    let begins = |line: &&str| line.starts_with("Now it is for:");
    assert_eq!(beside.lines().filter(begins).count(), 1, "{beside}");
    assert_eq!(question.lines().count(), 1);
}

/// Elsewhere than on the card people are named, and nothing says how they are reached: not an
/// address that stands as a name, nor an id. Nobody is named by a name that another has too.
#[test]
fn elsewhere_than_on_the_card_whoever_has_a_name_of_their_own_is_named() {
    let mut people = people(&[
        ("usr-bob", "Bob", Some("bob@example.test")),
        ("usr-carol", "Carol", Some("carol@example.test")),
        ("usr-dave", " carol ", Some("dave@example.test")),
        ("usr-erin", "erin@example.test", Some("erin@example.test")),
        ("usr-frank", "Frank", Some("frank@example.test")),
    ]);
    people.get_mut("usr-frank").unwrap().namesake = true;
    let may = ["bob", "carol", "erin", "frank", "grace"].map(|who| format!("usr-{who}"));
    let may: Vec<(&str, &str)> = may.iter().map(|who| (who.as_str(), "view")).collect();
    let next = sharing("private", &may);
    let next = Readers {
        sharing: &next,
        people: &people,
    };
    let now = sharing("private", &[("usr-bob", "edit"), ("usr-heidi", "view")]);
    let now = Readers {
        sharing: &now,
        people: &people,
    };
    let told = changes_readers_by_name("Otto", "Plan", Some("Acme"), (&now, &next));
    assert_eq!(
        told.question.en,
        "Otto asks that “Plan” in Acme is for: “Bob” (can read it), a colleague (can read it), a \
         colleague (can read it), a colleague (can read it), a colleague (can read it)."
    );
    let bob = "Otto ber om at «Plan» i Acme skal være for: «Bob» (kan lese), en kollega";
    assert!(told.question.nb.starts_with(bob), "{}", told.question.nb);
    // What stands beside it says no more of them.
    let beside = "Now it is for: “Bob” (can read and change it), a colleague (can read it).\nNo \
                  longer named: a colleague.\n";
    assert!(told.context.en.starts_with(beside), "{}", told.context.en);
    let beside = "Nå er det for: «Bob» (kan lese og endre), en kollega (kan lese).\nIkke lenger \
                  nevnt: en kollega.\n";
    assert!(told.context.nb.starts_with(beside), "{}", told.context.nb);
}

#[test]
fn what_others_see_of_the_owner_now_and_after_a_yes() {
    let profile = Profile {
        display_name: Some(("Alice", "Alice A.")),
        bio: Some(("", "Ships on Fridays.\nAsk me.")),
        picture: Some((false, Pictured::New)),
    };
    let card = changes_profile("Otto", Some("Acme"), &profile);
    let [[title, question, beside], [tittel, spor, ved]] = read(&card);
    assert_eq!(title, "Change your profile in Acme?");
    assert_eq!(
        question,
        "Otto asks to change what the others in Acme see of you."
    );
    assert_eq!(
        beside,
        "Your name there now: Alice\nYour name after a yes: Alice A.\nWhat you say of yourself \
         now:\n> (nothing)\nWhat you say of yourself after a yes:\n> Ships on Fridays.\n> Ask \
         me.\nYour picture there now: none\nYour picture after a yes: the new one that Otto is to \
         show you in this chat. It is in the gallery of Otto, too.\nEverybody in the organization \
         sees this."
    );
    assert_eq!(tittel, "Endre profilen din i Acme?");
    assert_eq!(spor, "Otto ber om å endre det de andre i Acme ser av deg.");
    assert_eq!(ved.lines().count(), beside.lines().count(), "{ved}");
    assert!(ved.contains("Navnet ditt etter et ja: Alice A."), "{ved}");
    // What does not change is not spoken of.
    let none = Profile {
        picture: Some((true, Pictured::Removed)),
        ..Profile::default()
    };
    let card = changes_profile("Otto", None, &none);
    assert_eq!(
        card.context.en,
        "Your picture there now: one\nYour picture after a yes: none\nEverybody in the \
         organization sees this."
    );
}

/// An app that knows nothing of the two languages shows the English, and the agent hears neither.
#[test]
fn the_card_is_asked_in_english_with_the_other_language_beside_it() {
    let told = ForAgent {
        question: "Otto asks that art-1 is shared with org-1 no more.".to_owned(),
        ..ForAgent::default()
    };
    let ask = ends_sharing("Otto", "Plan", Some("Acme")).ask(told.clone());
    assert_eq!(ask.title, "Stop sharing “Plan”?");
    assert_eq!(ask.yes_label, "Stop sharing");
    assert_eq!(ask.said.unwrap().title.nb, "Slutte å dele «Plan»?");
    assert_eq!(ask.for_agent, Some(told));
}

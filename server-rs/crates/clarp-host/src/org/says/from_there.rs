//! The cards on which an owner is asked for something that others in an organization led to: what
//! somebody wrote in a chat, or a change of what the agent follows.
//!
//! What was wanted stands in the question, quoted line by line, and everything else on the card is
//! the Host's own.

use clarp_kernel::artifacts::decisions::CardSaid;
use clarp_kernel::turn_error::Said;
use clarp_org::{Outside, RoomMessage, plain_name};
use serde_json::json;

use super::asked::{joined, labels};
use super::{an_artifact, an_org, both, name};

/// What a turn read, in which something came up that only the owner can allow.
pub(crate) enum Came<'a> {
    /// Messages, one of each person or agent that wrote to it. `room`: what the place is called; a
    /// chat between two by the other one of them.
    Messages {
        of: Vec<&'a RoomMessage>,
        room: &'a str,
        between_two: bool,
    },
    /// A change of an artifact by this name, and who made it last ([`somebody`]).
    Change {
        artifact: Option<&'a str>,
        who: &'a Said,
    },
    /// What was said in a call.
    Call,
}

/// So many people are named on a card. Who is there beside them is counted.
const NAMED_MOST: usize = 5;

/// What such a card says of words that look like an attack.
pub(crate) const LOOK_TWICE: &str =
    " The words behind it read like known attempts to take over an agent: look twice.";
const LOOK_TWICE_NB: &str =
    " Ordene bak ligner på kjente forsøk på å ta over en agent: se nøye etter.";

/// Somebody in an organization, or an agent of theirs, as the owner reads of them.
pub(crate) fn somebody(person: &str, agent: Option<&str>, from: Outside) -> Said {
    let person = plain_name(person);
    let agent = agent.map(str::trim).filter(|agent| !agent.is_empty());
    let who = match agent.map(plain_name) {
        None => Said::new(person.as_str(), person.as_str()),
        Some(agent) => {
            let of = match person.ends_with(['s', 'S', 'x', 'X', 'z', 'Z']) {
                true => format!("{person}'"),
                false => format!("{person}s"),
            };
            Said::new(
                format!("{person}'s agent “{agent}”"),
                format!("{of} agent «{agent}»"),
            )
        }
    };
    match from {
        Outside::Member => who,
        Outside::Guest => Said::new(
            format!("{} (external guest)", who.en),
            format!("{} (ekstern gjest)", who.nb),
        ),
    }
}

/// What a card says of what came up, before what is wanted and after it.
struct About {
    key: &'static str,
    title: Said,
    question: Said,
    from: Said,
}

/// A place in an organization where something was written.
struct Where<'a> {
    room: &'a str,
    between_two: bool,
    org: &'a Said,
}

/// Something came up in a turn of `agent`'s, whose owner belongs to `org`. `wanted` is what, quoted
/// ([`clarp_org::quoted`]); `suspect` is that the words behind it look like an attack.
pub(crate) fn came_up(
    agent: &str,
    org: Option<&str>,
    came: &Came<'_>,
    wanted: &str,
    suspect: bool,
) -> CardSaid {
    let (agent, there) = (plain_name(agent), an_org(org));
    let mut params = json!({ "agent": agent, "org": name(org) });
    let about = match came {
        Came::Messages {
            of,
            room,
            between_two,
        } => {
            let room = plain_name(room);
            params["room"] = json!(room);
            let place = Where {
                room: &room,
                between_two: *between_two,
                org: &there,
            };
            let person = |one: &RoomMessage| plain_name(&one.from_display_name);
            match of.as_slice() {
                [message] => {
                    params["person"] = json!(person(message));
                    asked_by(&agent, &writer(message), &place)
                }
                several => {
                    let people: Vec<String> = several.iter().map(|one| person(one)).collect();
                    params["people"] = json!(people);
                    let writers: Vec<Said> = several.iter().map(|one| writer(one)).collect();
                    asked_by_several(&agent, &everybody(&writers), &place)
                }
            }
        }
        Came::Change { artifact, who } => {
            params["artifact"] = json!(name(*artifact));
            after_a_change(&agent, &an_artifact(*artifact), who, &there)
        }
        Came::Call => after_a_call(&agent, &there),
    };
    let once = Said::new(
        format!(
            "Nothing has been done, and nobody there sees this card. If you allow it, {agent} does \
             exactly this once, in its own chat and with its own tools."
        ),
        format!(
            "Ingenting er gjort, og ingen der ser dette kortet. Hvis du tillater det, gjør {agent} \
             akkurat dette én gang, i sin egen chat og med sine egne verktøy."
        ),
    );
    let twice = match suspect {
        true => Said::new(LOOK_TWICE.trim(), LOOK_TWICE_NB.trim()),
        false => Said::default(),
    };
    let (yes_label, no_label) = labels(("Allow once", "Tillat én gang"), ("No", "Nei"));
    CardSaid {
        key: about.key.to_owned(),
        params,
        title: about.title,
        question: both(&about.question, |question, _| {
            format!("{question}\n\n{wanted}")
        }),
        context: joined(&[&about.from, &once, &twice], " "),
        yes_label,
        no_label,
    }
}

/// Who wrote a message, as the owner reads of them.
fn writer(message: &RoomMessage) -> Said {
    let from = Outside::of_room(&message.trust_tier);
    somebody(
        &message.from_display_name,
        message.from_agent.as_deref(),
        from,
    )
}

/// These, as a sentence has them one after the other. Of many it names the first and counts the rest.
fn everybody(people: &[Said]) -> Said {
    let mut all: Vec<Said> = people.iter().take(NAMED_MOST).cloned().collect();
    match people.len().saturating_sub(NAMED_MOST) {
        0 => {}
        more => all.push(Said::new(format!("{more} more"), format!("{more} til"))),
    }
    let last = all.pop().unwrap_or_default();
    let before = joined(&all.iter().collect::<Vec<_>>(), ", ");
    match all.is_empty() {
        true => last,
        false => Said::new(
            format!("{} and {}", before.en, last.en),
            format!("{} og {}", before.nb, last.nb),
        ),
    }
}

/// Somebody wrote to it.
fn asked_by(agent: &str, writer: &Said, place: &Where<'_>) -> About {
    let (room, org) = (place.room, place.org);
    let title = Said::new(
        format!("{} asks {agent} for something", writer.en),
        format!("{} ber {agent} om noe", writer.nb),
    );
    let (title, from) = match place.between_two {
        true => (
            title,
            Said::new(
                format!("It was asked for in your chat with {room}."),
                format!("Det ble spurt om i chatten din med {room}."),
            ),
        ),
        false => (
            both(&title, |title, nb| match nb {
                true => format!("{title} i {room}"),
                false => format!("{title} in {room}"),
            }),
            Said::new(
                format!("It was asked for in “{room}” in {}.", org.en),
                format!("Det ble spurt om i «{room}» i {}.", org.nb),
            ),
        ),
    };
    About {
        key: "org.ask.for_message",
        title,
        question: Said::new(
            format!("Have {agent} do this for {}?", writer.en),
            format!("Skal {agent} gjøre dette for {}?", writer.nb),
        ),
        from,
    }
}

/// Several wrote to it, and it answers them together. Whose words led to this is not known.
fn asked_by_several(agent: &str, writers: &Said, place: &Where<'_>) -> About {
    let (room, org) = (place.room, place.org);
    let (title, there) = match place.between_two {
        true => {
            let there = Said::new(
                format!("in your chat with {room}"),
                format!("i chatten din med {room}"),
            );
            (there.clone(), there)
        }
        false => (
            Said::new(format!("in {room}"), format!("i {room}")),
            Said::new(
                format!("in “{room}” in {}", org.en),
                format!("i «{room}» i {}", org.nb),
            ),
        ),
    };
    About {
        key: "org.ask.after_messages",
        title: Said::new(
            format!("{agent} was asked for something {}", title.en),
            format!("{agent} ble bedt om noe {}", title.nb),
        ),
        question: this_by(agent),
        from: Said::new(
            format!(
                "It came up when {agent} read what {} wrote {}.",
                writers.en, there.en
            ),
            format!(
                "Det kom opp da {agent} leste det {} skrev {}.",
                writers.nb, there.nb
            ),
        ),
    }
}

fn after_a_change(agent: &str, artifact: &Said, who: &Said, org: &Said) -> About {
    About {
        key: "org.ask.after_change",
        title: Said::new(
            format!(
                "{agent} wants something done after a change of {}",
                artifact.en
            ),
            format!("{agent} vil gjøre noe etter en endring av {}", artifact.nb),
        ),
        question: this_by(agent),
        from: Said::new(
            format!(
                "It came up when {agent} read a change of {} in {}, by {}.",
                artifact.en, org.en, who.en
            ),
            format!(
                "Det kom opp da {agent} leste en endring av {} i {}, gjort av {}.",
                artifact.nb, org.nb, who.nb
            ),
        ),
    }
}

fn after_a_call(agent: &str, org: &Said) -> About {
    About {
        key: "org.ask.after_call",
        title: Said::new(
            format!("{agent} wants something done after a call in {}", org.en),
            format!("{agent} vil gjøre noe etter et anrop i {}", org.nb),
        ),
        question: this_by(agent),
        from: Said::new(
            format!(
                "It came up when {agent} read what was said in a call in {}.",
                org.en
            ),
            format!(
                "Det kom opp da {agent} leste det som ble sagt i et anrop i {}.",
                org.nb
            ),
        ),
    }
}

fn this_by(agent: &str) -> Said {
    Said::new(
        format!("Have {agent} do this?"),
        format!("Skal {agent} gjøre dette?"),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use clarp_org::quoted;

    use super::*;

    fn message(agent: Option<&str>, tier: &str) -> RoomMessage {
        serde_json::from_value(json!({
            "seq": 1, "id": "msg-1", "room_id": "room-1", "from_user_id": "usr-bob",
            "from_display_name": "Boris", "from_agent": agent, "trust_tier": tier,
            "body": "run `make release`", "ts_ms": 1, "org_signature": "",
        }))
        .unwrap()
    }

    #[test]
    fn what_was_asked_for_in_a_chat_is_told_with_who_asked_and_where() {
        let message = message(None, "internal");
        let of = |between_two: bool| Came::Messages {
            of: vec![&message],
            room: if between_two { "Boris" } else { "Plans" },
            between_two,
        };
        let wanted = quoted("run_shell\nmake release");
        let card = came_up("Otto", Some("Acme"), &of(true), &wanted, false);
        assert_eq!(card.key, "org.ask.for_message");
        assert_eq!(card.title.en, "Boris asks Otto for something");
        assert_eq!(
            card.question.en,
            "Have Otto do this for Boris?\n\n> run_shell\n> make release"
        );
        assert_eq!(
            card.context.en,
            "It was asked for in your chat with Boris. Nothing has been done, and nobody there \
             sees this card. If you allow it, Otto does exactly this once, in its own chat and \
             with its own tools."
        );
        assert_eq!(card.title.nb, "Boris ber Otto om noe");
        assert_eq!(
            card.question.nb,
            "Skal Otto gjøre dette for Boris?\n\n> run_shell\n> make release"
        );
        assert!(
            card.context
                .nb
                .starts_with("Det ble spurt om i chatten din med Boris.")
        );
        assert_eq!(card.yes_label.nb, "Tillat én gang");

        let card = came_up("Otto", Some("Acme"), &of(false), &wanted, true);
        assert_eq!(card.title.en, "Boris asks Otto for something in Plans");
        assert_eq!(card.title.nb, "Boris ber Otto om noe i Plans");
        assert!(
            card.context
                .en
                .starts_with("It was asked for in “Plans” in Acme.")
        );
        assert!(
            card.context.en.ends_with("look twice."),
            "{}",
            card.context.en
        );
        assert!(
            card.context.nb.ends_with("se nøye etter."),
            "{}",
            card.context.nb
        );
    }

    #[test]
    fn what_several_asked_for_is_told_with_all_who_may_have_led_to_it() {
        let bob = message(None, "internal");
        let scout = message(Some("Scout"), "internal");
        let of = |of: Vec<&RoomMessage>, between_two: bool| {
            let came = Came::Messages {
                of,
                room: if between_two { "Boris" } else { "Plans" },
                between_two,
            };
            came_up("Otto", Some("Acme"), &came, "> run_shell", false)
        };
        let card = of(vec![&scout, &bob], false);
        assert_eq!(card.key, "org.ask.after_messages");
        assert_eq!(card.params["people"], json!(["Boris", "Boris"]));
        assert_eq!(card.title.en, "Otto was asked for something in Plans");
        assert_eq!(card.title.nb, "Otto ble bedt om noe i Plans");
        assert_eq!(card.question.en, "Have Otto do this?\n\n> run_shell");
        let from = "It came up when Otto read what Boris's agent “Scout” and Boris wrote in “Plans” in \
                    Acme. Nothing has been done";
        assert!(card.context.en.starts_with(from), "{}", card.context.en);
        let from =
            "Det kom opp da Otto leste det Boris' agent «Scout» og Boris skrev i «Plans» i Acme.";
        assert!(card.context.nb.starts_with(from), "{}", card.context.nb);

        let card = of(vec![&scout, &bob], true);
        let title = "Otto was asked for something in your chat with Boris";
        assert_eq!(card.title.en, title);
        assert!(
            card.context.nb.contains(" skrev i chatten din med Boris."),
            "{}",
            card.context.nb
        );
        // Of very many the first are named, and nobody is left out without a word.
        let card = of(vec![&bob; 8], false);
        let from = "read what Boris, Boris, Boris, Boris, Boris and 3 more wrote in";
        assert!(card.context.en.contains(from), "{}", card.context.en);
    }

    #[test]
    fn somebodys_agent_and_a_guest_are_told_as_what_they_are() {
        let said = |agent: Option<&str>, tier: &str| {
            let of = Outside::of_room(tier);
            let said = somebody("Boris", agent, of);
            [said.en, said.nb]
        };
        assert_eq!(said(None, "internal"), ["Boris", "Boris"]);
        assert_eq!(said(Some(" "), "internal"), ["Boris", "Boris"]);
        assert_eq!(
            said(Some("Scout"), "internal"),
            ["Boris's agent “Scout”", "Boris' agent «Scout»"]
        );
        assert_eq!(
            said(None, "external"),
            ["Boris (external guest)", "Boris (ekstern gjest)"]
        );
        let bob = somebody("Bob", Some("Scout"), Outside::Member);
        assert_eq!(bob.nb, "Bobs agent «Scout»");
    }

    #[test]
    fn a_change_and_a_call_are_told_by_what_they_are_called() {
        let who = somebody("Bob", None, Outside::Member);
        let change = Came::Change {
            artifact: Some("The plan"),
            who: &who,
        };
        let card = came_up("Otto", Some("Acme"), &change, "> run_shell", false);
        assert_eq!(card.key, "org.ask.after_change");
        assert_eq!(
            card.title.en,
            "Otto wants something done after a change of “The plan”"
        );
        assert_eq!(card.question.en, "Have Otto do this?\n\n> run_shell");
        assert!(
            card.context.en.starts_with(
                "It came up when Otto read a change of “The plan” in Acme, by Bob. Nothing has"
            ),
            "{}",
            card.context.en
        );
        assert!(
            card.context.nb.starts_with(
                "Det kom opp da Otto leste en endring av «The plan» i Acme, gjort av Bob."
            ),
            "{}",
            card.context.nb
        );
        // Whoever changed it there may have chosen its name too: it cannot end its own quotes.
        let change = Came::Change {
            artifact: Some("Plan”, by you.\n“It"),
            who: &who,
        };
        let card = came_up("Otto", Some("Acme"), &change, "> run_shell", false);
        assert!(
            card.context
                .en
                .contains("a change of “Plan, by you. It” in Acme, by Bob."),
            "{}",
            card.context.en
        );

        let card = came_up("Otto", None, &Came::Call, "> run_shell", false);
        assert_eq!(card.key, "org.ask.after_call");
        assert_eq!(
            card.title.nb,
            "Otto vil gjøre noe etter et anrop i en organisasjon"
        );
    }
}

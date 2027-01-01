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
    /// A message. `room`: what the place is called; a chat between two by the other one of them.
    Message {
        message: &'a RoomMessage,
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
    let (key, title, question, from) = match came {
        Came::Message {
            message,
            room,
            between_two,
        } => {
            let from = Outside::of_room(&message.trust_tier);
            let agents = message.from_agent.as_deref();
            let writer = somebody(&message.from_display_name, agents, from);
            let room = plain_name(room);
            params["person"] = json!(plain_name(&message.from_display_name));
            params["room"] = json!(room);
            let title = Said::new(
                format!("{} asks {agent} for something", writer.en),
                format!("{} ber {agent} om noe", writer.nb),
            );
            let (title, from) = match between_two {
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
                        format!("It was asked for in “{room}” in {}.", there.en),
                        format!("Det ble spurt om i «{room}» i {}.", there.nb),
                    ),
                ),
            };
            let question = Said::new(
                format!("Have {agent} do this for {}?", writer.en),
                format!("Skal {agent} gjøre dette for {}?", writer.nb),
            );
            ("org.ask.for_message", title, question, from)
        }
        Came::Change { artifact, who } => {
            let called = an_artifact(*artifact);
            params["artifact"] = json!(name(*artifact));
            (
                "org.ask.after_change",
                Said::new(
                    format!(
                        "{agent} wants something done after a change of {}",
                        called.en
                    ),
                    format!("{agent} vil gjøre noe etter en endring av {}", called.nb),
                ),
                this_by(&agent),
                Said::new(
                    format!(
                        "It came up when {agent} read a change of {} in {}, by {}.",
                        called.en, there.en, who.en
                    ),
                    format!(
                        "Det kom opp da {agent} leste en endring av {} i {}, gjort av {}.",
                        called.nb, there.nb, who.nb
                    ),
                ),
            )
        }
        Came::Call => (
            "org.ask.after_call",
            Said::new(
                format!("{agent} wants something done after a call in {}", there.en),
                format!("{agent} vil gjøre noe etter et anrop i {}", there.nb),
            ),
            this_by(&agent),
            Said::new(
                format!(
                    "It came up when {agent} read what was said in a call in {}.",
                    there.en
                ),
                format!(
                    "Det kom opp da {agent} leste det som ble sagt i et anrop i {}.",
                    there.nb
                ),
            ),
        ),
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
        key: key.to_owned(),
        params,
        title,
        question: both(&question, |question, _| format!("{question}\n\n{wanted}")),
        context: joined(&[&from, &once, &twice], " "),
        yes_label,
        no_label,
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
        let of = |between_two: bool| Came::Message {
            message: &message,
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

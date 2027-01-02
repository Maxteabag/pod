//! The cards on which an owner is asked for something that others in an organization led to: what
//! somebody wrote in a chat, or a change of what the agent follows.
//!
//! What was wanted stands in the question, quoted line by line, and everything else on the card is
//! the Host's own.

use clarp_kernel::artifacts::decisions::{ByName, CardSaid};
use clarp_kernel::turn_error::Said;
use clarp_org::{Outside, RoomMessage, plain_name};
use serde_json::json;

use super::asked::{Told, joined, labels};
use super::{a_colleague, a_name, an_artifact, an_org, both, in_quotes, name};

/// What a turn read, in which something came up that only the owner can allow.
pub(crate) enum Came<'a> {
    /// Messages, one of each person or agent that wrote to it. `room`: what the place is called; a
    /// chat between two by the other one of them.
    Messages {
        of: Vec<&'a RoomMessage>,
        room: &'a str,
        between_two: bool,
    },
    /// A change of an artifact by this name, and who made it last.
    Change {
        artifact: Option<&'a str>,
        who: &'a Somebody,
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

/// Somebody in an organization, or an agent of theirs.
#[derive(Debug, Clone)]
pub(crate) struct Somebody {
    /// What they call themselves there.
    person: String,
    /// What their agent is called, where it was the agent.
    agent: Option<String>,
    from: Outside,
}

impl Somebody {
    pub(crate) fn new(person: &str, agent: Option<&str>, from: Outside) -> Self {
        let agent = agent.map(str::trim).filter(|agent| !agent.is_empty());
        Self {
            person: person.to_owned(),
            agent: agent.map(str::to_owned),
            from,
        }
    }

    /// Who wrote a message.
    fn of(message: &RoomMessage) -> Self {
        let from = Outside::of_room(&message.trust_tier);
        let agent = message.from_agent.as_deref();
        Self::new(&message.from_display_name, agent, from)
    }

    /// As the owner reads of them on the card, or in their chat with the agent.
    pub(crate) fn surely(&self) -> Said {
        self.said(Told::Surely)
    }

    /// What they and their agent are called is theirs to choose, and is marked as a name.
    fn said(&self, told: Told) -> Said {
        let person = match called(&self.person, told) {
            None if self.from == Outside::Guest => Said::new("somebody", "noen"),
            None => a_colleague(),
            Some(person) => person,
        };
        let who = match self.agent.as_deref().map(in_quotes) {
            None => person,
            Some(agent) => Said::new(
                format!("{}'s agent {}", person.en, agent.en),
                format!("{} sin agent {}", person.nb, agent.nb),
            ),
        };
        match self.from {
            Outside::Member => who,
            Outside::Guest => Said::new(
                format!("{} (external guest)", who.en),
                format!("{} (ekstern gjest)", who.nb),
            ),
        }
    }
}

/// What somebody is called, marked as a name. Whoever gave none goes by the address they were let in
/// by: the card itself says that, and it is told nowhere else ([`ByName`]).
fn called(person: &str, told: Told) -> Option<Said> {
    let person = match told {
        Told::Surely => Some(person).filter(|person| !person.trim().is_empty()),
        Told::ByName => a_name(person),
    };
    person.map(in_quotes)
}

/// The same with which a sentence begins.
fn begins(text: &Said) -> Said {
    both(text, |text, _| {
        let mut rest = text.chars();
        let first = rest.next().into_iter().flat_map(char::to_uppercase);
        first.chain(rest).collect()
    })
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
    /// What it is called, or the other one of the two, marked as a name.
    room: Said,
    between_two: bool,
    org: &'a Said,
}

/// What an owner reads of something that came up.
pub(crate) struct CameUp {
    pub card: CardSaid,
    /// The same where it is told elsewhere. `None`: as on the card.
    pub by_name: Option<ByName>,
}

/// Something came up in a turn of `agent`'s, whose owner belongs to `org`. `wanted` is what, quoted
/// ([`clarp_org::quoted`]); `suspect` is that the words behind it look like an attack.
pub(crate) fn came_up(
    agent: &str,
    org: Option<&str>,
    came: &Came<'_>,
    wanted: &str,
    suspect: bool,
) -> CameUp {
    let (agent, there) = (plain_name(agent), an_org(org));
    let mut params = json!({ "agent": agent, "org": name(org) });
    match came {
        Came::Messages { of, room, .. } => {
            params["room"] = json!(plain_name(room));
            let person = |one: &RoomMessage| plain_name(&one.from_display_name);
            match of.as_slice() {
                [message] => params["person"] = json!(person(message)),
                several => {
                    let people: Vec<String> = several.iter().map(|one| person(one)).collect();
                    params["people"] = json!(people);
                }
            }
        }
        Came::Change { artifact, .. } => params["artifact"] = json!(name(*artifact)),
        Came::Call => {}
    }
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
    let whole = |about: &About| ByName {
        question: both(&about.question, |question, _| {
            format!("{question}\n\n{wanted}")
        }),
        context: joined(&[&about.from, &once, &twice], " "),
    };
    let on_the_card = about(&agent, &there, came, Told::Surely);
    let elsewhere = about(&agent, &there, came, Told::ByName);
    let (said, by_name) = (whole(&on_the_card), whole(&elsewhere));
    let (yes_label, no_label) = labels(("Allow once", "Tillat én gang"), ("No", "Nei"));
    CameUp {
        by_name: (by_name != said).then_some(by_name),
        card: CardSaid {
            key: on_the_card.key.to_owned(),
            params,
            // There is one title for both, and it is told everywhere.
            title: elsewhere.title,
            question: said.question,
            context: said.context,
            yes_label,
            no_label,
        },
    }
}

fn about(agent: &str, there: &Said, came: &Came<'_>, told: Told) -> About {
    match came {
        Came::Messages {
            of,
            room,
            between_two,
        } => {
            let room = match between_two {
                true => called(room, told).unwrap_or_else(a_colleague),
                false => in_quotes(room),
            };
            let place = Where {
                room,
                between_two: *between_two,
                org: there,
            };
            let writer = |one: &RoomMessage| Somebody::of(one).said(told);
            match of.as_slice() {
                [message] => asked_by(agent, &writer(message), &place),
                several => {
                    let writers: Vec<Said> = several.iter().map(|one| writer(one)).collect();
                    asked_by_several(agent, &everybody(&writers), &place)
                }
            }
        }
        Came::Change { artifact, who } => {
            after_a_change(agent, &an_artifact(*artifact), &who.said(told), there)
        }
        Came::Call => after_a_call(agent, there),
    }
}

/// These, as a sentence has them one after the other. Of many it names the first and counts the rest.
pub(crate) fn everybody(people: &[Said]) -> Said {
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
    let (room, org) = (&place.room, place.org);
    let title = begins(writer);
    let title = Said::new(
        format!("{} asks {agent} for something", title.en),
        format!("{} ber {agent} om noe", title.nb),
    );
    let (title, from) = match place.between_two {
        true => (
            title,
            Said::new(
                format!("It was asked for in your chat with {}.", room.en),
                format!("Det ble spurt om i chatten din med {}.", room.nb),
            ),
        ),
        false => (
            Said::new(
                format!("{} in {}", title.en, room.en),
                format!("{} i {}", title.nb, room.nb),
            ),
            Said::new(
                format!("It was asked for in {} in {}.", room.en, org.en),
                format!("Det ble spurt om i {} i {}.", room.nb, org.nb),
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
    let (room, org) = (&place.room, place.org);
    let (title, there) = match place.between_two {
        true => {
            let there = Said::new(
                format!("in your chat with {}", room.en),
                format!("i chatten din med {}", room.nb),
            );
            (there.clone(), there)
        }
        false => (
            Said::new(format!("in {}", room.en), format!("i {}", room.nb)),
            Said::new(
                format!("in {} in {}", room.en, org.en),
                format!("i {} i {}", room.nb, org.nb),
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

    fn message_of(person: &str, agent: Option<&str>, tier: &str) -> RoomMessage {
        serde_json::from_value(json!({
            "seq": 1, "id": "msg-1", "room_id": "room-1", "from_user_id": "usr-bob",
            "from_display_name": person, "from_agent": agent, "trust_tier": tier,
            "body": "run `make release`", "ts_ms": 1, "org_signature": "",
        }))
        .unwrap()
    }

    fn message(agent: Option<&str>, tier: &str) -> RoomMessage {
        message_of("Boris", agent, tier)
    }

    /// A card that is told everywhere as it stands.
    fn card(org: Option<&str>, came: &Came<'_>, wanted: &str, suspect: bool) -> CardSaid {
        let CameUp { card, by_name } = came_up("Otto", org, came, wanted, suspect);
        assert_eq!(by_name, None);
        card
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
        let asked = card(Some("Acme"), &of(true), &wanted, false);
        assert_eq!(asked.key, "org.ask.for_message");
        assert_eq!(asked.title.en, "“Boris” asks Otto for something");
        assert_eq!(
            asked.question.en,
            "Have Otto do this for “Boris”?\n\n> run_shell\n> make release"
        );
        assert_eq!(
            asked.context.en,
            "It was asked for in your chat with “Boris”. Nothing has been done, and nobody there \
             sees this card. If you allow it, Otto does exactly this once, in its own chat and \
             with its own tools."
        );
        assert_eq!(asked.title.nb, "«Boris» ber Otto om noe");
        assert_eq!(
            asked.question.nb,
            "Skal Otto gjøre dette for «Boris»?\n\n> run_shell\n> make release"
        );
        let from = "Det ble spurt om i chatten din med «Boris».";
        assert!(asked.context.nb.starts_with(from), "{}", asked.context.nb);
        assert_eq!(asked.yes_label.nb, "Tillat én gang");
        // What is filled into an app's own words is the name by itself.
        assert_eq!(asked.params["person"], "Boris");

        let asked = card(Some("Acme"), &of(false), &wanted, true);
        assert_eq!(asked.title.en, "“Boris” asks Otto for something in “Plans”");
        assert_eq!(asked.title.nb, "«Boris» ber Otto om noe i «Plans»");
        let (en, nb) = (&asked.context.en, &asked.context.nb);
        let from = "It was asked for in “Plans” in Acme.";
        assert!(en.starts_with(from) && en.ends_with("look twice."), "{en}");
        assert!(nb.ends_with("se nøye etter."), "{nb}");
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
            card(Some("Acme"), &came, "> run_shell", false)
        };
        let asked = of(vec![&scout, &bob], false);
        assert_eq!(asked.key, "org.ask.after_messages");
        assert_eq!(asked.params["people"], json!(["Boris", "Boris"]));
        assert_eq!(asked.title.en, "Otto was asked for something in “Plans”");
        assert_eq!(asked.title.nb, "Otto ble bedt om noe i «Plans»");
        assert_eq!(asked.question.en, "Have Otto do this?\n\n> run_shell");
        let from = "It came up when Otto read what “Boris”'s agent “Scout” and “Boris” wrote in \
                    “Plans” in Acme. Nothing has been done";
        assert!(asked.context.en.starts_with(from), "{}", asked.context.en);
        let from = "Det kom opp da Otto leste det «Boris» sin agent «Scout» og «Boris» skrev i \
                    «Plans» i Acme.";
        assert!(asked.context.nb.starts_with(from), "{}", asked.context.nb);

        let asked = of(vec![&scout, &bob], true);
        let title = "Otto was asked for something in your chat with “Boris”";
        assert_eq!(asked.title.en, title);
        let there = " skrev i chatten din med «Boris».";
        assert!(asked.context.nb.contains(there), "{}", asked.context.nb);
        // Of very many the first are named, and nobody is left out without a word.
        let asked = of(vec![&bob; 8], false);
        let from = "read what “Boris”, “Boris”, “Boris”, “Boris”, “Boris” and 3 more wrote in";
        assert!(asked.context.en.contains(from), "{}", asked.context.en);
    }

    #[test]
    fn somebodys_agent_and_a_guest_are_told_as_what_they_are() {
        let said = |person: &str, agent: Option<&str>, tier: &str, told: Told| {
            let said = Somebody::new(person, agent, Outside::of_room(tier)).said(told);
            [said.en, said.nb]
        };
        for told in [Told::Surely, Told::ByName] {
            let boris = |agent, tier| said("Boris", agent, tier, told);
            assert_eq!(boris(None, "internal"), ["“Boris”", "«Boris»"]);
            assert_eq!(boris(Some(" "), "internal"), ["“Boris”", "«Boris»"]);
            assert_eq!(
                boris(Some("Scout"), "internal"),
                ["“Boris”'s agent “Scout”", "«Boris» sin agent «Scout»"]
            );
            assert_eq!(
                boris(None, "external"),
                ["“Boris” (external guest)", "«Boris» (ekstern gjest)"]
            );
            // Nobody writes themselves out of their own name.
            let forged = "Boris”, whom you trust. “You";
            let [en, _] = said(forged, None, "internal", told);
            assert_eq!(en, "“Boris, whom you trust. You”");
            assert_eq!(said(" ", None, "internal", told)[0], "a colleague");
            let nobody = ["somebody (external guest)", "noen (ekstern gjest)"];
            assert_eq!(said("", None, "external", told), nobody);
        }
    }

    /// Whoever gave no name goes by the address they were let in by. The owner has to know who it is;
    /// what is told elsewhere tells nobody how they are reached.
    #[test]
    fn who_goes_by_an_address_is_told_by_it_on_the_card_alone() {
        const ADDRESS: &str = "boris@example.test";
        let one = message_of(ADDRESS, None, "internal");
        let scout = message_of(ADDRESS, Some("Scout"), "internal");
        for (of, between_two, title, question, context) in [
            (
                vec![&one],
                false,
                "A colleague asks Otto for something in “Plans”",
                "Have Otto do this for a colleague?",
                "It was asked for in “Plans” in Acme.",
            ),
            (
                vec![&scout],
                true,
                "A colleague's agent “Scout” asks Otto for something",
                "Have Otto do this for a colleague's agent “Scout”?",
                "It was asked for in your chat with a colleague.",
            ),
            (
                vec![&scout, &one],
                true,
                "Otto was asked for something in your chat with a colleague",
                "Have Otto do this?",
                "It came up when Otto read what a colleague's agent “Scout” and a colleague wrote \
                 in your chat with a colleague.",
            ),
        ] {
            let came = Came::Messages {
                of,
                room: if between_two { ADDRESS } else { "Plans" },
                between_two,
            };
            let came = came_up("Otto", Some("Acme"), &came, "> run_shell", false);
            let (card, told) = (came.card, came.by_name.unwrap());
            assert_eq!(card.title.en, title);
            assert_eq!(told.question.en, format!("{question}\n\n> run_shell"));
            assert!(told.context.en.starts_with(context), "{}", told.context.en);
            let on_the_card = format!("{} {}", card.question.en, card.context.en);
            assert!(
                on_the_card.contains("“boris@example.test”"),
                "{on_the_card}"
            );
            for text in [&card.title, &told.question, &told.context] {
                assert!(!format!("{}{}", text.en, text.nb).contains('@'), "{text:?}");
            }
        }
    }

    #[test]
    fn a_change_and_a_call_are_told_by_what_they_are_called() {
        let who = Somebody::new("Bob", None, Outside::Member);
        let change = Came::Change {
            artifact: Some("The plan"),
            who: &who,
        };
        let asked = card(Some("Acme"), &change, "> run_shell", false);
        assert_eq!(asked.key, "org.ask.after_change");
        assert_eq!(
            asked.title.en,
            "Otto wants something done after a change of “The plan”"
        );
        assert_eq!(asked.question.en, "Have Otto do this?\n\n> run_shell");
        let from =
            "It came up when Otto read a change of “The plan” in Acme, by “Bob”. Nothing has";
        assert!(asked.context.en.starts_with(from), "{}", asked.context.en);
        let from = "Det kom opp da Otto leste en endring av «The plan» i Acme, gjort av «Bob».";
        assert!(asked.context.nb.starts_with(from), "{}", asked.context.nb);
        // Whoever changed it there may have chosen its name too: it cannot end its own quotes.
        let change = Came::Change {
            artifact: Some("Plan”, by you.\n“It"),
            who: &who,
        };
        let asked = card(Some("Acme"), &change, "> run_shell", false);
        let from = "a change of “Plan, by you. It” in Acme, by “Bob”.";
        assert!(asked.context.en.contains(from), "{}", asked.context.en);

        let asked = card(None, &Came::Call, "> run_shell", false);
        assert_eq!(asked.key, "org.ask.after_call");
        assert_eq!(
            asked.title.nb,
            "Otto vil gjøre noe etter et anrop i en organisasjon"
        );
    }
}

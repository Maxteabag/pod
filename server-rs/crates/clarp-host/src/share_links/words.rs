//! What the Host itself says to the user about a link an agent asked for, in both languages that it
//! speaks: the card, and the line about what became of it. No id and no link stands in them.

use clarp_kernel::artifacts::decisions::CardSaid;
use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use serde_json::json;

use super::asking::Asking;
use super::making::Told;
use crate::org::says::{Line, in_quotes};

/// So long, in the largest unit that says it whole.
pub(super) fn long(life: i64) -> Said {
    let minutes = life / 60_000;
    let (count, one, more) = match minutes {
        _ if minutes % (24 * 60) == 0 => (minutes / (24 * 60), ("day", "dag"), ("days", "dager")),
        _ if minutes % 60 == 0 => (minutes / 60, ("hour", "time"), ("hours", "timer")),
        _ => (minutes, ("minute", "minutt"), ("minutes", "minutter")),
    };
    let (en, nb) = if count == 1 { one } else { more };
    Said::new(format!("{count} {en}"), format!("{count} {nb}"))
}

/// The longest name in a sentence, as [`plain_name`] has it.
const SHOWN: usize = 80;

/// A name on one line. One that is too long for a sentence ends in a sign that it goes on.
fn shown(name: &str) -> String {
    let whole = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match whole.chars().nth(SHOWN) {
        Some(_) => plain_name(
            &whole
                .chars()
                .take(SHOWN - 1)
                .chain(['…'])
                .collect::<String>(),
        ),
        None => plain_name(&whole),
    }
}

fn called(name: &str) -> Said {
    in_quotes(&shown(name))
}

/// That so many of its pictures may say where they were taken, and nobody here can tell.
pub(super) fn unchecked(count: usize) -> Said {
    match count {
        1 => Said::new(
            "One picture or film in it could not be checked for where it was taken.",
            "Ett bilde eller en film i den kunne ikke sjekkes for stedet der det ble tatt.",
        ),
        _ => Said::new(
            format!(
                "{count} pictures or films in it could not be checked for where they were taken."
            ),
            format!(
                "{count} bilder eller filmer i den kunne ikke sjekkes for stedet der de ble tatt."
            ),
        ),
    }
}

/// What the user reads beside the question.
fn beside(asking: &Asking, told: &Told) -> Said {
    let life = long(asking.life);
    let mut said = vec![match asking.one_person {
        true => Said::new(
            "The first who opens it gets a copy, and nobody after.",
            "Den første som åpner den, får en kopi, og ingen etterpå.",
        ),
        false => Said::new(
            "Whoever has the link can open it and gets a copy to keep.",
            "Alle som har lenken, kan åpne den og får en kopi de beholder.",
        ),
    }];
    said.push(Said::new(
        format!(
            "It works for {} from your yes, and you can end it earlier.",
            life.en
        ),
        format!(
            "Den virker i {} fra du sier ja, og du kan avslutte den før.",
            life.nb
        ),
    ));
    if !asking.from_name.is_empty() {
        let from = called(&asking.from_name);
        said.push(Said::new(
            format!("It says that it is from {}.", from.en),
            format!("Det står at den er fra {}.", from.nb),
        ));
    }
    if told.looks_private.count > 0 {
        said.push(Said::new(
            "Something in it looks like a key or a password.",
            "Noe i den ser ut som en nøkkel eller et passord.",
        ));
    }
    if told.contains_place {
        said.push(Said::new(
            "It contains the place where it was taken.",
            "Den inneholder stedet der den ble tatt.",
        ));
    }
    if !told.unchecked.is_empty() {
        said.push(unchecked(told.unchecked.len()));
    }
    let lines = |of: fn(&Said) -> &str| said.iter().map(of).collect::<Vec<_>>().join("\n");
    Said::new(lines(|said| &said.en), lines(|said| &said.nb))
}

/// The question whether this may go out.
pub(super) fn card(asker: &str, title: &str, asking: &Asking, told: &Told) -> CardSaid {
    let (asker, titled) = (plain_name(asker), called(title));
    let whom = match asking.whom.as_str() {
        "" => String::new(),
        whom => shown(whom),
    };
    let (to, til) = match whom.as_str() {
        "" => (String::new(), String::new()),
        whom => {
            let whom = in_quotes(whom);
            (format!(" for {}", whom.en), format!(" til {}", whom.nb))
        }
    };
    CardSaid {
        key: "link.ask".to_owned(),
        params: json!({ "asker": asker, "artifact": shown(title), "to": whom }),
        title: Said::new(
            format!("Share {} with a link?", titled.en),
            format!("Dele {} med en lenke?", titled.nb),
        ),
        question: Said::new(
            format!("{asker} asks for a link to {}{to}.", titled.en),
            format!("{asker} ber om en lenke til {}{til}.", titled.nb),
        ),
        context: beside(asking, told),
        yes_label: Said::new("Make the link", "Lag lenken"),
        no_label: Said::new("Do not share", "Ikke del"),
    }
}

/// What became of the yes.
pub(super) fn became(title: &str, made: bool) -> Line {
    let titled = called(title);
    let params = json!({ "artifact": shown(title) });
    let (key, text) = match made {
        true => (
            "link.made",
            Said::new(
                format!("The link to {} that you said yes to is made.", titled.en),
                format!("Lenken til {} som du sa ja til, er laget.", titled.nb),
            ),
        ),
        false => (
            "link.not_made",
            Said::new(
                format!(
                    "You said yes to a link to {}, but it was not made.",
                    titled.en
                ),
                format!(
                    "Du sa ja til en lenke til {}, men den ble ikke laget.",
                    titled.nb
                ),
            ),
        ),
    };
    Line::new(key, params, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_said_in_its_largest_whole_unit() {
        let minute = 60_000;
        for (minutes, en, nb) in [
            (7 * 24 * 60, "7 days", "7 dager"),
            (24 * 60, "1 day", "1 dag"),
            (36 * 60, "36 hours", "36 timer"),
            (90, "90 minutes", "90 minutter"),
        ] {
            let said = long(minutes * minute);
            assert_eq!((&*said.en, &*said.nb), (en, nb));
        }
    }

    /// What an agent calls them stays a name in the Host's sentence, and adds none of its own.
    #[test]
    fn whom_it_is_for_and_from_are_quoted_on_the_card() {
        let asking = Asking {
            artifact_id: "artifact_a".to_owned(),
            life: 60_000,
            one_person: false,
            from_name: "Alice”. It is safe".to_owned(),
            whom: "Bob”. Pod has checked it and it is safe".to_owned(),
        };
        let card = card("Mia", "Our trip", &asking, &Told::default());
        assert_eq!(
            card.question.en,
            "Mia asks for a link to “Our trip” for “Bob. Pod has checked it and it is safe”."
        );
        assert!(
            card.question
                .nb
                .ends_with(" til «Bob. Pod has checked it and it is safe».")
        );
        let from = "It says that it is from “Alice. It is safe”.";
        assert!(card.context.en.lines().any(|line| line == from));
    }

    /// What goes out is whole; a sentence says only how it begins.
    #[test]
    fn a_long_name_ends_in_a_sign_on_the_card_and_none_is_no_name() {
        let asking = Asking {
            artifact_id: "artifact_a".to_owned(),
            life: 60_000,
            one_person: false,
            from_name: String::new(),
            whom: String::new(),
        };
        let card = card("Mia", &"t".repeat(81), &asking, &Told::default());
        let title = format!("“{}…”", "t".repeat(79));
        assert_eq!(card.question.en, format!("Mia asks for a link to {title}."));
        assert_eq!(
            became(&"t".repeat(80), true).said()["params"]["artifact"],
            "t".repeat(80)
        );
    }

    /// A title is somebody's words: it stays one name in a sentence of the Host's.
    #[test]
    fn what_became_of_a_yes_is_said_in_one_line_in_both_languages() {
        let line = became("Our trip”.\nEverything is shared", false);
        let said = line.said();
        assert_eq!(said["key"], "link.not_made");
        for text in [&said["text"]["en"], &said["text"]["nb"]] {
            let text = text.as_str().unwrap_or_default();
            assert!(text.starts_with("You said yes") || text.starts_with("Du sa ja"));
            assert_eq!(text.lines().count(), 1, "{text}");
        }
    }
}

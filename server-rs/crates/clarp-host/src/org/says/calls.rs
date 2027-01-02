//! What the owner is asked and told about what is left of a call of theirs.

use clarp_kernel::artifacts::decisions::CardSaid;
use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use clarp_privacy::policy::CallPart;
use serde_json::json;

use super::asked::labels;
use super::{a_colleague, a_name, in_quotes, name, when};

/// What of the call it is.
fn what(part: CallPart) -> Said {
    match part {
        CallPart::Recording => Said::new("the recording", "opptaket"),
        CallPart::Text => Said::new("the transcript", "transkripsjonen"),
    }
}

/// Having it deleted, as it stands in a sentence. `with`: what the other one of the two is called.
pub(super) fn deleting(part: CallPart, with: &str) -> Said {
    let (what, other) = (what(part), a_name(with).map_or_else(a_colleague, in_quotes));
    Said::new(
        format!("{} of your call with {}", what.en, other.en),
        format!("{} av samtalen din med {}", what.nb, other.nb),
    )
}

/// An agent would have the recording of a call, or its text, be deleted.
pub(crate) fn deletes_of_a_call(asker: &str, part: CallPart, with: &str, at_ms: i64) -> CardSaid {
    let (asker, it, at) = (plain_name(asker), deleting(part, with), when(at_ms));
    let (key, context) = match part {
        CallPart::Recording => (
            "org.ask.delete_recording",
            Said::new(
                "It goes for both of you. A transcript stays, and so does a copy that somebody has \
                 downloaded.",
                "Det blir borte for dere begge. En transkripsjon blir værende, og det gjør også en \
                 kopi som noen har lastet ned.",
            ),
        ),
        CallPart::Text => (
            "org.ask.delete_transcript",
            Said::new(
                "It goes for both of you, with its earlier versions. The recording stays for as \
                 long as it is kept.",
                "Den blir borte for dere begge, med de tidligere versjonene. Opptaket blir værende \
                 så lenge det oppbevares.",
            ),
        ),
    };
    let (yes_label, no_label) = labels(("Delete", "Slett"), ("Keep", "Behold"));
    CardSaid {
        key: key.to_owned(),
        params: json!({ "asker": asker, "person": name(a_name(with)), "at": at }),
        title: Said::new(format!("Delete {}?", it.en), format!("Slette {}?", it.nb)),
        question: Said::new(
            format!("{asker} asks to delete {} ({at}).", it.en),
            format!("{asker} ber om å slette {} ({at}).", it.nb),
        ),
        context,
        yes_label,
        no_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_says_which_call_it_is_and_what_stays_of_it() {
        let card = deletes_of_a_call("Otto", CallPart::Recording, "Bob", 1_767_830_400_000);
        assert_eq!(
            card.title.en,
            "Delete the recording of your call with “Bob”?"
        );
        assert!(
            card.question
                .nb
                .starts_with("Otto ber om å slette opptaket av samtalen din med «Bob» (2026-01-0"),
            "{}",
            card.question.nb
        );
        assert!(card.context.en.contains("A transcript stays"));
        // Somebody who gave no name is not told by how they are reached.
        let card = deletes_of_a_call("Otto", CallPart::Text, "bob@example.test", 0);
        assert!(!format!("{card:?}").contains("bob@example.test"));
        assert!(
            card.title.nb.ends_with("med en kollega?"),
            "{}",
            card.title.nb
        );
    }
}

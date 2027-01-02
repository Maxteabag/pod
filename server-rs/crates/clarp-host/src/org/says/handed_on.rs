//! The card on which an owner is asked whether what came to them by a link may go on to an
//! organization.

use clarp_kernel::artifacts::decisions::{ByName, CardSaid};
use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use serde_json::json;

use super::asked::{Readers, Told, joined, labels};
use super::{a_name, an_artifact, an_org, in_quotes, name};

/// What an agent would hand on, and to whom.
pub(crate) struct HandedOn<'a> {
    pub asker: &'a str,
    pub artifact: &'a str,
    /// What whoever sent it calls themselves. Empty: they do not say.
    pub from: &'a str,
    pub org: Option<&'a str>,
    pub readers: Readers<'a>,
}

impl HandedOn<'_> {
    pub(crate) fn card(&self) -> CardSaid {
        let (plan, there) = (an_artifact(Some(self.artifact)), an_org(self.org));
        let (yes_label, no_label) =
            labels(("Share it", "Del den"), ("Do not share it", "Ikke del den"));
        CardSaid {
            key: "org.ask.share".to_owned(),
            params: json!({
                "asker": plain_name(self.asker),
                "artifact": name(Some(self.artifact)),
                "org": name(self.org),
                "from": name(a_name(self.from)),
            }),
            title: Said::new(
                format!("Share {} with {}?", plan.en, there.en),
                format!("Dele {} med {}?", plan.nb, there.nb),
            ),
            question: self.question(Told::Surely),
            context: Self::beside(self.from),
            yes_label,
            no_label,
        }
    }

    /// The same where it is told elsewhere: with everybody in it by name alone.
    pub(crate) fn by_name(&self) -> ByName {
        ByName {
            question: self.question(Told::ByName),
            context: Self::beside(a_name(self.from).unwrap_or_default()),
        }
    }

    fn question(&self, told: Told) -> Said {
        let (plan, there) = (an_artifact(Some(self.artifact)), an_org(self.org));
        let (asker, readers) = (plain_name(self.asker), self.readers.said(&there, told));
        Said::new(
            format!(
                "{asker} asks to share {} with {}, for: {}.",
                plan.en, there.en, readers.en
            ),
            format!(
                "{asker} ber om å dele {} med {}, for: {}.",
                plan.nb, there.nb, readers.nb
            ),
        )
    }

    /// Whose it is, as far as anybody here knows, and what a yes cannot take back.
    fn beside(from: &str) -> Said {
        let came = match from.trim() {
            "" => Said::new("It came to you by a link.", "Den kom til deg med en lenke."),
            from => {
                let from = in_quotes(from);
                Said::new(
                    format!(
                        "It came to you by a link, and says that it is from {}.",
                        from.en
                    ),
                    format!(
                        "Den kom til deg med en lenke, og det står at den er fra {}.",
                        from.nb
                    ),
                )
            }
        };
        let later = Said::new(
            "You can end it later, but what somebody has read, saved or quoted by then cannot be \
             taken back.",
            "Du kan slutte å dele den senere, men det noen har lest, lagret eller sitert innen da, \
             kan ikke tas tilbake.",
        );
        joined(&[&came, &later], " ")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::super::{People, Person};
    use super::*;

    /// What is asked about the plan, for these readers.
    fn asks<'a>(from: &'a str, readers: Readers<'a>) -> HandedOn<'a> {
        HandedOn {
            asker: "Otto",
            artifact: "Plan",
            from,
            org: Some("Acme"),
            readers,
        }
    }

    #[test]
    fn it_says_for_whom_it_is_to_be_and_from_whom_it_came() {
        let sharing = json!({ "scope": "org", "scope_role": "edit" });
        let people = People::new();
        let readers = Readers {
            sharing: &sharing,
            people: &people,
        };
        let card = asks("Carol", readers).card();
        assert_eq!(
            [&card.title.en, &card.question.en, &card.context.en],
            [
                "Share “Plan” with Acme?",
                "Otto asks to share “Plan” with Acme, for: everybody in Acme (can read and change \
                 it).",
                "It came to you by a link, and says that it is from “Carol”. You can end it later, \
                 but what somebody has read, saved or quoted by then cannot be taken back.",
            ]
        );
        assert_eq!(
            [&card.title.nb, &card.question.nb, &card.context.nb],
            [
                "Dele «Plan» med Acme?",
                "Otto ber om å dele «Plan» med Acme, for: alle i Acme (kan lese og endre).",
                "Den kom til deg med en lenke, og det står at den er fra «Carol». Du kan slutte å \
                 dele den senere, men det noen har lest, lagret eller sitert innen da, kan ikke \
                 tas tilbake.",
            ]
        );
        assert_eq!(
            card.params,
            json!({ "asker": "Otto", "artifact": "Plan", "org": "Acme", "from": "Carol" })
        );
    }

    /// The card alone says how somebody is reached: not what is told elsewhere, and not what an
    /// app fills into words of its own.
    #[test]
    fn an_address_stands_on_the_card_alone() {
        let sharing = json!({
            "scope": "private",
            "members": [{ "user_id": "usr-bob", "role": "view" }],
        });
        let bob = Person {
            name: Some("Bob".to_owned()),
            address: Some("bob@example.test".to_owned()),
            namesake: false,
        };
        let people = People::from([("usr-bob".to_owned(), bob)]);
        let readers = Readers {
            sharing: &sharing,
            people: &people,
        };
        let asks = asks("carol@example.test", readers);
        let card = asks.card();
        assert!(
            card.question
                .en
                .ends_with("for: “Bob” bob@example.test (can read it)."),
            "{card:?}"
        );
        assert!(card.context.en.contains("“carol@example.test”"), "{card:?}");
        assert_eq!(card.params["from"], "");
        let told = asks.by_name();
        assert!(
            told.question.en.ends_with("for: “Bob” (can read it)."),
            "{told:?}"
        );
        assert!(
            told.context.en.starts_with("It came to you by a link. You"),
            "{told:?}"
        );
    }
}

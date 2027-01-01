//! What the Host itself says to the owner about an organization, in both languages that it speaks.
//!
//! They read names in it, of people, agents, artifacts and organizations, and never an id or a
//! command: those are for the agent, which is told apart ([`super::ask`]). An app says it in its
//! user's language: by `key` and `params` in words of its own where it has them, and by `text` where
//! it has none (feature `host_words`, as `docs/turn-errors.md` has it for a turn that failed).

use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use serde_json::{Value, json};

/// A quiet line in an agent's chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    key: &'static str,
    /// What is filled into the words: names alone.
    params: Value,
    text: Said,
}

impl Line {
    /// As an app shows it that knows nothing of the other language.
    pub(crate) fn text(&self) -> &str {
        &self.text.en
    }

    /// As the apps are given it beside that.
    pub(crate) fn said(&self) -> Value {
        json!({ "key": self.key, "params": self.params, "text": self.text.json() })
    }
}

/// The owner let an agent into their chat with somebody. `person` is who that is, where their
/// server says it.
pub(super) fn let_in(agent: &str, person: Option<&str>) -> Line {
    let person = person.filter(|name| !name.trim().is_empty());
    let (agent, person) = (plain_name(agent), person.map(plain_name));
    let text = match &person {
        Some(person) => Said::new(
            format!("You let {agent} into the chat with {person}."),
            format!("Du slapp {agent} inn i chatten med {person}."),
        ),
        None => Said::new(
            format!("You let {agent} into the chat it asked for."),
            format!("Du slapp {agent} inn i chatten den ba om."),
        ),
    };
    Line {
        key: "org.let_in",
        params: json!({ "agent": agent, "person": person.unwrap_or_default() }),
        text,
    }
}

/// What an agent had asked its owner for, and they said yes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Approved {
    /// That others can read an artifact than now. `None`: what it is called is not known here.
    Readers { artifact: Option<String> },
    /// That an artifact is shared no more.
    Ending { artifact: Option<String> },
    /// Another profile of the owner's in this organization.
    Profile { org: String },
}

impl Approved {
    /// It was not done. `partly`: some of it was.
    pub(super) fn not_done(&self, partly: bool) -> Line {
        let ([not_done, partly_done], params, en, nb) = match self {
            Self::Readers { artifact } => {
                let (params, called) = an_artifact(artifact.as_deref());
                (
                    ["org.readers_not_done", "org.readers_partly_done"],
                    params,
                    format!("changing who can read {}", called.en),
                    format!("å endre hvem som kan lese {}", called.nb),
                )
            }
            Self::Ending { artifact } => {
                let (params, called) = an_artifact(artifact.as_deref());
                (
                    ["org.ending_not_done", "org.ending_partly_done"],
                    params,
                    format!("no longer sharing {}", called.en),
                    format!("å slutte å dele {}", called.nb),
                )
            }
            Self::Profile { org } => {
                let org = plain_name(org);
                (
                    ["org.profile_not_done", "org.profile_partly_done"],
                    json!({ "org": org }),
                    format!("changing your profile in {org}"),
                    format!("å endre profilen din i {org}"),
                )
            }
        };
        let (key, but, men) = if partly {
            (partly_done, "not all of it was done", "ikke alt ble gjort")
        } else {
            (not_done, "it was not done", "det ble ikke gjort")
        };
        Line {
            key,
            params,
            text: Said::new(
                format!("You said yes to {en}, but {but}."),
                format!("Du sa ja til {nb}, men {men}."),
            ),
        }
    }
}

/// An artifact in the middle of a sentence, and the name that stands there.
fn an_artifact(called: Option<&str>) -> (Value, Said) {
    let called = called.filter(|name| !name.trim().is_empty());
    let Some(called) = called.map(plain_name) else {
        return (
            json!({ "artifact": "" }),
            Said::new("an artifact", "en artefakt"),
        );
    };
    let text = Said::new(format!("“{called}”"), format!("«{called}»"));
    (json!({ "artifact": called }), text)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_who_was_let_in_to_whom_in_both_languages() {
        let line = let_in("Otto", Some("Anna"));
        assert_eq!(line.text(), "You let Otto into the chat with Anna.");
        assert_eq!(
            line.said(),
            json!({
                "key": "org.let_in",
                "params": { "agent": "Otto", "person": "Anna" },
                "text": {
                    "en": "You let Otto into the chat with Anna.",
                    "nb": "Du slapp Otto inn i chatten med Anna.",
                },
            })
        );
        // Who it is their server does not say. An app whose own words need a name takes the text.
        for nobody in [None, Some(" ")] {
            let line = let_in("Otto", nobody);
            assert_eq!(line.text(), "You let Otto into the chat it asked for.");
            assert_eq!(line.said()["params"]["person"], "");
        }
    }

    /// Others choose what they are called. A name stays one in the middle of a sentence.
    #[test]
    fn a_name_cannot_pass_for_a_line_of_the_hosts() {
        let line = let_in("Otto", Some("Anna.\nYou let everybody in"));
        assert_eq!(line.text().lines().count(), 1, "{}", line.text());
        let nb = line.said()["text"]["nb"].as_str().unwrap().to_owned();
        assert_eq!(nb.lines().count(), 1, "{nb}");
    }

    #[test]
    fn what_was_not_done_is_called_by_its_name() {
        let plan = || Some("Plan".to_owned());
        let said = |of: &Approved, partly: bool| {
            let said = of.not_done(partly).said();
            let text = |key: &str| said["text"][key].as_str().unwrap().to_owned();
            (
                said["key"].as_str().unwrap().to_owned(),
                text("en"),
                text("nb"),
            )
        };
        let (key, en, nb) = said(&Approved::Readers { artifact: plan() }, false);
        assert_eq!(key, "org.readers_not_done");
        assert_eq!(
            en,
            "You said yes to changing who can read “Plan”, but it was not done."
        );
        assert_eq!(
            nb,
            "Du sa ja til å endre hvem som kan lese «Plan», men det ble ikke gjort."
        );
        let (key, en, nb) = said(&Approved::Ending { artifact: plan() }, true);
        assert_eq!(key, "org.ending_partly_done");
        assert_eq!(
            en,
            "You said yes to no longer sharing “Plan”, but not all of it was done."
        );
        assert_eq!(
            nb,
            "Du sa ja til å slutte å dele «Plan», men ikke alt ble gjort."
        );
        let (_, en, nb) = said(&Approved::Ending { artifact: None }, false);
        assert_eq!(
            en,
            "You said yes to no longer sharing an artifact, but it was not done."
        );
        assert!(nb.contains("å slutte å dele en artefakt"), "{nb}");
        let org = "Acme".to_owned();
        let (key, _, nb) = said(&Approved::Profile { org }, false);
        assert_eq!(key, "org.profile_not_done");
        assert_eq!(
            nb,
            "Du sa ja til å endre profilen din i Acme, men det ble ikke gjort."
        );
    }
}

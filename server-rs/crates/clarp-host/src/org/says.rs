//! What the Host itself says to the owner, most of it about an organization, in both languages that
//! it speaks.
//!
//! They read names in it, of people, agents, artifacts and organizations, and never an id or a
//! command: those are for the agent, which is told apart. An app says it in its user's language: by
//! `key` and `params` in words of its own where it has them, and by the texts where it has none
//! (feature `host_words`, as `docs/turn-errors.md` has it for a turn that failed).

mod asked;
mod belonging;
mod calls;
mod from_there;
mod handed_on;
mod settings;

use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use clarp_privacy::policy::{Belonging, CallPart};
use serde_json::{Value, json};

use super::rooms::End;

pub(crate) use asked::{
    People, Person, Pictured, Place, Profile, Readers, alike, changes_profile, changes_readers,
    changes_readers_by_name, does_without, ends_sharing, moves, named, reads, removes,
};
pub(crate) use belonging::{invites, joins, leaves};
pub(crate) use calls::deletes_of_a_call;
pub(crate) use from_there::{Came, CameUp, LOOK_TWICE, Somebody, came_up, everybody};
pub(crate) use handed_on::HandedOn;
pub(crate) use settings::{
    NotPosted, changes_settings, room_not_posted, subscription_not_finished,
};

/// A name as it is filled in. Empty: it is not known here.
fn name(called: Option<&str>) -> String {
    let called = called.filter(|name| !name.trim().is_empty());
    called.map(plain_name).unwrap_or_default()
}

/// The same made of a text in either language. `words` is told which of the two it is: the second.
fn both(text: &Said, words: impl Fn(&str, bool) -> String) -> Said {
    Said::new(words(&text.en, false), words(&text.nb, true))
}

/// The same without the marks that the Host puts around what others wrote.
fn unquoted(text: &str) -> String {
    let is_mark = |ch: &char| matches!(ch, '“' | '”' | '„' | '«' | '»');
    text.chars().filter(|ch| !is_mark(ch)).collect()
}

/// A name that others chose, where the Host's own words stand: marked as one, and not to be ended
/// from inside.
pub(crate) fn in_quotes(called: &str) -> Said {
    let called = unquoted(&plain_name(called));
    Said::new(format!("“{called}”"), format!("«{called}»"))
}

/// When something was, by this computer's clock. It is read the same in both languages.
pub(crate) fn when(at_ms: i64) -> String {
    let at = jiff::Timestamp::from_millisecond(at_ms).unwrap_or_default();
    let at = at.to_zoned(jiff::tz::TimeZone::system());
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

/// What somebody calls themselves, where it is a name: whoever gave none goes by the address they
/// were let in by.
fn a_name(called: &str) -> Option<&str> {
    Some(called).filter(|called| !called.contains('@') && !called.trim().is_empty())
}

/// Somebody whose name is not told.
fn a_colleague() -> Said {
    Said::new("a colleague", "en kollega")
}

/// An artifact in the middle of a sentence.
fn an_artifact(called: Option<&str>) -> Said {
    match name(called).as_str() {
        "" => Said::new("an artifact", "en artefakt"),
        called => in_quotes(called),
    }
}

/// An organization in the middle of a sentence.
fn an_org(called: Option<&str>) -> Said {
    match name(called).as_str() {
        "" => Said::new("an organization", "en organisasjon"),
        called => Said::new(called, called),
    }
}

/// A quiet line in an agent's chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    key: &'static str,
    /// What is filled into the words: names alone.
    params: Value,
    text: Said,
}

impl Line {
    /// `params` are names alone, and no text holds an id or a command.
    pub(crate) fn new(key: &'static str, params: Value, text: Said) -> Self {
        Self { key, params, text }
    }

    /// As an app shows it that knows nothing of the other language.
    pub(crate) fn text(&self) -> &str {
        &self.text.en
    }

    /// As the apps are given it beside that.
    pub(crate) fn said(&self) -> Value {
        json!({ "key": self.key, "params": self.params, "text": self.text.json() })
    }
}

/// What an agent still asked its owner when it was put away, by what each of its cards is called.
pub(crate) fn asked_no_more(questions: &[Said]) -> Line {
    let whole = |text: &str| {
        let text = unquoted(text);
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let called = |question: &Said| Said::new(whole(&question.en), whole(&question.nb));
    let questions: Vec<Said> = questions.iter().map(called).collect();
    let marked =
        |question: &Said| Said::new(format!("“{}”", question.en), format!("«{}»", question.nb));
    let marked: Vec<Said> = questions.iter().map(marked).collect();
    let all = asked::joined(&marked.iter().collect::<Vec<_>>(), ", ");
    let asked: Vec<&str> = questions
        .iter()
        .map(|question| question.en.as_str())
        .collect();
    Line {
        key: "agent.asked_no_more",
        params: json!({ "questions": asked }),
        text: Said::new(
            format!("Withdrawn when this agent was archived: {}", all.en),
            format!("Trukket tilbake da agenten ble arkivert: {}", all.nb),
        ),
    }
}

/// The owner let an agent into their chat with somebody. `person` is who that is, where their
/// server says it.
pub(super) fn let_in(agent: &str, person: Option<&str>) -> Line {
    about_a_chat("org.let_in", (agent, person), |agent, chat| {
        Said::new(
            format!("You let {agent} into {}.", chat.en),
            format!("Du slapp {agent} inn i {}.", chat.nb),
        )
    })
}

/// An agent does not come into the chat it asked its owner for, and how that came.
pub(super) fn not_let_in(agent: &str, person: Option<&str>, how: End) -> Line {
    let key = match how {
        End::Refused => "org.not_let_in",
        End::Gone => "org.request_gone",
    };
    about_a_chat(key, (agent, person), |agent, chat| match how {
        End::Refused => Said::new(
            format!("You did not let {agent} into {}.", chat.en),
            format!("Du slapp ikke {agent} inn i {}.", chat.nb),
        ),
        End::Gone => Said::new(
            format!("{agent} no longer asks to come into {}.", chat.en),
            format!("{agent} ber ikke lenger om å komme inn i {}.", chat.nb),
        ),
    })
}

/// Something about an agent and a chat of its owner's with this person.
fn about_a_chat(
    key: &'static str,
    (agent, person): (&str, Option<&str>),
    words: impl Fn(&str, &Said) -> Said,
) -> Line {
    let (agent, person) = (plain_name(agent), name(person));
    let chat = match person.as_str() {
        "" => Said::new("the chat it asked for", "chatten den ba om"),
        person => {
            let person = in_quotes(person);
            Said::new(
                format!("the chat with {}", person.en),
                format!("chatten med {}", person.nb),
            )
        }
    };
    Line {
        key,
        text: words(&agent, &chat),
        params: json!({ "agent": agent, "person": person }),
    }
}

/// What an agent had asked its owner for, and they said yes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Approved {
    /// That others can read an artifact than now. `None`: what it is called is not known here.
    Readers { artifact: Option<String> },
    /// That an artifact is shared with this organization.
    Sharing {
        artifact: Option<String>,
        org: Option<String>,
    },
    /// That an artifact is shared no more.
    Ending { artifact: Option<String> },
    /// Another profile of the owner's in this organization.
    Profile { org: Option<String> },
    /// That an agent works for somebody else.
    Move { agent: String, to: Place },
    /// That this of a call with somebody is there no more.
    OfACall { part: CallPart, with: String },
    /// That this computer joins an organization or leaves it, or that somebody is invited there.
    /// `org`: what it is called, where that is known here.
    Belonging {
        what: Belonging,
        org: Option<String>,
    },
    /// A change of the owner's settings for this organization on this Host.
    Settings { org: Option<String> },
}

impl Approved {
    /// It is done, as the owner reads it in the agent's chat. `None`: they see that elsewhere.
    pub(super) fn done(&self) -> Option<Line> {
        let Self::Belonging { what, org } = self else {
            return None;
        };
        let there = an_org(org.as_deref());
        let (key, text) = match what {
            Belonging::Join { .. } => (
                "org.joined",
                Said::new(
                    format!("This computer belongs to {} now.", there.en),
                    format!("Denne datamaskinen er med i {} nå.", there.nb),
                ),
            ),
            Belonging::Leave { .. } => (
                "org.left",
                Said::new(
                    format!("This computer has left {}.", there.en),
                    format!("Denne datamaskinen har gått ut av {}.", there.nb),
                ),
            ),
            Belonging::Invite { asked, .. } => {
                let who = asked["email"].as_str().unwrap_or_default();
                (
                    "org.invited",
                    Said::new(
                        format!("{who} is invited to {}.", there.en),
                        format!("{who} er invitert til {}.", there.nb),
                    ),
                )
            }
        };
        let params = json!({ "org": name(org.as_deref()) });
        Some(Line { key, params, text })
    }

    /// It was not done. `partly`: some of it was.
    pub(super) fn not_done(&self, partly: bool) -> Line {
        let (keys, params, what) = match self {
            Self::Readers { artifact } => {
                let called = an_artifact(artifact.as_deref());
                (
                    ["org.readers_not_done", "org.readers_partly_done"],
                    json!({ "artifact": name(artifact.as_deref()) }),
                    Said::new(
                        format!("changing who can read {}", called.en),
                        format!("å endre hvem som kan lese {}", called.nb),
                    ),
                )
            }
            Self::Sharing { artifact, org } => {
                let (called, there) = (an_artifact(artifact.as_deref()), an_org(org.as_deref()));
                (
                    ["org.sharing_not_done", "org.sharing_partly_done"],
                    json!({ "artifact": name(artifact.as_deref()), "org": name(org.as_deref()) }),
                    Said::new(
                        format!("sharing {} with {}", called.en, there.en),
                        format!("å dele {} med {}", called.nb, there.nb),
                    ),
                )
            }
            Self::Ending { artifact } => {
                let called = an_artifact(artifact.as_deref());
                (
                    ["org.ending_not_done", "org.ending_partly_done"],
                    json!({ "artifact": name(artifact.as_deref()) }),
                    Said::new(
                        format!("no longer sharing {}", called.en),
                        format!("å slutte å dele {}", called.nb),
                    ),
                )
            }
            Self::Profile { org } => {
                let there = an_org(org.as_deref());
                (
                    ["org.profile_not_done", "org.profile_partly_done"],
                    json!({ "org": name(org.as_deref()) }),
                    Said::new(
                        format!("changing your profile in {}", there.en),
                        format!("å endre profilen din i {}", there.nb),
                    ),
                )
            }
            Self::Move { agent, to } => {
                let (agent, works) = (plain_name(agent), to.said());
                (
                    ["org.move_not_done", "org.move_partly_done"],
                    json!({ "agent": agent, "to": to.name() }),
                    Said::new(
                        format!("having {agent} work {}", works.en),
                        format!("å la {agent} arbeide {}", works.nb),
                    ),
                )
            }
            Self::OfACall { part, with } => {
                let it = calls::deleting(*part, with);
                (
                    ["org.call_not_done", "org.call_not_done"],
                    json!({ "person": name(a_name(with)) }),
                    Said::new(format!("deleting {}", it.en), format!("å slette {}", it.nb)),
                )
            }
            Self::Belonging { what, org } => {
                let there = an_org(org.as_deref());
                let (key, said) = match what {
                    Belonging::Join { url, .. } => {
                        let place = super::belonging::place(url);
                        let en = format!("joining the organization at {place}");
                        let nb = format!("å bli med i organisasjonen på {place}");
                        ("org.join_not_done", Said::new(en, nb))
                    }
                    Belonging::Leave { .. } => {
                        let en = format!("leaving {}", there.en);
                        let nb = format!("å gå ut av {}", there.nb);
                        ("org.leave_not_done", Said::new(en, nb))
                    }
                    Belonging::Invite { .. } => {
                        let en = format!("inviting somebody to {}", there.en);
                        let nb = format!("å invitere noen til {}", there.nb);
                        ("org.invite_not_done", Said::new(en, nb))
                    }
                };
                ([key, key], json!({ "org": name(org.as_deref()) }), said)
            }
            Self::Settings { org } => {
                let there = an_org(org.as_deref());
                (
                    ["org.settings_not_done", "org.settings_partly_done"],
                    json!({ "org": name(org.as_deref()) }),
                    Said::new(
                        format!("changing your settings for {}", there.en),
                        format!("å endre innstillingene dine for {}", there.nb),
                    ),
                )
            }
        };
        let [not_done, partly_done] = keys;
        let (key, but, men) = if partly {
            (partly_done, "not all of it was done", "ikke alt ble gjort")
        } else {
            (not_done, "it was not done", "det ble ikke gjort")
        };
        Line {
            key,
            params,
            text: Said::new(
                format!("You said yes to {}, but {but}.", what.en),
                format!("Du sa ja til {}, men {men}.", what.nb),
            ),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_who_was_let_in_to_whom_in_both_languages() {
        let line = let_in("Otto", Some("Anna"));
        assert_eq!(line.text(), "You let Otto into the chat with “Anna”.");
        assert_eq!(
            line.said(),
            json!({
                "key": "org.let_in",
                "params": { "agent": "Otto", "person": "Anna" },
                "text": {
                    "en": "You let Otto into the chat with “Anna”.",
                    "nb": "Du slapp Otto inn i chatten med «Anna».",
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

    #[test]
    fn a_line_says_who_was_not_let_in_and_how_that_came() {
        for (how, key, en, nb) in [
            (
                End::Refused,
                "org.not_let_in",
                "You did not let Otto into the chat with “Anna”.",
                "Du slapp ikke Otto inn i chatten med «Anna».",
            ),
            (
                End::Gone,
                "org.request_gone",
                "Otto no longer asks to come into the chat with “Anna”.",
                "Otto ber ikke lenger om å komme inn i chatten med «Anna».",
            ),
        ] {
            let said = json!({
                "key": key,
                "params": { "agent": "Otto", "person": "Anna" },
                "text": { "en": en, "nb": nb },
            });
            assert_eq!(not_let_in("Otto", Some("Anna"), how).said(), said);
            let line = not_let_in("Otto", None, how);
            assert!(line.text().contains("the chat it asked for"), "{line:?}");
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
        let sharing = Approved::Sharing {
            artifact: plan(),
            org: Some("Acme".to_owned()),
        };
        let (key, en, nb) = said(&sharing, false);
        assert_eq!(key, "org.sharing_not_done");
        assert_eq!(
            en,
            "You said yes to sharing “Plan” with Acme, but it was not done."
        );
        assert_eq!(
            nb,
            "Du sa ja til å dele «Plan» med Acme, men det ble ikke gjort."
        );
        let (_, en, nb) = said(&Approved::Ending { artifact: None }, false);
        assert_eq!(
            en,
            "You said yes to no longer sharing an artifact, but it was not done."
        );
        assert!(nb.contains("å slutte å dele en artefakt"), "{nb}");
        let org = Some("Acme".to_owned());
        let (key, _, nb) = said(&Approved::Profile { org: org.clone() }, false);
        assert_eq!(key, "org.profile_not_done");
        assert_eq!(
            nb,
            "Du sa ja til å endre profilen din i Acme, men det ble ikke gjort."
        );
        let out = Approved::Move {
            agent: "Otto".to_owned(),
            to: Place::Yours,
        };
        let (key, en, nb) = said(&out, false);
        assert_eq!(key, "org.move_not_done");
        assert_eq!(
            en,
            "You said yes to having Otto work for you alone, but it was not done."
        );
        assert_eq!(
            nb,
            "Du sa ja til å la Otto arbeide bare for deg, men det ble ikke gjort."
        );
        let into = Approved::Move {
            agent: "Otto".to_owned(),
            to: Place::Org(org),
        };
        let (key, en, _) = said(&into, true);
        assert_eq!(key, "org.move_partly_done");
        assert_eq!(
            en,
            "You said yes to having Otto work for Acme, but not all of it was done."
        );
    }
}

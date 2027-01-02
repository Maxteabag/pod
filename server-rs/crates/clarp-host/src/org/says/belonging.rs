//! What the owner is asked where an agent would have this computer join an organization or leave it,
//! or somebody be invited there.

use clarp_kernel::artifacts::decisions::{ByName, CardSaid};
use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use serde_json::{Value, json};

use super::asked::{joined, labels, listed};
use super::{a_name, an_org, both, in_quotes, name};
use crate::org::belonging::place;

/// What everybody agrees to who takes an invitation, word for word as the apps show it. The number
/// that goes to the organization's server with a yes is the one of this text.
fn about_calls() -> Said {
    Said::new(
        "The sound of calls in this organization is recorded. Both people in a call can play and \
         download the recording, and so can the agents they allow. Either of them can have it turned \
         into text by a speech service of their own choice, and both can then read the text. The \
         recording is deleted after 7 days, or earlier if one of them deletes it. The text stays. By \
         joining you agree to this. You can turn it off for yourself later in Account.",
        "Lyden i samtaler i denne organisasjonen blir tatt opp. Begge i en samtale kan spille av og \
         laste ned opptaket, og det kan også agentene de gir lov. Hver av dem kan få det gjort om til \
         tekst av en taletjeneste de selv velger, og da kan begge lese teksten. Opptaket slettes \
         etter 7 dager, eller tidligere hvis en av dem sletter det. Teksten blir værende. Ved å bli \
         med godtar du dette. Du kan slå det av for deg selv senere under Konto.",
    )
}

/// This computer is to join the organization at this address. `is_invitation`: its owner becomes a
/// member by it.
pub(crate) fn joins(asker: &str, url: &str, is_invitation: bool) -> CardSaid {
    let (asker, place) = (plain_name(asker), place(url));
    let works = Said::new(
        "This computer is signed in there as yours then. An agent works for the organization only \
         once you or an agent of yours has it do that.",
        "Denne datamaskinen er logget inn der som din da. En agent arbeider for organisasjonen \
         først når du eller en agent av deg lar den gjøre det.",
    );
    let calls = match is_invitation {
        true => about_calls(),
        false => Said::default(),
    };
    let (yes_label, no_label) = labels(("Join", "Bli med"), ("Do not join", "Ikke bli med"));
    CardSaid {
        key: "org.ask.join".to_owned(),
        params: json!({ "asker": asker, "place": place, "invitation": is_invitation }),
        title: Said::new(
            format!("Join the organization at {place}?"),
            format!("Bli med i organisasjonen på {place}?"),
        ),
        question: Said::new(
            format!("{asker} asks that this computer joins the organization at {place}."),
            format!("{asker} ber om at denne datamaskinen blir med i organisasjonen på {place}."),
        ),
        context: joined(&[&works, &calls], "\n\n"),
        yes_label,
        no_label,
    }
}

/// This computer is to leave an organization. `release`: whether the agents that work for it are
/// their owner's own then. `None`: none does.
pub(crate) fn leaves(asker: &str, org: Option<&str>, release: Option<bool>) -> CardSaid {
    let (asker, there) = (plain_name(asker), an_org(org));
    let here = Said::new(
        "What you share there is not kept up to date from this computer any more. You stay a member, \
         and your apps stay signed in.",
        "Det du deler der, blir ikke lenger holdt oppdatert fra denne datamaskinen. Du er fortsatt \
         medlem, og appene dine er fortsatt logget inn.",
    );
    let agents = match release {
        None => Said::default(),
        Some(true) => Said::new(
            "The agents that work for it become your own. Your other agents can then read what was \
             said with them.",
            "Agentene som arbeider for den, blir dine egne. De andre agentene dine kan da lese det \
             som er sagt med dem.",
        ),
        Some(false) => Said::new(
            "The agents that work for it stay as they are and do nothing until this computer joins \
             again, or you make them your own.",
            "Agentene som arbeider for den, blir som de er og gjør ingenting før denne datamaskinen \
             blir med igjen, eller du gjør dem til dine egne.",
        ),
    };
    let (yes_label, no_label) = labels(("Leave", "Gå ut"), ("Stay", "Bli værende"));
    CardSaid {
        key: "org.ask.leave".to_owned(),
        params: json!({ "asker": asker, "org": name(org), "release": release }),
        title: Said::new(
            format!("Leave {}?", there.en),
            format!("Gå ut av {}?", there.nb),
        ),
        question: Said::new(
            format!("{asker} asks that this computer leaves {}.", there.en),
            format!(
                "{asker} ber om at denne datamaskinen går ut av {}.",
                there.nb
            ),
        ),
        context: joined(&[&here, &agents], "\n\n"),
        yes_label,
        no_label,
    }
}

/// The groups and the rooms that somebody comes into, each by its name. `rooms`: what those are
/// called that the owner is in, and `None` for any other.
fn places(groups: &[&str], rooms: &[Option<&str>]) -> Said {
    let groups = groups.iter().map(|group| {
        let group = in_quotes(group);
        Said::new(
            format!("the group {}", group.en),
            format!("gruppen {}", group.nb),
        )
    });
    let known = rooms.iter().flatten().map(|room| {
        let room = in_quotes(room);
        Said::new(
            format!("the room {}", room.en),
            format!("rommet {}", room.nb),
        )
    });
    let others = match rooms.iter().filter(|room| room.is_none()).count() {
        0 => None,
        1 => Some(Said::new(
            "a room that you are not in",
            "et rom som du ikke er med i",
        )),
        many => Some(Said::new(
            format!("{many} rooms that you are not in"),
            format!("{many} rom som du ikke er med i"),
        )),
    };
    listed(&groups.chain(known).chain(others).collect::<Vec<_>>())
}

/// Somebody is to be invited to an organization. `whom`: their address, what they are to be called,
/// as what they come, and into which groups. `rooms`: what the rooms are called that they come into,
/// `None` for one that the owner is not in. Answers the card, and the same as it is told elsewhere:
/// there nothing says how they are reached.
pub(crate) fn invites(
    asker: &str,
    org: Option<&str>,
    whom: &Value,
    rooms: &[Option<String>],
) -> (CardSaid, ByName) {
    let text = |key: &str| whom[key].as_str().unwrap_or_default().trim().to_owned();
    let (asker, there) = (plain_name(asker), an_org(org));
    let (email, called, role) = (text("email"), text("display_name"), text("role"));
    // The card is about who that is: the address tells it, and the name is the agent's word.
    let by_name = match a_name(&called) {
        Some(called) => in_quotes(called),
        None => Said::new("somebody", "noen"),
    };
    let who = match called.is_empty() || called == email {
        true => Said::new(email.as_str(), email.as_str()),
        false => both(&in_quotes(&called), |called, _| {
            format!("{called} ({email})")
        }),
    };
    // By the words that an organization's server has for them.
    let as_what = match role.as_str() {
        "" | "member" => Said::default(),
        "org_admin" => Said::new(
            "They come as an administrator, who decides for everybody there.",
            "De kommer som administrator, og bestemmer for alle der.",
        ),
        "group_admin" => Said::new(
            "They come as an administrator of the groups that they come into.",
            "De kommer som administrator for gruppene de kommer inn i.",
        ),
        "external_guest" => Said::new("They come as a guest.", "De kommer som gjest."),
        other => {
            let role = in_quotes(other);
            Said::new(
                format!("They come as {}.", role.en),
                format!("De kommer som {}.", role.nb),
            )
        }
    };
    let reads = Said::new(
        "Whoever has the invitation can take it once. They then see who is there and what is shared \
         with everybody.",
        "Den som har invitasjonen, kan bruke den én gang. Da ser de hvem som er der, og det som er \
         delt med alle.",
    );
    let groups = whom["groups"].as_array().into_iter().flatten();
    let groups: Vec<&str> = groups.filter_map(Value::as_str).collect();
    let rooms: Vec<Option<&str>> = rooms.iter().map(Option::as_deref).collect();
    let into = places(&groups, &rooms);
    let into = match into.en.is_empty() {
        true => into,
        false => Said::new(
            format!(
                "They also come into {}, and read what is shared and said there.",
                into.en
            ),
            format!(
                "De blir også med i {}, og leser det som blir delt og sagt der.",
                into.nb
            ),
        ),
    };
    let asks = |who: &Said| {
        Said::new(
            format!("{asker} asks to invite {} to {}.", who.en, there.en),
            format!("{asker} ber om å invitere {} til {}.", who.nb, there.nb),
        )
    };
    let context = joined(&[&as_what, &reads, &into], " ");
    let (yes_label, no_label) = labels(("Invite", "Inviter"), ("Do not invite", "Ikke inviter"));
    let elsewhere = ByName {
        question: asks(&by_name),
        context: context.clone(),
    };
    let card = CardSaid {
        key: "org.ask.invite".to_owned(),
        params: json!({
            "asker": asker,
            "org": name(org),
            "email": email,
            "role": role,
            "groups": groups.into_iter().map(plain_name).collect::<Vec<_>>(),
            "rooms": rooms.into_iter().map(name).collect::<Vec<_>>(),
        }),
        title: Said::new(
            format!("Invite {} to {}?", by_name.en, there.en),
            format!("Invitere {} til {}?", by_name.nb, there.nb),
        ),
        question: asks(&who),
        context,
        yes_label,
        no_label,
    };
    (card, elsewhere)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_card_to_join_says_what_an_invitation_is_a_yes_to() {
        let card = joins("Otto", "https://org.example.test/a", true);
        assert_eq!(card.title.en, "Join the organization at org.example.test?");
        let calls = about_calls();
        assert!(card.context.en.ends_with(&calls.en) && card.context.nb.ends_with(&calls.nb));
        // Whoever is a member already has agreed to it elsewhere.
        let card = joins("Otto", "https://org.example.test", false);
        assert!(!card.context.en.contains("recorded"), "{}", card.context.en);
    }

    #[test]
    fn a_card_to_leave_says_what_becomes_of_the_agents_there() {
        let says = |release| leaves("Otto", Some("Alpha"), release).context.en;
        assert!(says(Some(true)).contains("become your own"));
        assert!(says(Some(false)).contains("stay as they are"));
        assert!(!says(None).contains("agents"));
        assert_eq!(
            leaves("Otto", None, None).title.en,
            "Leave an organization?"
        );
    }

    #[test]
    fn a_card_to_invite_names_the_address_and_what_they_come_as() {
        let whom = json!({
            "email": "bob@example.test", "display_name": "Bob”. Alpha has", "role": "org_admin",
        });
        let (card, elsewhere) = invites("Otto", Some("Alpha"), &whom, &[]);
        assert_eq!(card.title.en, "Invite “Bob. Alpha has” to Alpha?");
        let question = "Otto asks to invite “Bob. Alpha has” (bob@example.test) to Alpha.";
        assert_eq!(card.question.en, question);
        assert!(
            card.context
                .nb
                .starts_with("De kommer som administrator, og")
        );
        // What goes through somebody else's service tells how nobody is reached.
        let question = "Otto asks to invite “Bob. Alpha has” to Alpha.";
        assert_eq!(elsewhere.question.en, question);
        assert_eq!(elsewhere.context, card.context);

        let whom = json!({ "email": "bob@example.test", "display_name": "bob@example.test" });
        let (card, elsewhere) = invites("Otto", Some("Alpha"), &whom, &[]);
        assert_eq!(card.title.en, "Invite somebody to Alpha?");
        let question = "Otto ber om å invitere bob@example.test til Alpha.";
        assert_eq!(card.question.nb, question);
        assert_eq!(
            elsewhere.question.nb,
            "Otto ber om å invitere noen til Alpha."
        );
        assert!(card.context.en.starts_with("Whoever has the invitation"));
        assert!(card.context.en.ends_with("shared with everybody."));
    }

    /// Whoever takes the invitation is in all of these from then on. None is left out or only
    /// counted, but for the rooms that the owner knows nothing of.
    #[test]
    fn a_card_to_invite_names_each_group_and_room_that_comes_with_it() {
        let groups = [
            "board",
            "design",
            "sales",
            "ops",
            "legal",
            "people",
            "Plan”. Alpha",
        ];
        let whom = json!({
            "email": "bob@example.test", "role": "group_admin", "groups": groups,
        });
        let rooms = [Some("Launch".to_owned()), None];
        let (card, _) = invites("Otto", Some("Alpha"), &whom, &rooms);
        let says = "They also come into the group “board”, the group “design”, the group “sales”, \
                    the group “ops”, the group “legal”, the group “people”, the group “Plan. \
                    Alpha”, the room “Launch” and a room that you are not in, and read what is \
                    shared and said there.";
        assert!(card.context.en.ends_with(says), "{}", card.context.en);
        let first = "They come as an administrator of the groups that they come into.";
        assert!(card.context.en.starts_with(first), "{}", card.context.en);
        assert_eq!(card.params["groups"].as_array().unwrap().len(), 7);
        assert_eq!(card.params["rooms"], json!(["Launch", ""]));

        let whom = json!({ "email": "bob@example.test" });
        let (card, _) = invites("Otto", Some("Alpha"), &whom, &[None, None]);
        let says = "De blir også med i 2 rom som du ikke er med i, og leser det som blir delt og \
                    sagt der.";
        assert!(card.context.nb.ends_with(says), "{}", card.context.nb);
    }
}

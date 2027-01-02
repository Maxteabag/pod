//! The cards on which an owner is asked something about an organization, for an agent or because of
//! what others there want.
//!
//! The owner reads who asks for what, and what comes of a yes, by name. What the agent hears of the
//! same with the answer is made where it is asked, by the ids ([`ForAgent`]).
//!
//! [`ForAgent`]: clarp_kernel::artifacts::decisions::ForAgent

use std::collections::BTreeMap;

use clarp_kernel::artifacts::decisions::{ByName, CardSaid};
use clarp_kernel::turn_error::Said;
use clarp_org::{plain_name, quoted};
use serde_json::{Value, json};

use super::{a_colleague, a_name, an_artifact, an_org, both, in_quotes, name};
use crate::edge::App;

/// Whom an agent works for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// Its owner alone.
    Yours,
    /// An organization. `None`: what it is called is not known here.
    Org(Option<String>),
}

impl Place {
    pub(crate) fn of(app: &App, org_id: Option<&str>) -> Self {
        org_id.map_or(Self::Yours, |org_id| Self::Org(app.org.called(org_id)))
    }

    pub(super) fn name(&self) -> String {
        match self {
            Self::Yours => String::new(),
            Self::Org(called) => name(called.as_deref()),
        }
    }

    /// As it stands behind "works".
    pub(super) fn said(&self) -> Said {
        match self {
            Self::Yours => Said::new("for you alone", "bare for deg"),
            Self::Org(called) => {
                let org = an_org(called.as_deref());
                both(&org, |org, _| format!("for {org}"))
            }
        }
    }
}

pub(super) fn labels(yes: (&str, &str), no: (&str, &str)) -> (Said, Said) {
    (Said::new(yes.0, yes.1), Said::new(no.0, no.1))
}

fn yes_or_no() -> (Said, Said) {
    labels(("Yes", "Ja"), ("No", "Nei"))
}

fn change_or_leave() -> (Said, Said) {
    labels(("Change", "Endre"), ("Leave as it is", "La det være"))
}

/// One text after the other, with this between them. What is empty is left out.
pub(super) fn joined(parts: &[&Said], between: &str) -> Said {
    let all = |of: fn(&Said) -> &str| {
        let parts = parts.iter().map(|said| of(said));
        let parts: Vec<&str> = parts.filter(|text| !text.is_empty()).collect();
        parts.join(between)
    };
    Said::new(all(|said| &said.en), all(|said| &said.nb))
}

/// These, as a sentence has them one after the other.
pub(super) fn listed(all: &[Said]) -> Said {
    let (last, before) = match all.split_last() {
        Some((last, [])) => return last.clone(),
        Some(parts) => parts,
        None => return Said::default(),
    };
    let before = joined(&before.iter().collect::<Vec<_>>(), ", ");
    Said::new(
        format!("{} and {}", before.en, last.en),
        format!("{} og {}", before.nb, last.nb),
    )
}

fn only_you() -> Said {
    Said::new(
        "Only your own answer counts: one given on your behalf by an agent is not taken.",
        "Bare ditt eget svar gjelder: et svar som en agent gir for deg, blir ikke tatt imot.",
    )
}

fn for_good() -> Said {
    Said::new(
        "What somebody has read, saved or quoted before cannot be taken back.",
        "Det noen har lest, lagret eller sitert før, kan ikke tas tilbake.",
    )
}

/// An agent is to work for somebody else. `agent` is that one where another asks for it.
pub(crate) fn moves(asker: &str, agent: Option<&str>, from: &Place, to: &Place) -> CardSaid {
    let (asker, agent) = (plain_name(asker), agent.map(plain_name));
    let who = agent.as_ref().unwrap_or(&asker).clone();
    let (now, then) = (from.said(), to.said());
    let question = match &agent {
        None => Said::new(
            format!(
                "{who} asks to work {} from now on. It works {} now.",
                then.en, now.en
            ),
            format!(
                "{who} ber om å arbeide {} fra nå av. Nå arbeider den {}.",
                then.nb, now.nb
            ),
        ),
        Some(agent) => Said::new(
            format!(
                "{asker} asks that {agent} works {} from now on. It works {} now.",
                then.en, now.en
            ),
            format!(
                "{asker} ber om at {agent} arbeider {} fra nå av. Nå arbeider {agent} {}.",
                then.nb, now.nb
            ),
        ),
    };
    let (key, title, read_by) = match to {
        Place::Yours => {
            let out_of = match from.name().as_str() {
                "" => Said::new("its organization", "organisasjonen"),
                org => Said::new(org, org),
            };
            (
                "org.ask.take_out",
                Said::new(
                    format!("Take {who} out of {}?", out_of.en),
                    format!("Ta {who} ut av {}?", out_of.nb),
                ),
                Said::new(
                    "Its conversation goes with it: your other agents can read what it has said \
                     until now.",
                    "Samtalen følger med: de andre agentene dine kan lese det den har sagt til nå.",
                ),
            )
        }
        Place::Org(_) => (
            "org.ask.take_in",
            Said::new(
                format!("Have {who} work {}?", then.en),
                format!("La {who} arbeide {}?", then.nb),
            ),
            Said::new(
                format!(
                    "Its conversation goes with it: the agents that work {} can read what it has \
                     said until now.",
                    then.en
                ),
                format!(
                    "Samtalen følger med: agentene som arbeider {}, kan lese det den har sagt til \
                     nå.",
                    then.nb
                ),
            ),
        ),
    };
    let leaves = match from {
        Place::Yours => Said::default(),
        Place::Org(_) => Said::new("It leaves its chats there.", "Den går ut av chattene der."),
    };
    let (yes_label, no_label) = yes_or_no();
    CardSaid {
        key: key.to_owned(),
        params: json!({ "asker": asker, "agent": who, "from": from.name(), "to": to.name() }),
        title,
        question,
        context: joined(&[&leaves, &read_by, &only_you()], " "),
        yes_label,
        no_label,
    }
}

/// An agent (`reader`) is to read what another (`bound`) says. `org` is whom that one works for,
/// where the reader does not. `runs_on`: the provider that the reader runs on, where the other one
/// is bound to one of its own; empty for this computer's.
pub(crate) fn reads(
    asker: &str,
    (reader, bound): (&str, &str),
    org: Option<&Place>,
    runs_on: Option<&str>,
) -> CardSaid {
    let (asker, reader, bound) = (plain_name(asker), plain_name(reader), plain_name(bound));
    let asks = Said::new(
        format!("{asker} asks that {reader} may read what {bound} says."),
        format!("{asker} ber om at {reader} får lese det {bound} sier."),
    );
    let across = org.map(Place::said).map(|org| {
        Said::new(
            format!(
                "{bound} works {}; {reader} is an agent of your own, and could write to it too.",
                org.en
            ),
            format!(
                "{bound} arbeider {}. {reader} er en av dine egne agenter, og kan da skrive til \
                 den også.",
                org.nb
            ),
        )
    });
    let provider = runs_on.map(|provider| {
        let provider = match provider {
            "" => Said::new("the machine's own provider", "maskinens egen leverandør"),
            named => Said::new(
                format!("the provider {named}"),
                format!("leverandøren {named}"),
            ),
        };
        Said::new(
            format!(
                "{bound} is bound to a model provider of its own; {reader} runs on {}.",
                provider.en
            ),
            format!(
                "{bound} er bundet til en egen modelleverandør. {reader} kjører på {}.",
                provider.nb
            ),
        )
    });
    let yes = Said::new(
        "Yes adds it to the agents that may read this agent's conversation, its messages. It can \
         be taken back with pod-admin agent provider --no-reader.",
        "Ja gjør den til en av agentene som får lese meldingene til denne agenten. Det kan tas \
         tilbake med pod-admin agent provider --no-reader.",
    );
    let (yes_label, no_label) = yes_or_no();
    CardSaid {
        key: "agent.ask.reader".to_owned(),
        params: json!({
            "asker": asker, "reader": reader, "agent": bound,
            "org": org.map(Place::name).unwrap_or_default(),
        }),
        title: Said::new(
            format!("Let {reader} read {bound}'s conversation?"),
            format!("La {reader} lese samtalen til {bound}?"),
        ),
        question: joined(
            &[
                &asks,
                &across.unwrap_or_default(),
                &provider.unwrap_or_default(),
            ],
            " ",
        ),
        context: joined(&[&yes, &only_you()], " "),
        yes_label,
        no_label,
    }
}

/// An artifact is to be shared no more.
pub(crate) fn ends_sharing(asker: &str, artifact: &str, org: Option<&str>) -> CardSaid {
    let asker = plain_name(asker);
    let (plan, there) = (an_artifact(Some(artifact)), an_org(org));
    let (yes_label, no_label) = labels(
        ("Stop sharing", "Slutt å dele"),
        ("Keep sharing", "Fortsett å dele"),
    );
    CardSaid {
        key: "org.ask.end_sharing".to_owned(),
        params: json!({ "asker": asker, "artifact": name(Some(artifact)), "org": name(org) }),
        title: Said::new(
            format!("Stop sharing {}?", plan.en),
            format!("Slutte å dele {}?", plan.nb),
        ),
        question: Said::new(
            format!(
                "{asker} asks that {} is no longer shared with {}.",
                plan.en, there.en
            ),
            format!(
                "{asker} ber om at {} ikke lenger deles med {}.",
                plan.nb, there.nb
            ),
        ),
        context: Said::new(
            format!(
                "Everybody else there loses it at once, and what {} has of it is removed. It stays \
                 on this computer with all of its versions. {}",
                there.en,
                for_good().en
            ),
            format!(
                "Alle andre der mister tilgangen med en gang, og det {} har, blir fjernet. Her på \
                 datamaskinen blir alt liggende, med alle versjoner. {}",
                there.nb,
                for_good().nb
            ),
        ),
        yes_label,
        no_label,
    }
}

/// What an organization still has of an artifact that is shared no more is to be removed there,
/// although not all of it could be saved here.
pub(crate) fn does_without(asker: &str, artifact: &str, org: Option<&str>) -> CardSaid {
    let asker = plain_name(asker);
    let (plan, there) = (an_artifact(Some(artifact)), an_org(org));
    let (yes_label, no_label) = labels(
        ("Remove it there", "Fjern det der"),
        ("Keep trying", "Fortsett å prøve"),
    );
    CardSaid {
        key: "org.ask.do_without".to_owned(),
        params: json!({ "asker": asker, "artifact": name(Some(artifact)), "org": name(org) }),
        title: Said::new(
            format!("Do without what is missing of {}?", plan.en),
            format!("Klare deg uten det som mangler av {}?", plan.nb),
        ),
        question: Said::new(
            format!(
                "{asker} asks that what {} still has of {} is removed there now.",
                there.en, plan.en
            ),
            format!(
                "{asker} ber om at det {} fortsatt har av {}, blir fjernet der nå.",
                there.nb, plan.nb
            ),
        ),
        context: Said::new(
            "Nobody else can read it there any more. Something that others put into it could not \
             be saved here yet, and that is tried again by itself. Once it is removed there, what \
             is not here by then is gone.",
            "Ingen andre kan lese det der lenger. Noe som andre la inn i det, er ikke lagret her \
             ennå, og det prøves igjen automatisk. Når det er fjernet der, er det som ikke er \
             lagret her da, borte.",
        ),
        yes_label,
        no_label,
    }
}

/// An artifact of the owner's that is on no computer of theirs that this one knows of is to be there
/// no more.
pub(crate) fn removes(asker: &str, artifact: &str, org: Option<&str>) -> CardSaid {
    let asker = plain_name(asker);
    let (plan, there) = (an_artifact(Some(artifact)), an_org(org));
    let (yes_label, no_label) = labels(("Remove it", "Fjern den"), ("Keep it", "Behold den"));
    CardSaid {
        key: "org.ask.remove".to_owned(),
        params: json!({ "asker": asker, "artifact": name(Some(artifact)), "org": name(org) }),
        title: Said::new(
            format!("Remove {} from {}?", plan.en, there.en),
            format!("Fjerne {} fra {}?", plan.nb, there.nb),
        ),
        question: Said::new(
            format!(
                "{asker} asks that {} is removed from {}.",
                plan.en, there.en
            ),
            format!(
                "{asker} ber om at {} blir fjernet fra {}.",
                plan.nb, there.nb
            ),
        ),
        context: Said::new(
            format!(
                "It is not on this computer. Everybody who reads it there loses it at once, and \
                 every version of it goes, also what others made of it. {}",
                for_good().en
            ),
            format!(
                "Den ligger ikke på denne datamaskinen. Alle som leser den der, mister den med en \
                 gang, og alle versjoner blir borte, også det andre har gjort med den. {}",
                for_good().nb
            ),
        ),
        yes_label,
        no_label,
    }
}

/// Somebody at an organization, as its server tells of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Person {
    /// What they call themselves there.
    pub name: Option<String>,
    /// The address they were let in by. No two there have the same one, and they cannot change it.
    pub address: Option<String>,
    /// Somebody else there goes by the same name.
    pub namesake: bool,
}

/// A name as it is read: two that are alike tell nobody apart.
pub(crate) fn alike(name: &str) -> String {
    plain_name(name).to_lowercase()
}

/// People at an organization, by their ids there.
pub(crate) type People = BTreeMap<String, Person>;

/// How somebody is told of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Told {
    /// On a card, where the owner has to know for sure who it is.
    Surely,
    /// Elsewhere ([`ByName`]): a name there, and never how somebody is reached.
    ByName,
}

/// Who can read an artifact: how it is kept there, and who they are.
pub(crate) struct Readers<'a> {
    pub sharing: &'a Value,
    pub people: &'a People,
}

/// Whoever is named in a sharing beside the artifact's owner, with what they may do.
pub(crate) fn named(sharing: &Value) -> impl Iterator<Item = (&str, &str)> {
    let all = sharing["members"].as_array().into_iter().flatten();
    all.filter_map(|one| Some((one["user_id"].as_str()?, one["role"].as_str()?)))
        .filter(|(user_id, _)| Some(*user_id) != sharing["owner_user_id"].as_str())
}

impl Readers<'_> {
    /// Somebody as the others there see them, marked as a name: it is theirs to choose, and stands
    /// among the Host's own words. Whoever goes by somebody else's is told apart by what stands
    /// behind it: their address, or their id where no address is known that stands there whole.
    fn person(&self, user_id: &str, told: Told) -> Said {
        let person = self.people.get(user_id);
        if told == Told::ByName {
            let called = person.and_then(|person| self.own_name(person));
            return called.map_or_else(a_colleague, in_quotes);
        }
        let address = person.and_then(|person| person.address.as_deref());
        let sure = address.filter(|address| plain_name(address) == **address);
        let sure = sure.unwrap_or(user_id);
        match person.and_then(|person| person.name.as_deref()) {
            Some(called) => both(&in_quotes(called), |called, _| format!("{called} {sure}")),
            None => Said::new(sure, sure),
        }
    }

    /// What somebody is called, where nobody else goes by it and it is no address.
    fn own_name<'p>(&self, person: &'p Person) -> Option<&'p str> {
        let name = person.name.as_deref().and_then(a_name)?;
        let called = self.people.values().filter_map(|one| one.name.as_deref());
        let same = called.filter(|other| alike(other) == alike(name)).count();
        (same == 1 && !person.namesake).then_some(name)
    }

    /// Everybody who can read it, and what each of them may do.
    pub(super) fn said(&self, org: &Said, told: Told) -> Said {
        let may = |who: &Said, role: &str| match role {
            "edit" => Said::new(
                format!("{} (can read and change it)", who.en),
                format!("{} (kan lese og endre)", who.nb),
            ),
            _ => Said::new(
                format!("{} (can read it)", who.en),
                format!("{} (kan lese)", who.nb),
            ),
        };
        let scope = self.sharing["scope"].as_str().unwrap_or_default();
        let everybody = match scope.strip_prefix("group:").map(plain_name) {
            Some(group) => Some(Said::new(
                format!("everybody in the group {group}"),
                format!("alle i gruppen {group}"),
            )),
            None if scope == "org" => Some(Said::new(
                format!("everybody in {}", org.en),
                format!("alle i {}", org.nb),
            )),
            None => None,
        };
        let role = self.sharing["scope_role"].as_str().unwrap_or_default();
        let mut all: Vec<Said> = everybody.iter().map(|who| may(who, role)).collect();
        all.extend(named(self.sharing).map(|(id, role)| may(&self.person(id, told), role)));
        if all.is_empty() {
            return Said::new("you alone", "bare deg");
        }
        joined(&all.iter().collect::<Vec<_>>(), ", ")
    }
}

/// Other people are to read an artifact, or to do something else with it.
pub(crate) fn changes_readers(
    asker: &str,
    artifact: &str,
    org: Option<&str>,
    (now, next): (&Readers<'_>, &Readers<'_>),
) -> CardSaid {
    let asker = plain_name(asker);
    let (plan, there) = (an_artifact(Some(artifact)), an_org(org));
    let (question, context) = for_others(&asker, (&plan, &there), (now, next), Told::Surely);
    let (yes_label, no_label) = change_or_leave();
    CardSaid {
        key: "org.ask.change_readers".to_owned(),
        params: json!({ "asker": asker, "artifact": name(Some(artifact)), "org": name(org) }),
        title: Said::new(
            format!("Change who can read {}?", plan.en),
            format!("Endre hvem som kan lese {}?", plan.nb),
        ),
        question,
        context,
        yes_label,
        no_label,
    }
}

/// The same where it is told elsewhere: with everybody in it by name alone.
pub(crate) fn changes_readers_by_name(
    asker: &str,
    artifact: &str,
    org: Option<&str>,
    readers: (&Readers<'_>, &Readers<'_>),
) -> ByName {
    let (plan, there) = (an_artifact(Some(artifact)), an_org(org));
    let asker = plain_name(asker);
    let (question, context) = for_others(&asker, (&plan, &there), readers, Told::ByName);
    ByName { question, context }
}

/// Whom an agent asks that an artifact is for, and what stands beside that: whom it is for now.
fn for_others(
    asker: &str,
    (plan, there): (&Said, &Said),
    (now, next): (&Readers<'_>, &Readers<'_>),
    told: Told,
) -> (Said, Said) {
    let readers = next.said(there, told);
    let question = Said::new(
        format!(
            "{asker} asks that {} in {} is for: {}.",
            plan.en, there.en, readers.en
        ),
        format!(
            "{asker} ber om at {} i {} skal være for: {}.",
            plan.nb, there.nb, readers.nb
        ),
    );
    let is = now.said(there, told);
    let gone = named(now.sharing)
        .filter(|(id, _)| named(next.sharing).all(|(other, _)| other != *id))
        .map(|(id, _)| now.person(id, told));
    let gone = joined(&gone.collect::<Vec<_>>().iter().collect::<Vec<_>>(), ", ");
    let gone = match gone.en.is_empty() {
        true => Said::default(),
        false => Said::new(
            format!("No longer named: {}.", gone.en),
            format!("Ikke lenger nevnt: {}.", gone.nb),
        ),
    };
    let is = Said::new(
        format!("Now it is for: {}.", is.en),
        format!("Nå er det for: {}.", is.nb),
    );
    let earlier = Said::new(
        "Whoever can read it can read its earlier versions too.",
        "De som kan lese det, kan også lese tidligere versjoner.",
    );
    let context = joined(&[&is, &gone, &joined(&[&earlier, &for_good()], " ")], "\n");
    (question, context)
}

/// What the owner's picture at an organization becomes.
pub(crate) enum Pictured {
    /// One that the asking agent shows them in its chat.
    New,
    Removed,
}

/// What the others in an organization see of the owner, and would see after a yes. What does not
/// change is left out.
#[derive(Default)]
pub(crate) struct Profile<'a> {
    pub display_name: Option<(&'a str, &'a str)>,
    pub bio: Option<(&'a str, &'a str)>,
    /// Whether there is one now, and what it becomes.
    pub picture: Option<(bool, Pictured)>,
}

/// The owner's profile at an organization is to change.
pub(crate) fn changes_profile(asker: &str, org: Option<&str>, profile: &Profile<'_>) -> CardSaid {
    let (asker, there) = (plain_name(asker), an_org(org));
    let mut lines: Vec<Said> = Vec::new();
    if let Some((now, next)) = profile.display_name {
        let (now, next) = (plain_name(now), plain_name(next));
        lines.push(Said::new(
            format!("Your name there now: {now}"),
            format!("Navnet ditt der nå: {now}"),
        ));
        lines.push(Said::new(
            format!("Your name after a yes: {next}"),
            format!("Navnet ditt etter et ja: {next}"),
        ));
    }
    if let Some((now, next)) = profile.bio {
        let words = |bio: &str| match bio {
            "" => Said::new("> (nothing)", "> (ingenting)"),
            bio => Said::new(quoted(bio), quoted(bio)),
        };
        let (now, next) = (words(now), words(next));
        lines.push(Said::new(
            format!("What you say of yourself now:\n{}", now.en),
            format!("Det du sier om deg selv nå:\n{}", now.nb),
        ));
        lines.push(Said::new(
            format!("What you say of yourself after a yes:\n{}", next.en),
            format!("Det du sier om deg selv etter et ja:\n{}", next.nb),
        ));
    }
    if let Some((there, next)) = &profile.picture {
        lines.push(match there {
            true => Said::new("Your picture there now: one", "Bildet ditt der nå: ett"),
            false => Said::new(
                "Your picture there now: none",
                "Bildet ditt der nå: ikke noe",
            ),
        });
        lines.push(match next {
            Pictured::Removed => Said::new(
                "Your picture after a yes: none",
                "Bildet ditt etter et ja: ikke noe",
            ),
            Pictured::New => Said::new(
                format!(
                    "Your picture after a yes: the new one that {asker} is to show you in this \
                     chat. It is in the gallery of {asker}, too."
                ),
                format!(
                    "Bildet ditt etter et ja: det nye som {asker} skal vise deg i denne chatten. \
                     Det ligger i galleriet til {asker} også."
                ),
            ),
        });
    }
    lines.push(Said::new(
        "Everybody in the organization sees this.",
        "Alle i organisasjonen ser dette.",
    ));
    let (yes_label, no_label) = change_or_leave();
    CardSaid {
        key: "org.ask.change_profile".to_owned(),
        params: json!({ "asker": asker, "org": name(org) }),
        title: Said::new(
            format!("Change your profile in {}?", there.en),
            format!("Endre profilen din i {}?", there.nb),
        ),
        question: Said::new(
            format!(
                "{asker} asks to change what the others in {} see of you.",
                there.en
            ),
            format!(
                "{asker} ber om å endre det de andre i {} ser av deg.",
                there.nb
            ),
        ),
        context: joined(&lines.iter().collect::<Vec<_>>(), "\n"),
        yes_label,
        no_label,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

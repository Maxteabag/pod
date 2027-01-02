//! The sheet as it is drawn. Every word on it and every choice it offers is
//! decided here, from what is known of the artifact and of the people around
//! it, and the window only shows it.

use std::collections::HashMap;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, Audience, OrgFailure, OrgMember};
use clarp_core::own_sharing::TakenOut;
use clarp_core::tr;
use clarp_engine::sharing::{Outcome, SharingProblem};

use super::names::told_apart;
use super::{Next, Reach, Sheet, left_out, mark, role_label, suggestions, will_stop};
use crate::org_governance::role_name;
use crate::people::is_called;

// i18n-screen: sharing an artifact

/// So many people are suggested before anything is typed.
const SUGGESTED: usize = 6;

/// What there is to draw.
#[derive(Clone, Copy, Default)]
pub struct Seen<'a> {
    /// What the artifact is called.
    pub title: &'a str,
    /// Where it is shared, or will be. Empty where the person isn't signed in
    /// there.
    pub organization: &'a str,
    /// Everywhere it can be shared, and which of them it is.
    pub places: &'a [String],
    pub place: usize,
    /// The person belongs to more organizations than one.
    pub one_of_several: bool,
    /// Whoever it belongs to, where that is somebody else.
    pub owner: &'a str,
    /// It is for a copy of something from the chat with this person.
    pub copy_with: Option<&'a str>,
    /// The groups the person is in.
    pub groups: &'a [String],
    /// How many there are in the organization, once that is counted.
    pub members: Option<usize>,
    /// It is being asked who can read it, and that takes a while.
    pub reading: bool,
    pub waited: bool,
    pub problem: Option<&'a SharingProblem>,
    /// What the person said is being done.
    pub busy: bool,
    /// None before it is known who can read it.
    pub sheet: Option<&'a Sheet>,
    /// It is somebody else's, as far as is known before that.
    pub looks_only: bool,
    /// What stands in the field, and everybody who is known there: who was
    /// found by it, and those who were added as far as more than their name is
    /// known.
    pub typed: &'a str,
    pub found: &'a [OrgMember],
    /// Those the person talks to, the latest first.
    pub talks: &'a [UserId],
    pub looking: bool,
    pub more: bool,
    pub look_problem: &'a str,
    /// It is on its way to its organization, which doesn't have it yet.
    pub waits: bool,
    /// The person took it back, and its organization, which has it, doesn't
    /// know yet.
    pub ends: bool,
    /// It can be taken back from everybody also while nobody says who that is.
    pub can_end: bool,
    /// What became of the last thing the person did.
    pub told: Option<&'a Note>,
    /// The person wants nobody else to read it, and has not said yes yet.
    pub asks: bool,
    pub taken_out: Option<&'a TakenOut>,
}

/// What the person is told in place of choices, or above them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub trouble: bool,
    /// It can be tried again.
    pub again: bool,
}

/// Somebody who can read it, or will.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    /// None where nobody knows who it is.
    pub user: Option<UserId>,
    pub name: String,
    /// What they can do with it.
    pub said: String,
    /// What the person can make of that. Empty where they can't.
    pub choices: Vec<String>,
    pub choice: usize,
}

/// Somebody who could be added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub user: UserId,
    pub name: String,
    pub note: String,
}

/// Empty is what does not stand there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    /// Where it is shared, where that could be somewhere else.
    pub organization: String,
    /// Everywhere it can be shared, while that is the person's to choose.
    pub places: Vec<String>,
    pub place: usize,
    pub note: Note,
    pub can_add: bool,
    pub people: Vec<Person>,
    pub offered: Vec<Offer>,
    /// In place of somebody to add.
    pub found_note: String,
    pub more: bool,
    /// Who can read it without being added.
    pub audiences: Vec<String>,
    pub audience: usize,
    pub audience_roles: Vec<String>,
    pub audience_role: usize,
    pub widening: String,
    pub earlier: String,
    pub left_out: String,
    /// The button that does it all.
    pub done: String,
    pub ready: bool,
    pub busy: bool,
    /// The button that takes it back from everybody.
    pub stop: String,
    pub question: String,
}

impl Seen<'_> {
    pub fn page(self) -> Page {
        let chooses = self.places.len() > 1;
        let looks_only = self.sheet.map_or(self.looks_only || self.ends, |sheet| self.reach(sheet) == Reach::Nothing);
        let page = Page {
            title: if looks_only {
                // i18n: title of the sheet about an artifact that somebody else shares with you; {} is the artifact's title
                tr!("Who can read “{}”", self.title)
            } else if self.copy_with.is_some() {
                // i18n: title of the sheet where you give others a copy of something from a chat; {} is what it is called
                tr!("Share a copy of “{}”", self.title)
            } else {
                // i18n: title of the sheet where you share an artifact; {} is the artifact's title
                tr!("Share “{}”", self.title)
            },
            organization: if self.one_of_several && !chooses { self.organization.to_owned() } else { String::new() },
            places: if chooses { self.places.to_vec() } else { Vec::new() },
            place: if chooses { self.place } else { 0 },
            note: self.note(),
            busy: self.busy,
            ..Page::default()
        };
        match self.sheet {
            Some(sheet) if self.ends => self.with_choices(&sheet.as_it_is(), page),
            Some(sheet) => self.with_choices(sheet, page),
            None if self.can_end && !self.ends => Page {
                stop: stop(Next::Ask),
                question: if self.asks { self.question(Reach::All) } else { String::new() },
                ..page
            },
            None => page,
        }
    }

    /// What the person can do here. Nothing that they choose would last while
    /// it is being taken back.
    fn reach(self, sheet: &Sheet) -> Reach {
        if self.ends { Reach::Nothing } else { sheet.reach() }
    }

    fn with_choices(self, sheet: &Sheet, page: Page) -> Page {
        let reach = self.reach(sheet);
        let can_add = reach == Reach::All && !self.organization.is_empty();
        let typed = self.typed.trim();
        let asked = can_add && !typed.is_empty();
        // Who is called like somebody else here.
        let called = told_apart(sheet, self.found, self.talks);
        let offered = if can_add { self.offered(sheet, &called) } else { Vec::new() };
        let (audience, role) = sheet.audience();
        let mut audiences = sheet.audiences(self.organization, self.groups);
        if reach == Reach::Nothing {
            audiences.retain(|(one, _)| *one == audience);
        }
        let roles = match (&audience, reach) {
            (Audience::Named | Audience::Room, _) => Vec::new(),
            (_, Reach::Nothing) => vec![role],
            _ => sheet.audience_roles(),
        };
        Page {
            can_add,
            found_note: if can_add { self.found_note(sheet, offered.is_empty()) } else { String::new() },
            more: asked && self.more,
            // What was typed is answered where the people stood.
            people: if asked { Vec::new() } else { self.people(sheet, &called) },
            offered,
            audience: audiences.iter().position(|(one, _)| *one == audience).unwrap_or_default(),
            audiences: audiences.into_iter().map(|(_, label)| label).collect(),
            audience_role: roles.iter().position(|one| *one == role).unwrap_or_default(),
            audience_roles: roles.into_iter().map(role_label).collect(),
            widening: {
                let widening = sheet.widening(self.organization, self.members, self.groups);
                widening.into_iter().chain(sheet.beyond(self.organization, self.groups)).collect::<Vec<_>>().join(" ")
            },
            earlier: match self.copy_with {
                // i18n: sharing a copy of something from a chat, a line that always stands there; {0} is the person you have that chat with, {0} stands there twice
                Some(with) => tr!("The copy has only the newest version. It says that it’s from your chat with {0}, and {0} sees in the chat that you shared it.", named(with)),
                // i18n: sharing an artifact, a line that always stands there: whoever can read it can read what it was before too
                None => tr!("People can see earlier versions."),
            },
            left_out: self.taken_out.and_then(left_out).unwrap_or_default(),
            done: self.done(sheet),
            ready: !self.busy && reach != Reach::Nothing && sheet.done().is_some(),
            stop: sheet.stop(self.waits).filter(|_| reach != Reach::Nothing).map(stop).unwrap_or_default(),
            question: if self.asks { self.question(reach) } else { String::new() },
            ..page
        }
    }

    /// Whoever it belongs to, and everybody who was added.
    fn people(self, sheet: &Sheet, called: &HashMap<UserId, String>) -> Vec<Person> {
        let owner = sheet.now().map_or(Some(sheet.me()), |now| now.owner.as_ref());
        let first = Person {
            user: owner.cloned(),
            name: if owner == Some(sheet.me()) { you() } else { named(self.owner) },
            said: role_label(ArtifactRole::Owner),
            ..Person::default()
        };
        let offers = self.reach(sheet) != Reach::Nothing;
        let readers = sheet.people().into_iter().map(|reader| Person {
            name: if reader.me { you() } else { named(called.get(&reader.user).unwrap_or(&reader.name)) },
            said: role_label(reader.role),
            choice: reader.roles.iter().position(|role| *role == reader.role).unwrap_or_default(),
            // i18n: sharing an artifact, choice beside a person: they can't read it any more
            choices: if offers { reader.roles.into_iter().map(role_label).chain([tr!("Remove")]).collect() } else { Vec::new() },
            user: Some(reader.user),
        });
        std::iter::once(first).chain(readers).collect()
    }

    fn offered(self, sheet: &Sheet, called: &HashMap<UserId, String>) -> Vec<Offer> {
        let some = if self.typed.trim().is_empty() { SUGGESTED } else { usize::MAX };
        let note = |role: &str| match role {
            // i18n: sharing an artifact, beside somebody who could be added and who owns the organization, not the artifact; {} is the organization's name
            "org_owner" => tr!("Owner of {}", self.organization),
            role => role_name(role),
        };
        let name = |member: &OrgMember| called.get(&member.user).unwrap_or(&member.name).clone();
        let offer = |member: &OrgMember| Offer { user: member.user.clone(), name: name(member), note: note(&member.role) };
        suggestions(sheet, self.typed, self.found, self.talks).into_iter().take(some).map(offer).collect()
    }

    fn found_note(self, sheet: &Sheet, nobody: bool) -> String {
        if !self.look_problem.is_empty() {
            return self.look_problem.to_owned();
        }
        let typed = self.typed.trim();
        if typed.is_empty() || !nobody {
            return String::new();
        }
        if self.looking {
            // i18n: sharing an artifact, while people to share it with are being looked up
            return tr!("Looking for people…");
        }
        let there: Vec<_> = sheet.people().into_iter().filter(|reader| is_called(&reader.name, typed)).collect();
        match &there[..] {
            // i18n: sharing an artifact, search for people to add: nobody in the organization has such a name
            [] => tr!("Nobody found"),
            // i18n: sharing an artifact, search for people to add: the only one with such a name was added before; {} is that person
            [only] => tr!("{} can read this already", only.name),
            // i18n: sharing an artifact, search for people to add: everybody with such a name was added before
            _ => tr!("Everybody with this name can read this already"),
        }
    }

    /// Before the last access is taken away.
    fn question(self, reach: Reach) -> String {
        match reach {
            // i18n: sharing an artifact whose owner has left, before an administrator takes the last access away
            Reach::Less => tr!("Nobody can open it then, and you can’t either. What they already saved or read can’t be taken back."),
            // i18n: sharing an artifact, before you stop while its organization is out of reach: what happens to your copy and to what others have
            _ if self.problem == Some(&SharingProblem::Unreachable) => tr!("Your copy stays with you. Others lose access once your organization can be reached. What they already saved or read can’t be taken back."),
            // i18n: sharing an artifact, before you stop: what happens to your copy and to what others have
            _ => tr!("Your copy stays with you. Others lose access now. What they already saved or read can’t be taken back."),
        }
    }

    fn done(self, sheet: &Sheet) -> String {
        match (self.reach(sheet), sheet.is_shared(), self.busy) {
            (Reach::Nothing, ..) => String::new(),
            // i18n: sharing an artifact, the button that lets the chosen people read it (verb)
            (_, false, false) => tr!("button" => "Share"),
            // i18n: sharing an artifact, in place of the button while it is being shared
            (_, false, true) => tr!("Sharing…"),
            // i18n: sharing an artifact that is shared already, the button that applies what was chosen and closes the sheet
            (_, true, false) => tr!("button" => "Done"),
            // i18n: sharing an artifact that is shared already, the same button while what was chosen is sent
            (_, true, true) => tr!("Saving…"),
        }
    }

    fn note(self) -> Note {
        let plain = |text: String| Note { text, ..Note::default() };
        let trouble = |text: String, again: bool| Note { text, trouble: true, again };
        if let Some(told) = self.told {
            return told.clone();
        }
        if self.ends {
            return plain(will_stop());
        }
        if let Some(problem) = self.problem {
            return trouble(why(problem), !matches!(problem, SharingProblem::Closed | SharingProblem::Outdated));
        }
        let Some(sheet) = self.sheet else {
            return match (self.reading, self.waited) {
                // What takes a moment says nothing.
                (true, false) => Note::default(),
                // i18n: sharing an artifact, while it is asked who can read it
                (true, true) => plain(tr!("Loading…")),
                // i18n: sharing an artifact: nobody can be chosen, because the computer that has the artifact works in no organization of yours
                (false, _) => plain(tr!("The computer that keeps this isn’t in an organization you are signed in to.")),
            };
        };
        match sheet.reach() {
            // i18n: sharing an artifact through its computer, while this app isn't signed in to the organization that it is shared in
            Reach::All if self.organization.is_empty() => plain(tr!("Sign in to this organization to add people.")),
            Reach::All if self.waits => plain(will_be_shared(self.organization)),
            Reach::All => Note::default(),
            // i18n: sharing an artifact, to an administrator, where nobody knows who it belonged to
            Reach::Less if self.owner.is_empty() => plain(tr!("Its owner has left. You can take access away, but you can’t give it.")),
            // i18n: sharing an artifact, to an administrator; {} is the person it belonged to, who isn't in the organization any more
            Reach::Less => plain(tr!("{} has left. You can take access away, but you can’t give it.", self.owner)),
            Reach::Nothing => plain(whose(sheet, self.owner)),
        }
    }
}

fn stop(leads_to: Next) -> String {
    match leads_to {
        // i18n: sharing an artifact, button that takes it back before its organization was reached and anybody could read it (verb phrase)
        Next::Stop => tr!("Don’t share"),
        // i18n: sharing an artifact, button that takes it back from everybody (verb phrase)
        _ => tr!("Stop sharing"),
    }
}

/// Why the person has nothing to choose, where somebody else has.
fn whose(sheet: &Sheet, owner: &str) -> String {
    let Some(now) = sheet.now() else { return String::new() };
    if now.audience == Audience::Room {
        // i18n: who can read an artifact that was sent in a chat of two people
        return tr!("This belongs to a chat. Only the people in it can read it.");
    }
    if now.owner.as_ref() == Some(sheet.me()) {
        return String::new();
    }
    if owner.is_empty() {
        // i18n: who can read an artifact that belongs to somebody else
        return tr!("Only its owner can change who can read this.");
    }
    // i18n: sharing an artifact that belongs to somebody else; {} is that person
    tr!("Only {} can change who can read this.", owner)
}

fn you() -> String {
    // i18n: sharing an artifact, yourself in the list of people who can read it
    tr!("artifact" => "You")
}

fn named(name: &str) -> String {
    if name.is_empty() {
        // i18n: sharing an artifact, in place of a person's name that isn't known
        return tr!("Somebody else");
    }
    name.to_owned()
}

fn why(problem: &SharingProblem) -> String {
    match problem {
        SharingProblem::Unreachable => OrgFailure::Unreachable.sentence(),
        // i18n: sharing an artifact: the computer that has it is off or out of reach
        SharingProblem::Away => tr!("The computer that keeps this didn’t answer."),
        SharingProblem::Outrun(_) => outrun(),
        // i18n: a shared artifact, access to it ended or it was deleted
        SharingProblem::Closed => tr!("This isn’t shared with you any more."),
        // i18n: sharing an artifact in an organization whose software is too old for it
        SharingProblem::Outdated => tr!("Your organization needs an update before you can share this with people you choose."),
        // i18n: a copy of something from a chat was to be shared, and there is a newer version than the one you looked at
        SharingProblem::Newer => tr!("There is a newer version, so this wasn’t shared. Look at it first."),
        SharingProblem::Said(said) => said.clone(),
    }
}

/// What the person is told of what they did. Trouble leaves what they chose
/// where it is.
pub fn told(outcome: &Outcome, organization: &str) -> Note {
    let trouble = |text: String| Note { text, trouble: true, again: false };
    let text = match outcome {
        Outcome::Shared(shared) if shared.waits => will_be_shared(organization),
        Outcome::Shared(shared) => match &shared.sharing {
            Some(now) => mark(organization, now, "").map_or_else(nobody_else, |mark| mark.label),
            None => super::somewhere(organization),
        },
        Outcome::Stopped => nobody_else(),
        Outcome::WillStop => will_stop(),
        // i18n: after you took an artifact back that was still on its way to the people you shared it with
        Outcome::Unsent => tr!("This won’t be shared."),
        Outcome::Outrun => return trouble(outrun()),
        Outcome::Failed(problem) => return trouble(why(problem)),
    };
    Note { text, ..Note::default() }
}

fn outrun() -> String {
    // i18n: sharing an artifact: what you chose was not done, and you can look at it again
    tr!("Who can read this was changed at the same time. What you chose is still here.")
}

fn will_be_shared(organization: &str) -> String {
    if organization.is_empty() {
        // i18n: after sharing an artifact while its organization is out of reach
        return tr!("This will be shared when the organization can be reached.");
    }
    // i18n: after sharing an artifact while its organization is out of reach; {} is the organization's name
    tr!("This will be shared when {} can be reached.", organization)
}

fn nobody_else() -> String {
    // i18n: after you stopped sharing an artifact
    tr!("Nobody else can read this any more.")
}

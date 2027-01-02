//! What is said of the versions an artifact had: the rows of the list, the
//! line over the one that is looked at, and what came of bringing one back.
//! It is the same for what one's own computer keeps and for what an
//! organization does.

use chrono::{DateTime, TimeZone};
use clarp_core::org_client::OrgFailure;
use clarp_core::versions::{Author, Version, VersionPage};
use clarp_core::{time_format, tr};
use clarp_engine::history::{HistoryProblem, Outcome};

pub mod clash;
pub mod reading;
pub mod wording;

// i18n-screen: artifact versions

/// What a version's picture stands for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Unknown,
    Person,
    Agent,
}

/// Who made a version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Maker {
    pub name: String,
    /// Whose agent it is.
    pub whose: String,
    pub kind: Kind,
}

pub fn maker(author: &Author) -> Maker {
    match author {
        // i18n: list of an artifact's versions: the person at this computer made it
        Author::Me => Maker { name: tr!("version" => "You"), kind: Kind::Person, ..Maker::default() },
        Author::Member(name) => Maker { name: name.clone(), kind: Kind::Person, ..Maker::default() },
        Author::Agent { name, owner } => {
            let whose = match owner.as_deref().map(str::trim) {
                // i18n: list of an artifact's versions, under the name of an agent of yours that made it
                None => tr!("Your agent"),
                Some("") => String::new(),
                // i18n: under an agent's name; {} is the person it works for
                Some(owner) => tr!("{}’s agent", owner),
            };
            Maker { name: name.clone(), whose, kind: Kind::Agent }
        }
        // i18n: list of an artifact's versions: nobody wrote down who made it (adjective for a person)
        Author::Unknown => Maker { name: tr!("version" => "Unknown"), ..Maker::default() },
    }
}

/// Who it was, in the middle of a sentence. An agent can have any name, also
/// that of a person, so it always says that it is one.
pub(crate) fn who(author: &Author) -> String {
    let Author::Agent { name, owner } = author else { return maker(author).name };
    match owner.as_deref().map(str::trim) {
        // i18n: in a sentence, in place of a name, as in “Edited by {}”; {} is an agent of yours
        None => tr!("{} (your agent)", name),
        // i18n: in a sentence, in place of a name, as in “Edited by {}”; {} is an agent, and nobody knows whose
        Some("") => tr!("{} (an agent)", name),
        // i18n: in a sentence, in place of a name, as in “Edited by {}”; {0} is an agent, {1} the person it works for
        Some(owner) => tr!("{0} ({1}’s agent)", name, owner),
    }
}

/// What a version is called: "v2, version 5", or its number alone where its
/// maker called it nothing.
pub fn name(label: &str, number: u64) -> String {
    if label.is_empty() {
        // i18n: an artifact's version; {} is its number
        tr!("Version {}", number)
    } else {
        // i18n: an artifact's version; {0} is what its maker called it (as “v2”), {1} its number
        tr!("{0}, version {1}", label, number)
    }
}

/// One line of the list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub number: u64,
    pub name: String,
    pub maker: Maker,
    pub summary: String,
    /// What else there is to know, a sentence on each line.
    pub note: String,
    pub when: String,
    /// It is what counts now.
    pub current: bool,
    /// It is what the viewer shows.
    pub shown: bool,
    pub can_restore: bool,
    /// All of it, for whoever is read to.
    pub spoken: String,
}

/// Whether a version stays with the person while others read the artifact: they
/// never had it, and to bring it back would give it to them. As long as they
/// have none of it there is nothing to keep from them.
fn is_private(page: &VersionPage, number: u64) -> bool {
    page.version(number).is_some_and(|version| version.only_here) && page.versions.iter().any(|version| !version.only_here)
}

/// The versions that are known, the newest first. `shown` is the one that is
/// looked at, and 0 for the one that counts now.
pub fn rows<Tz: TimeZone>(page: &VersionPage, shown: u64, may_change: bool, now: &DateTime<Tz>) -> Vec<Row>
where
    Tz::Offset: std::fmt::Display,
{
    let current = page.current.max(page.versions.first().map_or(0, |newest| newest.number));
    let shown = if shown == 0 { current } else { shown };
    let row = |version: &Version| {
        let current = version.number == current;
        let private = !current && is_private(page, version.number);
        Row { current, shown: version.number == shown, can_restore: may_change && !current && !private, ..said(version, current, private, now) }
    };
    page.versions.iter().map(row).collect()
}

/// Has the version that a copy began with say where it came from, as
/// [`crate::sharing::copied`] does. What is no copy says nothing.
pub fn told_where_from(mut rows: Vec<Row>, copied: &str) -> Vec<Row> {
    if let Some(first) = rows.iter_mut().find(|row| row.number == 1) {
        for line in copied.lines() {
            first.spoken = format!("{}, {line}", first.spoken);
            first.note = if first.note.is_empty() { line.to_owned() } else { format!("{}\n{line}", first.note) };
        }
    }
    rows
}

fn said<Tz: TimeZone>(version: &Version, current: bool, private: bool, now: &DateTime<Tz>) -> Row
where
    Tz::Offset: std::fmt::Display,
{
    // i18n: list of an artifact's versions: where one came from; {} is a version's number
    let restored = version.restored_from.map(|number| tr!("Restored from version {}", number));
    // i18n: list of a shared artifact's versions: one that the others were never given
    let private = private.then(|| tr!("Only you can see this version"));
    let note = restored.into_iter().chain(private).collect::<Vec<_>>().join("\n");
    let (name, maker, when) = (name(&version.label, version.number), maker(&version.author), when(version.at_ms, now));
    // i18n: list of an artifact's versions, on the one that counts now (adjective)
    let mark = if current { tr!("version" => "Current") } else { String::new() };
    let said = [&name, &maker.name, &maker.whose, &when, &mark, &version.summary].into_iter().map(String::as_str).chain(note.lines());
    let spoken = said.filter(|said| !said.is_empty()).collect::<Vec<_>>().join(", ");
    let summary = version.summary.clone();
    Row { number: version.number, name, maker, summary, note, when, spoken, ..Row::default() }
}

/// The clock today, else with its day: one day has many versions.
fn when<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let today = time_format::day_of(now.timestamp_millis(), now) == time_format::day_of(at_ms, now);
    if today { time_format::time_of(at_ms, now) } else { time_format::day_and_time(at_ms, now) }
}

/// The line over a version that is looked at. Before the list was read only
/// its number is known, and then that is all it says.
pub fn bar<Tz: TimeZone>(version: &Version, now: &DateTime<Tz>) -> String {
    if version.at_ms == 0 && version.author == Author::Unknown {
        return name(&version.label, version.number);
    }
    let parts = [name(&version.label, version.number), who(&version.author), time_format::day_of(version.at_ms, now)];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

/// Who changed it last, beside its title.
pub fn edited(author: &Author) -> String {
    match author {
        // i18n: beside a shared artifact's title: the person at this computer changed it last
        Author::Me => tr!("Edited by you"),
        // i18n: beside a shared artifact's title; {} is the person or agent that changed it last
        Author::Member(_) | Author::Agent { .. } => tr!("Edited by {}", who(author)),
        // i18n: beside a shared artifact's title: it was changed, and nobody knows by whom (participle)
        Author::Unknown => tr!("version" => "Edited"),
    }
}

/// Where the artifact is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// On one of the person's computers.
    Own,
    /// With an organization.
    Shared,
}

/// Why something could not be read or done.
pub fn why(problem: &HistoryProblem, kept: Kept) -> String {
    match (problem, kept) {
        (HistoryProblem::Unreachable, Kept::Shared) => OrgFailure::Unreachable.sentence(),
        // i18n: something of a computer of yours can't be opened, because the app isn't connected to it
        (HistoryProblem::Unreachable, Kept::Own) => tr!("Not connected to its computer"),
        // i18n: an earlier version of an artifact can't be shown: nobody has it any more
        (HistoryProblem::Lost, _) => tr!("This version isn’t there any more."),
        // i18n: card in a chat between people, in place of an artifact that the person may not see any more
        (HistoryProblem::Closed, Kept::Shared) => tr!("No longer shared with you"),
        // i18n: an artifact whose versions were asked for was deleted
        (HistoryProblem::Closed, Kept::Own) => tr!("This isn’t there any more."),
        // i18n: a change to an artifact was not saved, because somebody else changed it first
        (HistoryProblem::Outrun { .. }, _) => tr!("This was changed in the meantime."),
        (HistoryProblem::Said(why), _) => why.clone(),
    }
}

/// What the person can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Brings back the version that is looked at.
    Restore(u64),
    /// Shows the one that counts again.
    Current,
    /// Brings back the version that counted before.
    Undo(u64),
    /// Shows what somebody else made meanwhile.
    Look,
    /// Brings the version back over that.
    Anyway(u64),
    /// Saves what the person wrote over what somebody else made meanwhile.
    Mine,
    /// Drops what the person wrote, for that.
    Theirs,
    /// Takes back what they dropped.
    Draft,
}

impl Choice {
    pub fn label(&self) -> String {
        match self {
            // i18n: button over an earlier version of an artifact: makes it the one that counts (verb)
            Self::Restore(_) => tr!("Restore"),
            // i18n: button over an earlier version of an artifact: goes back to the one that counts (noun)
            Self::Current => tr!("version" => "Current version"),
            // i18n: button after something was brought back: takes that back (verb)
            Self::Undo(_) => tr!("Undo"),
            // i18n: button when somebody else saved a version first: shows theirs (verb phrase)
            Self::Look => tr!("Look first"),
            // i18n: button when somebody else saved a version first: brings the older one back all the same (verb phrase)
            Self::Anyway(_) => tr!("Restore anyway"),
            // i18n: button when two people changed the same words at once: saves your text over theirs (verb phrase)
            Self::Mine => tr!("Keep mine"),
            // i18n: button when two people changed the same words at once: drops your text, for theirs (verb phrase)
            Self::Theirs => tr!("Take theirs"),
            // i18n: button after the person threw away what they had written: brings it back (verb)
            Self::Draft => tr!("Undo"),
        }
    }
}

/// The line over the artifact: what is told once something was done, or which
/// earlier version is looked at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    /// It was not done.
    pub trouble: bool,
    pub choices: Vec<Choice>,
    /// It can't be put away: it says what is on screen, or waits for an
    /// answer.
    pub stays: bool,
}

/// The line over an earlier version. Whoever may not change the artifact is
/// offered no way to bring it back.
pub fn looked<Tz: TimeZone>(page: &VersionPage, version: &Version, may_change: bool, now: &DateTime<Tz>) -> Notice {
    let (private, mut text) = (is_private(page, version.number), bar(version, now));
    if private {
        // i18n: over an earlier version of a shared artifact that the others were never given; {} names the version, as “Version 2, You, May 14”
        text = tr!("{}. Only you can see this version.", text);
    }
    let restore = (may_change && !private).then_some(Choice::Restore(version.number));
    Notice { text, trouble: false, choices: restore.into_iter().chain([Choice::Current]).collect(), stays: true }
}

pub fn notice(outcome: &Outcome, page: &VersionPage, kept: Kept) -> Notice {
    let told = |text: String, choices: Vec<Choice>| Notice { text, choices, ..Notice::default() };
    let failed = |text: String| Notice { text, trouble: true, ..Notice::default() };
    match outcome {
        Outcome::Restored { number, before } => {
            let back = (*before > 0 && !is_private(page, *before)).then_some(Choice::Undo(*before));
            // i18n: after an earlier version of an artifact was brought back; {} is its number
            told(tr!("Version {} restored", number), back.into_iter().collect())
        }
        // i18n: a version was to be brought back that is no different from the newest one
        Outcome::Same { .. } => told(tr!("The newest version says the same already."), Vec::new()),
        Outcome::Outrun { number, current } => told(first(page, *current), vec![Choice::Look, Choice::Anyway(*number)]),
        // i18n: a change to an artifact was saved; {} is the number of the new version
        Outcome::Saved { current, with: None } => told(tr!("Saved as version {}", current), Vec::new()),
        Outcome::Saved { with: Some(with), .. } => told(merged(page, *with), Vec::new()),
        // Both texts are there until the person decides.
        Outcome::Clash { current, .. } => Notice { choices: vec![Choice::Mine, Choice::Theirs], stays: true, ..failed(meanwhile(page, *current)) },
        // i18n: others and you changed an artifact at the same time, and you let yours stand: they read it now
        Outcome::Decided { mine: true, waits: false, .. } => told(tr!("Others read your version now"), Vec::new()),
        // i18n: others and you changed an artifact at the same time, and you let yours stand, which they can't read before they are reached
        Outcome::Decided { mine: true, waits: true, .. } => told(tr!("Your version stays, but it isn’t sent yet."), Vec::new()),
        Outcome::Decided { mine: false, .. } => told(clash::taken(page), Vec::new()),
        Outcome::Failed(problem) => failed(why(problem, kept)),
    }
}

/// Which two texts are held against each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compared {
    Versions { from: u64, to: u64 },
    /// What the person wrote and did not save yet, and the version they
    /// began with: 0 where there are none.
    Draft { from: u64 },
    /// What stands here, and what others read of it.
    Others,
}

/// What was compared, and how many lines came and went. No numbers where
/// both are the same.
pub fn compared(what: Compared, added: usize, removed: usize) -> (String, String) {
    let same = added == 0 && removed == 0;
    let text = match what {
        // i18n: over the differences between two versions of an artifact, where there are none; {0} is the number of the later one
        Compared::Versions { from, to } if same => tr!("Version {0} says the same as version {1}", to, from),
        // i18n: over the differences between two versions of an artifact; both are numbers
        Compared::Versions { from, to } => tr!("From version {0} to version {1}", from, to),
        // i18n: over the differences between a text and what the person wrote in it, where there are none
        Compared::Draft { .. } if same => tr!("Nothing was changed"),
        // i18n: over the differences between a text and what the person wrote in it: it is not saved yet
        Compared::Draft { from: 0 } => tr!("Not saved"),
        // i18n: over the differences between a version and what the person wrote since, which is not saved yet; {} is the version's number
        Compared::Draft { from } => tr!("Not saved, compared with version {}", from),
        // i18n: over the differences between an artifact and what the others have of it, where there are none
        Compared::Others if same => tr!("Others read the same"),
        // i18n: over the differences between an artifact and what the others have of it
        Compared::Others => tr!("Compared with what others read"),
    };
    (text, if same { String::new() } else { format!("+{added} −{removed}") })
}

/// Somebody else was first.
fn first(page: &VersionPage, number: u64) -> String {
    match page.version(number).map(|version| &version.author) {
        // i18n: a version could not be brought back or saved, because you saved another one first (from another device); {} is its number
        Some(Author::Me) => tr!("You saved version {} just now.", number),
        // i18n: a version could not be brought back or saved, because somebody else saved one first; {0} is a person or an agent, {1} the version's number
        Some(author @ (Author::Member(_) | Author::Agent { .. })) => tr!("{0} saved version {1} just now.", who(author), number),
        // i18n: a version could not be brought back or saved, because somebody saved one first and nobody knows who; {} is its number
        _ => tr!("Version {} was saved just now.", number),
    }
}

/// Somebody changed the same words. It may be read much later.
fn meanwhile(page: &VersionPage, number: u64) -> String {
    match page.version(number).map(|version| &version.author) {
        // i18n: you and you again, on another device, changed the same words of a text; {} is the number of the version saved there
        Some(Author::Me) => tr!("You saved version {} somewhere else while you were writing.", number),
        // i18n: somebody changed the same words of a text as you; {0} is a person or an agent, {1} the number of their version
        Some(author @ (Author::Member(_) | Author::Agent { .. })) => tr!("{0} saved version {1} while you were writing.", who(author), number),
        // i18n: somebody changed the same words of a text as you, and nobody knows who; {} is the number of their version
        _ => tr!("Version {} was saved while you were writing.", number),
    }
}

/// A change was put together with version `number`.
fn merged(page: &VersionPage, number: u64) -> String {
    match page.version(number).map(|version| &version.author) {
        // i18n: your change was saved together with one that you made elsewhere at the same time
        Some(Author::Me) => tr!("Merged with your changes from another place"),
        // i18n: your change was saved together with somebody else's; {} is a person
        Some(Author::Member(name)) => tr!("Merged with {}’s changes", name),
        // i18n: your change was saved together with an agent's; {} is the agent and whose it is, as “Milo (Ada’s agent)”
        Some(agent @ Author::Agent { .. }) => tr!("Merged with changes by {}", who(agent)),
        // i18n: your change was saved together with somebody else's, and nobody knows whose
        _ => tr!("Merged with newer changes"),
    }
}

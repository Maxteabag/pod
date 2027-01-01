//! Somebody else changed what one's own computer shares while it was changed
//! here, and the two do not go together. What stands here is on the panel,
//! what others read is where it is shared, and both stay until the person
//! chose.

use std::sync::Arc;

use clarp_core::org_client::OrgKey;
use clarp_core::own_sharing::{OwnShare, ShareState};
use clarp_core::versions::{Author, VersionPage};
use clarp_engine::Unsaved;
use clarp_engine::history::{History, HistoryProblem, HistorySource, Outcome, Shown};
use clarp_presenter::history::wording::{Wording, both, is_same_text};
use clarp_presenter::history::{self as words, Choice, Compared, Kept};
use serde_json::Value;
use slint::{ComponentHandle, SharedString};
use tokio::runtime::Handle;

use super::compare::{Against, loading};
use super::{Of, Place, ensure, wake, with};
use crate::people_view::names;
use crate::platform::runtime;
use crate::{App, AppWindow, ArtifactPanelBridge, control, updates_view};

/// Which version others read, and where.
#[derive(Clone, PartialEq)]
struct Theirs {
    /// None where the person is not signed in.
    org: Option<OrgKey>,
    id: String,
    number: u64,
    /// The last one that both had.
    base: u64,
}

impl Theirs {
    fn of(app: &App, share: &OwnShare) -> Option<Self> {
        let ShareState::Conflict { revision } = share.state else { return None };
        // A computer calls the organization by its ID alone.
        let org = app.people.borrow().places().into_iter().map(|place| place.org).find(|org| org.org_id == share.org_id);
        Some(Self { org, id: share.artifact_id.clone(), number: revision, base: share.base })
    }

    fn source(&self, app: &App) -> Option<Arc<dyn HistorySource>> {
        app.people.borrow().history_of(self.org.as_ref()?, &self.id)
    }
}

/// What others read of the artifact on the panel.
pub(super) struct Rival {
    theirs: Theirs,
    /// Reads it there as the person.
    history: History,
    /// The person's own, and how the two were held against each other.
    held: Option<(Wording, (SharedString, SharedString))>,
}

impl Rival {
    fn new(theirs: Theirs, runtime: Handle) -> Self {
        Self { theirs, history: History::new(runtime, wake), held: None }
    }

    pub fn pump(&mut self) {
        self.history.pump();
    }

    /// Who made what others read, once that is known.
    pub fn author(&self) -> Option<&Author> {
        self.history.versions()?.page.version(self.theirs.number).map(|version| &version.author)
    }

    /// What others read, and what both had before. Err with what there is to
    /// say while that is not here. None where nobody can ask.
    fn wordings(&mut self) -> Option<Result<(Wording, Option<Wording>), String>> {
        let (number, base) = (self.theirs.number, self.theirs.base);
        let org = self.theirs.org.as_ref()?;
        let versions = self.history.versions()?;
        if versions.problem == Some(HistoryProblem::Closed) {
            return Some(Err(words::why(&HistoryProblem::Closed, Kept::Shared)));
        }
        let (now, before) = (versions.shown.as_ref().map(read), versions.beside.as_ref().map(read));
        if now.is_none() {
            self.history.look_at(number, &names::version(org, &self.theirs.id, number));
        }
        if before.is_none() {
            self.history.compare_with(base, &names::version(org, &self.theirs.id, base));
        }
        Some(match (now.flatten(), before.flatten()) {
            (Some(Err(why)), _) => Err(words::why(&why, Kept::Shared)),
            // Without it there may seem to be more differences than there are.
            (Some(Ok(now)), Some(before)) => Ok((now, before.ok())),
            _ => Err(loading()),
        })
    }

    /// The person's own text and the others', as they are held against each
    /// other.
    fn texts(&mut self, mine: &Wording) -> Option<Result<(SharedString, SharedString), String>> {
        if let Some((_, texts)) = self.held.as_ref().filter(|(known, _)| known == mine) {
            return Some(Ok(texts.clone()));
        }
        let wordings = self.wordings()?;
        Some(wordings.map(|(theirs, before)| {
            let (here, there) = both(mine, &theirs, before.as_ref());
            let texts = (here.into(), there.into());
            self.held = Some((mine.clone(), texts.clone()));
            texts
        }))
    }
}

/// None while it is on its way.
fn read(shown: &Shown) -> Option<Result<Wording, HistoryProblem>> {
    match (&shown.row, &shown.problem) {
        (Some(row), _) => Some(Ok(Wording { text: updates_view::source_of(row, ""), ..around_the_text(row) })),
        (None, Some(why)) => Some(Err(why.clone())),
        (None, None) => None,
    }
}

fn around_the_text(row: &Value) -> Wording {
    let said = |field: &str| row[field].as_str().unwrap_or_default().to_owned();
    Wording { title: said("title"), summary: said("summary"), label: said("version_label"), text: String::new() }
}

/// The person's own, as it is on the panel.
fn mine(app: &App, window: &AppWindow, of: &Of) -> Wording {
    let text = window.global::<ArtifactPanelBridge>().get_source_text().into();
    Wording { text, ..of.row(app, around_the_text).unwrap_or_default() }
}

/// The person writes, or has not saved what they wrote.
pub(super) fn writes(window: &AppWindow) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.get_editing() || bridge.get_dirty()
}

impl Place {
    /// What others read, as long as the person is asked about it: not while
    /// they write, and not over an earlier version.
    pub fn apart(&self, writes: bool) -> Option<&Rival> {
        let itself = names::own(&self.name).is_none() && self.reading.looking.is_none() && self.reading.coming.is_none();
        self.rival.as_ref().filter(|_| itself && !writes && !self.clash)
    }

    /// The question which of two texts stands is there until it is answered,
    /// also after the person was away, and as long as there are two. Who made
    /// the other one may be known only later.
    pub fn asks(&mut self, writes: bool) {
        let asked = self.reading.notice.as_ref().map(|notice| notice.choices.contains(&Choice::Theirs));
        if asked == Some(false) || self.is_busy() {
            return;
        }
        self.reading.notice = if self.clash {
            let clash = Outcome::Clash { current: self.base.unwrap_or(self.mounted), places: Vec::new() };
            Some(words::notice(&clash, self.page().unwrap_or(&VersionPage::default()), self.of.kept()))
        } else {
            self.apart(writes).map(|rival| words::clash::others(rival.author()))
        };
    }
}

/// Follows how the artifact on the panel is shared.
pub(super) fn keep_up(app: &App) {
    let Some(of) = with(|place| place.of.clone()) else { return };
    let share = if matches!(of, Of::Own { .. }) { of.row(app, OwnShare::of).flatten() } else { None };
    let theirs = share.as_ref().and_then(|share| Theirs::of(app, share));
    let sent = share.map(|share| (share.artifact_id, share.base));
    let waits = with(|place| {
        // What only this computer had may have been sent since, and its
        // versions say so.
        let before = std::mem::replace(&mut place.sent, sent);
        if before != place.sent {
            place.history.again();
        }
        if place.rival.as_ref().map(|rival| &rival.theirs) != theirs.as_ref() {
            place.rival = theirs.map(|theirs| Rival::new(theirs, runtime::handle()));
        }
        place.rival.as_ref().filter(|rival| rival.history.versions().is_none()).map(|rival| rival.theirs.clone())
    });
    if let Some(source) = waits.flatten().and_then(|theirs| theirs.source(app)) {
        with(|place| place.rival.as_mut().map(|rival| rival.history.open(source)));
    }
}

/// What could not be read there is asked for once more.
pub(super) fn again(app: &App) {
    let failed = with(|place| {
        let rival = place.rival.as_ref()?;
        let versions = rival.history.versions()?;
        let failed = versions.problem.is_some() || [&versions.shown, &versions.beside].into_iter().flatten().any(|shown| shown.problem.is_some());
        failed.then(|| rival.theirs.clone())
    });
    if let Some(source) = failed.flatten().and_then(|theirs| theirs.source(app)) {
        with(|place| place.rival.as_mut().map(|rival| rival.history.open(source)));
    }
}

/// Whoever opens what they have to choose about sees both texts first.
pub(super) fn shows_both(window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let readable = with(|place| place.apart(writes(window)).is_some_and(|rival| rival.history.versions().is_some()));
    if readable == Some(true) && bridge.get_has_source() {
        bridge.set_tab("diff".into());
    }
}

/// Both texts, while the person is asked which one stands. None where the
/// other one can't be read from here.
pub(super) fn against(app: &App, window: &AppWindow) -> Option<Against> {
    let of = with(|place| place.apart(writes(window)).map(|_| place.of.clone())).flatten()?;
    let mine = mine(app, window, &of);
    let texts = with(|place| place.rival.as_mut()?.texts(&mine)).flatten()?;
    Some(match texts {
        Ok((here, there)) => Against::Texts { what: Compared::Others, before: there, after: here, asks: true },
        Err(says) => Against::Says(says),
    })
}

/// The person chose the one that stands.
pub(super) fn decide(app: &App, window: &AppWindow, own: bool) {
    let Some(of) = with(|place| (!place.is_busy()).then(|| place.of.clone())).flatten() else { return };
    if !control::by_a_person() || !ensure(app) {
        return;
    }
    let mine = (!own && of.is_text(app)).then(|| mine(app, window, &of));
    with(|place| {
        // They can have their own back, to save it over the other.
        place.dropped = mine.filter(|mine| {
            let theirs = place.rival.as_mut().and_then(Rival::wordings);
            !matches!(theirs, Some(Ok((theirs, before))) if is_same_text(mine, &theirs, before.as_ref()))
        }).map(|mine| Unsaved { text: mine.text, base: 0, clash: false });
        place.reading.notice = None;
        place.waits();
        place.history.decide(own);
    });
}

/// There is only one text left to read, which is version `current`.
pub(super) fn decided(window: &AppWindow, own: bool, current: u64) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if bridge.get_tab() == "diff" {
        bridge.set_tab("preview".into());
    }
    with(|place| {
        if let (false, Some(dropped), Some(notice)) = (own, &mut place.dropped, &mut place.reading.notice) {
            dropped.base = current;
            notice.choices.push(Choice::Draft);
        }
    });
}

#[cfg(test)]
mod tests {
    use clarp_core::versions::Version;

    use super::*;

    /// The person is asked as long as there are two texts, and never while
    /// they write or read something else.
    #[test]
    fn two_texts_are_asked_about_until_there_is_one() {
        clarp_core::i18n::set_current("en");
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let rival = || Some(Rival::new(Theirs { org: None, id: "art_1".into(), number: 3, base: 2 }, runtime.handle().clone()));
        let mut place = Place::new(Of::Own { id: "plan".into(), session: "rachel".into(), pairing: None }, runtime.handle().clone());
        (place.name, place.mounted) = ("plan".into(), 4);
        let asked = |place: &mut Place, writes: bool| {
            place.asks(writes);
            place.reading.notice.as_ref().map(|notice| notice.text.clone())
        };
        assert_eq!(asked(&mut place, false), None);
        place.rival = rival();
        let question = Some("Somebody else changed this too. Others read their version.".to_owned());
        assert_eq!(asked(&mut place, false), question);
        assert_eq!(asked(&mut place, true), None, "whoever writes is not asked");
        assert_eq!(asked(&mut place, false), question);

        // What was written here and not saved has a question of its own.
        (place.clash, place.base) = (true, Some(5));
        assert_eq!(asked(&mut place, true).as_deref(), Some("Version 5 was saved while you were writing."));
        (place.clash, place.base) = (false, None);
        place.reading.notice = None;
        place.reading.looking = Some(Version { number: 1, ..Version::default() });
        assert_eq!(asked(&mut place, false), None, "an earlier version has a line of its own");
        place.reading.looking = None;
        assert_eq!(asked(&mut place, false), question);

        // Why it could not be done is read first.
        place.failed(HistoryProblem::Unreachable);
        let trouble = place.reading.notice.as_ref().map(|notice| notice.text.clone());
        assert_eq!(asked(&mut place, false), trouble);
        place.reading.notice = None;
        assert_eq!(asked(&mut place, false), question);
        place.rival = None;
        assert_eq!(asked(&mut place, false), None, "it was settled somewhere else");
    }
}

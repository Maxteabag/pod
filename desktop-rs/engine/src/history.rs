//! What the artifact on the side panel was before: its versions, the one that
//! is looked at, and bringing one back.
//!
//! There is one at a time, as the panel shows one artifact. Whoever opens
//! another lets go of the last, and an answer about that one which comes later
//! is dropped. It lives on the UI thread; answers arrive on another, call the
//! UI's `wake` and are taken in by the next [`History::pump`].

use std::sync::Arc;

use clarp_core::org_client::ArtifactEdit;
use clarp_core::own_sharing::OwnShare;
use clarp_core::versions::VersionPage;
use clarp_net::history::{Decided, OwnHistory, Restored, Saved};
pub use clarp_net::history::{HistoryProblem, HistorySource};
use serde_json::Value;
use tokio::runtime::Handle;

use crate::Engine;
use crate::answers::Answers;

impl Engine {
    /// Where one's own computer keeps what artifact `id` was. None for one
    /// that has no history there, and for one that no computer has. `agent`:
    /// one asks for the person, and that computer hears it.
    pub fn history_of(&self, id: &str, agent: bool) -> Option<Arc<dyn HistorySource>> {
        let (row, owner) = self.artifact_with_owner(id)?;
        row["history_revision"].as_u64()?;
        let history = OwnHistory::new(owner.own_host()?.for_agent(agent), id);
        Some(Arc::new(match OwnShare::of(&row) {
            Some(share) => history.shared_with(&share.org_id),
            None => history,
        }))
    }
}

/// The artifact whose versions are shown.
pub struct Versions {
    source: Arc<dyn HistorySource>,
    pub page: VersionPage,
    /// More of them are on their way.
    pub reading: bool,
    /// Why they could not be read.
    pub problem: Option<HistoryProblem>,
    /// The earlier version that is looked at.
    pub shown: Option<Shown>,
    /// The one that is read beside it, for the differences.
    pub beside: Option<Shown>,
    /// A version is being made.
    pub busy: bool,
    /// What there is to tell the person.
    pub outcome: Option<Outcome>,
    /// Something changed while they were being read.
    again: bool,
}

/// A version that is looked at, or read for its differences.
pub struct Shown {
    pub number: u64,
    /// Which request it waits for.
    turn: u64,
    /// The artifact as it was, once it is here.
    pub row: Option<Value>,
    pub problem: Option<HistoryProblem>,
}

/// What became of what the person did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// `before` counted until then: bringing that one back undoes it.
    Restored { number: u64, before: u64 },
    /// The artifact says that already.
    Same { number: u64 },
    /// Somebody made version `current` first. Nothing was changed.
    Outrun { number: u64, current: u64 },
    /// `with`: somebody else's version that the change was put together with.
    Saved { current: u64, with: Option<u64> },
    /// Somebody made version `current` first, in the same `places`. Nothing
    /// was saved.
    Clash { current: u64, places: Vec<String> },
    /// One of two texts stands that were written at once: the person's own,
    /// or the one that others read. `waits`: others read it later. `before`
    /// counted until then.
    Decided { mine: bool, waits: bool, before: u64 },
    Failed(HistoryProblem),
}

pub struct History {
    answers: Answers<History>,
    /// Which version an answer is about.
    looks: u64,
    open: Option<Versions>,
}

impl History {
    pub fn new(runtime: Handle, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self { answers: Answers::new(runtime, wake), looks: 0, open: None }
    }

    /// Reads the newest versions of what `source` keeps.
    pub fn open(&mut self, source: Arc<dyn HistorySource>) {
        self.answers.turn();
        self.open = Some(Versions {
            source,
            page: VersionPage::default(),
            reading: false,
            problem: None,
            shown: None,
            beside: None,
            busy: false,
            outcome: None,
            again: false,
        });
        self.read(None);
    }

    /// Asks `source` from now on, which keeps the same artifact: the person
    /// signed in again. What was read stays.
    pub fn through(&mut self, source: Arc<dyn HistorySource>) {
        if let Some(open) = &mut self.open {
            open.source = source;
        }
    }

    pub fn close(&mut self) {
        self.answers.turn();
        self.open = None;
    }

    pub fn versions(&self) -> Option<&Versions> {
        self.open.as_ref()
    }

    /// The version that counts now, as far as it is known. 0 for unknown.
    pub fn current(&self) -> u64 {
        let page = self.open.as_ref().map(|open| &open.page);
        page.map_or(0, |page| page.versions.first().map_or(0, |newest| newest.number).max(page.current))
    }

    /// Takes in what has arrived. True when something changed.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        while let Some(take) = self.answers.next() {
            take(self);
            changed = true;
        }
        changed
    }

    pub fn take_outcome(&mut self) -> Option<Outcome> {
        self.open.as_mut()?.outcome.take()
    }

    /// The artifact changed, so its newest versions are read again.
    pub fn again(&mut self) {
        let Some(open) = &mut self.open else { return };
        if open.reading {
            open.again = true;
        } else {
            self.read(None);
        }
    }

    /// Reads older versions, if there are any, or the newest where none could
    /// be read.
    pub fn more(&mut self) {
        let Some(open) = self.open.as_ref().filter(|open| !open.reading) else { return };
        if open.page.versions.is_empty() {
            self.read(None);
        } else if open.page.more {
            self.read(Some(open.page.clone()));
        }
    }

    fn read(&mut self, known: Option<VersionPage>) {
        let Some(open) = &mut self.open else { return };
        open.reading = true;
        let source = open.source.clone();
        self.answers.ask(async move { source.versions(known.as_ref()).await }, |history, answer| {
            let Some(open) = &mut history.open else { return };
            open.reading = false;
            open.problem = None;
            match answer {
                Ok(page) => open.page.join(page),
                Err(why) => return history.trouble(why),
            }
            if std::mem::take(&mut open.again) {
                history.read(None);
            }
        });
    }

    /// Reads version `number`, which the window will call `name`.
    pub fn look_at(&mut self, number: u64, name: &str) {
        self.read_version(number, name, |open| &mut open.shown);
    }

    /// Goes back to what counts now.
    pub fn look_at_current(&mut self) {
        if let Some(open) = &mut self.open {
            open.shown = None;
        }
    }

    /// Reads version `number` beside the one that is looked at, for the
    /// differences between the two.
    pub fn compare_with(&mut self, number: u64, name: &str) {
        let beside = self.open.as_ref().and_then(|open| open.beside.as_ref());
        if !beside.is_some_and(|beside| beside.number == number && beside.problem.is_none()) {
            self.read_version(number, name, |open| &mut open.beside);
        }
    }

    fn read_version(&mut self, number: u64, name: &str, place: fn(&mut Versions) -> &mut Option<Shown>) {
        self.looks += 1;
        let turn = self.looks;
        let Some(open) = &mut self.open else { return };
        *place(open) = Some(Shown { number, turn, row: None, problem: None });
        let (source, name) = (open.source.clone(), name.to_owned());
        self.answers.ask(async move { source.version(number, &name).await }, move |history, answer| {
            // Another may have been asked for since.
            let shown = history.open.as_mut().and_then(|open| place(open).as_mut()).filter(|shown| shown.turn == turn);
            let Some(shown) = shown else { return };
            match answer {
                Ok(row) => shown.row = Some(row),
                Err(HistoryProblem::Closed) => history.trouble(HistoryProblem::Closed),
                Err(why) => shown.problem = Some(why),
            }
        });
    }

    /// Makes version `number` the next one, over the one that the person saw
    /// as the current one.
    pub fn restore(&mut self, number: u64) {
        let expected = self.current();
        let Some(source) = self.begin() else { return };
        self.answers.ask(async move { source.restore(number, expected).await }, move |history, answer| {
            let (outcome, current) = match answer {
                Ok(Restored { changed: false, current }) => (Outcome::Same { number }, current),
                Ok(Restored { current, .. }) => (Outcome::Restored { number, before: expected }, current),
                Err(HistoryProblem::Outrun { current, .. }) => (Outcome::Outrun { number, current }, current),
                Err(why) => return history.failed(why),
            };
            if !matches!(outcome, Outcome::Outrun { .. }) {
                history.look_at_current();
            }
            history.made(outcome, current);
        });
    }

    /// Makes a version of what the person wrote on top of another.
    pub fn save(&mut self, edit: ArtifactEdit) {
        let Some(source) = self.begin() else { return };
        self.answers.ask(async move { source.save(&edit).await }, |history, answer| match answer {
            Ok(Saved { current, merged_from }) => {
                let with = merged_from.last().copied();
                history.made(Outcome::Saved { current, with }, current);
            }
            Err(HistoryProblem::Outrun { current, places }) => history.made(Outcome::Clash { current, places }, current),
            Err(why) => history.failed(why),
        });
    }

    /// Lets one of two texts stand that were written at once: the person's
    /// own, or the one that others read.
    pub fn decide(&mut self, mine: bool) {
        let before = self.current();
        let Some(source) = self.begin() else { return };
        self.answers.ask(async move { source.decide(mine).await }, move |history, answer| match answer {
            Ok(Decided { waits }) => history.made(Outcome::Decided { mine, waits, before }, before),
            Err(why) => history.failed(why),
        });
    }

    /// One thing at a time is done to an artifact.
    fn begin(&mut self) -> Option<Arc<dyn HistorySource>> {
        let open = self.open.as_mut().filter(|open| !open.busy)?;
        open.busy = true;
        open.outcome = None;
        Some(open.source.clone())
    }

    /// There is a version that was not known. The list is read before
    /// anything is said, so that it is known who made it.
    fn made(&mut self, outcome: Outcome, current: u64) {
        let Some(open) = &mut self.open else { return };
        open.page.current = open.page.current.max(current);
        let source = open.source.clone();
        self.answers.ask(async move { source.versions(None).await }, |history, answer| {
            let Some(open) = &mut history.open else { return };
            open.busy = false;
            open.outcome = Some(outcome);
            match answer {
                Ok(page) => {
                    open.problem = None;
                    open.page.join(page);
                }
                Err(why) => history.trouble(why),
            }
        });
    }

    fn failed(&mut self, why: HistoryProblem) {
        let Some(open) = &mut self.open else { return };
        open.busy = false;
        if why == HistoryProblem::Closed {
            return self.trouble(why);
        }
        open.outcome = Some(Outcome::Failed(why));
    }

    fn trouble(&mut self, why: HistoryProblem) {
        let Some(open) = &mut self.open else { return };
        if why == HistoryProblem::Closed {
            // Nothing stays of what the person may not read.
            (open.page, open.shown, open.beside) = (VersionPage::default(), None, None);
            (open.busy, open.outcome) = (false, None);
        }
        open.problem = Some(why);
    }
}

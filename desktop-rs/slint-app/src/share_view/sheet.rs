//! The artifact whose sheet is open, and what the person does there.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{Act, ArtifactRole, OrgKey, OrgMember, SharingChange};
use clarp_core::own_sharing::{OwnShare, TakenOut};
use clarp_engine::history::HistoryProblem;
use clarp_engine::people::{Link, People};
use clarp_engine::sharing::{Outcome, Place, Readers, SharingProblem, only_place};
use clarp_presenter::history::{self, Kept};
use clarp_presenter::sharing::{self, Next, Note, Page, Seen, Sheet, left_out, told, whoever_looks};

use crate::App;
use crate::people_view::{names, rows};

/// Before this nobody is told that they wait.
const SLOW: Duration = Duration::from_millis(400);

/// The artifact, wherever it is kept.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum What {
    /// One of the person's computers has it, under this ID.
    Own(String),
    /// Only an organization has it.
    Shared(OrgKey, String),
    /// It lies in a chat of two people, which stays closed: others are given
    /// a copy, and only of this version.
    Copy(OrgKey, String, u64),
}

impl What {
    /// None for what nobody else could ever read.
    pub(super) fn of(app: &App, name: &str) -> Option<Self> {
        let engine = app.engine.borrow();
        if let Some((org, id)) = names::named(name) {
            let people = app.people.borrow();
            // The computer that shares it knows how it stands.
            let own = only_place(&people.places(), &org.org_id).and_then(|_| engine.own_artifact_at(&org, &id));
            if let Some(own) = own {
                return Some(Self::Own(own));
            }
            if people.copies_from(&org, &id).is_some() {
                let newest = || people.known_artifact(&org, &id).map(|artifact| artifact.revision);
                let seen = names::number(&rows::shown(name)).or_else(newest).unwrap_or_default();
                return Some(Self::Copy(org, id, seen));
            }
            return people.place(&org).map(|_| Self::Shared(org, id));
        }
        let id = names::own(name).unwrap_or_else(|| name.to_owned());
        engine.own_artifact(&id).is_some().then_some(Self::Own(id))
    }
}

/// Whether there is still something to decide about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stands {
    There,
    /// The person may not read it any more, or it is gone.
    Closed,
    /// The person isn't signed in there any more.
    Left,
}

/// What is put on the screen.
pub(super) struct Drawing {
    pub org: Option<OrgKey>,
    /// The person, as others call them.
    pub me: Option<(UserId, String)>,
    pub typed: String,
    pub marked: Option<usize>,
    pub page: Page,
}

pub(super) struct Open {
    what: What,
    /// The other one of the chat that a copy is made from.
    copied_with: Option<UserId>,
    pub title: String,
    readers: Readers,
    /// Tells a copy that is made here from any other.
    turn: String,
    /// What the person chose, once it is known how it is.
    sheet: Option<Sheet>,
    /// Where that is.
    place: Option<Place>,
    /// Where the person was signed in when it was asked last.
    mine: Vec<Place>,
    /// What its own computer said last of where it is shared.
    share: Option<OwnShare>,
    pub typed: String,
    marked: Option<usize>,
    told: Option<Note>,
    /// The person was asked whether nobody else is to read it.
    pub asks: bool,
    taken_out: Option<TakenOut>,
    /// How many there are in the organization was asked.
    counted: bool,
    /// The organization whose people are looked for.
    looks_in: Option<OrgKey>,
    /// It was asked. It is not while it is away, and while the person is asked
    /// something.
    looked: bool,
    /// Since when the person waits.
    since: Instant,
    /// Who stood where when it was drawn last.
    people: Vec<Option<UserId>>,
    offered: Vec<UserId>,
}

impl Open {
    pub(super) fn new(app: &App, what: What, wake: fn()) -> Self {
        let title = match &what {
            What::Own(id) => app.engine.borrow().artifact_row(id).map(|row| row["title"].as_str().unwrap_or_default().to_owned()),
            What::Shared(org, id) | What::Copy(org, id, _) => app.people.borrow().known_artifact(org, id).map(|artifact| artifact.title.clone()),
        };
        let copied_with = match &what {
            What::Copy(org, id, _) => app.people.borrow().copies_from(org, id).and_then(|chat| match chat {
                ChatKey::Teammate { user, .. } => Some(user),
                ChatKey::Agent(_) => None,
            }),
            _ => None,
        };
        Self {
            what,
            copied_with,
            title: title.unwrap_or_default(),
            readers: Readers::new(crate::platform::runtime::handle(), wake),
            turn: uuid::Uuid::new_v4().to_string(),
            sheet: None,
            place: None,
            mine: Vec::new(),
            share: None,
            typed: String::new(),
            marked: None,
            told: None,
            asks: false,
            taken_out: None,
            counted: false,
            looks_in: None,
            looked: false,
            since: Instant::now(),
            people: Vec::new(),
            offered: Vec::new(),
        }
    }

    /// Asks who can read it, wherever that is decided.
    pub(super) fn asks_who(&mut self, app: &App) {
        let people = app.people.borrow();
        self.mine = people.places();
        match &self.what {
            What::Own(id) => {
                let Some(artifact) = app.engine.borrow().own_artifact(id) else { return };
                self.hears_of(artifact.share.clone());
                self.readers.open_own(artifact, self.mine.clone());
            }
            // Before an organization has said what it can do there is nobody
            // to ask.
            What::Shared(org, id) => {
                let Some((place, source)) = people.place(org).zip(people.sharing_source(org, id)) else { return };
                self.readers.open(place, source);
            }
            What::Copy(org, id, seen) => {
                let Some((place, source)) = people.place(org).zip(people.copy_source(org, id, *seen, &self.turn)) else { return };
                self.readers.open(place, source);
            }
        }
        // The cards say who reads it, so that is known mostly.
        if let Some(before) = self.org().zip(self.there()).and_then(|(org, there)| people.sharing_of(org, there)) {
            self.readers.knows(before);
        }
        self.waits();
    }

    /// What its organization calls it, once it has it.
    fn there(&self) -> Option<&str> {
        match &self.what {
            What::Shared(_, id) => Some(id),
            What::Own(_) => Some(self.share.as_ref()?.artifact_id.as_str()).filter(|id| !id.is_empty()),
            What::Copy(..) => None,
        }
    }

    fn hears_of(&mut self, share: Option<OwnShare>) {
        self.taken_out = share.as_ref().map(|share| share.taken_out.clone());
        self.share = share;
    }

    /// The person waits from now on. They are told so when it takes long.
    fn waits(&mut self) {
        self.since = Instant::now();
        slint::Timer::single_shot(SLOW + Duration::from_millis(20), || crate::with_window(|app, window| super::fill(app, window)));
    }

    pub(super) fn asks_again(&mut self, app: &App) {
        self.told = None;
        if self.readers.sheet().is_none() {
            return self.asks_who(app);
        }
        self.readers.again();
        self.waits();
    }

    // ---- what arrives

    pub(super) fn is_busy(&self) -> bool {
        self.readers.sheet().is_some_and(|known| known.busy)
    }

    /// Takes in what arrived. True once nothing is being done any more.
    pub(super) fn is_done(&mut self) -> bool {
        self.readers.pump();
        !self.is_busy()
    }

    /// Takes in what arrived: what became of what the person did.
    pub(super) fn hears(&mut self) -> Option<Outcome> {
        self.readers.pump();
        self.readers.take_outcome()
    }

    /// How it is becomes the ground under what the person chose.
    pub(super) fn takes_in(&mut self) {
        let Some(known) = self.readers.sheet() else { return };
        if known.problem == Some(SharingProblem::Closed) {
            return self.sheet = None;
        }
        // What was known before is as good as ever until it was read.
        if known.now.is_none() && (known.reading || known.problem.is_some()) {
            return;
        }
        let (place, now) = (known.place.clone(), known.now.clone());
        let me = place.as_ref().map(|place| &place.me).or_else(|| now.as_ref().and_then(whoever_looks)).cloned();
        if place != self.place {
            // There are other people there.
            (self.sheet, self.told, self.counted) = (None, None, false);
            self.place = place;
        }
        let Some(me) = me else { return self.sheet = None };
        match &mut self.sheet {
            Some(sheet) if sheet.now() == now.as_ref() => {}
            Some(sheet) => sheet.outrun(now),
            None => {
                self.sheet = Some(match &self.copied_with {
                    Some(with) => Sheet::copy(&me, with),
                    None => Sheet::new(&me, now),
                });
            }
        }
    }

    /// What the person is told of it, and whether the sheet stays open.
    pub(super) fn becomes(&mut self, app: &App, outcome: &Outcome) -> (Note, bool) {
        let note = told(outcome, &self.organization(&app.people.borrow()));
        if *outcome == Outcome::Failed(SharingProblem::Newer) {
            // Nothing on the sheet helps: it is somewhere else that they look
            // at it.
            return (note, false);
        }
        if note.trouble {
            self.told = Some(note.clone());
            return (note, true);
        }
        if let Some(sheet) = &mut self.sheet {
            sheet.settled(self.readers.sheet().and_then(|known| known.now.clone()));
        }
        let taken = match outcome {
            Outcome::Shared(shared) => Some(&shared.taken_out).filter(|taken| !taken.is_nothing()),
            _ => None,
        };
        // What others do not see is told before it closes.
        let Some(taken) = taken else { return (note, false) };
        self.taken_out = Some(taken.clone());
        self.told = Some(note.clone());
        (note, left_out(taken).is_some())
    }

    /// What others do not see of it.
    pub(super) fn left_out(&self) -> Option<String> {
        self.taken_out.as_ref().and_then(left_out)
    }

    /// Something around it changed. It is asked again where somebody else may
    /// have changed who can read it. `connected`: an organization may be there
    /// again.
    pub(super) fn keeps_up(&mut self, app: &App, connected: bool) {
        if self.is_busy() {
            return;
        }
        let known = self.readers.sheet();
        let Some(known) = known.filter(|known| !known.reading) else {
            if known.is_none() {
                self.asks_who(app);
            }
            return;
        };
        let now = known.now.as_ref().map_or(("", 0), |now| (now.artifact_id.as_str(), now.revision));
        let away = connected && known.problem == Some(SharingProblem::Unreachable);
        let (anew, newer) = match &self.what {
            What::Own(id) => {
                // Without a connection to its computer nothing is known anew.
                let Some(share) = app.engine.borrow().own_artifact(id).map(|artifact| artifact.share) else { return };
                let (there, revision) = share.as_ref().map_or(("", 0), |share| (share.artifact_id.as_str(), share.sharing_revision));
                let before = self.share.as_ref().map(|share| (&share.org_id, &share.artifact_id));
                let moved = share.as_ref().map(|share| (&share.org_id, &share.artifact_id)) != before && (there != now.0 || there.is_empty());
                let turned = share.as_ref().is_some_and(OwnShare::ends) != known.ends;
                let anew = moved || turned || app.people.borrow().places() != self.mine;
                let newer = revision > now.1;
                self.hears_of(share);
                (anew, newer)
            }
            What::Shared(org, id) => {
                let revision = app.people.borrow().known_artifact(org, id).map_or(0, |artifact| artifact.sharing_revision);
                (false, revision > now.1)
            }
            // Nobody reads what is not made yet.
            What::Copy(..) => return,
        };
        if anew {
            self.asks_who(app);
        } else if newer || away {
            self.readers.again();
        }
    }

    pub(super) fn stands(&self, app: &App) -> Stands {
        if self.readers.sheet().is_some_and(|known| known.problem == Some(SharingProblem::Closed)) {
            return Stands::Closed;
        }
        let (What::Shared(org, id) | What::Copy(org, id, _)) = &self.what else { return Stands::There };
        let people = app.people.borrow();
        match people.place(org) {
            None => Stands::Left,
            Some(_) if people.artifact_closed(org, id) => Stands::Closed,
            Some(_) => Stands::There,
        }
    }

    pub(super) fn why_closed(&self) -> String {
        let kept = match self.what {
            What::Own(_) => Kept::Own,
            What::Shared(..) | What::Copy(..) => Kept::Shared,
        };
        history::why(&HistoryProblem::Closed, kept)
    }

    // ---- what the person does

    /// Nothing is chosen while something is being done or asked, and nothing
    /// that is would last while it is being taken back.
    fn is_free(&self) -> bool {
        !self.asks && self.readers.sheet().is_some_and(|known| !known.busy && !known.ends)
    }

    fn free(&mut self) -> Option<&mut Sheet> {
        if !self.is_free() {
            return None;
        }
        self.told = None;
        self.sheet.as_mut()
    }

    pub(super) fn goes_to(&mut self, at: Option<usize>) {
        let org = at.and_then(|at| self.readers.sheet()?.places.get(at)).map(|place| place.org.clone());
        if let Some(org) = org {
            self.readers.choose(&org);
        }
    }

    pub(super) fn types(&mut self, text: &str) {
        self.typed = text.to_owned();
        self.marked = (!text.trim().is_empty()).then_some(0);
        self.told = None;
    }

    /// Whom the person looks for, and the one organization to ask. There is
    /// none before it is known where the artifact goes, while that one is
    /// away, and while the sheet asks the person something.
    pub(super) fn looks_for(&mut self, people: &People) -> Option<(OrgKey, String)> {
        let org = self.org()?.clone();
        if self.looks_in.as_ref().is_some_and(|before| *before != org) {
            // There are other people there. Whom somebody looked for among the
            // ones before is not for them to read.
            self.types("");
        }
        self.looked = !self.asks && people.organization(&org).is_some_and(|org| org.link == Link::Connected);
        self.looks_in = Some(org.clone());
        self.looked.then(|| (org, self.typed.trim().to_owned()))
    }

    /// Nobody was looked for yet where it goes now.
    pub(super) fn has_to_look(&self) -> bool {
        self.org().is_some_and(|org| !self.looked || self.looks_in.as_ref() != Some(org))
    }

    fn marked(&self) -> Option<usize> {
        let last = self.offered.len().checked_sub(1)?;
        self.marked.map(|at| at.min(last))
    }

    /// Goes through those who could be added.
    pub(super) fn moves(&mut self, by: i32) {
        let Some(last) = self.offered.len().checked_sub(1) else { return };
        self.marked = match self.marked() {
            None if by > 0 => Some(0),
            // Return adds nobody until somebody was looked for.
            Some(0) if by < 0 && self.typed.trim().is_empty() => None,
            at => at.map(|at| at.saturating_add_signed(by as isize).min(last)),
        };
    }

    /// Somebody else is looked for next.
    pub(super) fn adds(&mut self, app: &App, at: Option<usize>) {
        let Some(user) = at.and_then(|at| self.offered.get(at)).cloned() else { return };
        let Some(org) = self.org().cloned() else { return };
        let (found, _) = around(&app.people.borrow(), &org, self.sheet.as_ref());
        let Some(member) = found.into_iter().find(|member| member.user == user) else { return };
        if let Some(sheet) = self.free() {
            sheet.add(&member);
            self.types("");
        }
    }

    pub(super) fn chooses_for(&mut self, person: Option<usize>, choice: Option<usize>) {
        let Some(user) = person.and_then(|at| self.people.get(at)).cloned().flatten() else { return };
        if let (Some(sheet), Some(choice)) = (self.free(), choice) {
            sheet.choose_for(&user, choice);
        }
    }

    pub(super) fn opens_to(&mut self, app: &App, at: Option<usize>) {
        let groups = self.groups(&app.people.borrow());
        if let (Some(sheet), Some(at)) = (self.free(), at) {
            sheet.choose_audience(&groups, at);
        }
    }

    pub(super) fn lets_them(&mut self, at: Option<usize>) {
        if let (Some(sheet), Some(at)) = (self.free(), at) {
            sheet.choose_audience_role(at);
        }
    }

    /// True when something was taken back. Otherwise there is only the sheet
    /// itself left.
    pub(super) fn steps_back(&mut self) -> bool {
        if std::mem::take(&mut self.asks) {
            return true;
        }
        let typed = !self.typed.is_empty();
        if typed {
            self.types("");
        }
        typed
    }

    pub(super) fn done(&self) -> Option<Next> {
        self.sheet.as_ref().filter(|_| self.is_free())?.done()
    }

    pub(super) fn stop(&self) -> Option<Next> {
        let known = self.readers.sheet().filter(|_| self.is_free())?;
        match &self.sheet {
            Some(sheet) => sheet.stop(known.waits),
            None => self.can_end().then_some(Next::Ask),
        }
    }

    /// Nobody says who reads it. Its computer ends that all the same, once its
    /// organization is there.
    fn can_end(&self) -> bool {
        let others = self.share.as_ref().is_some_and(|share| share.role == ArtifactRole::Owner) && self.there().is_some();
        others && self.readers.sheet().is_some_and(|known| known.problem.as_ref().is_some_and(|why| *why != SharingProblem::Away))
    }

    /// To the question whether nobody else is to read it any more.
    pub(super) fn answers(&mut self, yes: bool) -> Option<Next> {
        let asked = self.asks;
        self.asks &= yes;
        (asked && yes).then_some(Next::Stop)
    }

    pub(super) fn act_of(&self, change: &SharingChange) -> Act {
        let now = self.sheet.as_ref().and_then(Sheet::now);
        if now.is_some_and(|now| change.only_takes_away(now)) { Act::Decide } else { Act::Share }
    }

    pub(super) fn writes(&mut self, app: &App, change: SharingChange) {
        self.told = None;
        self.said_by(app);
        self.readers.write(change);
    }

    pub(super) fn stops(&mut self, app: &App) {
        (self.asks, self.told) = (false, None);
        self.said_by(app);
        self.readers.stop();
    }

    /// Whoever decides it is told of an agent that does it for the person, and
    /// of none where they press the button themselves, whoever opened the
    /// sheet.
    fn said_by(&mut self, app: &App) {
        let people = app.people.borrow();
        let source = match &self.what {
            What::Own(_) => return self.readers.asked_by(crate::control::acting().is_some_and(|remote| remote.is_agent())),
            What::Shared(org, id) => people.sharing_source(org, id),
            What::Copy(org, id, seen) => people.copy_source(org, id, *seen, &self.turn),
        };
        if let Some(source) = source {
            self.readers.through(source);
        }
    }

    // ---- what is shown

    /// Where it is shared, or will be.
    pub(super) fn org(&self) -> Option<&OrgKey> {
        match &self.what {
            What::Shared(org, _) | What::Copy(org, ..) => Some(org),
            What::Own(_) => self.readers.sheet()?.place.as_ref().map(|place| &place.org),
        }
    }

    fn organization(&self, people: &People) -> String {
        self.org().and_then(|org| people.organization(org)).map(|org| org.name.clone()).unwrap_or_default()
    }

    fn groups(&self, people: &People) -> Vec<String> {
        let profile = self.org().and_then(|org| people.organization(org)?.profile.as_ref());
        profile.map(|profile| profile.member.groups.clone()).unwrap_or_default()
    }

    pub(super) fn wonders(&mut self, people: &People) -> Option<Wonders> {
        let org = self.org()?.clone();
        let sheet = self.sheet.as_ref()?;
        let counts = !self.counted && sheet.widening("", None, &[]).is_some();
        self.counted |= counts;
        let owner = sheet.now().and_then(|now| now.owner.clone()).filter(|owner| owner != sheet.me());
        let namesakes = sharing::namesakes(sheet, &around(people, &org, Some(sheet)).0);
        Some(Wonders { org, counts, owner, namesakes })
    }

    fn trouble(&self, people: &People) -> Option<SharingProblem> {
        if let Some(known) = self.readers.sheet() {
            return known.problem.clone();
        }
        let org = people.organization(self.org()?)?;
        match org.link {
            Link::Connecting => None,
            Link::Connected | Link::Outdated if !org.abilities.artifact_refs => Some(SharingProblem::Outdated),
            _ => Some(SharingProblem::Unreachable),
        }
    }

    pub(super) fn draws(&mut self, app: &App) -> Drawing {
        let people = app.people.borrow();
        let known = self.readers.sheet();
        let org = self.org().cloned();
        let organization = self.organization(&people);
        let (found, talks) = org.as_ref().map(|org| around(&people, org, self.sheet.as_ref())).unwrap_or_default();
        let places = known.map(|known| &known.places[..]).unwrap_or_default();
        let named: Vec<(String, &OrgKey)> = places.iter().filter_map(|place| Some((people.organization(&place.org)?.name.clone(), &place.org))).collect();
        let owner = self.sheet.as_ref().and_then(|sheet| sheet.now()?.owner.as_ref());
        let trouble = self.trouble(&people);
        // What another page asked of everybody is no answer here.
        let looked = org.as_ref().map(|_| people.found()).filter(|found| found.only == org);
        let page = Seen {
            title: &self.title,
            organization: &organization,
            places: &labels(&named),
            place: org.as_ref().and_then(|org| places.iter().position(|place| place.org == *org)).unwrap_or_default(),
            one_of_several: people.places().len() > 1,
            owner: owner.zip(org.as_ref()).and_then(|(owner, org)| people.member_name(org, owner)).unwrap_or_default(),
            copy_with: self.copied_with.as_ref().map(|with| org.as_ref().and_then(|org| people.member_name(org, with)).unwrap_or_default()),
            groups: &self.groups(&people),
            members: org.as_ref().and_then(|org| people.members_counted(org)),
            reading: known.map_or(trouble.is_none(), |known| known.reading),
            waited: self.since.elapsed() >= SLOW,
            problem: trouble.as_ref(),
            busy: self.is_busy(),
            sheet: self.sheet.as_ref(),
            looks_only: match &self.what {
                What::Own(_) => self.share.as_ref().is_some_and(|share| share.role != ArtifactRole::Owner),
                What::Shared(org, id) => people.known_artifact(org, id).is_some_and(|artifact| !artifact.can_manage),
                What::Copy(..) => false,
            },
            typed: &self.typed,
            found: &found,
            talks: &talks,
            looking: looked.is_some_and(|looked| looked.loading),
            more: looked.is_some_and(|looked| looked.more && !looked.loading),
            look_problem: looked.and_then(|looked| looked.problem.as_deref()).unwrap_or_default(),
            waits: known.is_some_and(|known| known.waits),
            ends: known.is_some_and(|known| known.ends),
            can_end: self.can_end(),
            told: self.told.as_ref(),
            asks: self.asks,
            taken_out: self.taken_out.as_ref(),
        }
        .page();
        let me = self.sheet.as_ref().map(|sheet| {
            let profile = org.as_ref().and_then(|org| people.organization(org)?.profile.as_ref());
            (sheet.me().clone(), profile.map(|profile| profile.member.name.clone()).unwrap_or_default())
        });
        self.people = page.people.iter().map(|person| person.user.clone()).collect();
        self.offered = page.offered.iter().map(|offer| offer.user.clone()).collect();
        Drawing { org, me, typed: self.typed.clone(), marked: self.marked(), page }
    }
}

/// What is to be asked in an organization for what the sheet says of it.
pub(super) struct Wonders {
    pub org: OrgKey,
    /// How many there are.
    pub counts: bool,
    /// Whoever the artifact belongs to.
    pub owner: Option<UserId>,
    /// Somebody else has their name too.
    pub namesakes: Vec<UserId>,
}

/// Everybody known in `org` who could be added or was, and those the person
/// talks to, the latest first. They are known before anybody was looked up.
fn around(people: &People, org: &OrgKey, sheet: Option<&Sheet>) -> (Vec<OrgMember>, Vec<UserId>) {
    let user = |chat: &ChatKey| match chat {
        ChatKey::Teammate { org: of, user } if of == org => Some(user.clone()),
        _ => None,
    };
    let mut chats: Vec<_> = people.chats().into_iter().filter(|row| row.active && user(&row.chat).is_some()).collect();
    chats.sort_by_key(|row| Reverse(row.at_ms));
    let met = chats.iter().filter_map(|row| people.person(&row.chat)?.member).cloned();
    let found = people.found().people.iter().filter(|other| user(&other.chat).is_some()).map(|other| other.member.clone());
    let added = sheet.into_iter().flat_map(Sheet::people).filter_map(|reader| people.member(org, &reader.user)).cloned();
    // Nobody was asked who these are yet, as while the organization is away.
    let listed = chats.iter().filter_map(|row| people.person(&row.chat).filter(|person| person.member.is_none())?.chat).map(|chat| chat.peer.member());
    let mut seen = HashSet::new();
    let all = met.chain(found).chain(added).chain(listed);
    let all = all.filter(|member| member.active && member.person && seen.insert(member.user.clone())).collect();
    (all, chats.iter().filter_map(|row| user(&row.chat)).collect())
}

/// What the organizations are called, with the address of those that share a
/// name.
fn labels(places: &[(String, &OrgKey)]) -> Vec<String> {
    places.iter().map(|(name, org)| {
        let twice = places.iter().filter(|(other, _)| other == name).count() > 1;
        let address = org.origin.split("://").last().unwrap_or_default();
        if twice { format!("{name}, {address}") } else { name.clone() }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn organizations_of_the_same_name_are_told_apart() {
        let key = |name: &str| OrgKey::new("org-1", &format!("https://{name}.example.test"));
        let (alpha, beta, other) = (key("alpha"), key("beta"), key("other"));
        let places = [("Birds".to_owned(), &alpha), ("Birds".to_owned(), &beta), ("Boats".to_owned(), &other)];
        assert_eq!(labels(&places), ["Birds, alpha.example.test", "Birds, beta.example.test", "Boats"]);
    }
}

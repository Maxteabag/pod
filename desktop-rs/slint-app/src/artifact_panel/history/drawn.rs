//! What the panel says of the versions: the list of them, the line over what
//! is read, and who made what.

use chrono::{DateTime, TimeZone};
use clarp_core::org_client::OrgKey;
use clarp_core::tr;
use clarp_core::versions::{Author, Version, VersionPage};
use clarp_engine::history::HistoryProblem;
use clarp_presenter::history::reading::{Reading, around};
use clarp_presenter::history::{self as words, Choice, Kind, Notice};
use slint::{ComponentHandle, SharedString};

use super::compare::loading;
use super::rival::writes;
use super::{Of, Place, SLOW, canvas, differences, viewer, with};
use crate::people_view::{names, picture_of, things};
use crate::{App, AppWindow, ArtifactPanelBridge, PanelVersionItem, avatar_view, share_view, view};

/// How large the picture of whoever made a version is in the list.
const PICTURE: f32 = 28.0;

/// What is said of the versions, apart from pictures.
#[derive(Debug, Default, PartialEq)]
struct View {
    open: bool,
    versions: Vec<(words::Row, Version)>,
    selected: i32,
    more: bool,
    note: String,
    retry: bool,
    label: String,
    edited: String,
    looking: u64,
    older: bool,
    newer: bool,
    strip: Strip,
    /// Over the two texts of a clash.
    heads: (String, String),
}

/// The line over what is read, and the name of the key that gives each of its
/// answers.
#[derive(Debug, Default, PartialEq)]
struct Strip {
    text: String,
    trouble: bool,
    choices: Vec<(String, &'static str)>,
    dismiss: bool,
}

impl From<Notice> for Strip {
    fn from(notice: Notice) -> Self {
        let choices = notice.choices.iter().map(|choice| (choice.label(), key_of(choice))).collect();
        Self { text: notice.text, trouble: notice.trouble, choices, dismiss: !notice.stays }
    }
}

fn key_of(choice: &Choice) -> &'static str {
    match choice {
        Choice::Restore(_) | Choice::Undo(_) | Choice::Anyway(_) | Choice::Draft => "viewer-restore",
        Choice::Current => "escape",
        Choice::Look => "newer-version",
        Choice::Theirs => "viewer-theirs",
        Choice::Mine => "viewer-save",
    }
}

impl Place {
    /// `told`: the newest version that anybody told of. `label`: what the
    /// maker of what is on the panel called it. `copied`: where it came from.
    fn view<Tz: TimeZone>(&self, told: u64, label: &str, may_change: bool, writes: bool, copied: &str, now: &DateTime<Tz>) -> View
    where
        Tz::Offset: std::fmt::Display,
    {
        let nothing = VersionPage::default();
        let (page, mounted) = (self.page().unwrap_or(&nothing), self.mounted);
        let (reads, problem) = self.history.versions().map_or((false, None), |versions| (versions.reading, versions.problem.as_ref()));
        let newest = told.max(self.history.current());
        let (older, newer) = around(page, mounted);
        let label = page.version(mounted).map_or(label, |version| &version.label);
        let several = newest > 1 || !label.is_empty() || self.reading.open;
        let looking = self.reading.looking.as_ref().map_or(0, |looking| looking.number);
        let last = page.version(newest).filter(|_| newest > 1 && mounted == newest && looking == 0);
        let versions = if self.reading.open { words::told_where_from(words::rows(page, mounted, may_change, now), copied) } else { Vec::new() };
        View {
            open: self.reading.open,
            versions: versions.into_iter().zip(page.versions.iter().cloned()).collect(),
            selected: self.reading.row(page, mounted).map_or(-1, |row| row as i32),
            more: page.more,
            note: match problem {
                Some(why) => words::why(why, self.of.kept()),
                None if reads && page.versions.is_empty() => loading(),
                None => String::new(),
            },
            retry: problem.is_some_and(|why| *why != HistoryProblem::Closed),
            label: if mounted > 0 && several { words::name(label, mounted) } else { String::new() },
            edited: last.map(|version| words::edited(&version.author)).unwrap_or_default(),
            looking,
            older: older.is_some() || page.more,
            newer: newer.is_some() || (mounted > 0 && mounted < newest),
            strip: strip(&self.reading, page, self.waiting(), may_change, now),
            heads: if self.clash {
                words::clash::heads(page, self.base.unwrap_or(mounted))
            } else {
                self.apart(writes).map(|rival| words::clash::others_heads(rival.author())).unwrap_or_default()
            },
        }
    }

    /// What the person waits for, once that takes long.
    fn waiting(&self) -> Option<String> {
        self.since.filter(|since| since.elapsed() >= SLOW)?;
        if self.is_busy() {
            // i18n: Account page, beside the Save button while name and bio are sent
            return Some(tr!("Saving…"));
        }
        self.reading.coming.map(|_| loading())
    }
}

fn strip<Tz: TimeZone>(reading: &Reading, page: &VersionPage, waiting: Option<String>, may_change: bool, now: &DateTime<Tz>) -> Strip
where
    Tz::Offset: std::fmt::Display,
{
    match waiting.filter(|_| reading.notice.is_none()) {
        Some(text) => Strip { text, ..Strip::default() },
        None => reading.line(page, may_change, now).map(Strip::from).unwrap_or_default(),
    }
}

/// Draws all of it. What is on the panel without versions has none of it but
/// the differences of a draft.
pub(super) fn show(app: &App, window: &AppWindow) {
    let (bridge, writes) = (window.global::<ArtifactPanelBridge>(), writes(window));
    let here = with(|place| (place.of.clone(), place.name.clone()));
    let (offered, may_change, is_text) = here.as_ref().map(|(of, _)| (of.source(app).is_some(), of.may_change(app), of.is_text(app))).unwrap_or_default();
    let view = here.as_ref().and_then(|(of, name)| {
        let (told, copied) = (of.newest(app), of.copied(app));
        let label = app.engine.borrow().artifact_row(name).and_then(|row| row["version_label"].as_str().map(str::to_owned));
        with(|place| {
            // The row of the artifact itself speaks of its newest version.
            let label = label.filter(|_| names::number(name).is_some() || place.mounted == told);
            place.asks(writes);
            place.view(told, label.as_deref().unwrap_or_default(), may_change, writes, &copied, &chrono::Local::now())
        })
    });
    let view = view.unwrap_or(View { selected: -1, ..View::default() });
    bridge.set_has_history(offered);
    bridge.set_history_open(view.open);
    let items = here.map(|(of, _)| items(app, &of, view.versions)).unwrap_or_default();
    crate::model_sync::sync_model_rc(&bridge.get_versions(), items, |model| bridge.set_versions(model));
    bridge.set_history_selected(view.selected);
    bridge.set_history_more(view.more);
    bridge.set_history_note(view.note.into());
    bridge.set_history_retry(view.retry);
    bridge.set_version_label(view.label.into());
    bridge.set_version_edited(view.edited.into());
    bridge.set_version_number(number(view.looking));
    bridge.set_version_older(view.older);
    bridge.set_version_newer(view.newer);
    bridge.set_version_strip(view.strip.text.into());
    bridge.set_version_strip_trouble(view.strip.trouble);
    bridge.set_version_dismiss(view.strip.dismiss);
    let mut choices = view.strip.choices.into_iter().map(|(label, key)| (SharedString::from(label), SharedString::from(key)));
    let (primary, primary_key) = choices.next().unwrap_or_default();
    let (secondary, secondary_key) = choices.next().unwrap_or_default();
    bridge.set_version_primary(primary);
    bridge.set_version_primary_key(primary_key);
    bridge.set_version_secondary(secondary);
    bridge.set_version_secondary_key(secondary_key);
    bridge.set_version_mine(view.heads.0.into());
    bridge.set_version_theirs(view.heads.1.into());
    bridge.set_can_save_edit(canvas::is_block(&bridge) || bridge.get_can_save_artifact() || (offered && may_change && is_text && viewer::shows_its_text()));
    differences::show(app, window);
    things::say_newer(app, window);
    share_view::on_panel(app, window);
}

fn number(number: u64) -> i32 {
    i32::try_from(number).unwrap_or(i32::MAX)
}

fn items(app: &App, of: &Of, versions: Vec<(words::Row, Version)>) -> Vec<PanelVersionItem> {
    let circle = of.circle(app).filter(|_| !versions.is_empty());
    let mut faces: Vec<(Version, slint::Image, SharedString)> = Vec::new();
    let mut items = Vec::with_capacity(versions.len());
    for (row, version) in versions {
        let known = faces.iter().position(|(other, ..)| other.author == version.author && other.by == version.by);
        let at = known.unwrap_or_else(|| {
            let (portrait, initial) = face(app, circle.as_ref(), &version);
            faces.push((version, portrait, initial));
            faces.len() - 1
        });
        let (_, portrait, initial) = &faces[at];
        items.push(PanelVersionItem {
            number: number(row.number),
            name: row.name.into(),
            author: row.maker.name.into(),
            author_kind: match row.maker.kind {
                Kind::Person => "person",
                Kind::Agent => "agent",
                Kind::Unknown => "unknown",
            }
            .into(),
            whose: row.maker.whose.into(),
            portrait: portrait.clone(),
            initial: initial.clone(),
            summary: row.summary.into(),
            note: row.note.into(),
            stamp: row.when.into(),
            spoken: row.spoken.into(),
            active: row.shown,
            current: row.current,
        });
    }
    items
}

/// The picture of whoever made a version, and the letter that stands there
/// without one.
fn face(app: &App, circle: Option<&OrgKey>, version: &Version) -> (slint::Image, SharedString) {
    let nobody = || (slint::Image::default(), SharedString::new());
    let (member, name) = match &version.author {
        Author::Unknown | Author::Agent { owner: Some(_), .. } => return nobody(),
        Author::Agent { name, owner: None } => {
            let agent = app.engine.borrow().roster().agents().iter().find(|agent| agent.persona == *name).map(|agent| agent.session.clone());
            return agent.map_or_else(nobody, |agent| (avatar_view::portrait(app, &agent, PICTURE), SharedString::new()));
        }
        Author::Member(name) => (circle.cloned().zip(version.by.clone()), name.clone()),
        Author::Me => {
            let people = app.people.borrow();
            let organizations = people.organizations();
            let mine = organizations.iter().find(|organization| circle == Some(&organization.key)).or(organizations.first());
            let name = mine.and_then(|organization| organization.profile.as_ref()).map(|profile| profile.member.name.clone());
            let member = mine.map(|organization| (organization.key.clone(), organization.me().clone()));
            (member, name.unwrap_or_else(|| words::maker(&Author::Me).name))
        }
    };
    let portrait = member.map(|(org, user)| picture_of(app, &org, &user, PICTURE)).unwrap_or_default();
    (portrait, view::initial(&name))
}

#[cfg(test)]
mod tests {
    use clarp_engine::history::Outcome;
    use clarp_presenter::history::Kept;

    use super::*;

    fn keys(strip: &Strip) -> Vec<(&str, &str)> {
        strip.choices.iter().map(|(label, key)| (label.as_str(), *key)).collect()
    }

    fn reading(outcome: &Outcome) -> Reading {
        Reading { notice: Some(words::notice(outcome, &VersionPage::default(), Kept::Shared)), ..Reading::default() }
    }

    fn now() -> DateTime<chrono::Utc> {
        chrono::Utc.with_ymd_and_hms(2026, 12, 24, 18, 0, 0).unwrap()
    }

    /// The line has no Tab stops, so each of its answers needs a key that is
    /// not the other's.
    #[test]
    fn each_answer_over_a_version_has_a_key_of_its_own() {
        clarp_core::i18n::set_current("en");
        let looking = Reading { looking: Some(Version { number: 3, ..Version::default() }), ..Reading::default() };
        let strip = |reading: &Reading, waiting, may_change| strip(reading, &VersionPage::default(), waiting, may_change, &now());
        let over = strip(&looking, None, true);
        assert_eq!((over.text.as_str(), over.trouble, over.dismiss), ("Version 3", false, false));
        assert_eq!(keys(&over), [("Restore", "viewer-restore"), ("Current version", "escape")]);
        assert_eq!(keys(&strip(&looking, None, false)), [("Current version", "escape")]);

        let restored = strip(&reading(&Outcome::Restored { number: 3, before: 7 }), None, true);
        assert_eq!((restored.text.as_str(), restored.dismiss), ("Version 3 restored", true));
        assert_eq!(keys(&restored), [("Undo", "viewer-restore")]);
        let outrun = strip(&reading(&Outcome::Outrun { number: 3, current: 8 }), None, true);
        assert_eq!(keys(&outrun), [("Look first", "newer-version"), ("Restore anyway", "viewer-restore")]);
        let clash = strip(&reading(&Outcome::Clash { current: 8, places: Vec::new() }), None, true);
        assert_eq!((clash.trouble, clash.dismiss), (true, false));
        assert_eq!(keys(&clash), [("Keep mine", "viewer-save"), ("Take theirs", "viewer-theirs")]);
        let dropped = strip(&Reading { notice: Some(words::clash::dropped()), ..Reading::default() }, None, true);
        assert_eq!((keys(&dropped), dropped.dismiss), (vec![("Undo", "viewer-restore")], true));
        let others = strip(&Reading { notice: Some(words::clash::others(None)), ..Reading::default() }, None, true);
        assert_eq!(keys(&others), keys(&clash));
    }

    /// The question comes back after something else was said, and does not
    /// stand over what is being done about it.
    #[test]
    fn a_clash_asks_until_it_is_answered() {
        clarp_core::i18n::set_current("en");
        let org = OrgKey::new("org-alpha", "https://org-alpha.example.test");
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut place = Place::new(Of::Shared { org, id: "plan".into() }, runtime.handle().clone());
        (place.mounted, place.base) = (7, Some(8));
        place.asks(true);
        assert!(place.reading.notice.is_none());
        place.clash = true;
        place.asks(true);
        let text = |place: &Place| place.reading.notice.as_ref().map(|notice| notice.text.clone()).unwrap_or_default();
        assert_eq!(text(&place), "Version 8 was saved while you were writing.");
        // Somebody saved another one while the person was away.
        (place.mounted, place.base) = (9, None);
        place.asks(true);
        assert_eq!(text(&place), "Version 9 was saved while you were writing.");
        place.failed(HistoryProblem::Unreachable);
        let trouble = text(&place);
        place.asks(true);
        assert_eq!(text(&place), trouble, "why it was not saved is read first");
        place.reading.notice = None;
        place.asks(true);
        assert_eq!(text(&place), "Version 9 was saved while you were writing.");
    }

    #[test]
    fn that_something_takes_long_is_only_said_where_nothing_else_is() {
        clarp_core::i18n::set_current("en");
        let waiting = || Some("Loading…".to_owned());
        let strip = |reading: &Reading, waiting| strip(reading, &VersionPage::default(), waiting, true, &now());
        assert_eq!(strip(&Reading::default(), None), Strip::default());
        let plain = strip(&Reading::default(), waiting());
        assert_eq!((plain.text.as_str(), plain.choices.len(), plain.dismiss), ("Loading…", 0, false));
        // The next one is on its way while this one is looked at.
        let looking = Reading { looking: Some(Version { number: 3, ..Version::default() }), ..Reading::default() };
        assert_eq!(strip(&looking, waiting()), plain);
        let restored = reading(&Outcome::Restored { number: 3, before: 7 });
        assert_eq!(strip(&restored, waiting()).text, "Version 3 restored");
    }
}

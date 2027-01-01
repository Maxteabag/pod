//! The text that the one on the panel is held against.

use clarp_core::tr;
use clarp_engine::history::HistoryProblem;
use clarp_presenter::history::reading::around;
use clarp_presenter::history::{self as words, Compared};
use slint::{ComponentHandle, SharedString};

use super::{Of, ensure, rival, viewer, with};
use crate::{App, AppWindow, ArtifactPanelBridge, updates_view};

/// What the text on the panel is held against.
pub(in crate::artifact_panel) enum Against {
    /// `before` is that, and `after` what is on the panel. `asks`: the person
    /// has to choose one of the two.
    Texts { what: Compared, before: SharedString, after: SharedString, asks: bool },
    /// Why there is nothing to hold it against.
    Says(String),
}

pub(in crate::artifact_panel) fn against(app: &App, window: &AppWindow) -> Against {
    if let Some(against) = rival::against(app, window) {
        return against;
    }
    let bridge = window.global::<ArtifactPanelBridge>();
    let (dirty, shown) = (bridge.get_dirty(), bridge.get_source_text());
    let after = if dirty { bridge.get_edit_text() } else { shown.clone() };
    let place = with(|place| (place.of.clone(), place.mounted, place.base, place.clash));
    let (of, mounted, base, asks) = match place {
        Some((of, mounted, base, clash)) => (of, mounted, base, clash),
        None => return Against::Texts { what: Compared::Draft { from: 0 }, before: shown, after, asks: false },
    };
    let (what, number) = match base.filter(|_| dirty) {
        _ if dirty && base.is_none_or(|base| base == mounted) => {
            return Against::Texts { what: Compared::Draft { from: mounted }, before: shown, after, asks };
        }
        Some(base) => (Compared::Draft { from: base }, base),
        None => match older_than(app, &of, mounted) {
            Ok(older) => (Compared::Versions { from: older, to: mounted }, older),
            Err(says) => return Against::Says(says),
        },
    };
    text_of(app, &of, number).map_or_else(Against::Says, |before| Against::Texts { what, before, after, asks })
}

/// The version before `number`. Err with what there is to say while it is not
/// known.
fn older_than(app: &App, of: &Of, number: u64) -> Result<u64, String> {
    let list = with(|place| {
        let versions = place.history.versions()?;
        let more = versions.page.more || versions.page.versions.is_empty();
        Some((around(&versions.page, number).0, versions.reading, more, versions.problem.clone()))
    });
    match list.flatten() {
        Some((Some(older), ..)) => Ok(older),
        Some((None, _, _, Some(why))) => Err(words::why(&why, of.kept())),
        Some((None, false, false, None)) => Err(String::new()),
        Some((None, reading, ..)) => {
            if !reading && ensure(app) {
                with(|place| place.history.more());
            }
            Err(loading())
        }
        None => Err(String::new()),
    }
}

pub(super) fn loading() -> String {
    // i18n: artifacts gallery footer while it loads
    tr!("Loading…")
}

/// What version `number` says. Err with what there is to say while it is not
/// here.
fn text_of(app: &App, of: &Of, number: u64) -> Result<SharedString, String> {
    let known = with(|place| place.beside.as_ref().filter(|(known, _)| *known == number).map(|(_, text)| text.clone()));
    if let Some(text) = known.flatten() {
        return Ok(text);
    }
    let read = with(|place| {
        let beside = place.history.versions()?.beside.as_ref().filter(|beside| beside.number == number)?;
        Some((beside.row.clone(), beside.problem.clone()))
    });
    let problem = match read.flatten() {
        Some((Some(row), _)) => {
            let text = SharedString::from(updates_view::source_of(&row, &origin(app)));
            with(|place| place.beside = Some((number, text.clone())));
            return Ok(text);
        }
        Some((None, problem)) => problem,
        None if ensure(app) => {
            with(|place| place.history.compare_with(number, &place.of.version(number)));
            None
        }
        None => Some(HistoryProblem::Unreachable),
    };
    Err(problem.map_or_else(loading, |why| words::why(&why, of.kept())))
}

/// Where the links in the text on the panel lead to, so that both texts are
/// read in the same way.
fn origin(app: &App) -> String {
    let read = viewer::current_id();
    let session = updates_view::current_report_session(&read).unwrap_or_default();
    app.engine.borrow().selected_report_row(&session, &read).map(|(_, _, origin)| origin.to_owned()).unwrap_or_default()
}

/// The person turned to the differences. What could not be read for them is
/// asked for once more.
pub(in crate::artifact_panel) fn compared_again(app: &App) {
    rival::again(app);
    let failed = with(|place| {
        let versions = place.history.versions()?;
        let beside = versions.beside.as_ref().filter(|beside| beside.problem.is_some()).map(|beside| beside.number);
        (beside.is_some() || versions.problem.is_some()).then_some(beside)
    });
    let Some(beside) = failed.flatten().filter(|_| ensure(app)) else { return };
    with(|place| match beside {
        Some(number) => place.history.compare_with(number, &place.of.version(number)),
        None => place.history.again(),
    });
}

//! What the person wrote in the text on the panel and has not saved. It waits
//! on this computer until they save it or drop it, also while they read
//! something else and while the app is closed.

use std::cell::RefCell;

use clarp_core::org_client::ArtifactEdit;
use clarp_core::versions::VersionPage;
use clarp_engine::history::Outcome;
use clarp_engine::{TextOf, Unsaved};
use clarp_presenter::history as words;
use clarp_presenter::history::reading::Reading;
use slint::{ComponentHandle, SharedString};

use super::{Choice, Of, Place, act, back, canvas, ensure, is_busy, is_elsewhere, may_act, rival, show, show_save_toast, viewer, with};
use crate::people_view::things;
use crate::{App, AppWindow, ArtifactPanelBridge, updates_view};

thread_local! {
    /// What was still being saved or brought back when the person went on to
    /// something else.
    static LEFT: RefCell<Vec<Place>> = const { RefCell::new(Vec::new()) };
}

/// Keeps `text` for the artifact on the panel, if that is a text which can be
/// written anew. None: everything is saved.
pub(super) fn remember(app: &App, text: Option<SharedString>) {
    let Some((of, base, clash)) = with(|place| (place.of.clone(), place.base.unwrap_or(place.mounted), place.clash)) else { return };
    let Some(name) = of.text(app).filter(|_| viewer::shows_its_text()) else { return };
    let unsaved = text.filter(|_| base > 0).map(|text| Unsaved { text: text.into(), base, clash });
    app.engine.borrow_mut().keep_unsaved_text(&name, unsaved);
}

/// The person wrote something, or wrote it away again.
pub(in crate::artifact_panel) fn written(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    remember(app, bridge.get_dirty().then(|| bridge.get_edit_text()));
    // What was dropped before would go over it now.
    let over = with(|place| place.reading.notice.take_if(|notice| notice.choices.contains(&Choice::Draft)).is_some());
    if over == Some(true) {
        show(app, window);
    } else {
        things::say_newer(app, window);
    }
}

/// What the person wrote is there again, now that the artifact is.
pub(super) fn put_back(app: &App, window: &AppWindow) {
    let of = with(|place| place.reading.looking.is_none().then(|| place.of.clone())).flatten();
    let Some(name) = of.filter(|_| viewer::shows_its_text()).and_then(|of| of.text(app)) else { return };
    let Some(unsaved) = app.engine.borrow().unsaved_text(&name) else { return };
    if unsaved.text == window.global::<ArtifactPanelBridge>().get_source_text().as_str() {
        // It was saved, and nobody was there for the answer.
        return app.engine.borrow_mut().keep_unsaved_text(&name, None);
    }
    lay(window, unsaved);
}

/// Lays what the person wrote over the text on the panel.
fn lay(window: &AppWindow, unsaved: Unsaved) {
    let Unsaved { text, base, clash } = unsaved;
    with(|place| {
        // Whoever has to choose, chooses between theirs and the newest.
        place.base = if clash { Some(place.mounted) } else { Some(base).filter(|base| *base != place.mounted) };
        place.clash = clash;
    });
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_dirty() && !bridge.get_editing() {
        bridge.set_tab(if clash { "diff" } else { "source" }.into());
    }
    canvas::put_draft(window, text.into());
}

/// Saves what the person wrote as a new version.
fn keep(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    let from = with(|place| place.base.unwrap_or(place.mounted)).filter(|from| *from > 0);
    let Some(from) = from.filter(|_| canvas::can_save(&bridge) && !is_busy()) else { return };
    if !may_act(app, window) || !ensure(app) {
        return;
    }
    let text = String::from(bridge.get_edit_text());
    let name = with(|place| place.of.clone()).and_then(|of| of.text(app));
    let edit = ArtifactEdit { content: Some(text.clone()), ..ArtifactEdit::on(from) };
    // Nothing is written while it is on its way: it could go over what comes
    // back.
    bridge.set_editing(false);
    with(|place| {
        place.reading.notice = None;
        place.saving = name.map(|name| (name, text));
        place.waits();
        place.history.save(edit);
    });
}

pub(in crate::artifact_panel) fn save(app: &App, window: &AppWindow) {
    act(app, window, keep);
}

/// The person wants to write while the version is still on its way that they
/// would write in.
pub(in crate::artifact_panel) fn write_soon() {
    with(|place| place.writes_soon = true);
}

/// It may be here now.
pub(super) fn write_now(app: &App, window: &AppWindow) {
    let here = with(|place| !place.is_busy() && place.reading.coming.is_none() && std::mem::take(&mut place.writes_soon));
    if here == Some(true) && !is_elsewhere(app, window) {
        canvas::toggle_canvas_edit(app, window);
    }
}

/// The person dropped what they wrote, which was `text`.
pub(in crate::artifact_panel) fn reverted(app: &App, window: &AppWindow, text: SharedString) {
    act(app, window, |app, window| drop_it(app, window, text));
}

/// They can have it back as long as the line over the text says so. What
/// somebody else saved since is what they read now.
fn drop_it(app: &App, window: &AppWindow, text: SharedString) {
    remember(app, None);
    let stood = with(|place| {
        let (base, clash) = (place.base.take(), std::mem::take(&mut place.clash));
        place.dropped = Some(Unsaved { text: text.into(), base: base.unwrap_or(place.mounted), clash });
        (base.is_some(), clash)
    });
    let (behind, clash) = stood.unwrap_or_default();
    if clash {
        // There is only one text left to read.
        window.global::<ArtifactPanelBridge>().set_tab("preview".into());
    }
    if behind {
        back(app, window);
    } else {
        updates_view::refresh_mounted_report(app, window);
    }
    with(|place| place.says(words::clash::dropped()));
}

/// What the person chose where two texts clash, or after they dropped theirs.
pub(super) fn choose(app: &App, window: &AppWindow, choice: Choice) {
    match choice {
        Choice::Mine | Choice::Theirs if with(|place| place.clash) != Some(true) => rival::decide(app, window, choice == Choice::Mine),
        Choice::Mine => keep(app, window),
        Choice::Theirs => {
            let text = canvas::drop_draft(window);
            drop_it(app, window, text);
        }
        Choice::Draft => {
            let Some(unsaved) = with(|place| (place.reading.notice.take(), place.dropped.take()).1).flatten() else { return };
            let text = SharedString::from(unsaved.text.as_str());
            if text == window.global::<ArtifactPanelBridge>().get_source_text() {
                return;
            }
            lay(window, unsaved);
            remember(app, Some(text));
        }
        _ => {}
    }
}

/// The person goes on to something else. What is being done to this one goes
/// on too.
pub(super) fn leave_behind(place: Option<Place>) {
    if let Some(place) = place.filter(Place::is_busy) {
        LEFT.with_borrow_mut(|left| left.push(Place { reading: Reading::default(), stood: None, ..place }));
    }
}

/// They are back before it was done.
pub(super) fn come_back(of: &Of) -> Option<Place> {
    LEFT.with_borrow_mut(|left| left.iter().position(|place| place.of == *of).map(|at| left.swap_remove(at)))
}

/// Tells what became of it, wherever the person is now.
pub(super) fn finish(app: &App, window: &AppWindow) {
    let done: Vec<Place> = LEFT.with_borrow_mut(|left| {
        left.iter_mut().for_each(|place| {
            place.history.pump();
        });
        left.extract_if(.., |place| !place.is_busy()).collect()
    });
    for mut place in done {
        let kept = place.of.kept();
        let Some(outcome) = place.history.take_outcome() else {
            let why = place.history.versions().and_then(|versions| versions.problem.as_ref()).map(|why| words::why(why, kept));
            why.iter().for_each(|why| app.engine.borrow_mut().report_error(why));
            continue;
        };
        let notice = words::notice(&outcome, place.page().unwrap_or(&VersionPage::default()), kept);
        settle_text(app, place.saving.take(), &outcome);
        if matches!(outcome, Outcome::Saved { .. } | Outcome::Restored { .. } | Outcome::Same { .. } | Outcome::Decided { .. }) {
            show_save_toast(window, &notice.text);
        } else {
            let title = place.of.row(app, |row| row["title"].as_str().unwrap_or_default().to_owned()).filter(|title| !title.is_empty());
            let told = title.map_or_else(|| notice.text.clone(), |title| format!("{title}: {}", notice.text));
            app.engine.borrow_mut().report_error(&told);
        }
    }
}

/// What was written waits until the person is back and chooses, unless it was
/// saved. It waits where it did when it was sent: the same ID can mean another
/// computer's artifact by now.
pub(super) fn settle_text(app: &App, saving: Option<(TextOf, String)>, outcome: &Outcome) {
    let Some((name, sent)) = saving else { return };
    let mut engine = app.engine.borrow_mut();
    let waits = engine.unsaved_text(&name);
    let left = left_of(waits, &sent, outcome);
    engine.keep_unsaved_text(&name, left);
}

/// What goes on waiting of `waits`, now that it is known what became of `sent`.
fn left_of(waits: Option<Unsaved>, sent: &str, outcome: &Outcome) -> Option<Unsaved> {
    let waits = waits?;
    match outcome {
        // Something else was written since.
        _ if waits.text != sent => Some(waits),
        Outcome::Saved { .. } => None,
        Outcome::Clash { current, .. } => Some(Unsaved { base: *current, clash: true, ..waits }),
        _ => Some(waits),
    }
}

#[cfg(test)]
mod tests {
    use clarp_engine::history::HistoryProblem;

    use super::*;

    #[test]
    fn only_what_was_sent_is_done_with() {
        let waits = |text: &str| Some(Unsaved { text: text.into(), base: 3, clash: false });
        let (saved, clash) = (Outcome::Saved { current: 4, with: None }, Outcome::Clash { current: 5, places: Vec::new() });
        assert_eq!(left_of(waits("mine"), "mine", &saved), None);
        assert_eq!(left_of(waits("mine"), "mine", &clash), Some(Unsaved { text: "mine".into(), base: 5, clash: true }));
        assert_eq!(left_of(waits("mine"), "mine", &Outcome::Failed(HistoryProblem::Unreachable)), waits("mine"));
        for outcome in [saved, clash] {
            assert_eq!(left_of(waits("other"), "mine", &outcome), waits("other"), "the person wrote something else since");
            assert_eq!(left_of(None, "mine", &outcome), None);
        }
    }
}

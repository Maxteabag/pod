//! What the member's own computers do in the organization on screen: whether
//! they leave out contact details of what the member shares, and whether all
//! of the member's agents read what everybody there can.

use std::cell::RefCell;

use clarp_core::own_choices::Matter;
use clarp_engine::people::{OwnChoices, PeopleChange};
use clarp_presenter::own_choices::{heading, switches};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{STATE, switcher};
use crate::control::bindings::*;
use crate::model_sync::{reuse_nested_model_rc, sync_model_rc_with};
use crate::{App, AppWindow, ComputerChoice, ComputerChoices, ComputersBridge, OrgBridge};

thread_local! {
    /// The computers that are drawn, each with the choices it has.
    static DRAWN: RefCell<Vec<(String, Vec<Matter>)>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn wire(window: &AppWindow) {
    window.global::<ComputersBridge>().bind_choose(|computer, choice, on| {
        // Who reads what the member shares is for them to say, and for nobody
        // who drives this window.
        if crate::control::by_a_person() {
            crate::with_window(|app, _| choose(app, computer, choice, on));
        }
    });
}

fn is_shown(window: &AppWindow) -> bool {
    window.get_surface() == "organization" && window.global::<OrgBridge>().get_active_tab() == "connect"
}

/// Shows what is known, and asks the computers again. They come and go while
/// somebody looks.
pub(crate) fn load(app: &App, window: &AppWindow) {
    if !is_shown(window) {
        return;
    }
    super::calls::draw(app, window);
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    let computers = app.engine.borrow().own_computers();
    app.people.borrow_mut().look_at_choices(&org, computers);
    draw(app, window);
}

pub(crate) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    if changes.iter().any(|change| matches!(change, PeopleChange::OwnChoices(of) if *of == org)) {
        draw(app, window);
    }
}

fn choose(app: &App, computer: i32, choice: i32, on: bool) {
    let chosen = DRAWN.with_borrow(|drawn| {
        let (id, matters) = drawn.get(usize::try_from(computer).ok()?)?;
        Some((id.clone(), *matters.get(usize::try_from(choice).ok()?)?))
    });
    if let Some((id, matter)) = chosen {
        let org = STATE.with_borrow(|st| st.orgs.active.key());
        app.people.borrow_mut().choose(&org, &id, matter, on);
    }
}

fn draw(app: &App, window: &AppWindow) {
    let (org, organization) = STATE.with_borrow(|st| (st.orgs.active.key(), switcher::name(&st.orgs.active)));
    let people = app.people.borrow();
    let known = people.choices(&org);
    let several = known.len() > 1;
    let (drawn, rows): (Vec<_>, Vec<_>) = known.iter().map(|computer| row(computer, several, &organization)).unzip();
    DRAWN.set(drawn);
    let bridge = window.global::<ComputersBridge>();
    // The one that has the keyboard stays.
    let same = |old: &ComputerChoices, new: &mut ComputerChoices| reuse_nested_model_rc(&old.choices, &mut new.choices);
    sync_model_rc_with(&bridge.get_computers(), rows, same, |model| bridge.set_computers(model));
}

fn row(computer: &OwnChoices, several: bool, organization: &str) -> ((String, Vec<Matter>), ComputerChoices) {
    let switches = switches(&computer.choices, organization);
    let matters = switches.iter().map(|switch| switch.matter).collect();
    let choices: Vec<_> = switches.into_iter().map(|switch| ComputerChoice {
        label: switch.label.into(),
        note: switch.note.into(),
        on: switch.on,
        free: switch.free,
    }).collect();
    let shown = ComputerChoices {
        heading: heading(&computer.name, several).into(),
        choices: ModelRc::new(VecModel::from(choices)),
        problem: computer.problem.as_deref().unwrap_or_default().into(),
    };
    ((computer.id.clone(), matters), shown)
}

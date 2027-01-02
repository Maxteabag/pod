//! What the member's agents may do for them in the organization on screen,
//! whether something is taken out of what the member shares, and what each of
//! their own computers does there: whether its agents act for the member,
//! whether it leaves out contact details of what the member shares, and
//! whether all of its agents read what everybody there can.

use std::cell::RefCell;

use clarp_core::org_client::{Act, May, OrgKey};
use clarp_core::own_choices::Matter;
use clarp_engine::people::{OwnChoices, People, PeopleChange};
use clarp_presenter::own_agents::{self, About, Value};
use clarp_presenter::own_choices::{heading, switches};
use clarp_presenter::people::signing_out;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{STATE, switcher};
use crate::control::bindings::*;
use crate::model_sync::{reuse_nested_model_rc, sync_model_rc_with};
use crate::{App, AppWindow, ComputerChoice, ComputerChoices, ComputersBridge, OrgBridge, control};

/// What one line on the page is about.
#[derive(Debug, Clone, PartialEq)]
enum Subject {
    /// The organization keeps it.
    Own(About),
    /// This computer keeps it.
    Computer(String, Matter),
}

thread_local! {
    /// The lines that are drawn, by what they stand under.
    static DRAWN: RefCell<Vec<Vec<Subject>>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn wire(window: &AppWindow) {
    let bridge = window.global::<ComputersBridge>();
    bridge.bind_choose(|section, row, on| choose(section, row, Value::On(on)));
    bridge.bind_answer(|section, row, answer| {
        if let Some(may) = usize::try_from(answer).ok().and_then(|answer| May::ALL.get(answer)) {
            choose(section, row, Value::OneOf(*may));
        }
    });
}

fn is_shown(window: &AppWindow) -> bool {
    window.get_surface() == "organization" && window.global::<OrgBridge>().get_active_tab() == "connect"
}

/// Shows what is known, and asks the organization and the computers again.
/// They come and go while somebody looks.
pub(crate) fn load(app: &App, window: &AppWindow) {
    if !is_shown(window) {
        return;
    }
    super::calls::draw(app, window);
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    let computers = app.engine.borrow().own_computers();
    {
        let mut people = app.people.borrow_mut();
        people.look_at_decided(&org);
        people.look_at_choices(&org, computers);
    }
    draw(app, window);
}

/// What becomes of them when the member signs out here. As long as nobody
/// knows, they may all go.
pub(super) fn say_what_becomes_of_them(app: &App, window: &AppWindow) {
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    let people = app.people.borrow();
    let known = people.organization(&org);
    let devices = known.map(|known| known.devices.as_slice()).unwrap_or_default();
    let (chats, spares) = known.map_or((false, false), |known| (known.abilities.direct_messages, known.abilities.spares_computers));
    window.global::<OrgBridge>().set_signing_out(signing_out(chats, devices, &people.acting_hosts(&org), spares).into());
}

pub(crate) fn people_changed(app: &App, window: &AppWindow, changes: &[PeopleChange]) {
    let org = STATE.with_borrow(|st| st.orgs.active.key());
    if changes.contains(&PeopleChange::Account) {
        say_what_becomes_of_them(app, window);
    }
    let concerned = |change: &PeopleChange| match change {
        PeopleChange::OwnChoices(of) => *of == org,
        PeopleChange::Account => is_shown(window),
        _ => false,
    };
    if changes.iter().any(concerned) {
        draw(app, window);
    }
}

/// Who reads what the member writes and shares, and who acts for them, is for
/// them to say.
fn choose(section: i32, row: i32, value: Value) {
    let subject = DRAWN.with_borrow(|drawn| {
        let section = drawn.get(usize::try_from(section).ok()?)?;
        section.get(usize::try_from(row).ok()?).cloned()
    });
    let Some(subject) = subject else { return };
    crate::with_window(|app, window| {
        let org = STATE.with_borrow(|st| st.orgs.active.key());
        // No agent gives itself more, or takes it on to another computer.
        let may = match (&subject, value) {
            (Subject::Own(About::Readers | About::Act(_)), _) | (Subject::Own(About::Host(_)), Value::On(true)) => control::may_at_their_word,
            _ => control::may,
        };
        if !may(app, &org, Act::Decide) {
            return;
        }
        match (subject, value) {
            (Subject::Computer(id, matter), Value::On(on)) => app.people.borrow_mut().choose(&org, &id, matter, on),
            (Subject::Own(about), value) => {
                if let Some(wish) = about.wish(value) {
                    app.people.borrow_mut().decide(&org, wish);
                }
            }
            _ => {}
        }
        crate::people_view::settle(app, window);
    });
}

/// What is said of the member's agents, or of one of their computers.
#[derive(Default)]
struct Section {
    heading: String,
    rows: Vec<(Subject, ComputerChoice)>,
    problem: String,
    footer: String,
}

fn draw(app: &App, window: &AppWindow) {
    let (org, organization) = STATE.with_borrow(|st| (st.orgs.active.key(), switcher::name(&st.orgs.active)));
    let sections = sections(&app.people.borrow(), &org, &organization);
    DRAWN.set(sections.iter().map(|section| section.rows.iter().map(|(subject, _)| subject.clone()).collect()).collect());
    let rows = sections.into_iter().map(|section| ComputerChoices {
        heading: section.heading.into(),
        choices: ModelRc::new(VecModel::from(section.rows.into_iter().map(|(_, choice)| choice).collect::<Vec<_>>())),
        problem: section.problem.into(),
        footer: section.footer.into(),
    });
    let bridge = window.global::<ComputersBridge>();
    // The one that has the keyboard stays.
    let same = |old: &ComputerChoices, new: &mut ComputerChoices| reuse_nested_model_rc(&old.choices, &mut new.choices);
    sync_model_rc_with(&bridge.get_computers(), rows.collect(), same, |model| bridge.set_computers(model));
}

/// The agents first, then what is shared, then each computer, also one that
/// is not connected.
fn sections(people: &People, org: &OrgKey, organization: &str) -> Vec<Section> {
    let mut sections = Vec::new();
    // It stands under the choice that did not hold.
    let problem = |rows: &[own_agents::Row]| {
        let here = people.decided_problem(org).filter(|(wish, _)| rows.iter().any(|row| row.is_of(wish)));
        here.map(|(_, why)| why.to_owned()).unwrap_or_default()
    };
    let calls = people.organization(org).is_some_and(|org| org.abilities.calls);
    let own = people.own_settings(org);
    let agents = own.map(|own| own_agents::agents(&own, calls)).unwrap_or_default();
    if !agents.is_empty() {
        sections.push(Section {
            heading: own_agents::agents_heading(),
            footer: own_agents::agents_footer(&agents),
            problem: problem(&agents),
            rows: agents.into_iter().map(own_row).collect(),
        });
    }
    if let Some(sharing) = own.as_ref().and_then(own_agents::sharing) {
        sections.push(Section {
            heading: own_agents::sharing_heading(),
            problem: problem(std::slice::from_ref(&sharing)),
            rows: vec![own_row(sharing)],
            ..Section::default()
        });
    }
    let (near, mut hosts) = (people.choices(org), people.acting_hosts(org));
    let several = near.len().max(hosts.len()) > 1;
    for computer in near {
        let host = computer.host_id().and_then(|id| hosts.iter().position(|host| host.id == id)).map(|at| hosts.remove(at));
        let acts: Vec<_> = host.map(|host| own_agents::host(&host, organization)).into_iter().collect();
        sections.push(Section {
            heading: heading(&computer.name, several),
            problem: computer.problem.clone().unwrap_or_else(|| problem(&acts)),
            rows: acts.into_iter().map(own_row).chain(rows(computer, organization)).collect(),
            ..Section::default()
        });
    }
    sections.extend(hosts.iter().map(|host| {
        let acts = own_agents::host(host, organization);
        Section {
            heading: heading(&host.name, several),
            problem: problem(std::slice::from_ref(&acts)),
            rows: vec![own_row(acts)],
            ..Section::default()
        }
    }));
    sections
}

fn own_row(row: own_agents::Row) -> (Subject, ComputerChoice) {
    let (on, answer) = match row.value {
        Value::On(on) => (on, None),
        Value::OneOf(may) => (false, May::ALL.iter().position(|other| *other == may)),
    };
    let choice = ComputerChoice {
        label: row.label.into(),
        note: row.note.into(),
        on,
        free: true,
        answers: if answer.is_some() { answers() } else { ModelRc::default() },
        answer: answer.and_then(|at| i32::try_from(at).ok()).unwrap_or(-1),
    };
    (Subject::Own(row.about), choice)
}

/// One list for every line: a line that says the same as before is not drawn
/// anew under the keyboard.
fn answers() -> ModelRc<SharedString> {
    thread_local! {
        static ANSWERS: RefCell<ModelRc<SharedString>> = RefCell::default();
    }
    let now = own_agents::answers().map(SharedString::from);
    ANSWERS.with_borrow_mut(|known| {
        // In another language they are others.
        if !known.iter().eq(now.iter().cloned()) {
            *known = ModelRc::from(now);
        }
        known.clone()
    })
}

fn rows(computer: &OwnChoices, organization: &str) -> Vec<(Subject, ComputerChoice)> {
    let row = |switch: clarp_presenter::own_choices::Switch| {
        let choice = ComputerChoice { label: switch.label.into(), note: switch.note.into(), on: switch.on, free: switch.free, ..ComputerChoice::default() };
        (Subject::Computer(computer.id.clone(), switch.matter), choice)
    };
    switches(&computer.choices, organization).into_iter().map(row).collect()
}

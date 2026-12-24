//! The groups, rooms and skills an Organization form offers by name. A form
//! keeps the chosen IDs as text separated by commas, as the server reads them.

use std::collections::BTreeMap;

use clarp_presenter::org::split_csv;
use clarp_presenter::org_governance::readable_slug;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::STATE;
use crate::{AppWindow, OrgBridge, OrgPick};

type Picks = ModelRc<OrgPick>;

fn pick(id: &str, label: &str) -> OrgPick {
    OrgPick {
        id: id.into(),
        label: if label.trim().is_empty() { id } else { label }.into(),
    }
}

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

pub(super) fn sync_rooms(w: &AppWindow) {
    let rooms = STATE.with_borrow(|s| model(s.rooms.iter().map(|r| pick(&r.room_id, &r.name))));
    w.global::<OrgBridge>().set_room_picks(rooms);
}

/// Skills the organization shares, those its agents already have, and those
/// loaded for the open chat.
pub(super) fn sync_skills(w: &AppWindow) {
    let mut skills: BTreeMap<String, String> = BTreeMap::new();
    if let Some(app) = crate::app() {
        let engine = app.engine.borrow();
        for skill in engine.loaded_skills_for_session(engine.selected_session()) {
            skills.insert(skill.id, skill.name);
        }
    }
    STATE.with_borrow(|s| {
        for id in s.agents.iter().flat_map(|a| &a.skills) {
            skills.entry(id.clone()).or_default();
        }
    });
    skills.extend(super::enterprise_gov::skill_names());
    let mut picks: Vec<OrgPick> = skills
        .iter()
        .map(|(id, name)| {
            if name.trim().is_empty() { pick(id, &readable_slug(id)) } else { pick(id, name) }
        })
        .collect();
    picks.sort_by_key(|p| p.label.to_lowercase());
    w.global::<OrgBridge>().set_skill_picks(model(picks));
}

/// The names of the skills an agent brings along, in one line.
pub(super) fn skill_names(w: &AppWindow, ids: &[String]) -> String {
    let picks = w.global::<OrgBridge>().get_skill_picks();
    let names: Vec<String> = ids
        .iter()
        .map(|id| {
            picks
                .iter()
                .find(|p| p.id == id.as_str())
                .map_or_else(|| readable_slug(id), |p| p.label.to_string())
        })
        .collect();
    names.join(clarp_core::text::list_comma())
}

/// Rooms for the pickers of a page that does not list them itself.
pub(super) fn load_rooms(w: &AppWindow) {
    if STATE.with_borrow(|s| !s.rooms.is_empty()) {
        return sync_rooms(w);
    }
    let Some((runtime, client, cfg)) = super::current_client(w) else {
        return;
    };
    if !cfg.has_session() {
        return;
    }
    let generation = super::console::epoch();
    runtime.spawn(async move {
        // Without the list the picker says so; the invitation still works.
        let Ok(rooms) = client.list_rooms().await else {
            return;
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = crate::window() else { return };
            if generation != super::console::epoch() {
                return;
            }
            STATE.with_borrow_mut(|s| s.rooms = rooms);
            super::rooms::sync_rooms_model(&w);
        });
    });
}

/// The choices of a menu that holds one value: the choice for none of them
/// first, and a value the list does not know last, so it is never hidden.
fn menu(options: &Picks, none: &str, prefix: &str, current: &str) -> Vec<OrgPick> {
    let mut out: Vec<OrgPick> = options
        .iter()
        .map(|p| pick(&format!("{prefix}{}", p.id), &p.label))
        .collect();
    if !current.is_empty() && !out.iter().any(|p| p.id == current) {
        out.push(pick(
            current,
            current.strip_prefix(prefix).unwrap_or(current),
        ));
    }
    if !none.is_empty() {
        out.insert(0, pick("", none));
    }
    out
}

fn chosen(options: &Picks, csv: &str) -> Vec<OrgPick> {
    split_csv(csv)
        .into_iter()
        .map(|id| {
            options
                .iter()
                .find(|p| p.id == id.as_str())
                .unwrap_or_else(|| pick(&id, ""))
        })
        .collect()
}

fn rest(options: &Picks, csv: &str) -> Vec<OrgPick> {
    let taken = split_csv(csv);
    options
        .iter()
        .filter(|p| !taken.iter().any(|id| p.id == id.as_str()))
        .collect()
}

fn toggled(csv: &str, id: &str) -> String {
    let mut ids = split_csv(csv);
    match ids.iter().position(|known| known == id) {
        Some(at) => drop(ids.remove(at)),
        None => ids.push(id.to_owned()),
    }
    ids.join(", ")
}

pub(super) fn wire(b: &OrgBridge<'_>) {
    b.on_pick_labels(|picks| model(picks.iter().map(|p| p.label)));
    b.on_pick_ids(|picks| model(picks.iter().map(|p| p.id)));
    b.on_pick_menu(|options, none, prefix, current| {
        model(menu(&options, &none, &prefix, &current))
    });
    b.on_picks_chosen(|options, csv| model(chosen(&options, &csv)));
    b.on_picks_rest(|options, csv| model(rest(&options, &csv)));
    b.on_picks_toggled(|csv, id| SharedString::from(toggled(&csv, &id)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picker_offers_names_and_never_hides_a_value_it_does_not_know() {
        let options = model([pick("rail", "Rail"), pick("sales", "Sales")]);
        let ids = |picks: Vec<OrgPick>| {
            picks
                .into_iter()
                .map(|p| p.id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(menu(&options, "All groups", "group:", "")),
            ["", "group:rail", "group:sales"]
        );
        assert_eq!(
            menu(&options, "", "group:", "group:old")
                .last()
                .unwrap()
                .label,
            "old"
        );
        assert_eq!(
            chosen(&options, "sales, gone")
                .iter()
                .map(|p| p.label.as_str())
                .collect::<Vec<_>>(),
            ["Sales", "gone"]
        );
        assert_eq!(ids(rest(&options, "sales")), ["rail"]);
        assert_eq!(toggled("rail", "sales"), "rail, sales");
        assert_eq!(toggled("rail, sales", "rail"), "sales");
    }
}

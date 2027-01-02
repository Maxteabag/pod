//! The member's devices on the Account page, and their computers that run
//! agents: a new one is allowed to read their chats, and any of them is
//! signed out from here.

use std::rc::Rc;

use clarp_core::org_client::{Act, OrgKey};
use clarp_presenter::people::{OwnDevice, own_devices};

use super::{PAGE, Page, act, turn};
use crate::control::bindings::*;
use crate::model_sync::sync_model_rc;
use crate::org_view::account::{self as organizations, Belongs};
use crate::{AccountBridge, AccountDevice, App, control};

fn of(app: &App, org: &Belongs) -> Vec<OwnDevice> {
    let people = app.people.borrow();
    let Some(known) = people.organization(&org.key) else { return Vec::new() };
    own_devices(&org.name, &known.devices, &people.acting_hosts(&org.key), known.abilities.spares_computers)
}

/// What the window calls a device. No other organization's has that name.
fn named(key: &OrgKey, device: &str) -> String {
    format!("{key} {device}")
}

fn row(org: &Belongs, device: OwnDevice, note: String) -> AccountDevice {
    AccountDevice {
        id: named(&org.key, &device.id).into(),
        name: device.name.into(),
        note: note.into(),
        current: device.current,
        question: device.question.into(),
        can_be_stolen: device.can_be_stolen,
    }
}

/// Those that wait in any organization are on top, and all of the one whose
/// profile is shown further down. The one that is asked about can be gone.
pub(super) fn fill(app: &Rc<App>, bridge: &AccountBridge<'_>, mine: &[Belongs], page: &mut Page) {
    let (mut waiting, mut others) = (Vec::new(), Vec::new());
    for org in mine {
        for device in of(app, org) {
            if device.waits {
                let place = if mine.len() > 1 { org.name.as_str() } else { "" };
                let note = [place, &device.note].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ");
                waiting.push(row(org, device, note));
            } else if Some(&org.key) == page.key.as_ref() {
                let note = device.note.clone();
                others.push(row(org, device, note));
            }
        }
    }
    page.signing_out = page.signing_out.take().filter(|id| waiting.iter().chain(&others).any(|row| row.id == id.as_str()));
    bridge.set_signing_out(page.signing_out.clone().unwrap_or_default().into());
    sync_model_rc(&bridge.get_devices(), waiting, |model| bridge.set_devices(model));
    sync_model_rc(&bridge.get_own_devices(), others, |model| bridge.set_own_devices(model));
    let people = app.people.borrow();
    let refused = mine.iter().find_map(|org| people.organization(&org.key)?.account.device_problem.clone());
    bridge.set_device_problem(refused.unwrap_or_default().into());
}

/// The device that the window calls `id`, if the member decides about it
/// themselves or lets whoever asks do it (`may`). It can be in another
/// organization than the one whose profile is shown, and there they may allow
/// other things.
fn find(app: &Rc<App>, id: &str, may: fn(&App, &OrgKey, Act) -> bool) -> Option<(OrgKey, OwnDevice)> {
    organizations::mine(app).into_iter().find_map(|org| {
        let device = of(app, &org).into_iter().find(|device| named(&org.key, &device.id) == id)?;
        may(app, &org.key, Act::Decide).then_some((org.key, device))
    })
}

pub(super) fn wire(bridge: &AccountBridge<'_>) {
    bridge.bind_approve_device(|id| act(|app, _| {
        if let Some((key, device)) = find(app, &id, control::may_at_their_word).filter(|(_, device)| device.waits) {
            app.people.borrow_mut().approve_device(&key, &device.id);
        }
    }));
    bridge.bind_ask_sign_out(|id| turn(|page| page.signing_out = (!id.is_empty()).then(|| id.into())));
    bridge.bind_sign_out_device(|id, stolen| act(|app, _| {
        // This computer is left the way the organization is.
        let Some((key, device)) = find(app, &id, control::may).filter(|(_, device)| !device.current) else { return };
        // Only what the person was asked about.
        let asked = PAGE.with_borrow_mut(|page| page.signing_out.take_if(|asked| *asked == id.as_str()));
        if asked.is_some() {
            app.people.borrow_mut().sign_out(&key, device.sign_out(stolen));
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_of_two_organizations_are_never_taken_for_each_other() {
        let (alpha, beta) = (OrgKey::new("org-alpha", "https://alpha.example.test"), OrgKey::new("org-beta", "https://beta.example.test"));
        assert_ne!(named(&alpha, "dev_phone"), named(&beta, "dev_phone"));
    }
}

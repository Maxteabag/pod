//! Tells the source of teammates' chats which organizations the member
//! belongs to, and whether they are signed in there. That is wanted from the
//! start, whether or not the Organization page is ever opened.

use std::cell::RefCell;
use std::rc::Rc;

use clarp_core::org_client::{OrgConnection, OrgKey};
use clarp_engine::people::{Access, Membership};

use super::{OrgState, STATE, live, look_up, read_connections, renewal, switcher};
use crate::{App, AppWindow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signed {
    /// The credential store was not asked yet.
    Soon,
    Out,
    /// The organization has taken the member out.
    Removed,
    In,
}

/// What the source knows of one. Tokens are not in it: its client renews
/// itself, and new ones change nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Told {
    key: OrgKey,
    user: String,
    name: String,
    color: Option<usize>,
    signed: Signed,
}

thread_local! {
    static TOLD: RefCell<Option<Vec<Told>>> = const { RefCell::new(None) };
}

/// Looks up the member's organizations and sign-ins as the app starts.
pub(crate) fn begin(app: &Rc<App>, window: &AppWindow) {
    for org in read_connections(app) {
        look_up(app, org);
    }
    live::sync(window);
}

/// Says what is different from the last time.
pub(super) fn sync() {
    let Some(app) = crate::app() else { return };
    let Some(members) = STATE.with_borrow(OrgState::members) else { return };
    let now: Vec<_> = members.iter().map(|(org, signed)| told(org, *signed)).collect();
    if TOLD.with_borrow(|before| before.as_ref() == Some(&now)) {
        return;
    }
    TOLD.set(Some(now.clone()));
    let memberships = members.into_iter().map(|(connection, signed)| {
        let access = match signed {
            Signed::Soon => Access::Soon,
            Signed::Out => Access::Ended,
            Signed::Removed => Access::Removed,
            Signed::In => Access::Open(renewal::client(&connection)),
        };
        Membership { connection, access }
    });
    app.people.borrow_mut().set_memberships(memberships.collect());
    app.engine.borrow_mut().with_panes(|panes| panes.leave_organizations(|key| now.iter().any(|told| told.key == *key)));
    slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_window(|app, _| crate::pump_now(app)));
}

fn told(org: &OrgConnection, signed: Signed) -> Told {
    Told { key: org.key(), user: org.user_id.clone(), name: switcher::name(org), color: org.color, signed }
}

impl OrgState {
    /// None until the organizations were read: an empty list would say that
    /// the member has left them all.
    fn members(&self) -> Option<Vec<(OrgConnection, Signed)>> {
        let signed = |org: &OrgConnection| match org.has_session() {
            true => Signed::In,
            false if self.removed.contains(&org.key()) => Signed::Removed,
            false if self.signed_out(org) => Signed::Out,
            false => Signed::Soon,
        };
        let named = |org: &OrgConnection| OrgConnection { org_name: switcher::name(org), ..org.clone() };
        self.known.then(|| self.orgs.all().filter(|org| org.is_member()).map(|org| (named(org), signed(org))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn org(access: &str) -> OrgConnection {
        OrgConnection {
            org_id: "org-alpha".into(),
            base_url: "https://alpha.example.test".into(),
            user_id: "usr_alice".into(),
            access_token: access.into(),
            ..Default::default()
        }
    }

    #[test]
    fn nobody_is_told_that_all_were_left_before_they_were_read() {
        let mut state = OrgState::default();
        assert!(state.members().is_none());
        state.known = true;
        assert_eq!(state.members().map(|members| members.len()), Some(0));
    }

    #[test]
    fn signed_out_is_only_said_once_the_store_was_asked() {
        let mut state = OrgState { known: true, ..Default::default() };
        state.orgs.active = org("");
        let signed = |state: &OrgState| state.members().unwrap()[0].1;
        assert_eq!(signed(&state), Signed::Soon);
        state.looked_up.insert(org("").key());
        assert_eq!(signed(&state), Signed::Out);
        state.removed.insert(org("").key());
        assert_eq!(signed(&state), Signed::Removed, "signing in again would not help");
        state.orgs.active = org("access-1");
        assert_eq!(signed(&state), Signed::In);
    }

    #[test]
    fn new_tokens_are_nothing_new() {
        assert_eq!(told(&org("access-1"), Signed::In), told(&org("access-2"), Signed::In));
        assert_ne!(told(&org("access-1"), Signed::In), told(&org(""), Signed::Out));
        let other = OrgConnection { user_id: "usr_bob".into(), ..org("access-1") };
        assert_ne!(told(&org("access-1"), Signed::In), told(&other, Signed::In), "another account");
    }
}

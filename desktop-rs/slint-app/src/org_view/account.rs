//! What the Account page shows of the member's organizations, and what it does
//! with them. What the member is called in them is in
//! [`clarp_engine::people`].

use std::rc::Rc;

use clarp_core::org_client::{OrgConnection, OrgKey};
use clarp_net::org::OrgHttpClient;
use clarp_presenter::org_governance::role_name;
use slint::{Color, ComponentHandle};

use super::rooms::stop_room_stream;
use super::{STATE, credentials, know_connections, live, load_page, open, show_connection, show_tab, switcher};
use crate::{App, AppWindow, OrgBridge, people_view};

/// One organization the member belongs to.
pub(crate) struct Belongs {
    pub key: OrgKey,
    pub name: String,
    pub letters: String,
    pub color: Color,
    pub address: String,
    pub role: String,
}

/// All of them, in the order they were joined.
pub(crate) fn mine(app: &Rc<App>) -> Vec<Belongs> {
    know_connections(app);
    let belongs = |org: &OrgConnection| {
        let name = switcher::name(org);
        Belongs {
            key: org.key(),
            letters: switcher::letters(&name),
            name,
            color: switcher::mark(org.color),
            address: switcher::address(org),
            role: role_name(&org.role),
        }
    };
    STATE.with_borrow(|st| st.orgs.all().filter(|org| org.is_member()).map(belongs).collect())
}

/// The member's ID in an organization, and what it is called.
pub(crate) fn member_of(key: &OrgKey) -> Option<(String, String)> {
    STATE.with_borrow(|st| {
        let org = st.orgs.all().find(|org| org.is_member() && org.key() == *key)?;
        Some((org.user_id.clone(), switcher::name(org)))
    })
}

/// The one on the Organization page, if the member has an account there.
pub(crate) fn on_screen(app: &Rc<App>) -> Option<OrgKey> {
    know_connections(app);
    STATE.with_borrow(|st| st.orgs.active.is_member().then(|| st.orgs.active.key()))
}

/// Where on the Organization page the member wants to be.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    /// Where they were last.
    Last,
    SignIn,
    Join,
}

/// Opens the Organization page, on the organization `key` when one is named.
pub(crate) fn visit(app: &Rc<App>, window: &AppWindow, key: Option<&OrgKey>, page: Page) {
    know_connections(app);
    if let Some(key) = key.filter(|key| STATE.with_borrow(|st| st.orgs.active.key() != **key)) {
        switcher::switch(window, key);
    }
    open(app, window);
    match page {
        Page::Last => {}
        Page::SignIn => {
            show_tab(window, "setup");
        }
        Page::Join => {
            show_tab(window, "connect");
            window.global::<OrgBridge>().set_join_form(true);
        }
    }
}

/// Takes the organization off this computer, with everything that was saved of
/// it. The next one takes its place on the page.
pub(crate) fn leave(app: &Rc<App>, window: &AppWindow, key: &OrgKey) {
    let shown = STATE.with_borrow(|st| st.orgs.active.key() == *key);
    if shown {
        stop_room_stream();
    }
    let left = STATE.with_borrow_mut(|st| {
        st.removed.remove(key);
        st.looked_up.remove(key);
        if shown {
            st.owner = Default::default();
        }
        st.orgs.forget(key, app.engine.borrow_mut().settings_mut())
    });
    let Some(left) = left else { return };
    credentials::forget(app, &left);
    end_there(left);
    app.engine.borrow_mut().forget_drafts_of(key);
    people_view::list::forget(app, key);
    if shown {
        show_connection(window);
        load_page(window, false);
    }
    switcher::sync(window);
    // Its chats go when the others are told of again.
    live::sync(window);
}

/// Ends this computer's sign-in at the organization too, if it can be reached.
/// One that stayed would count as a device that can allow the next one, and
/// nobody has it any more.
pub(super) fn end_there(left: OrgConnection) {
    if left.device_id.is_empty() || !left.has_session() {
        return;
    }
    crate::platform::runtime::handle().spawn(async move {
        let at = |access: &str| OrgHttpClient::new(left.effective_base_url(), access);
        if at(&left.access_token).revoke_device(&left.device_id).await.is_err()
            && let Ok(renewed) = at("").renew(&left.refresh_token).await
        {
            // Access lasts an hour. There is nobody else left to renew it.
            let _ = at(&renewed.access_token).revoke_device(&left.device_id).await;
        }
    });
}

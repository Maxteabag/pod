//! What an agent does with the organizations by name, and what it is told of
//! them. The member joins, never a command, and what is shared goes to the
//! organization the command names or nowhere.

use std::rc::Rc;

use clarp_core::org_client::{OrgConnection, OrgKey, OrgPublishArtifact, canonical_origin};
use clarp_engine::Engine;
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{STATE, artifacts, auth, know_connections, live, put_invitation, show_tab, switcher};
use crate::control::field;
use crate::control::registry::DesktopCommand;
use crate::launch::protocol::Link;
use crate::{App, AppWindow, OrgBridge, OrgGovBridge};

pub(crate) fn apply(command: DesktopCommand, app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    know_connections(app);
    match command {
        DesktopCommand::OrgSwitch => switch(app, window, params),
        DesktopCommand::OrgJoin => join(app, window, params),
        _ => share(app, window, params),
    }
}

/// The membership a command names. One this computer may not tell of is as
/// unknown as any other.
fn membership(app: &App, params: &Value) -> Result<OrgKey, String> {
    let named = field(params, "org_id")?.trim();
    let origin = params["origin"].as_str().map(canonical_origin);
    let may = app.engine.borrow().may_tell_of();
    let mut found = STATE.with_borrow(|st| {
        let members = st.orgs.all().filter(|org| org.is_member() && org.org_id == named && may(org));
        members.map(OrgConnection::key).filter(|key| origin.as_ref().is_none_or(|origin| key.origin == *origin)).collect::<Vec<_>>()
    });
    match (found.pop(), found.is_empty()) {
        (Some(key), true) => Ok(key),
        (Some(_), false) => Err(format!("more than one organization is called {named}: add its origin")),
        (None, _) => Err(format!("not a member of {named}")),
    }
}

fn switch(app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    let key = membership(app, params)?;
    let there = STATE.with_borrow(|st| st.orgs.active.key() == key) || switcher::switch(window, &key);
    there.then_some(()).ok_or_else(|| "organization unavailable".into())
}

/// Puts an invitation in the form. The form says where it leads, and the
/// member joins there or does not.
fn join(app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    let link = field(params, "link")?.trim();
    // The link holds a secret, so it is not repeated.
    auth::invitation(link, "").map_err(|_| "not an invitation that says where it leads")?;
    if window.global::<OrgGovBridge>().get_managed_host_busy() {
        return Err("a sign-in is under way".into());
    }
    if window.get_surface() == "organization" {
        show_tab(window, "connect");
        put_invitation(window, link);
    } else {
        Link::Join(link).open(app, window);
    }
    Ok(())
}

fn share(app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    let key = membership(app, params)?;
    let shown = STATE.with_borrow(|st| st.orgs.active.clone());
    if shown.key() != key {
        return Err(format!("{key} is not on screen: use org.switch first"));
    }
    if window.get_surface() != "organization" || !shown.has_session() {
        return Err(format!("open the organization route, signed in to {key}, first"));
    }
    let optional = |name: &str, otherwise: &str| {
        let given = params[name].as_str().map(str::trim).filter(|given| !given.is_empty());
        given.unwrap_or(otherwise).to_owned()
    };
    let scope = optional("scope", "org");
    let group = scope.strip_prefix("group:").is_some_and(|group| !group.trim().is_empty());
    if !group && !matches!(scope.as_str(), "org" | "private") {
        return Err("scope is org, private or group:<slug>".into());
    }
    let request = OrgPublishArtifact {
        title: field(params, "title")?.trim().to_owned(),
        content: field(params, "content")?.to_owned(),
        summary: optional("summary", ""),
        content_type: optional("content_type", "text/markdown"),
        scope,
        source_room_id: None,
        source_agent: None,
    };
    artifacts::publish(window, request, false);
    Ok(())
}

/// The organizations as a computer that controls this window may know them,
/// and what their page shows. A computer that one organization manages hears
/// of no other. Neither tokens nor codes are part of it.
pub(crate) fn describe(engine: &Engine, window: &AppWindow) -> (Value, Value) {
    let may = engine.may_tell_of();
    STATE.with_borrow(|st| {
        let shown = st.orgs.active.key();
        let row = |org: &OrgConnection| {
            let key = org.key();
            json!({
                "org_id": org.org_id,
                "origin": key.origin,
                "name": switcher::name(org),
                "user_id": org.user_id,
                "role": org.role,
                "active": key == shown,
                "signed_in": !st.signed_out(org),
                "unseen": if key == shown { 0 } else { live::unseen(&key) },
                "color": switcher::hex(org),
            })
        };
        let organizations = st.orgs.all().filter(|org| org.is_member() && may(org)).map(row).collect();
        let page = (window.get_surface() == "organization" && may(&st.orgs.active)).then(|| {
            let b = window.global::<OrgBridge>();
            let artifact = st.selected_artifact.as_ref().map(|open| &open.summary);
            json!({
                "tab": b.get_active_tab().as_str(),
                "artifact": artifact.map(|open| json!({"id": open.artifact_id, "revision": open.revision})),
                "status": b.get_status_message().as_str(),
                "error": b.get_error_message().as_str(),
            })
        });
        (organizations, page.into())
    })
}

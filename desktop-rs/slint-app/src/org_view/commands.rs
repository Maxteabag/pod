//! What an agent does with the organizations by name, and what it is told of
//! them. The member joins, never a command, and what is shared goes to the
//! organization the command names or nowhere. To a teammate it can write a
//! draft, which the member sends or does not.

use std::rc::Rc;

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{Act, OrgConnection, OrgKey, OrgPublishArtifact, ProfileChange, canonical_origin};
use clarp_engine::Engine;
use clarp_engine::people::People;
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{STATE, artifacts, console, joining, know_connections, live, put_invitation, show_tab, switcher};
use crate::control::{self, field};
use crate::control::registry::DesktopCommand;
use crate::launch::protocol::Link;
use crate::{App, AppWindow, OrgBridge, OrgGovBridge, account_view, call_view, people_view};

pub(crate) fn apply(command: DesktopCommand, app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    know_connections(app);
    match command {
        DesktopCommand::OrgSwitch => switch(app, window, params),
        DesktopCommand::OrgJoin => join(app, window, params),
        DesktopCommand::OrgAccount => {
            account_view::open(app, window);
            Ok(())
        }
        DesktopCommand::OrgProfile => profile(app, window, params),
        DesktopCommand::OrgDirectOpen => {
            let chat = met(app, params)?;
            control::routes::clear(app, window);
            people_view::open(app, window, &chat);
            Ok(())
        }
        DesktopCommand::OrgDirectSend => write(app, window, params),
        DesktopCommand::OrgCallStart => {
            let chat = met(app, params)?;
            if !call_view::can_call(app, &chat) {
                return Err("this teammate cannot be called".into());
            }
            call_view::start(app, window, &chat, params["video"] == true);
            Ok(())
        }
        DesktopCommand::OrgCallAnswer => {
            let chat = rings(app)?;
            call_view::answer(app, window, &chat, params["camera"] != false);
            Ok(())
        }
        DesktopCommand::OrgCallDecline => {
            let chat = rings(app)?;
            call_view::decline(app, window, &chat);
            Ok(())
        }
        DesktopCommand::OrgCallEnd => {
            if !call_view::is_shown(app) {
                return Err("there is no call with a teammate".into());
            }
            call_view::end(app, window);
            Ok(())
        }
        DesktopCommand::OrgCallConsent => consent(app, window, params),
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

/// Changes the member's name, their few words or both in one organization.
/// The receipt means that it was asked for there.
fn profile(app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    let key = membership(app, params)?;
    let given = |name: &str| params[name].as_str().map(str::to_owned);
    let change = ProfileChange { name: given("name"), bio: given("bio") };
    if change.is_empty() {
        return Err("missing name or bio".into());
    }
    if !control::may(app, &key, Act::Decide) {
        return Err("the profile is for the person to change".into());
    }
    let saving = |people: &People| people.organization(&key).is_some_and(|org| org.account.saving);
    if saving(&app.people.borrow()) {
        return Err("the profile is being saved already".into());
    }
    app.people.borrow_mut().save_profile(&key, change);
    people_view::settle(app, window);
    let people = app.people.borrow();
    match people.organization(&key).and_then(|org| org.account.problem.clone()) {
        Some(problem) if !saving(&people) => Err(problem),
        _ => Ok(()),
    }
}

/// The chat a command names. No answer repeats who it is with.
fn teammate(app: &App, params: &Value) -> Result<ChatKey, String> {
    let org = membership(app, params)?;
    let user = UserId::new(field(params, "user_id")?.trim()).ok_or("no such teammate")?;
    if app.people.borrow().organization(&org).is_none_or(|there| *there.me() == user) {
        return Err("no such teammate".into());
    }
    Ok(ChatKey::Teammate { org, user })
}

/// The same, where the two have met: a chat with somebody new is begun by the
/// member, or by an agent that uses this app for them.
fn met(app: &App, params: &Value) -> Result<ChatKey, String> {
    let chat = teammate(app, params)?;
    let begins = !people_view::has_met(app, &chat);
    if begins && !control::may_in(app, &chat, Act::Decide) { Err("there is no chat with this teammate yet".into()) } else { Ok(chat) }
}

/// The chat of whoever rings first.
fn rings(app: &App) -> Result<ChatKey, String> {
    app.people.borrow().rings().first().map(|ring| ring.chat.clone()).ok_or_else(|| "nobody calls".into())
}

/// The stage takes the answer as from its buttons, and only from the member.
fn consent(app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    let asks = app.people.borrow().call().map(|call| call.asks());
    let action = match (field(params, "answer")?, asks) {
        (_, None) => return Err("there is no call with a teammate".into()),
        ("withdraw", _) => "turn-off",
        ("no", _) => "no",
        ("yes", Some(true)) => "yes",
        ("yes", _) => return Err("this call asks nothing".into()),
        _ => return Err("answer is yes, no or withdraw".into()),
    };
    call_view::act(app, window, action, "");
    Ok(())
}

/// Whether what is asked for now is sent, and not left for the member to send.
fn sends(app: &App, chat: &ChatKey) -> bool {
    let ChatKey::Teammate { org, .. } = chat else { return false };
    control::is_remote() && control::lets(app, org, Act::Write)
}

/// What the receipt of a command says besides that it was done.
pub(crate) fn outcome(command: DesktopCommand, app: &App, params: &Value) -> Option<Value> {
    (command == DesktopCommand::OrgDirectSend).then(|| json!({"sent": teammate(app, params).is_ok_and(|chat| sends(app, &chat))}))
}

/// Writes to a teammate for the member, where they let their agents do that.
/// Everybody else puts the words where the member can read them and send them.
fn write(app: &Rc<App>, window: &AppWindow, params: &Value) -> Result<(), String> {
    let (chat, text) = (met(app, params)?, field(params, "text")?);
    if sends(app, &chat) {
        let sent = app.people.borrow_mut().send(&chat, text, Vec::new());
        people_view::settle(app, window);
        return if sent { Ok(()) } else { Err("nothing can be sent to this teammate now".into()) };
    }
    control::routes::clear(app, window);
    people_view::open(app, window, &chat);
    app.add_to_draft(&chat, text);
    Ok(())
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
    joining::invitation(link, "").map_err(|_| "not an invitation that says where it leads")?;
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
        kind: String::new(),
        turn: String::new(),
    };
    artifacts::publish(window, request, false);
    Ok(())
}

/// The organizations as a computer that controls this window may know them,
/// and what their page shows. A computer that one organization manages hears
/// of no other. Neither tokens nor codes are part of it, nor who else is in
/// them.
pub(crate) fn describe(engine: &Engine, people: &People, window: &AppWindow) -> (Value, Value) {
    let may = engine.may_tell_of();
    let profile = |key: &OrgKey| {
        let org = people.organization(key)?;
        let member = &org.profile.as_ref()?.member;
        Some(json!({
            "name": member.name,
            "bio": member.bio,
            "saving": org.account.saving,
            "error": org.account.problem.as_deref().unwrap_or_default(),
        }))
    };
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
                "profile": profile(&key),
            })
        };
        let organizations = st.orgs.all().filter(|org| org.is_member() && may(org)).map(row).collect();
        let page = (window.get_surface() == "organization" && may(&st.orgs.active)).then(|| {
            let b = window.global::<OrgBridge>();
            let artifact = st.selected_artifact.as_ref().map(|open| &open.summary);
            // Some of its pages say in a place of their own what went wrong.
            let problem = Some(b.get_error_message()).filter(|said| !said.is_empty());
            let problem = problem.unwrap_or_else(|| console::problem(window));
            // What the member is asked to agree to, in the words that they
            // have to read, and what says yes to it.
            let yes = if b.get_join_agreement() { Some("ui.org.submit_join") } else { b.get_asks_about_calls().then_some("ui.org.answer_about_calls") };
            let agreement = yes.map(|command| json!({"command": command, "text": window.global::<crate::CallText>().get_agreement().as_str()}));
            json!({
                "tab": b.get_active_tab().as_str(),
                "agreement": agreement,
                "artifact": artifact.map(|open| json!({"id": open.artifact_id, "revision": open.revision})),
                "status": b.get_status_message().as_str(),
                "error": problem.as_str(),
            })
        });
        (organizations, page.into())
    })
}

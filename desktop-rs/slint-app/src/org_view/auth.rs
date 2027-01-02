//! Organization connection health, auth/bootstrap/invite/device/runner, OIDC, and SCIM callbacks.

use crate::control::bindings::*;
use clarp_core::org_client::{self, Act, OrgAuthSession, OrgHealth, OrgJoinLink, OrgOidcConfig, console::is_above};
use clarp_core::people::CALL_TEXT;
use clarp_net::org::OrgHttpClient;
use slint::{ComponentHandle, SharedString};

use crate::{AppWindow, OrgBridge, OrgScimUserItem, model_sync};

use super::{
    STATE, apply_profile_to_bridge, client_at_their_word, client_to, current_client, format_role_map, is_connection_tab,
    know_connections, load_tab, parse_role_map, set_busy, set_error, set_status, show_connection, split_csv, use_typed_address,
};
use super::rooms::stop_room_stream;
use super::{console, credentials, live, renewal, workspace};

// ---- Async actions

pub(super) fn run_check_health(window: &AppWindow) {
    check(window, true);
}

/// Asks the address which organization it is, and that one whether the member
/// still belongs. What is wrong is always said, and what is right if `told`.
pub(super) fn check(window: &AppWindow, told: bool) {
    let Some((runtime, client, org)) = current_client() else {
        return;
    };
    // An older version joined at any address. Nobody is signed in there now.
    if org.is_member() && !org_client::keeps_secrets(&org.effective_base_url()) {
        return set_error(window, needs_encryption());
    }
    if told {
        set_busy(window, true);
    }
    let generation = console::epoch();
    runtime.spawn(async move {
        let health = client.healthz().await;
        // The access is for the organization that gave it, not for another one
        // that answers at its address now.
        let same = health
            .as_ref()
            .is_ok_and(|h| org.org_id.is_empty() || h.org_id.is_empty() || h.org_id == org.org_id);
        let member = if same && org.has_session() { Some(client.me().await) } else { None };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if console::epoch() != generation { return; }
            let Ok(health) = health else {
                window.global::<OrgBridge>().set_server_healthy(false);
                // i18n: Organization, the address check did not reach the organization
                return set_error(&window, clarp_core::tr!("Check the organization’s address and your connection, then try again."));
            };
            if !identify(&window, &health) {
                window.global::<OrgBridge>().set_server_healthy(false);
                // i18n: Organization, the server at this address says it is another organization than the member's; {} is the member's organization
                return set_error(&window, clarp_core::tr!("Another organization answers at this address now. Ask {} for its new address.", org.org_name));
            }
            match member {
                Some(Ok(profile)) => {
                    apply_profile_to_bridge(&window, &profile);
                    if told {
                        // i18n: Organization, next steps for a signed-in member
                        set_status(&window, clarp_core::tr!("Connected to {}. Open Rooms or Agents to start chatting.", health.org_name));
                    }
                    if console::epoch() != generation {
                        // The member's rights changed, so what the page had
                        // asked for before that is not taken.
                        set_busy(&window, false);
                        let tab = window.global::<OrgBridge>().get_active_tab();
                        if profile.active && !is_connection_tab(&tab) {
                            load_tab(&window, &tab);
                        }
                    }
                }
                Some(Err(_)) => console::denied(&window),
                None if told => {
                    // i18n: Organization, address check confirms which organization answered
                    set_status(&window, clarp_core::tr!("Found {}. Check the organization’s name before joining.", health.org_name));
                }
                None => {}
            }
        });
    });
}

/// Takes the name and the ID the server gives. False when it now says it is
/// another organization than the one the member belongs to.
fn identify(window: &AppWindow, health: &OrgHealth) -> bool {
    let Some(app) = crate::app() else { return false };
    let (before, after, same) = STATE.with_borrow_mut(|st| {
        let before = st.orgs.active.clone();
        let same = st.orgs.identify(&health.org_id, &health.org_name, app.engine.borrow_mut().settings_mut());
        st.own_workspace(window);
        (before, st.orgs.active.clone(), same)
    });
    if !same {
        return false;
    }
    if before.key() != after.key() && before.has_secrets() {
        // An older version did not store the ID. Now the session has its name.
        credentials::forget(&app, &before);
        credentials::keep(&app, &after);
    }
    let bridge = window.global::<OrgBridge>();
    bridge.set_server_healthy(health.ok);
    bridge.set_org_name(after.org_name.into());
    bridge.set_org_id(after.org_id.into());
    bridge.set_org_public_key(health.public_key.clone().into());
    bridge.set_org_version(health.version.clone().into());
    super::switcher::sync(window);
    true
}

/// Takes a session somebody just got, and shows its organization. The others
/// keep theirs.
pub(super) fn save_auth_session(
    window: &AppWindow,
    base_url: &str,
    found: &OrgHealth,
    session: &OrgAuthSession,
    notice: &str,
) {
    let Some(app) = crate::app() else { return };
    know_connections(&app);
    stop_room_stream();
    let org = STATE.with_borrow_mut(|st| {
        let mut engine = app.engine.borrow_mut();
        st.orgs.sign_in(base_url, &found.org_id, &found.org_name, session, engine.settings_mut());
        let key = st.orgs.active.key();
        st.removed.remove(&key);
        st.ended.remove(&key);
        st.orgs.active.clone()
    });
    credentials::keep(&app, &org);
    show_connection(window);
    apply_profile_to_bridge(window, &session.user);
    set_status(window, notice);
    live::sync(window);
    run_check_health(window);
}

/// Ends the session on screen, and at the organization unless it is `known`
/// there already. The page stays, to sign in there again.
fn end_session(window: &AppWindow, known: bool) {
    let Some(app) = crate::app() else { return };
    stop_room_stream();
    let left = STATE.with_borrow_mut(|st| {
        st.owner = Default::default();
        st.orgs.sign_out(app.engine.borrow_mut().settings_mut())
    });
    credentials::forget(&app, &left);
    app.engine.borrow_mut().forget_drafts_of(&left.key());
    if !known {
        super::goodbyes::say(&app, &left);
    }
    super::managed_host::note(window, "");
    show_connection(window);
    live::sync(window);
}

/// The organization at the typed address, if a setup key or a sign-in may be
/// sent there. Nobody is signed in with that yet, so no account goes along.
fn at_typed_address(window: &AppWindow) -> Option<(tokio::runtime::Handle, OrgHttpClient, org_client::OrgConnection)> {
    use_typed_address(window);
    let (runtime, _, org) = current_client()?;
    let address = org.effective_base_url();
    if org_client::keeps_secrets(&address) {
        return Some((runtime, OrgHttpClient::new(address, ""), org));
    }
    set_error(window, needs_encryption());
    None
}

fn needs_encryption() -> String {
    // i18n: Organization, the invitation code needs a separate address
    clarp_core::tr!("Enter the organization’s full address, including https://.")
}

fn device_name(typed: &str) -> &str {
    if typed.trim().is_empty() { "Pod Desktop" } else { typed.trim() }
}

enum Joining {
    Done(OrgHealth, Box<OrgAuthSession>),
    /// Calls there become text. Whoever joins agrees to it, so they read
    /// first what that means. The code was not sent yet.
    Agree,
}

/// Redeems an invitation. It counts once, so the address first says which
/// organization it is: a link that names another one is not for it. `agreed`:
/// the number of the text about calls that stands above the button.
async fn join(client: &OrgHttpClient, invite: &OrgJoinLink, device: &str, agreed: Option<i64>) -> Result<Joining, String> {
    let mut found = client.healthz().await.unwrap_or_default();
    if let Some(named) = invite.org_id.as_deref().filter(|named| !named.is_empty()) {
        if found.org_id.is_empty() {
            found.org_id = named.to_owned();
        } else if found.org_id != named {
            // i18n: Organization, the invitation is for another organization than the one at its address; {} is the one that answered
            return Err(clarp_core::tr!("This invitation isn’t for {}. Ask your organization for a new link.", found.org_name));
        }
    }
    // A text that this app does not have is asked about by nobody.
    if agreed.is_none() && found.call_text == Some(CALL_TEXT) {
        return Ok(Joining::Agree);
    }
    match client.join_invite(&invite.code, device_name(device), None, agreed).await {
        Ok(session) if !session.access_token.is_empty() && !session.user.id.is_empty() => Ok(Joining::Done(found, Box::new(session))),
        // i18n: Invite redemption, no confirmed membership and no automatic repeat
        _ => Err(clarp_core::tr!("We couldn’t confirm your invitation. Check your connection or ask your organization for a new link.")),
    }
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.bind_check_health(|| {
        if let Some(window) = crate::window() {
            use_typed_address(&window);
            run_check_health(&window);
        }
    });

    bridge.bind_refresh_token(|| {
        if let Some(window) = crate::window() {
            renewal::run(&window);
        }
    });

    bridge.bind_revoke_device(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, org)) = client_to(Act::Decide) else {
            return;
        };
        if org.device_id.is_empty() {
            set_error(&window, {
                // i18n: Organization, revoking this computer when it has no membership
                clarp_core::tr!("This computer isn’t signed in to the organization.")
            });
            return;
        }
        set_busy(&window, true);
        let generation = console::epoch();
        runtime.spawn(async move {
            // What the member allowed here goes on without this computer.
            let res = client.sign_out_device(&org.device_id, false).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if generation != console::epoch() { return; }
                match res {
                    Ok(()) => {
                        end_session(&window, true);
                        set_status(&window, {
                            // i18n: Organization, after revoking this computer
                            clarp_core::tr!("This computer no longer has access.")
                        });
                    }
                    Err(failure) => set_error(&window, failure.sentence()),
                }
            });
        });
    });

    bridge.bind_sign_out(|| {
        let (Some(window), Some(_)) = (crate::window(), client_to(Act::Decide)) else { return };
        end_session(&window, false);
        set_status(&window, {
            // i18n: Organization, after signing out
            clarp_core::tr!("Signed out.")
        });
    });

    bridge.bind_submit_bootstrap(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, org)) = at_typed_address(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let token = b.get_bootstrap_token().to_string();
        let name = b.get_bootstrap_name().to_string();
        let email = b.get_bootstrap_email().to_string();
        let device = b.get_bootstrap_device().to_string();
        if token.trim().is_empty() || name.trim().is_empty() || email.trim().is_empty() {
            // i18n: Organization, required fields for a new owner
            set_error(&window, clarp_core::tr!("Enter the setup key, name and email."));
            return;
        }
        set_busy(&window, true);
        let generation = console::epoch();
        runtime.spawn(async move {
            let res = client.bootstrap(&token, &name, &email, device_name(&device), None).await;
            let found = if res.is_ok() { client.healthz().await.unwrap_or_default() } else { OrgHealth::default() };
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    // The setup key counts once, so this is taken whatever is
                    // on screen by now.
                    Ok(session) => {
                        window
                            .global::<OrgBridge>()
                            .set_bootstrap_token(SharedString::new());
                        save_auth_session(&window, &org.effective_base_url(), &found, &session, &{
                            // i18n: Organization, after its first owner is set up
                            clarp_core::tr!("The organization has an owner.")
                        });
                    }
                    Err(_) if generation != console::epoch() => {}
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.on_invite_preview(|input, address| {
        match invitation(&input, &address) {
            // i18n: Organization, destination preview before sharing a private invitation code
            Ok((_, target)) => clarp_core::tr!("Join at {}", target).into(),
            Err(message) => message.into(),
        }
    });
    bridge.on_invite_needs_address(|input| needs_address(&input));
    bridge.bind_submit_join(|| {
        let Some(window) = crate::window() else { return };
        let b = window.global::<OrgBridge>();
        if b.get_busy() {
            return;
        }
        let device = b.get_join_device().to_string();
        let (invite, target) = match invitation(&b.get_join_input(), &b.get_join_address()) {
            Ok(invite) => invite,
            Err(message) => {
                set_error(&window, message);
                return;
            }
        };
        let Some(app) = crate::app() else { return };
        let runtime = app.engine.borrow().runtime();
        // It carries no access: what is held here is for other organizations.
        let client = OrgHttpClient::new(target.clone(), "");
        let agreed = b.get_join_agreement().then_some(CALL_TEXT);
        // It is theirs to agree. An agent has shown them the words.
        if agreed.is_some() && !(crate::control::at_their_word() && crate::call_view::can_be_read(&app, &window)) {
            return;
        }
        b.set_error_message(SharedString::new());
        set_busy(&window, true);
        let generation = console::epoch();
        runtime.spawn(async move {
            let res = join(&client, &invite, &device, agreed).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    // The code is spent, so this is taken whatever is on
                    // screen by now.
                    Ok(Joining::Done(found, session)) => {
                        window.global::<OrgBridge>().set_join_input(SharedString::new());
                        // i18n: Organization, success after redeeming an invitation
                        save_auth_session(&window, &target, &found, &session, &clarp_core::tr!("You’ve joined the organization."));
                    }
                    _ if generation != console::epoch() => {}
                    Ok(Joining::Agree) => {
                        set_busy(&window, false);
                        window.global::<OrgBridge>().set_join_agreement(true);
                    }
                    Err(message) => set_error(&window, message),
                }
            });
        });
    });

    bridge.bind_submit_device_approve(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = client_at_their_word() else {
            return;
        };
        let code = window.global::<OrgBridge>().get_device_user_code().to_string();
        if code.trim().is_empty() {
            set_error(&window, {
                // i18n: Organization, approving a device without its code
                clarp_core::tr!("Enter the device code.")
            });
            return;
        }
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.device_approve(&code).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(apr) => {
                        let b = window.global::<OrgBridge>();
                        b.set_device_user_code(SharedString::new());
                        b.set_device_flow_result(
                            {
                                // i18n: Organization, a device was approved; {} is its computer
                                clarp_core::tr!("Approved {}.", apr.host_id)
                            }
                            .into(),
                        );
                        set_status(&window, {
                            // i18n: Organization, a device was approved; {} is its computer
                            clarp_core::tr!("Approved {}.", apr.host_id)
                        });
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_start_device_flow(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = at_typed_address(&window) else {
            return;
        };
        let host = window.global::<OrgBridge>().get_device_host_name().to_string();
        let name = if host.trim().is_empty() {
            // i18n: Organization, the name this computer is signed in under when none was written
            clarp_core::tr!("Personal computer")
        } else {
            host
        };
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.device_start(&name, None, "personal").await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(started) => {
                        let b = window.global::<OrgBridge>();
                        b.set_device_user_code(started.user_code.clone().into());
                        b.set_device_flow_result(
                            {
                                let minutes = started.expires_in.div_euclid(60).max(1);
                                // i18n: Organization, a device code and how long it works; {0} is the code, {1} minutes
                                clarp_core::tr!(
                                    "Code {0}, works for {1} min",
                                    started.user_code,
                                    minutes
                                )
                            }
                            .into(),
                        );
                        set_status(
                            &window,
                            {
                            // i18n: Organization, a device code was made and must now be approved
                            clarp_core::tr!("Approve the code to connect the computer.")}
                        );
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_submit_create_runner(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = client_at_their_word() else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let name = b.get_runner_name().to_string();
        let groups = split_csv(&b.get_runner_groups());
        if name.trim().is_empty() {
            set_error(&window, {
                // i18n: Organization, creating a shared runner without a name
                clarp_core::tr!( "Enter a runner name.")
            });
            return;
        }
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.create_runner(&name, &groups).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(r) => {
                        window.global::<OrgBridge>().set_created_runner_info(
                            {
                                // i18n: Organization, what a new shared runner signs in with; {0} is its ID, {1} the token
                                clarp_core::tr!(
                                    "Runner ID: {0}\nToken: {1}",
                                    r.runner_id,
                                    r.enrollment_token
                                )
                            }
                            .into(),
                        );
                        set_status(&window, {
                            // i18n: Organization, a shared runner's token was made
                            clarp_core::tr!("Runner token created.")
                        });
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_load_oidc(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client() else {
            return;
        };
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.get_oidc_config().await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(cfg) => {
                        let b = window.global::<OrgBridge>();
                        b.set_oidc_loaded(true);
                        b.set_oidc_enabled(cfg.enabled);
                        b.set_oidc_issuer_url(cfg.issuer_url.into());
                        b.set_oidc_client_id(cfg.client_id.into());
                        b.set_oidc_jwks_uri(cfg.jwks_uri.into());
                        b.set_oidc_auth_endpoint(cfg.authorization_endpoint.into());
                        b.set_oidc_token_endpoint(cfg.token_endpoint.into());
                        b.set_oidc_group_claim(cfg.group_claim.into());
                        b.set_oidc_role_map(format_role_map(&cfg.group_role_map).into());
                        set_status(&window, {
                            // i18n: Organization, single sign-on settings were read
                            clarp_core::tr!("Sign-in settings loaded.")
                        });
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_save_oidc(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = client_at_their_word() else {
            return;
        };
        let b = window.global::<OrgBridge>();
        // Blank fields that were never read would switch the sign-in off.
        if !b.get_oidc_loaded() {
            return;
        }
        let cfg = OrgOidcConfig {
            enabled: b.get_oidc_enabled(),
            issuer_url: b.get_oidc_issuer_url().to_string(),
            client_id: b.get_oidc_client_id().to_string(),
            client_secret: None,
            jwks_uri: b.get_oidc_jwks_uri().to_string(),
            authorization_endpoint: b.get_oidc_auth_endpoint().to_string(),
            token_endpoint: b.get_oidc_token_endpoint().to_string(),
            group_claim: b.get_oidc_group_claim().to_string(),
            group_role_map: parse_role_map(&b.get_oidc_role_map()),
        };
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.set_oidc_config(&cfg).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(()) => set_status(&window, {
                        // i18n: Organization, single sign-on settings were saved
                        clarp_core::tr!("Sign-in settings saved.")
                    }),
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_generate_scim_token(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = client_at_their_word() else {
            return;
        };
        set_busy(&window, true);
        let generation = console::epoch();
        runtime.spawn(async move {
            let res = client.create_scim_token().await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if generation != console::epoch() { return; }
                match res {
                    Ok(tok) => {
                        window
                            .global::<OrgBridge>()
                            .set_scim_token(tok.scim_token.clone().into());
                        let org = STATE.with_borrow_mut(|st| {
                            st.orgs.active.scim_token = tok.scim_token;
                            st.orgs.active.clone()
                        });
                        if let Some(app) = crate::app() {
                            credentials::keep(&app, &org);
                        }
                        set_status(&window, {
                            // i18n: Organization, directory sync token was made
                            clarp_core::tr!("SCIM token created.")
                        });
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_refresh_scim_users(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client() else {
            return;
        };
        let scim_tok = window.global::<OrgBridge>().get_scim_token().to_string();
        if scim_tok.trim().is_empty() {
            set_error(&window, {
                // i18n: Organization, directory sync without its token
                clarp_core::tr!("Generate or paste a SCIM token first.")
            });
            return;
        }
        set_busy(&window, true);
        let generation = console::epoch();
        runtime.spawn(async move {
            let res = client.scim_list_users(&scim_tok).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if generation != console::epoch() { return; }
                match res {
                    Ok(users) => {
                        let b = window.global::<OrgBridge>();
                        let rows: Vec<OrgScimUserItem> = users
                            .into_iter()
                            .map(|u| OrgScimUserItem {
                                id: u.id.into(),
                                display_name: u.display_name.into(),
                                email: u.email.into(),
                                active: u.active,
                            })
                            .collect();
                        model_sync::sync_model_rc(&b.get_scim_users(), rows, |m| {
                            b.set_scim_users(m)
                        });
                        set_busy(&window, false);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_create_scim_user(|| {
        let Some(window) = crate::window() else { return };
        let b = window.global::<OrgBridge>();
        let role = b.get_scim_new_role().to_string();
        let client = if is_above(&role, "member") { client_at_their_word() } else { client_to(Act::Decide) };
        let Some((runtime, client, _)) = client else { return };
        let scim_tok = b.get_scim_token().to_string();
        let email = b.get_scim_new_email().to_string();
        let name = b.get_scim_new_name().to_string();
        if scim_tok.trim().is_empty() || email.trim().is_empty() {
            set_error(&window, {
                // i18n: Organization, adding a user to directory sync
                clarp_core::tr!("Enter the SCIM token and the user’s email.")
            });
            return;
        }
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let disp = if name.trim().is_empty() {
                email.clone()
            } else {
                name
            };
            let res = client
                .scim_create_user(
                    &scim_tok,
                    &email,
                    &disp,
                    &email,
                    (!role.trim().is_empty()).then_some(role.trim()),
                )
                .await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(u) => {
                        let b = window.global::<OrgBridge>();
                        b.set_scim_new_email(SharedString::new());
                        b.set_scim_new_name(SharedString::new());
                        set_status(&window, {
                            // i18n: Organization, a user was added; {} is the name
                            clarp_core::tr!("Added {}.", u.display_name)
                        });
                        b.invoke_refresh_scim_users();
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_toggle_scim_user(|user_id, active| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = client_to(Act::Decide) else {
            return;
        };
        let scim_tok = window.global::<OrgBridge>().get_scim_token().to_string();
        if scim_tok.trim().is_empty() {
            set_error(&window, {
                // i18n: Organization, directory sync without its token
                clarp_core::tr!("Generate or paste a SCIM token first.")
            });
            return;
        }
        set_busy(&window, true);
        let uid = user_id.to_string();
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.scim_deactivate_user(&scim_tok, &uid, active).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(u) => {
                        let msg = if u.active {
                            {
                                // i18n: Organization, a user was let back in; {} is the name
                                clarp_core::tr!("{} has access again.", u.display_name)
                            }
                        } else {
                            // i18n: Organization, a user was shut out; {} is the name
                            clarp_core::tr!("{} no longer has access.", u.display_name)
                        };
                        set_status(&window, msg);
                        window.global::<OrgBridge>().invoke_refresh_scim_users();
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

}

/// The invitation is a code, or a link that leaves its organization out.
fn needs_address(input: &str) -> bool {
    let raw = input.trim();
    let parsed = org_client::parse_org_join_link(raw);
    let named = url::Url::parse(raw).is_ok_and(|link| org_client::org_join_field_counts(&link).1 > 0);
    let unreadable = parsed.code.is_empty() || (raw.contains("://") && parsed.code == raw);
    !unreadable && !named && parsed.server_url.is_none()
}

// Preview and submit must agree. A pasted link with a broken destination
// must never silently send its code to the last organization instead.
pub(super) fn invitation(input: &str, address: &str) -> Result<(org_client::OrgJoinLink, String), String> {
    let raw = input.trim();
    let parsed = org_client::parse_org_join_link(raw);
    let (codes, destinations) = url::Url::parse(raw)
        .map(|link| org_client::org_join_field_counts(&link))
        .unwrap_or_default();
    if codes > 1 || parsed.code.is_empty() || (raw.contains("://") && parsed.code == raw) {
        // i18n: Organization, the pasted value is incomplete or for a different purpose
        return Err(clarp_core::tr!("Check the invite link or ask your organization for a new one."));
    }
    if destinations > 1 || (destinations == 1 && parsed.server_url.is_none()) {
        // i18n: Organization, invitation contains an unusable destination
        return Err(clarp_core::tr!("Ask your organization for a link with a valid address."));
    }
    let target = parsed.server_url.clone().unwrap_or_else(|| org_client::normalize_org_base_url(address));
    if !org_client::keeps_secrets(&target) || !url::Url::parse(&target).is_ok_and(|u| {
        u.username().is_empty() && u.password().is_none() && u.query().is_none() && u.fragment().is_none()
    }) {
        return Err(needs_encryption());
    }
    Ok((parsed, target))
}

#[cfg(test)]
mod invite_tests {
    use super::{invitation, needs_address};

    #[test]
    fn only_an_invitation_without_a_destination_asks_for_the_address() {
        for code in ["1234", " 1234 ", "pod://org-join?code=1234"] {
            assert!(needs_address(code), "{code}");
        }
        for other in ["", "  ", "pod://pair?code=1234", "pod://org-join?url=https://org.example",
                      "pod://org-join?code=1234&url=https://org.example", "pod://org-join?code=1234&url="] {
            assert!(!needs_address(other), "{other}");
        }
    }

    #[test]
    fn invite_preview_uses_the_same_destination_as_join() {
        let old = "https://old.example";
        for scheme in ["pod", "clarp"] {
            let link = format!("{scheme}://org-join?code=a%2Bb&url=https%3A%2F%2Fteam.example%2F");
            let (invite, target) = invitation(&link, old).unwrap();
            assert_eq!(invite.code, "a+b");
            assert_eq!(target, "https://team.example");
        }
        assert_eq!(invitation(" 1234 ", old).unwrap().1, old);
        let alternate = "pod://org-join?invite_code=a%3Fb&org_url=https%3A%2F%2Fteam.example";
        let (invite, target) = invitation(alternate, old).unwrap();
        assert_eq!(invite.code, "a?b");
        assert_eq!(target, "https://team.example");
        for bad in ["pod://org-join?code=1234&url=https://old.example&server=https://new.example",
                    "pod://org-join?code=1234&invite_code=other",
                    "pod://org-join?code=1234&org_url=https://team.example&url=",
                    "pod://pair?code=1234", "pod://org-join?code=1234&url=file:///secret",
                    "pod://org-join?url=https://team.example", "pod://org-join?code=1234&url="] {
            assert!(invitation(bad, old).is_err());
        }
        assert!(invitation("1234", "").is_err());
    }

    /// Neither the code nor the sign-in it is traded for crosses a network
    /// that others can listen to.
    #[test]
    fn an_invitation_is_sent_encrypted_or_stays_on_this_computer() {
        for open in ["http://team.example.test", "http://192.0.2.5:7690", "http://localhost.example.test", "team.example.test"] {
            let link = format!("pod://org-join?code=1234&url={open}");
            for refused in [invitation("1234", open), invitation(&link, "https://old.example")] {
                assert!(refused.is_err_and(|error| error.contains("https") || error.contains("valid address")), "{open}");
            }
        }
        for kept in ["http://127.0.0.1:7690", "http://localhost:7690", "http://[::1]:7690", "https://team.example.test"] {
            assert_eq!(invitation("1234", kept).unwrap().1, kept);
        }
        let page = "https://team.example.test/join#org_id=org_alpha&code=a%2Bb";
        assert!(!needs_address(page));
        let (invite, target) = invitation(page, "").unwrap();
        assert_eq!((invite.code.as_str(), target.as_str()), ("a+b", "https://team.example.test"));
        for bad in ["https://team.example.test/join?code=1234", "http://team.example.test/join#code=1234", "https://team.example.test/join#code=1&code=2",
                    "https://team.example.test/join#code=1234&url=https://other.example.test"] {
            assert!(invitation(bad, "https://old.example").is_err(), "{bad}");
        }
    }
}

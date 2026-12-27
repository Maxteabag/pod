//! Organization connection health, auth/bootstrap/invite/device/runner, OIDC, and SCIM callbacks.

use crate::control::bindings::*;
use clarp_core::org_client::{self, OrgOidcConfig};
use slint::{ComponentHandle, SharedString};

use crate::{AppWindow, OrgBridge, OrgScimUserItem, model_sync};

use super::{
    STATE, apply_profile_to_bridge, current_client, format_role_map, parse_role_map,
    persist_org_secrets, remove_org_secrets, set_busy, set_error, set_status, split_csv,
    sync_config_to_bridge,
};
use super::rooms::stop_room_stream;
use super::{console, workspace};

// ---- Async actions

pub(super) fn run_check_health(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    set_busy(window, true);
    let generation = console::epoch();
    let has_session = cfg.has_session();
    runtime.spawn(async move {
        let health_res = client.healthz().await;
        let me_res = if health_res.is_ok() && has_session {
            Some(client.me().await)
        } else {
            None
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if console::epoch() != generation { return; }
            match health_res {
                Ok(h) => {
                    let bridge = window.global::<OrgBridge>();
                    if !cfg.org_id.is_empty() && cfg.org_id != h.org_id {
                        console::reset(&window);
                    }
                    bridge.set_server_healthy(h.ok);
                    bridge.set_org_name(h.org_name.clone().into());
                    bridge.set_org_id(h.org_id.clone().into());
                    bridge.set_org_public_key(h.public_key.clone().into());
                    bridge.set_org_version(h.version.clone().into());
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.config.org_name = h.org_name.clone();
                        st.config.org_id = h.org_id.clone();
                        if let Some(app) = crate::app() {
                            st.config.save(app.engine.borrow_mut().settings_mut());
                        }
                    });
                    match me_res {
                        Some(Ok(profile)) => {
                            apply_profile_to_bridge(&window, &profile);
                            // i18n: Organization, next steps for a signed-in member
                            set_status(&window, clarp_core::tr!("Connected to {}. Open Rooms or Agents to start chatting.", h.org_name));
                        }
                        Some(Err(_)) => {
                            console::denied(&window);
                        }
                        None => {
                            // i18n: Organization, address check confirms which organization answered
                            set_status(&window, clarp_core::tr!("Found {}. Check the organization’s name before joining.", h.org_name));
                        }
                    }
                }
                Err(_) => {
                    window.global::<OrgBridge>().set_server_healthy(false);
                    // i18n: Organization, the address check did not reach the organization
                    set_error(&window, clarp_core::tr!("Check the organization’s address and your connection, then try again."));
                }
            }
        });
    });
}

pub(super) fn save_auth_session(window: &AppWindow, session: org_client::OrgAuthSession, notice: &str) {
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        if st.config.user_id != session.user.id {
            st.config.scim_token.clear();
        }
        st.config.access_token = session.access_token.clone();
        st.config.refresh_token = session.refresh_token.clone();
        st.config.device_id = session.device_id.clone();
        st.config.user_id = session.user.id.clone();
        st.config.role = session.user.role.clone();
        if let Some(app) = crate::app() {
            st.config.save(app.engine.borrow_mut().settings_mut());
            persist_org_secrets(&app, &st.config);
        }
        sync_config_to_bridge(window, &mut st);
    });
    apply_profile_to_bridge(window, &session.user);
    set_status(window, notice);
    run_check_health(window);
}


pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.bind_check_health(|| {
        if let Some(window) = crate::window() {
            run_check_health(&window);
        }
    });

    bridge.bind_refresh_token(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, cfg)) = current_client(&window) else {
            return;
        };
        if cfg.refresh_token.is_empty() {
            // i18n: Organization, no saved access to renew
            set_error(&window, clarp_core::tr!("Sign in again to renew access."));
            return;
        }
        set_busy(&window, true);
        let rt = cfg.refresh_token.clone();
        let generation = console::epoch();
        runtime.spawn(async move {
            let res = client.refresh(&rt).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if generation != console::epoch() { return; }
                match res {
                    Ok(rotated) => {
                        STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            st.config.access_token = rotated.access_token;
                            st.config.refresh_token = rotated.refresh_token;
                            if let Some(app) = crate::app() {
                                st.config.save(app.engine.borrow_mut().settings_mut());
                                persist_org_secrets(&app, &st.config);
                            }
                            sync_config_to_bridge(&window, &mut st);
                        });
                        // i18n: Organization, sign-in renewal succeeded
                        set_status(&window, clarp_core::tr!("Access renewed."));
                        run_check_health(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_revoke_device(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, cfg)) = current_client(&window) else {
            return;
        };
        if cfg.device_id.is_empty() {
            set_error(&window, {
                // i18n: Organization, revoking this computer when it has no membership
                clarp_core::tr!("This computer isn’t signed in to the organization.")
            });
            return;
        }
        set_busy(&window, true);
        let dev_id = cfg.device_id.clone();
        let generation = console::epoch();
        runtime.spawn(async move {
            let res = client.revoke_device(&dev_id).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if generation != console::epoch() { return; }
                match res {
                    Ok(()) => {
                        stop_room_stream();
                        STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            let prev_base = st.config.effective_base_url();
                            st.owner = Default::default();
                            if let Some(app) = crate::app() {
                                st.config.clear_auth(app.engine.borrow_mut().settings_mut());
                                remove_org_secrets(&app, &prev_base);
                            }
                            sync_config_to_bridge(&window, &mut st);
                        });
                        set_status(&window, {
                            // i18n: Organization, after revoking this computer
                            clarp_core::tr!("This computer no longer has access.")
                        });
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_sign_out(|| {
        let Some(window) = crate::window() else { return };
        stop_room_stream();
        STATE.with(|s| {
            let mut st = s.borrow_mut();
            let prev_base = st.config.effective_base_url();
            st.owner = Default::default();
            if let Some(app) = crate::app() {
                st.config.clear_auth(app.engine.borrow_mut().settings_mut());
                remove_org_secrets(&app, &prev_base);
            }
            sync_config_to_bridge(&window, &mut st);
        });
        set_status(&window, {
            // i18n: Organization, after signing out
            clarp_core::tr!("Signed out.")
        });
    });

    bridge.bind_submit_bootstrap(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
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
            let dev = if device.trim().is_empty() {
                "Pod Desktop"
            } else {
                device.trim()
            };
            let res = client.bootstrap(&token, &name, &email, dev, None).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if generation != console::epoch() { return; }
                match res {
                    Ok(session) => {
                        window
                            .global::<OrgBridge>()
                            .set_bootstrap_token(SharedString::new());
                        save_auth_session(&window, session, &{
                            // i18n: Organization, after its first owner is set up
                            clarp_core::tr!("The organization has an owner.")
                        });
                    }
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
        let (parsed, target_url) = match invitation(&b.get_join_input(), &b.get_server_url()) {
            Ok(invite) => invite,
            Err(message) => {
                set_error(&window, message);
                return;
            }
        };
        let Some(app) = crate::app() else { return };
        let runtime = app.engine.borrow().runtime();
        // Use an unauthenticated client for invite redemption and do not overwrite
        // active org base_url or leak old org tokens before join_invite succeeds.
        let client = clarp_net::org::OrgHttpClient::new(target_url.clone(), "");
        b.set_error_message(SharedString::new());
        set_busy(&window, true);
        let generation = console::epoch();
        runtime.spawn(async move {
            let dev = if device.trim().is_empty() {
                "Pod Desktop"
            } else {
                device.trim()
            };
            let res = client.join_invite(&parsed.code, dev, None).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if generation != console::epoch() { return; }
                match res {
                    Ok(session) if !session.access_token.is_empty() && !session.user.id.is_empty() => {
                        if let Some(app) = crate::app() {
                            STATE.with(|s| {
                                let mut st = s.borrow_mut();
                                st.config.switch_base_url(
                                    &target_url,
                                    app.engine.borrow_mut().settings_mut(),
                                );
                            });
                        }
                        let bridge = window.global::<OrgBridge>();
                        bridge.set_server_url(target_url.into());
                        bridge.set_join_input(SharedString::new());
                        // i18n: Organization, success after redeeming an invitation
                        save_auth_session(&window, session, &clarp_core::tr!("You’ve joined the organization."));
                    }
                    // i18n: Invite redemption, no confirmed membership and no automatic repeat
                    Ok(_) | Err(_) => set_error(&window, clarp_core::tr!("We couldn’t confirm your invitation. Check your connection or ask your organization for a new link.")),
                }
            });
        });
    });

    bridge.bind_submit_device_approve(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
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
        let Some((runtime, client, _)) = current_client(&window) else {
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
        let Some((runtime, client, _)) = current_client(&window) else {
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
        let Some((runtime, client, _)) = current_client(&window) else {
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
        let Some((runtime, client, _)) = current_client(&window) else {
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
        let Some((runtime, client, _)) = current_client(&window) else {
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
                        STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            st.config.scim_token = tok.scim_token;
                            if let Some(app) = crate::app() {
                                st.config.save(app.engine.borrow_mut().settings_mut());
                                persist_org_secrets(&app, &st.config);
                            }
                        });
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
        let Some((runtime, client, _)) = current_client(&window) else {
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
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let scim_tok = b.get_scim_token().to_string();
        let email = b.get_scim_new_email().to_string();
        let name = b.get_scim_new_name().to_string();
        let role = b.get_scim_new_role().to_string();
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
        let Some((runtime, client, _)) = current_client(&window) else {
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
fn invitation(input: &str, address: &str) -> Result<(org_client::OrgJoinLink, String), String> {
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
    if !url::Url::parse(&target).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
            && u.username().is_empty() && u.password().is_none()
            && u.query().is_none() && u.fragment().is_none()
    }) {
        // i18n: Organization, the invitation code needs a separate address
        return Err(clarp_core::tr!("Enter the organization’s full address, including https://."));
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
}
